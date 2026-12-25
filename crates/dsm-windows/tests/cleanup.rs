//! Removes real files, but only inside a new folder that each test creates.
//! Items recycled here stay in the Recycle Bin of the test computer. No test empties it.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use dsm_core::cleanup::known::{Known, clean, look};
use dsm_core::cleanup::*;
use dsm_core::duplicates::*;
use dsm_core::filter::TICKS_PER_DAY;
use dsm_core::log::ActionLog;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::{Folders, Places};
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
        // Different files must not be duplicates of each other.
        let seed = name.bytes().fold(0u8, u8::wrapping_add);
        fs::write(&p, vec![seed; 10_000]).unwrap();
        p
    }

    /// Scans, reviews and removes `names`, all below the sandbox.
    fn clean(&self, names: &[&str], method: Method, between: impl FnOnce()) -> CleanupReport {
        self.clean_duplicates(names, method, |_| {}, between)
    }

    fn clean_duplicates(
        &self,
        names: &[&str],
        method: Method,
        found: impl FnOnce(&Duplicates),
        between: impl FnOnce(),
    ) -> CleanupReport {
        let s = Scan::start(Arc::new(Windows), &[wide(&self.0)], ScanOptions::default(), CancelToken::default());
        let s = s.unwrap();
        let tree = s.tree.clone();
        s.wait().unwrap();
        let t = tree.read().unwrap();
        // Protects everything on the computer except the sandbox, on top of the real rules.
        let places = Places { itself: vec![wide(&self.0)], ..dsm_windows::places() };
        let search = Search::new(&t, &places, &Options { min_size: 1, app_data: false }, Vec::new());
        let copies = search.run(&Windows, &SearchProgress::default(), &CancelToken::default()).unwrap();
        found(&copies);
        let mut list = CleanupList::default();
        for n in names {
            let path = wide(&self.0.join("data").join(n));
            let node = t.descendants(NodeId::TOP).find(|x| t.path(*x) == path).unwrap();
            list.add(&t, &places, &copies, node).unwrap();
        }
        let draft = DraftPlan::new(&t, &places, &list, &copies);
        let cancel = CancelToken::default();
        let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
        let plan = review(draft, &tools, &cancel).unwrap();
        for i in plan.items() {
            assert!(i.path.is_within(&wide(&self.0)), "outside the sandbox: {i:?}");
            assert_eq!(i.problem, None, "{i:?}");
        }
        between();
        let seen = plan.figures();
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
fn recycles_folders_with_read_only_files() {
    let s = Sandbox::new();
    let file = s.file(r"project\.git\object");
    let mut p = fs::metadata(&file).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&file, p).unwrap();
    let r = s.clean(&["project"], Method::Recycle, || {});
    assert_eq!(outcomes(&r), [&Outcome::Removed], "{r:?}");
    assert!(!s.0.join(r"data\project").exists());
}

#[test]
fn sizes_are_corrected_without_a_new_scan() {
    let s = Sandbox::new();
    let (gone, grown) = (s.file("gone.txt"), s.file("grown.txt"));
    let (folder, inside) = (s.file(r"folder\a.txt"), s.file(r"part\b.txt"));
    s.file(r"part\c.txt");
    s.file("same.txt");
    let scan = || {
        let options = ScanOptions::default();
        let x = Scan::start(Arc::new(Windows), &[wide(&s.0)], options, CancelToken::default()).unwrap();
        let tree = x.tree.clone();
        x.wait().unwrap();
        tree
    };
    let tree = scan();
    fs::remove_file(&gone).unwrap();
    fs::remove_file(&inside).unwrap();
    fs::remove_dir_all(folder.parent().unwrap()).unwrap();
    fs::write(&grown, vec![1; 300_000]).unwrap();
    let paths = [&gone, &grown, folder.parent().unwrap(), inside.parent().unwrap()].map(|p: &Path| wide(p));
    let (options, cancel) = (ScanOptions::default(), CancelToken::default());
    recheck(&Windows, &tree, &paths, &options, &Progress::default(), &cancel).unwrap();
    let (new, fresh) = (tree.read().unwrap().totals(NodeId::TOP), scan().read().unwrap().totals(NodeId::TOP));
    assert_eq!(new, fresh);
    assert_eq!((new.files, new.logical), (3, 320_000));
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

#[test]
fn finds_and_removes_real_duplicates() {
    for method in [Method::Recycle, Method::Delete] {
        let s = Sandbox::new();
        let (a, b, c) = (s.file("a.bin"), s.file(r"sub\b.bin"), s.file("c.bin"));
        let mut data: Vec<u8> = (0..3_000_000u32).map(|i| (i / 5) as u8).collect();
        fs::write(&a, &data).unwrap();
        fs::write(&b, &data).unwrap();
        // The same size, first and last block, but one other byte in the middle.
        data[1_500_000] ^= 1;
        fs::write(&c, &data).unwrap();
        fs::hard_link(&a, a.with_file_name("other name.bin")).unwrap();
        let check = |d: &Duplicates| {
            let copies: Vec<_> = d.groups().iter().map(|g| g.copies().len()).collect();
            assert_eq!((copies, d.skipped.len()), (vec![2], 0), "{d:?}");
        };
        let r = s.clean_duplicates(&[r"sub\b.bin"], method, check, || {});
        assert_eq!(outcomes(&r), [&Outcome::Removed], "{r:?}");
        assert!(a.exists() && !b.exists() && c.exists());

        fs::copy(&a, &b).unwrap();
        let r = s.clean_duplicates(&[r"sub\b.bin"], method, check, || fs::write(&a, b"changed").unwrap());
        assert_eq!(outcomes(&r), [&Outcome::Skipped(Problem::LastCopy)], "{r:?}");
        assert!(b.exists());
    }
}

#[test]
fn the_copy_that_stays_cannot_be_touched() {
    let s = Sandbox::new();
    let file = s.file("x.bin");
    let open = Windows.open_content(&wide(&file), Guard::Unchanged).unwrap();
    assert!(fs::write(&file, b"y").is_err());
    assert!(fs::remove_file(&file).is_err());
    assert!(Windows.hold(&wide(&file), Purpose::Delete).is_err());
    assert_eq!(open.facts().unwrap().logical, 10_000);
    drop(open);
    // Somebody is writing to it.
    let _writer = fs::OpenOptions::new().write(true).share_mode(7).open(&file).unwrap();
    assert!(Windows.open_content(&wide(&file), Guard::Unchanged).is_err());
    assert!(Windows.open_content(&wide(&file), Guard::None).is_ok());
}

#[test]
fn cleans_a_temporary_folder() {
    let s = Sandbox::new();
    let temp = s.0.join("data").join("Temp");
    let (old, used, deep) = (s.file(r"Temp\old.tmp"), s.file(r"Temp\used.tmp"), s.file(r"Temp\dir\deep\x.tmp"));
    let outside = s.file("outside.txt");
    // All folders of this computer are replaced, so nothing real can be found.
    let folders = Folders { local: Some(wide(&s.0.join("data"))), ..Default::default() };
    let places = Places { folders, ..dsm_windows::places() };
    let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
    let cancel = CancelToken::default();
    let unix = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
    let now = (unix + 11_644_473_600) * 10_000_000;
    let m = look(Known::UserTemp, &tools, now, &cancel).unwrap();
    assert_eq!((m.files, m.recent), (0, 3), "new files stay");

    let later = now + 2 * TICKS_PER_DAY;
    let m = look(Known::UserTemp, &tools, later, &cancel).unwrap();
    assert_eq!((m.files, m.recent, m.unread), (3, 0, 0));
    for p in m.paths() {
        assert!(p.is_within(&wide(&temp)), "{p}");
    }
    let _open = fs::OpenOptions::new().write(true).share_mode(7).open(&used).unwrap();
    let mut log = ActionLog::open(&s.0.join("log").join("actions.jsonl")).unwrap();
    let seen = m.figures();
    let r = clean(m.approve(seen).unwrap(), &tools, &mut log, later, &CleanupProgress::default(), &cancel);
    assert_eq!((r.files, r.stayed.len()), (2, 1), "{r:?}");
    assert_eq!(r.stayed[0].1.to_string(), "in use by another program");
    assert!(!old.exists() && used.exists() && !deep.exists() && !temp.join("dir").exists());
    assert!(outside.exists() && temp.exists());
}
