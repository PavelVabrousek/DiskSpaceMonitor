//! Milestone 1 acceptance checks: totals on a generated folder tree on a real disk.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use dsm_core::fast::{FastDisk, FastError, FastSource};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::scan::*;
use dsm_core::stats;
use dsm_core::tree::*;
use dsm_windows::{FileTables, Windows};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use windows::Win32::Storage::FileSystem::{GetCompressedFileSizeW, GetDiskFreeSpaceW};
use windows::core::{PCWSTR, w};

/// A new folder below the temp folder. Tests create and delete only inside it.
struct TestSandbox(PathBuf);

impl TestSandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("dsm-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        // The long form lifts the 260 character limit for everything below.
        let base = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
        fs::create_dir(&base).unwrap(); // fails if it exists, so nothing foreign is ever used
        Self(base)
    }

    fn dir(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn file(&self, name: &str, size: usize) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        // Different bytes everywhere, so compression cannot surprise the test.
        let mut x = 1u32;
        let data: Vec<u8> = (0..size)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        fs::write(&p, data).unwrap();
        p
    }

    fn scan(&self) -> (Arc<RwLock<Tree>>, ScanSummary) {
        let s = Scan::start(Arc::new(Windows), &[wide(&self.0)], ScanOptions::default(), CancelToken::default());
        let s = s.unwrap();
        (s.tree.clone(), s.wait().unwrap())
    }
}

impl Drop for TestSandbox {
    fn drop(&mut self) {
        assert!(self.0.file_name().unwrap().to_string_lossy().starts_with("dsm-test-"));
        // Junctions are removed as links; their targets are not entered.
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("could not remove {}: {e}", self.0.display());
        }
    }
}

fn wide(p: &Path) -> WinPath {
    WinPath::from_wide(&p.as_os_str().encode_wide().collect::<Vec<_>>())
}

fn plain(p: &Path) -> String {
    p.to_str().unwrap().trim_start_matches(r"\\?\").to_owned()
}

fn run(program: &str, args: &[&str]) {
    let o = Command::new(program).args(args).output().unwrap();
    assert!(o.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&o.stdout));
}

/// Space of an ordinary file: whole clusters.
fn clusters(p: &Path) -> u64 {
    let (mut sectors, mut bytes) = (0, 0);
    // SAFETY: the path is a valid text, and both values are writable.
    unsafe { GetDiskFreeSpaceW(w!("C:\\"), Some(&mut sectors), Some(&mut bytes), None, None) }.unwrap();
    fs::metadata(p).unwrap().len().next_multiple_of(u64::from(sectors * bytes))
}

/// Space of a sparse or compressed file, from a different function than the scanner uses.
fn compressed(p: &Path) -> u64 {
    let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0u32;
    // SAFETY: `w` ends with NUL and `high` is writable.
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(w.as_ptr()), Some(&mut high)) };
    u64::from(high) << 32 | u64::from(low)
}

fn find(t: &Tree, name: &str) -> NodeId {
    t.descendants(NodeId::TOP).find(|n| t.name(*n) == name).unwrap_or_else(|| panic!("{name} missing"))
}

#[test]
fn totals_match_exactly() {
    let s = TestSandbox::new();
    let mut files = vec![
        s.file("a.txt", 5000),
        s.file(r"one\b.bin", 123_457),
        s.file(r"one\two\c.BIN", 65_536),
        s.file("empty", 0),
        s.file("žluťoučký 😀.dat", 7000),
    ];
    // Hard links, in another folder.
    s.dir("links");
    fs::hard_link(&files[1], s.0.join(r"links\b1.bin")).unwrap();
    fs::hard_link(&files[1], s.0.join(r"links\b2.bin")).unwrap();
    // A junction that leads back to the top would loop forever if entered.
    run("cmd", &["/c", "mklink", "/J", &plain(&s.0.join(r"one\loop")), &plain(&s.0)]);
    // A path far longer than 260 characters.
    let long = ["x".repeat(200), "y".repeat(200), "z".repeat(200)].join(r"\");
    files.push(s.file(&format!(r"{long}\deep.txt"), 9000));
    // A name that is not valid Unicode, and one that ends with a dot.
    let odd = s.0.join(OsString::from_wide(&[0x61, 0xD800, 0x62]));
    fs::write(&odd, vec![7u8; 4097]).unwrap();
    files.push(odd);
    files.push(s.file("trailing.", 4200));

    let (tree, summary) = s.scan();
    let t = tree.read().unwrap();
    let got = t.totals(NodeId::TOP);
    let logical: u64 = files.iter().map(|f| fs::metadata(f).unwrap().len()).sum();
    assert_eq!(logical, 5000 + 123_457 + 65_536 + 7000 + 9000 + 4097 + 4200);
    assert_eq!(got.logical, logical);
    for f in &files {
        let n = t.descendants(NodeId::TOP).find(|n| t.path(*n) == wide(Path::new(&plain_os(f)))).unwrap();
        assert_eq!(t.size(n, SizeMode::Allocated), clusters(f), "{}", f.display());
    }
    assert_eq!(got.allocated, files.iter().map(|f| clusters(f)).sum::<u64>());
    assert_eq!(got.files, files.len() as u64 + 2);
    // The starting folder, one, two, links and three long ones. The junction is not a folder.
    assert_eq!(got.folders, 7);
    assert_eq!((got.unread, summary.unconfirmed_sizes, summary.cancelled), (0, 0, false));
    assert!(t.has(find(&t, "loop"), flag::LINK));
    assert_eq!(t.children(find(&t, "loop")).count(), 0);
    let bin = stats::file_types(&t, NodeId::TOP, SizeMode::Logical).into_iter().find(|x| x.extension == "bin").unwrap();
    assert_eq!((bin.files, bin.logical), (4, 123_457 + 65_536));
}

/// Like `plain`, for names that are not valid Unicode.
fn plain_os(p: &Path) -> OsString {
    OsString::from_wide(&p.as_os_str().encode_wide().skip(4).collect::<Vec<_>>())
}

#[test]
fn a_folder_without_access_is_reported() {
    let s = TestSandbox::new();
    s.file("ok.txt", 10);
    s.file(r"secret\hidden.txt", 5000);
    let secret = plain(&s.dir("secret"));
    // S-1-1-0 is "Everyone" in every language of Windows.
    run("icacls", &[&secret, "/deny", "*S-1-1-0:(RD)"]);
    let (tree, _) = s.scan();
    run("icacls", &[&secret, "/remove:d", "*S-1-1-0"]);
    let t = tree.read().unwrap();
    assert_eq!((t.totals(NodeId::TOP).logical, t.totals(NodeId::TOP).unread), (10, 1));
    let (n, e) = &t.skipped()[0];
    assert_eq!((t.name(*n).as_str(), e.code), ("secret", 5));
}

#[test]
fn an_outdated_folder_entry_of_a_hard_link_is_corrected() {
    let s = TestSandbox::new();
    let one = s.file("one", 10);
    let two = s.0.join("two");
    fs::hard_link(&one, &two).unwrap();
    fs::write(&one, vec![1u8; 300_000]).unwrap(); // updates the entry of `one` only
    let (tree, _) = s.scan();
    let t = tree.read().unwrap();
    assert_eq!(t.size(find(&t, "two"), SizeMode::Logical), 300_000);
    assert_eq!(t.totals(NodeId::TOP).logical, 300_000);
}

#[test]
fn sparse_and_compressed_files_show_their_real_size() {
    let s = TestSandbox::new();
    let sparse = s.file("sparse", 1);
    run("fsutil", &["sparse", "setflag", &plain(&sparse)]);
    let f = fs::OpenOptions::new().write(true).open(&sparse).unwrap();
    f.seek_write(&[1; 4096], 50_000_000).unwrap();
    drop(f);
    let packed = s.0.join("packed");
    fs::write(&packed, vec![b'a'; 1_000_000]).unwrap();
    run("compact", &["/c", &plain(&packed)]);
    let system = s.0.join("system-packed");
    fs::write(&system, vec![b'a'; 1_000_000]).unwrap();
    run("compact", &["/c", "/exe:xpress4k", &plain(&system)]);

    let (tree, _) = s.scan();
    let t = tree.read().unwrap();
    for (name, path) in [("sparse", &sparse), ("packed", &packed), ("system-packed", &system)] {
        let n = find(&t, name);
        let (l, a, want) = (t.size(n, SizeMode::Logical), t.size(n, SizeMode::Allocated), compressed(path));
        println!("{name}: logical {l}, allocated {a}, expected {want}, attributes {:#x}", t.attributes(n));
        assert_eq!(a, want, "{name}");
        assert!(want > 0 && a < 500_000, "{name}");
    }
}

#[test]
fn drives_and_starting_folders() {
    let v = Windows.volumes();
    let c = v.iter().find(|v| v.root == r"C:\").expect("C: exists");
    assert!(c.total > c.free && c.used() > 0 && c.serial != 0 && c.has_stable_ids());
    println!("{c:?}");
    let r = Windows.resolve_root(&r"c:\".into()).unwrap();
    assert!(r.is_volume_root);
    assert_eq!(r.path.to_string(), r"C:\");
    let r = Windows.resolve_root(&r"C:\windows\..\Windows\".into()).unwrap();
    assert_eq!((r.path.to_string().as_str(), r.is_volume_root), (r"C:\Windows", false));

    let s = TestSandbox::new();
    let f = s.file("file", 1);
    assert_eq!(Windows.resolve_root(&wide(&f)).unwrap_err().code, 267);
    assert_eq!(Windows.resolve_root(&wide(&s.0.join("nope"))).unwrap_err().code, 2);
    // A starting folder may itself be a link; its target is scanned.
    s.file(r"target\x", 10);
    run("cmd", &["/c", "mklink", "/J", &plain(&s.0.join("j")), &plain(&s.0.join("target"))]);
    let r = Windows.resolve_root(&wide(&s.0.join("j"))).unwrap();
    assert!(r.path.to_string().ends_with(r"\target"), "{}", r.path);
}

#[test]
fn rescan_on_a_real_disk() {
    let s = TestSandbox::new();
    s.file(r"a\x", 100);
    s.file(r"b\y", 10);
    let (tree, _) = s.scan();
    let a = find(&tree.read().unwrap(), "a");
    fs::remove_file(s.0.join(r"a\x")).unwrap();
    s.file(r"a\new\z", 7000);
    rescan(&Windows, &tree, a, &ScanOptions::default(), &Progress::default(), &CancelToken::default()).unwrap();
    let t = tree.read().unwrap();
    assert_eq!((t.totals(NodeId::TOP).logical, t.totals(NodeId::TOP).files), (7010, 2));
}

/// The drive of this folder with its file table. `None` without administrator rights, which
/// the test computers of GitHub have.
fn fast(folder: &Path) -> Option<Arc<FastDisk>> {
    let volume = Windows.resolve_root(&wide(folder)).unwrap().volume;
    let drive = plain(folder)[..2].to_owned();
    // New files reach the file table on the disk only after a while.
    if std::env::var_os("CI").is_some() {
        run("fsutil", &["volume", "flush", &drive]);
    }
    let start = std::time::Instant::now();
    match (FileTables { helper: None }).read_table(&volume, &AtomicU64::new(0), &CancelToken::default()) {
        Ok(t) => {
            println!("file table of {} read in {:.1} s", volume.root, start.elapsed().as_secs_f64());
            Some(Arc::new(FastDisk::new(Arc::new(Windows), &volume, t)))
        }
        Err(FastError::Declined) if std::env::var_os("CI").is_none() => {
            println!("skipped, because reading the file table needs administrator rights");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

type Seen = (u64, u64, u32, i64, u128);

/// Every item below `folder` with what a scan says about it.
fn all_items(platform: Arc<dyn ScanPlatform>, folder: &Path) -> (HashMap<Vec<u8>, Seen>, Totals) {
    let s = Scan::start(platform, &[wide(folder)], ScanOptions::default(), CancelToken::default()).unwrap();
    let tree = s.tree.clone();
    println!("{:?}", s.wait().unwrap());
    let t = tree.read().unwrap();
    let see = |n| {
        // The entry of a folder in the folder above gets a new date only later. The file table
        // has the right one.
        let (modified, id) = if t.has(n, flag::DIR) { (0, 0) } else { (t.modified(n), t.file_id(n)) };
        (t.size(n, SizeMode::Logical), t.size(n, SizeMode::Allocated), t.attributes(n), modified, id)
    };
    let all = t.descendants(NodeId::TOP).filter(|n| t.parent(*n) != Some(NodeId::TOP));
    (all.map(|n| (t.path(n).as_bytes().to_vec(), see(n))).collect(), t.totals(NodeId::TOP))
}

fn show(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

#[test]
fn the_fast_scan_shows_the_same() {
    let s = TestSandbox::new();
    s.file("a.txt", 5000);
    s.file("tiny", 100);
    s.file("empty", 0);
    s.file("trailing.", 4200);
    s.file("žluťoučký 😀.dat", 7000);
    fs::write(s.0.join(OsString::from_wide(&[0x61, 0xD800, 0x62])), [7; 4097]).unwrap();
    let big = s.file(r"one\b.bin", 123_457);
    s.dir("links");
    // So many names that they do not fit into one record.
    for i in 0..60 {
        fs::hard_link(&big, s.0.join(format!(r"links\another name of the same file {i}"))).unwrap();
    }
    run("cmd", &["/c", "mklink", "/J", &plain(&s.0.join(r"one\loop")), &plain(&s.0)]);
    let long = ["x".repeat(200), "y".repeat(200), "z".repeat(200)].join(r"\");
    s.file(&format!(r"{long}\deep.txt"), 9000);
    fs::write(format!("{}:stream", s.file("streams", 300).display()), [1; 50_000]).unwrap();
    let sparse = s.file("sparse", 1);
    run("fsutil", &["sparse", "setflag", &plain(&sparse)]);
    let f = fs::OpenOptions::new().write(true).open(&sparse).unwrap();
    f.seek_write(&[1; 4096], 50_000_000).unwrap();
    drop(f);
    for (name, how) in [("packed", &["/c"][..]), ("system-packed", &["/c", "/exe:xpress4k"])] {
        let p = s.0.join(name);
        fs::write(&p, vec![b'a'; 1_000_000]).unwrap();
        run("compact", &[how, &[&plain(&p)]].concat());
    }
    run("attrib", &["+h", "+r", &plain(&s.file("hidden", 10))]);
    // Many folders and files, and some that were removed again.
    for i in 0..500 {
        s.file(&format!(r"many\{}\{i}", i % 20), i * 10);
    }
    for i in 0..100 {
        fs::remove_file(s.0.join(format!(r"many\{}\{i}", i % 20))).unwrap();
    }

    let Some(disk) = fast(&s.0) else { return };
    let (want, totals) = all_items(Arc::new(Windows), &s.0);
    let (got, fast_totals) = all_items(disk, &s.0);
    let mut wrong = 0;
    for (path, w) in &want {
        if got.get(path) != Some(w) {
            println!("{}: {w:?}, fast {:?}", show(path), got.get(path));
            wrong += 1;
        }
    }
    for path in got.keys().filter(|p| !want.contains_key(*p)) {
        println!("{}: only in the fast scan", show(path));
        wrong += 1;
    }
    assert_eq!((wrong, fast_totals), (0, totals));
    assert!(want.len() > 490);
}

/// The Windows folder has everything that real drives have. Other programs change it all the
/// time, so a few differences are normal.
#[test]
fn the_fast_scan_agrees_about_windows() {
    if std::env::var_os("CI").is_none() {
        return;
    }
    let folder = Path::new(r"\\?\C:\Windows");
    let Some(disk) = fast(folder) else { return };
    let (want, _) = all_items(Arc::new(Windows), folder);
    let (got, _) = all_items(disk, folder);
    let mut wrong = 0;
    for (path, w) in &want {
        // Sizes only, because running programs change dates.
        let g = got.get(path);
        if g.map(|g| (g.0, g.1)) != Some((w.0, w.1)) && w.2 & ATTR_DIRECTORY == 0 {
            wrong += 1;
            if wrong <= 30 {
                println!("{}: {w:?}, fast {g:?}", show(path));
            }
        }
    }
    println!("{} items, {} in the fast scan, {wrong} differ", want.len(), got.len());
    assert!(want.len() > 50_000 && wrong * 1000 < want.len());
}

#[test]
fn local_times_match_windows() {
    // One time in winter and one in summer, because the offset differs in many places.
    for ticks in [134_116_128_000_000_000_i64, 134_272_512_000_000_000] {
        let script = format!("[DateTime]::FromFileTimeUtc({ticks}).ToLocalTime().Ticks - 504911232000000000");
        let out = Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), Windows.local_time(ticks).to_string());
    }
}
