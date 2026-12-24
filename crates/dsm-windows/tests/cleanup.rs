//! Removes real files, but only inside a new folder that each test creates.
//! Items recycled here stay in the Recycle Bin of the test computer. No test empties it.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use dsm_core::cleanup::*;
use dsm_core::log::ActionLog;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::Places;
use dsm_core::scan::*;
use dsm_core::tree::*;
use dsm_windows::Windows;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("dsm-cleanup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        let base = PathBuf::from(temp.to_str().unwrap().trim_start_matches(r"\\?\")).join(name);
        fs::create_dir(&base).unwrap(); // fails if it exists, so nothing foreign is ever used
        Self(base)
    }

    fn file(&self, name: &str) -> PathBuf {
        let p = self.0.join("data").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![7u8; 10_000]).unwrap();
        p
    }

    /// Scans, reviews and removes `names`, all below the sandbox.
    fn clean(&self, names: &[&str], method: Method, between: impl FnOnce()) -> CleanupReport {
        let s = Scan::start(Arc::new(Windows), &[wide(&self.0)], ScanOptions::default(), CancelToken::default());
        let s = s.unwrap();
        let tree = s.tree.clone();
        s.wait().unwrap();
        let t = tree.read().unwrap();
        // Protects everything on the computer except the sandbox, on top of the real rules.
        let places = Places { itself: vec![wide(&self.0)], ..dsm_windows::places() };
        let mut list = CleanupList::default();
        for n in names {
            let path = wide(&self.0.join("data").join(n));
            let node = t.descendants(NodeId::TOP).find(|x| t.path(*x) == path).unwrap();
            list.add(&t, &places, node).unwrap();
        }
        let draft = DraftPlan::new(&t, &places, &list);
        let cancel = CancelToken::default();
        let plan = review(draft, &Windows, &Windows, &Windows, &places, &cancel).unwrap();
        for i in plan.items() {
            assert!(i.path.is_within(&wide(&self.0)), "outside the sandbox: {i:?}");
            assert_eq!(i.problem, None, "{i:?}");
        }
        between();
        let seen = plan.figures();
        let tools = Tools { platform: &Windows, remover: &Windows, places: &places };
        let mut log = ActionLog::open(&self.0.join("log").join("actions.jsonl")).unwrap();
        run(plan.approve(method, seen).unwrap(), &tools, &mut log, &CleanupProgress::default(), &cancel)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        assert!(self.0.file_name().unwrap().to_string_lossy().starts_with("dsm-cleanup-"));
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("could not remove {}: {e}", self.0.display());
        }
    }
}

fn wide(p: &Path) -> WinPath {
    WinPath::from_wide(&p.as_os_str().encode_wide().collect::<Vec<_>>())
}

fn outcomes(r: &CleanupReport) -> Vec<&Outcome> {
    r.results.iter().map(|x| &x.outcome).collect()
}

#[test]
fn recycles_files_and_folders() {
    let s = Sandbox::new();
    let (file, inside) = (s.file("one.txt"), s.file(r"folder\deep\two.txt"));
    let root = format!("{}\\", &s.0.to_str().unwrap()[..2]);
    let before = Windows.info(&root).unwrap();
    let r = s.clean(&["one.txt", "folder"], Method::Recycle, || {});
    assert_eq!(outcomes(&r), [&Outcome::Removed; 2], "{r:?}");
    assert!(!file.exists() && !inside.exists() && !s.0.join(r"data\folder").exists());
    let after = Windows.info(&root).unwrap();
    println!("Recycle Bin of {root} before {before:?}, after {after:?}");
    assert!(after.items >= before.items + 2, "the items are not in the Recycle Bin");
}

#[test]
fn deletes_read_only_files_and_leaves_link_targets() {
    let s = Sandbox::new();
    let (kept, read_only) = (s.file(r"kept\important.txt"), s.file(r"old\read-only.txt"));
    let mut p = fs::metadata(&read_only).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&read_only, p).unwrap();
    let link = s.0.join(r"data\old\link");
    let ok = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(kept.parent().unwrap()).output().unwrap();
    assert!(ok.status.success());
    let r = s.clean(&["old"], Method::Delete, || {});
    assert_eq!(outcomes(&r), [&Outcome::Removed], "{r:?}");
    assert!(!s.0.join(r"data\old").exists());
    assert!(kept.exists(), "the target of a junction must stay");
}

#[test]
fn files_in_use_or_changed_stay() {
    for method in [Method::Recycle, Method::Delete] {
        let s = Sandbox::new();
        let (used, changed) = (s.file("used.txt"), s.file("changed.txt"));
        let mut open = None;
        let r = s.clean(&["used.txt", "changed.txt"], method, || {
            open = Some(fs::OpenOptions::new().write(true).share_mode(7).open(&used).unwrap());
            fs::write(&changed, b"new contents").unwrap();
        });
        assert!(
            matches!(outcomes(&r)[..], [Outcome::Skipped(Problem::System(e)), Outcome::Skipped(Problem::Changed)] if e.code == 32),
            "{r:?}"
        );
        assert!(used.exists() && changed.exists());
    }
}

#[test]
fn a_held_file_cannot_be_changed_or_swapped() {
    let s = Sandbox::new();
    let file = s.file(r"dir\x.txt");
    let held = Windows.hold(&wide(&file), Purpose::Recycle).unwrap();
    assert!(fs::write(&file, b"y").is_err());
    assert!(fs::rename(file.parent().unwrap(), s.0.join("moved")).is_err());
    assert_eq!(held.facts().real_path, wide(&file));
    assert_eq!((held.facts().logical, held.facts().links), (10_000, 1));
}

#[test]
fn real_paths_reveal_links_and_short_names() {
    let s = Sandbox::new();
    let file = s.file(r"real\x.txt");
    let link = s.0.join("link");
    let made = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(file.parent().unwrap()).output();
    assert!(made.unwrap().status.success());
    let held = Windows.hold(&wide(&link.join("X.TXT")), Purpose::Look).unwrap();
    assert_eq!(held.facts().real_path, wide(&file));
}

#[test]
fn system_places_are_known() {
    let p = dsm_windows::places();
    let windir = std::env::var("windir").unwrap();
    let home = std::env::var("USERPROFILE").unwrap();
    for x in [windir.clone(), format!(r"{windir}\System32\kernel32.dll"), home.clone(), format!(r"{home}\Documents")] {
        assert!(p.protects(&x.as_str().into()), "{x}");
    }
    assert!(!p.protects(&format!(r"{home}\Documents\x.txt").as_str().into()));
    assert!(dsm_windows::log_path().unwrap().ends_with(r"DiskSpaceMonitor\actions.jsonl"));
}
