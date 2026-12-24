//! Backs up and restores real files, but only inside a new folder that each test creates.
#![cfg(windows)]
#![allow(unsafe_code, clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use dsm_core::cleanup::backup::*;
use dsm_core::cleanup::*;
use dsm_core::copy::CopyProgress;
use dsm_core::log::ActionLog;
use dsm_core::manifest;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::protect::Places;
use dsm_core::restore::*;
use dsm_core::scan::CancelToken;
use dsm_windows::Windows;
use std::fs::{self, File, FileTimes};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("dsm-backup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        let base = PathBuf::from(temp.to_str().unwrap().trim_start_matches(r"\\?\")).join(name);
        fs::create_dir(&base).unwrap(); // fails if it exists, so nothing foreign is ever used
        fs::create_dir(base.join("target")).unwrap();
        Self(base)
    }

    fn file(&self, name: &str, size: usize) -> PathBuf {
        let p = self.0.join("data").join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let seed = name.len();
        fs::write(&p, (0..size).map(|i| (i / 3 + seed) as u8).collect::<Vec<_>>()).unwrap();
        p
    }

    /// Protects everything on the computer except the sandbox, on top of the real rules.
    fn places(&self) -> Places {
        Places { itself: vec![wide(&self.0)], ..dsm_windows::places() }
    }

    fn log(&self) -> ActionLog {
        ActionLog::open(&self.0.join("log").join("actions.jsonl")).unwrap()
    }

    fn back_up(&self, paths: &[&Path], target: Target, after: After) -> BackupReport {
        let places = self.places();
        let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
        let cancel = CancelToken::default();
        let paths: Vec<WinPath> = paths.iter().map(|p| wide(p)).collect();
        let plan = review(DraftPlan::from_disk(&paths, &tools, &cancel).unwrap(), &tools, &cancel).unwrap();
        for i in plan.items() {
            assert!(i.path.is_within(&wide(&self.0)), "outside the sandbox: {i:?}");
            assert_eq!(i.problem, None, "{i:?}");
        }
        let b = prepare(&plan, target, &tools).unwrap();
        assert!(b.same_disk && b.volume.cluster > 0, "{:?}", b.volume);
        let load = b.load;
        let approved = b.approve(after, load).unwrap();
        back_up(approved, &tools, &Windows, &mut self.log(), &CopyProgress::default(), &cancel, 1)
    }

    fn new_target(&self) -> Target {
        Target::New(wide(&self.0.join("target")))
    }

    /// Where the backup keeps the copy of a file.
    fn copy(&self, r: &BackupReport, original: &Path) -> PathBuf {
        let inside = original.to_str().unwrap().replacen(":\\", "\\", 1);
        PathBuf::from(r.folder.as_ref().unwrap().to_string()).join(inside)
    }

    fn restore(&self, r: &BackupReport) -> RestoreReport {
        let b = manifest::open(r.folder.as_ref().unwrap(), &Windows).unwrap();
        let places = self.places();
        let tools = RestoreTools { platform: &Windows, contents: &Windows, writer: &Windows, places: &places };
        let all: Vec<usize> = (0..b.items.len()).collect();
        let (progress, cancel) = (CopyProgress::default(), CancelToken::default());
        restore(&b, &all, &RestoreTo::Original, &tools, &mut self.log(), &progress, &cancel)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        assert!(self.0.file_name().unwrap().to_string_lossy().starts_with("dsm-backup-"));
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("could not remove {}: {e}", self.0.display());
        }
    }
}

fn wide(p: &Path) -> WinPath {
    WinPath::from_wide(&p.as_os_str().encode_wide().collect::<Vec<_>>())
}

fn set_read_only(p: &Path) {
    let mut x = fs::metadata(p).unwrap().permissions();
    x.set_readonly(true);
    fs::set_permissions(p, x).unwrap();
}

/// Names of all files below a folder.
fn files(p: &Path) -> Vec<String> {
    let mut v = Vec::new();
    for e in fs::read_dir(p).unwrap().map(|e| e.unwrap()) {
        if e.path().is_dir() {
            v.extend(files(&e.path()));
        } else {
            v.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    v.sort();
    v
}

#[test]
fn moves_and_restores_with_times_and_attributes() {
    let s = Sandbox::new();
    // Sizes around the steps in which files are read without the cache.
    let sizes = [0, 1, 4095, 4096, 4097, 1 << 20, (3 << 20) + 5];
    let all: Vec<PathBuf> = sizes.iter().map(|n| s.file(&format!(r"old\deep\file {n}.bin"), *n)).collect();
    let old = SystemTime::now() - Duration::from_secs(400 * 86400);
    let times = FileTimes::new().set_modified(old).set_created(old - Duration::from_secs(86400));
    File::options().write(true).open(&all[4]).unwrap().set_times(times).unwrap();
    set_read_only(&all[4]);
    let folder = s.0.join(r"data\old");
    fs::create_dir(folder.join("empty")).unwrap();
    let before: Vec<Vec<u8>> = all.iter().map(|p| fs::read(p).unwrap()).collect();
    let seen = fs::metadata(&all[4]).unwrap();

    let r = s.back_up(&[&folder], s.new_target(), After::Recycle);
    assert_eq!((&r.stopped, &r.results[0].outcome), (&None, &BackupOutcome::Moved), "{r:?}");
    assert!(!folder.exists());
    let facts = |m: &fs::Metadata| (m.last_write_time(), m.creation_time(), m.file_attributes() & 7);
    for (p, data) in all.iter().zip(&before) {
        assert_eq!(&fs::read(s.copy(&r, p)).unwrap(), data);
    }
    assert_eq!(facts(&fs::metadata(s.copy(&r, &all[4])).unwrap()), facts(&seen));
    assert_eq!(files(&s.0.join("target")).len(), sizes.len() + 1, "only the files and the list");

    let back = s.restore(&r);
    assert_eq!((back.restored, back.problems.len(), &back.stopped), (7, 0, &None), "{back:?}");
    for (p, data) in all.iter().zip(&before) {
        assert_eq!(&fs::read(p).unwrap(), data);
    }
    assert_eq!(facts(&fs::metadata(&all[4]).unwrap()), facts(&seen));
    assert!(folder.join("empty").is_dir());
    let again = s.restore(&r);
    assert_eq!((again.restored, again.there), (0, 7), "{again:?}");
}

#[test]
fn a_name_in_use_is_left_alone() {
    let s = Sandbox::new();
    let file = s.file("one.txt", 5000);
    set_read_only(&file);
    let r = s.back_up(&[&file], s.new_target(), After::Delete);
    assert_eq!(r.results[0].outcome, BackupOutcome::Moved, "{r:?}");
    fs::write(&file, "something newer").unwrap();
    let back = s.restore(&r);
    let second = s.0.join(r"data\one (2).txt");
    assert_eq!((back.restored, back.renamed), (1, vec![wide(&second)]));
    assert_eq!(fs::read(&file).unwrap(), b"something newer");
    assert_eq!(fs::read(&second).unwrap(), fs::read(s.copy(&r, &file)).unwrap());
    assert_eq!(files(&s.0.join("data")), ["one (2).txt", "one.txt"]);
}

#[test]
fn files_in_use_and_with_streams_stay() {
    let s = Sandbox::new();
    let (open, streams, marked) = (s.file(r"a\open.txt", 10), s.file(r"b\s.txt", 10), s.file(r"c\m.txt", 10));
    fs::write(format!("{}:mine", streams.display()), "more").unwrap();
    fs::write(format!("{}:Zone.Identifier", marked.display()), "[ZoneTransfer]").unwrap();
    // Another program is writing to it.
    let hold = File::options().append(true).share_mode(7).open(&open).unwrap();
    let up = |p: &Path| p.parent().unwrap().to_owned();
    let r = s.back_up(&[&up(&open), &up(&streams), &up(&marked)], s.new_target(), After::Delete);
    drop(hold);
    let outcomes: Vec<_> = r.results.iter().map(|x| x.outcome.clone()).collect();
    let [BackupOutcome::Stayed(a), BackupOutcome::Stayed(b), BackupOutcome::Moved] = &outcomes[..] else {
        panic!("{r:?}")
    };
    assert_eq!(a[0].1.to_string(), "in use by another program");
    assert_eq!(b[0].1, Problem::ExtraData);
    assert!(open.exists() && streams.exists() && !marked.exists());
}

#[test]
fn an_interrupted_backup_continues() {
    let s = Sandbox::new();
    let (one, two) = (s.file(r"x\one.bin", 9000), s.file(r"x\two.bin", 7000));
    let folder = s.0.join(r"data\x");
    let first = s.back_up(&[&folder], s.new_target(), After::Keep);
    // As if the app stopped before the end: the list lacks its last lines, a temporary
    // file is left, and one copy was damaged.
    let base = PathBuf::from(first.folder.as_ref().unwrap().to_string());
    let list = base.join("manifest.jsonl");
    let text = fs::read_to_string(&list).unwrap();
    let kept: Vec<&str> = text.lines().filter(|l| !l.contains("two.bin") && !l.contains("done")).collect();
    fs::write(&list, kept.join("\n") + "\n{\"type\":\"fi").unwrap();
    fs::write(base.join("unfinished.part"), "rest").unwrap();
    set_read_only(&base.join("unfinished.part"));
    let copy = s.copy(&first, &one);
    let time = fs::metadata(&copy).unwrap().modified().unwrap();
    let mut data = fs::read(&copy).unwrap();
    data[8000] ^= 1;
    fs::write(&copy, data).unwrap();
    File::options().write(true).open(&copy).unwrap().set_modified(time).unwrap();

    let b = manifest::open(first.folder.as_ref().unwrap(), &Windows).unwrap();
    assert_eq!(b.unfinished(&Windows), [wide(&folder)]);
    let r = s.back_up(&[&folder], Target::Continue(b), After::Delete);
    assert_eq!((&r.stopped, &r.results[0].outcome), (&None, &BackupOutcome::Moved), "{r:?}");
    assert!(!one.exists() && !two.exists());
    assert_eq!(files(&base), ["manifest.jsonl", "one (2).bin", "one.bin", "two.bin"]);
    let back = s.restore(&r);
    assert_eq!((back.restored, back.problems.len()), (2, 0), "{back:?}");
    assert_eq!(fs::read(&one).unwrap(), (0..9000).map(|i| (i / 3 + r"x\one.bin".len()) as u8).collect::<Vec<_>>());
}

/// A small real drive with FAT32. Needs administrator rights, which the test computers of
/// GitHub have. Runs only there, so nobody finds a strange drive on their computer.
#[test]
fn a_real_fat_drive() {
    if std::env::var_os("CI").is_none() {
        return;
    }
    let s = Sandbox::new();
    let image = s.0.join("drive.vhd");
    let mount = s.0.join("mounted");
    fs::create_dir(&mount).unwrap();
    let script = s.0.join("disk.txt");
    let diskpart = |text: String| {
        fs::write(&script, text).unwrap();
        Command::new("diskpart").arg("/s").arg(&script).output().is_ok_and(|o| {
            println!("{}", String::from_utf8_lossy(&o.stdout));
            o.status.success()
        })
    };
    let (image, at) = (image.display(), mount.display());
    if !diskpart(format!(
        "create vdisk file=\"{image}\" maximum=64 type=expandable\nattach vdisk\ncreate partition primary\n\
         format fs=fat32 quick label=dsmtest\nassign mount=\"{at}\"\n"
    )) {
        println!("skipped, because no test drive could be created");
        return;
    }
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let volume = Windows.resolve_root(&wide(&mount)).unwrap().volume;
        println!("{volume:?}");
        assert_eq!((volume.file_system.as_str(), volume.largest_file()), ("FAT32", Some(u64::from(u32::MAX))));
        let (small, large) = (s.file("small.txt", 3000), s.file("large.bin", 40 << 20));
        let places = s.places();
        let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
        let cancel = CancelToken::default();
        let plan = |paths: &[&PathBuf]| {
            let paths: Vec<WinPath> = paths.iter().map(|p| wide(p)).collect();
            review(DraftPlan::from_disk(&paths, &tools, &cancel).unwrap(), &tools, &cancel).unwrap()
        };
        let target = || Target::New(wide(&mount));
        let both = prepare(&plan(&[&small, &large]), target(), &tools).unwrap();
        assert!(!both.same_disk);
        // Another program fills the drive between the check and the copy.
        fs::write(mount.join("other.bin"), vec![1; 30 << 20]).unwrap();
        let load = both.load;
        let approved = both.approve(After::Delete, load).unwrap();
        let progress = CopyProgress::default();
        let r = back_up(approved, &tools, &Windows, &mut s.log(), &progress, &cancel, 1);
        assert!(matches!(&r.stopped, Some(Stop::Drive(e)) if e.code == 112), "{r:?}");
        assert_eq!((r.results.len(), r.not_finished), (1, 1));
        assert!(!small.exists() && large.exists(), "{r:?}");
        let names = files(&PathBuf::from(r.folder.as_ref().unwrap().to_string()));
        assert_eq!(names, ["manifest.jsonl", "small.txt"], "no incomplete file stays");
        assert!(matches!(prepare(&plan(&[&large]), target(), &tools), Err(Refusal::NoSpace { .. })));

        // With space again, the rest is done. FAT rounds times, which must not matter.
        fs::remove_file(mount.join("other.bin")).unwrap();
        let b = manifest::open(r.folder.as_ref().unwrap(), &Windows).unwrap();
        let rest = prepare(&plan(&[&large]), Target::Continue(b), &tools).unwrap();
        let load = rest.load;
        let approved = rest.approve(After::Delete, load).unwrap();
        let r = back_up(approved, &tools, &Windows, &mut s.log(), &progress, &cancel, 1);
        assert_eq!((&r.stopped, &r.results[0].outcome), (&None, &BackupOutcome::Moved), "{r:?}");
        let back = s.restore(&r);
        assert_eq!((back.restored, back.problems.len()), (2, 0), "{back:?}");
        assert!(small.exists() && large.exists());
        let again = s.restore(&r);
        assert_eq!((again.restored, again.there), (0, 2), "{again:?}");
    }));
    assert!(diskpart(format!("select vdisk file=\"{image}\"\ndetach vdisk\n")), "the test drive is still mounted");
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

/// Which folders can Windows recycle right after they were copied?
#[test]
fn probe_recycling() {
    for case in ["plain", "read-only", "empty folder", "empty file", "large", "old times", "uncopied read-only"] {
        let s = Sandbox::new();
        let f = s.file(r"old\deep\one.bin", if case == "large" { 3 << 20 } else { 5000 });
        let folder = s.0.join(r"data\old");
        match case {
            "read-only" | "uncopied read-only" => set_read_only(&f),
            "empty folder" => fs::create_dir(folder.join("empty")).unwrap(),
            "empty file" => _ = s.file(r"old\zero", 0),
            "old times" => {
                let old = SystemTime::now() - Duration::from_secs(400 * 86400);
                File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
            }
            _ => {}
        }
        if case.starts_with("uncopied") {
            let places = s.places();
            let tools = Tools { platform: &Windows, remover: &Windows, contents: &Windows, places: &places };
            let cancel = CancelToken::default();
            let plan = review(DraftPlan::from_disk(&[wide(&folder)], &tools, &cancel).unwrap(), &tools, &cancel).unwrap();
            let seen = plan.figures();
            let r = run(plan.approve(Method::Recycle, seen).unwrap(), &tools, &mut s.log(), &CleanupProgress::default(), &cancel);
            println!("PROBE {case}: {:?}", r.results[0].outcome);
            continue;
        }
        let r = s.back_up(&[&folder], s.new_target(), After::Recycle);
        println!("PROBE {case}: {:?}", r.results[0].outcome);
    }
}

#[test]
fn probe_flags() {
    // Names from the Windows headers.
    for (name, off) in [
        ("all", 0u32), ("no nukewarning", 0x4000), ("no connected", 0x2000), ("no undo", 0x2000_0000),
        ("no early", 0x0010_0000), ("no noerrorui", 0x400), ("no nuke, early", 0x0010_4000), ("no noconfirm", 0x10),
        ("no recycleondelete", 0x0008_0000),
    ] {
        for ro in ["file in folder", "file", "file in subfolder"] {
            let s = Sandbox::new();
            let f = s.file(if ro == "file in subfolder" { r"old\deep\one.bin" } else { r"old\one.bin" }, 5000);
            set_read_only(&f);
            unsafe { std::env::set_var("DSM_OFF", off.to_string()) };
            let what = if ro == "file" { f.clone() } else { s.0.join(r"data\old") };
            let (tx, rx) = std::sync::mpsc::channel();
            let w = wide(&what);
            std::thread::spawn(move || tx.send(format!("{:?}", dsm_windows::probe_recycle(&w).map_err(|e| match e { RecycleError::System(e) => format!("{:x}", e.code), e => format!("{e:?}") }))));
            let r = rx.recv_timeout(Duration::from_secs(5));
            println!("PROBE {name} / {ro}: {r:?} exists={}", what.exists());
        }
    }
}
