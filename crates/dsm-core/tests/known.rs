//! Cleaning known places such as the temporary folder.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::*;
use dsm_core::cleanup::known::*;
use dsm_core::cleanup::*;
use dsm_core::log::ActionLog;
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;
use std::sync::Arc;

const DAY: i64 = 24 * 3600 * 10_000_000;
const NOW: i64 = 100 * DAY;
const TEMP: &str = r"C:\Users\Ann\AppData\Local\Temp";
const CHROME: &str = r"C:\Users\Ann\AppData\Local\Google\Chrome\User Data";

fn disk(files: &[(String, i64)]) -> Arc<Disk> {
    let d = Disk::default();
    for (n, (path, modified)) in files.iter().enumerate() {
        for (at, _) in path.match_indices('\\').filter(|m| m.0 > 2) {
            if !d.has(&path[..at]) {
                let id = 1000 + n as u128 * 100 + at as u128;
                d.set(&path[..at], Item { attributes: ATTR_DIRECTORY, id, modified: DAY, ..Default::default() });
            }
        }
        d.set(path, Item { size: 5000, id: n as u128 + 1, modified: *modified, links: 1, ..Default::default() });
    }
    Arc::new(d)
}

fn measure(t: &Test, k: Known) -> Measured {
    look(k, &t.tools(&places()), NOW, &CancelToken::default()).unwrap()
}

fn run(t: &Test, m: Measured) -> PlaceReport {
    let seen = m.figures();
    let mut log = ActionLog::open(&t.log).unwrap();
    let cancel = CancelToken::default();
    clean(m.approve(seen).unwrap(), &t.tools(&places()), &mut log, NOW, &CleanupProgress::default(), &cancel)
}

#[test]
fn new_files_and_what_belongs_to_them_stay() {
    let d = disk(&[
        (format!(r"{TEMP}\old.tmp"), DAY),
        (format!(r"{TEMP}\new.tmp"), NOW - DAY / 2),
        (format!(r"{TEMP}\old folder\a\1"), DAY),
        (format!(r"{TEMP}\installer\old part"), DAY),
        (format!(r"{TEMP}\installer\deep\new part"), NOW - 1),
        (format!(r"{TEMP}\unpacked today"), DAY),
        (format!(r"{TEMP}\new folder\inside"), DAY),
        (r"C:\Users\Ann\AppData\Local\important".into(), DAY),
    ]);
    d.change(&format!(r"{TEMP}\unpacked today"), |i| i.touched = NOW - 5);
    d.change(&format!(r"{TEMP}\new folder"), |i| i.touched = NOW - 5);
    let t = Test::new(d);
    let m = measure(&t, Known::UserTemp);
    assert_eq!((m.files, m.recent, m.allocated, m.problem.clone()), (2, 5, 16384, None));
    let r = run(&t, m);
    assert_eq!((r.files, r.allocated, r.stayed.len()), (2, 16384, 0));
    let (bin, mut gone) = t.disk.gone();
    gone.sort();
    assert!(bin.is_empty());
    assert_eq!(gone, ["old folder", r"old folder\a", r"old folder\a\1", "old.tmp"].map(|p| format!(r"{TEMP}\{p}")));
    assert_eq!(t.events(), [format!("start {TEMP}"), format!("done {TEMP}")]);
}

#[test]
fn files_in_use_or_changed_since_stay() {
    let files = ["a", "b", "c"].map(|n| (format!(r"{TEMP}\{n}"), DAY));
    let t = Test::new(disk(&files));
    let m = measure(&t, Known::UserTemp);
    t.disk.0.lock().unwrap().in_use.push(files[0].0.clone());
    t.disk.change(&files[1].0, |i| i.touched = NOW);
    let r = run(&t, m);
    assert_eq!(r.files, 1);
    let why: Vec<String> = r.stayed.iter().map(|s| s.1.to_string()).collect();
    assert_eq!(why, ["changed since the scan", "in use by another program"]);
}

#[test]
fn only_caches_of_a_closed_browser() {
    let t = Test::new(disk(&[
        (format!(r"{CHROME}\Default\Cache\Cache_Data\f_1"), DAY),
        (format!(r"{CHROME}\Profile 1\Code Cache\js\x"), DAY),
        (format!(r"{CHROME}\Default\Network\Cookies"), DAY),
        (format!(r"{CHROME}\Default\History"), DAY),
        (format!(r"{CHROME}\Default\Login Data"), DAY),
        (format!(r"{CHROME}\lockfile"), DAY),
    ]));
    let m = measure(&t, Known::Chrome);
    assert_eq!((m.files, m.problem.clone()), (2, None));
    // The browser was opened after the check.
    t.disk.0.lock().unwrap().in_use.push(format!(r"{CHROME}\lockfile"));
    let r = run(&t, m);
    assert_eq!((r.files, t.disk.gone().1.len()), (0, 0));
    assert!(r.stayed.iter().all(|s| s.1 == Problem::Running));
    let m = measure(&t, Known::Chrome);
    assert_eq!(m.problem, Some(Problem::Running));
    let seen = m.figures();
    assert!(m.approve(seen).is_none());

    t.disk.0.lock().unwrap().in_use.clear();
    let r = run(&t, measure(&t, Known::Chrome));
    assert_eq!(r.files, 2);
    assert!(
        ["Network\\Cookies", "History", "Login Data"].iter().all(|p| t.disk.has(&format!(r"{CHROME}\Default\{p}")))
    );
}

#[test]
fn the_exception_covers_only_the_folder_in_the_table() {
    let d = disk(&[(r"C:\Windows\Temp\x".into(), DAY), (r"C:\Windows\System32\y".into(), DAY)]);
    let t = Test::new(d);
    assert_eq!(run(&t, measure(&t, Known::WindowsTemp)).files, 1);

    // The folder leads somewhere else now.
    for (to, files) in [(r"C:\Windows\System32", 0), (r"C:\Windows\Other", 0), (r"D:\Temp", 1)] {
        let t = Test::new(disk(&[(format!(r"{TEMP}\x"), DAY)]));
        t.disk.0.lock().unwrap().real.insert(TEMP.into(), to.into());
        assert_eq!(measure(&t, Known::UserTemp).files, files, "{to}");
    }
    // A file inside leads out of the folder.
    let t = Test::new(disk(&[(format!(r"{TEMP}\x"), DAY)]));
    let m = measure(&t, Known::UserTemp);
    t.disk.0.lock().unwrap().real.insert(format!(r"{TEMP}\x"), r"C:\Data\x".into());
    assert_eq!(run(&t, m).files, 0);
}

#[test]
fn half_a_package_never_goes() {
    let src = r"C:\Users\Ann\.cargo\registry\src\index";
    let t = Test::new(disk(&[
        (format!(r"{src}\old-1.0\lib.rs"), DAY),
        (format!(r"{src}\used-1.0\lib.rs"), DAY),
        (format!(r"{src}\used-1.0\build\new"), NOW),
    ]));
    let m = measure(&t, Known::CargoSources);
    assert_eq!((m.files, m.recent), (1, 2));
    assert_eq!(m.known.risk(), Risk::Review);
    run(&t, m);
    assert!(t.disk.has(&format!(r"{src}\used-1.0\lib.rs")) && !t.disk.has(&format!(r"{src}\old-1.0")));
}

#[test]
fn places_that_do_not_exist_are_not_shown() {
    let t = Test::new(disk(&[(r"C:\Data\x".into(), DAY)]));
    assert!(Known::all().all(|k| !measure(&t, k).exists || k == Known::CrashDumps));
}
