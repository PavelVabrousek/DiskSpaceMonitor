//! Backup and restore between two drives that exist only in memory.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::*;
use dsm_core::cleanup::backup::*;
use dsm_core::cleanup::*;
use dsm_core::copy::CopyProgress;
use dsm_core::log::ActionLog;
use dsm_core::manifest::{self, Backup};
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::restore::*;
use dsm_core::scan::CancelToken;

const OLD: &str = r"C:\Data\Old";
const BIG: &str = r"C:\Data\big.iso";
const FOLDER: &str = r"E:\DiskSpaceMonitor backup 2026-12-24";
/// 2026-12-24T12:00:00Z.
const NOW: i64 = (1_798_113_600 + 11_644_473_600) * 10_000_000;

fn go(t: &Test, plan: &ReviewedPlan, target: Target, after: After, cancel: &CancelToken) -> BackupReport {
    let places = places();
    let tools = t.tools(&places);
    let b = prepare(plan, target, &tools).unwrap();
    let load = b.load;
    let mut log = ActionLog::open(&t.log).unwrap();
    back_up(b.approve(after, load).unwrap(), &tools, &*t.disk, &mut log, &CopyProgress::default(), cancel, NOW)
}

fn new() -> Target {
    Target::New(r"E:\".into())
}

fn backup(t: &Test, paths: &[&str], after: After) -> BackupReport {
    go(t, &t.plan(paths), new(), after, &CancelToken::default())
}

fn open(t: &Test) -> Backup {
    manifest::open(&FOLDER.into(), &*t.disk).unwrap()
}

/// Continues as the window does: from the manifest and the disk, without a scan.
fn go_on(t: &Test) -> BackupReport {
    let b = open(t);
    let places = places();
    let tools = t.tools(&places);
    let cancel = CancelToken::default();
    let draft = DraftPlan::from_disk(&b.unfinished(&*t.disk), &tools, &cancel).unwrap();
    let plan = review(draft, &tools, &cancel).unwrap();
    let after = b.originals;
    go(t, &plan, Target::Continue(b), after, &cancel)
}

fn restore_all(t: &Test, to: &RestoreTo) -> RestoreReport {
    let b = open(t);
    let places = places();
    let tools = RestoreTools { platform: &*t.disk, contents: &*t.disk, writer: &*t.disk, places: &places };
    let mut log = ActionLog::open(&t.log).unwrap();
    let all: Vec<usize> = (0..b.items.len()).collect();
    restore(&b, &all, to, &tools, &mut log, &CopyProgress::default(), &CancelToken::default())
}

fn at(p: &str) -> String {
    format!(r"{FOLDER}\{p}")
}

fn contents(t: &Test, p: &str) -> Vec<u8> {
    let mut f = t.disk.open_content(&p.into(), Guard::None).unwrap();
    let mut buf = vec![0; f.facts().unwrap().logical as usize];
    f.read_at(0, &mut buf).unwrap();
    buf
}

fn no_parts(t: &Test) {
    assert!(!t.disk.0.lock().unwrap().items.keys().any(|k| k.ends_with(".part")), "a temporary file was left");
}

#[test]
fn moves_items_and_restores_them() {
    let t = Test::new(Disk::sample());
    t.disk.change(r"C:\Data\Old\a.txt", |i| i.attributes = 0x2);
    let old = contents(&t, r"C:\Data\Old\Sub\b.txt");
    let r = backup(&t, &[OLD, BIG], After::Recycle);
    assert_eq!(r.stopped, None);
    assert_eq!(r.folder, Some(FOLDER.into()));
    assert!(r.results.iter().all(|x| x.outcome == BackupOutcome::Moved), "{r:?}");
    assert_eq!(t.disk.gone(), (vec![OLD.into(), BIG.into()], vec![]));
    let sub = at(r"C\Data\Old\Sub");
    assert_eq!(contents(&t, &format!(r"{sub}\b.txt")), old);
    let items = t.disk.0.lock().unwrap().items.clone();
    assert_eq!((items[&sub].modified, items[&at(r"C\Data\Old\a.txt")].modified), (7, 7), "times");
    assert_eq!(items[&at(r"C\Data\Old\a.txt")].attributes, 0x2);
    no_parts(&t);

    let b = open(&t);
    assert!(b.items.iter().all(|i| i.done) && b.items.len() == 2);
    assert_eq!((b.items[0].files, b.items[0].size), (2, 5100));
    assert_eq!(manifest::find(&r"E:\".into(), &*t.disk).unwrap(), [FOLDER.into()]);

    let r = restore_all(&t, &RestoreTo::Original);
    assert_eq!((r.restored, r.there, r.renamed.len(), r.problems.len(), r.stopped), (3, 0, 0, 0, None));
    assert_eq!(contents(&t, r"C:\Data\Old\Sub\b.txt"), old);
    let items = t.disk.0.lock().unwrap().items.clone();
    assert_eq!((items[OLD].modified, items[BIG].modified, items[r"C:\Data\Old\a.txt"].attributes), (7, 7, 0x2));
    // The backup is still complete, and a second time finds everything in place.
    let r = restore_all(&t, &RestoreTo::Original);
    assert_eq!((r.restored, r.there), (0, 3));
    no_parts(&t);
}

#[test]
fn copy_only_keeps_the_originals() {
    let t = Test::new(Disk::sample());
    let r = backup(&t, &[OLD], After::Keep);
    assert_eq!(r.results[0].outcome, BackupOutcome::Copied);
    assert_eq!(t.disk.gone(), (vec![], vec![]));
    assert!(t.disk.has(&at(r"C\Data\Old\a.txt")) && open(&t).items[0].done);
}

#[test]
fn a_corrupted_copy_leaves_the_original() {
    let t = Test::new(Disk::sample());
    t.disk.0.lock().unwrap().usb.damage_size = Some(5000);
    let r = backup(&t, &[OLD, BIG], After::Delete);
    let bad = vec![(r"C:\Data\Old\a.txt".into(), Problem::BadCopy)];
    assert_eq!(r.results[0].outcome, BackupOutcome::Stayed(bad));
    assert_eq!(r.results[1].outcome, BackupOutcome::Moved);
    assert!(t.disk.has(r"C:\Data\Old\a.txt") && t.disk.has(r"C:\Data\Old\Sub\b.txt") && !t.disk.has(BIG));
    assert!(!t.disk.has(&at(r"C\Data\Old\a.txt")), "a bad copy must not stay");
    assert!(!open(&t).items[0].done);
    no_parts(&t);

    // With a good drive the rest is done, without copying the good file again.
    t.disk.0.lock().unwrap().usb.damage_size = None;
    let r = go_on(&t);
    assert_eq!(r.results.iter().map(|x| &x.outcome).collect::<Vec<_>>(), [&BackupOutcome::Moved]);
    assert!(!t.disk.has(OLD) && !t.disk.has(&at(r"C\Data\Old\Sub\b (2).txt")));
    assert!(open(&t).items.iter().all(|i| i.done));
}

#[test]
fn a_full_drive_is_refused_or_stops_the_backup() {
    let t = Test::new(Disk::sample());
    let places = places();
    let plan = t.plan(&[OLD, BIG]);
    t.disk.0.lock().unwrap().usb.free = 9000;
    let r = prepare(&plan, new(), &t.tools(&places));
    assert!(matches!(r, Err(Refusal::NoSpace { free: 9000, .. })), "{r:?}");

    // Another program fills the drive after the check.
    t.disk.0.lock().unwrap().usb.free = 1 << 30;
    let tools = t.tools(&places);
    let b = prepare(&plan, new(), &tools).unwrap();
    t.disk.0.lock().unwrap().usb.free = 6000;
    let (load, mut log) = (b.load, ActionLog::open(&t.log).unwrap());
    let approved = b.approve(After::Delete, load).unwrap();
    let r = back_up(approved, &tools, &*t.disk, &mut log, &CopyProgress::default(), &CancelToken::default(), NOW);
    assert!(matches!(&r.stopped, Some(Stop::Drive(e)) if e.code == 112), "{r:?}");
    assert_eq!((r.results.len(), r.not_finished), (1, 1));
    assert!(t.disk.has(BIG) && !t.disk.has(OLD), "the first item was complete");
    no_parts(&t);
}

#[test]
fn existing_files_are_never_replaced() {
    let t = Test::new(Disk::sample());
    t.disk.set(FOLDER, Item { attributes: ATTR_DIRECTORY, ..Default::default() });
    // Two names that differ only in case can exist in special folders.
    t.disk.set(r"C:\Data\Old\A.TXT", Item { size: 10, seed: 3, id: 77, modified: 7, links: 1, ..Default::default() });
    let t = Test::new(t.disk.clone());
    let r = backup(&t, &[OLD], After::Recycle);
    let folder = r"E:\DiskSpaceMonitor backup 2026-12-24 (2)";
    assert_eq!((r.folder, &r.results[0].outcome), (Some(folder.into()), &BackupOutcome::Moved));
    assert!(t.disk.has(&format!(r"{folder}\C\Data\Old\A.TXT")));
    assert!(t.disk.has(&format!(r"{folder}\C\Data\Old\a (2).txt")));

    // Restoring next to a different file.
    t.disk.0.lock().unwrap().items.remove(FOLDER);
    let t = Test::new(Disk::sample());
    backup(&t, &[BIG], After::Recycle);
    t.disk.set(BIG, Item { size: 8000, seed: 9, modified: 7, links: 1, ..Default::default() });
    let r = restore_all(&t, &RestoreTo::Original);
    assert_eq!(r.renamed, [r"C:\Data\big (2).iso".into()]);
    assert_eq!(t.disk.0.lock().unwrap().items[BIG].seed, 9);
}

#[test]
fn cancelled_and_unplugged_backups_continue() {
    for unplug in [false, true] {
        let t = Test::new(Disk::sample());
        let cancel = CancelToken::default();
        {
            let usb = &mut t.disk.0.lock().unwrap().usb;
            if unplug {
                usb.unplug_after = Some(5050);
            } else {
                usb.cancel_after = Some((5050, cancel.clone()));
            }
        }
        let r = go(&t, &t.plan(&[OLD, BIG]), new(), After::Recycle, &cancel);
        match &r.stopped {
            Some(Stop::Drive(e)) if unplug => assert_eq!(e.code, 1167),
            Some(Stop::Cancelled) if !unplug => {}
            s => panic!("{s:?}"),
        }
        assert_eq!((r.results.len(), r.not_finished), (0, 2));
        assert_eq!(t.disk.gone(), (vec![], vec![]), "nothing may be removed");

        let read_before = {
            let s = &mut t.disk.0.lock().unwrap();
            s.usb = Usb { written: s.usb.written, ..Default::default() };
            s.usb.written
        };
        let r = go_on(&t);
        assert_eq!(r.stopped, None, "{r:?}");
        assert!(r.results.iter().all(|x| x.outcome == BackupOutcome::Moved), "{r:?}");
        assert_eq!(t.disk.gone().0, [OLD, BIG]);
        let copied = t.disk.0.lock().unwrap().usb.written - read_before;
        // The unplugged drive misses the last lines of the list, so that file is copied again.
        assert_eq!(copied, if unplug { 13_100 } else { 13_000 });
        assert!(!t.disk.has(&at(r"C\Data\Old\Sub\b (2).txt")), "the first copy was not found");
        let r = restore_all(&t, &RestoreTo::Folder(r"C:\Data".into()));
        assert_eq!((r.restored, r.problems.len()), (3, 0), "{r:?}");
        assert!(t.disk.has(r"C:\Data\C\Data\Old\Sub\b.txt"));
        no_parts(&t);
    }
}

#[test]
fn a_copy_damaged_after_the_interruption_is_made_again() {
    let t = Test::new(Disk::sample());
    let cancel = CancelToken::default();
    t.disk.0.lock().unwrap().usb.cancel_after = Some((5050, cancel.clone()));
    go(&t, &t.plan(&[OLD]), new(), After::Recycle, &cancel);
    let copy = at(r"C\Data\Old\Sub\b.txt");
    t.disk.0.lock().unwrap().data.get_mut(&copy).unwrap()[17] ^= 1;
    t.disk.0.lock().unwrap().usb.cancel_after = None;
    let r = go_on(&t);
    assert_eq!(r.results[0].outcome, BackupOutcome::Moved);
    let f = restore_all(&t, &RestoreTo::Original);
    assert_eq!((f.restored, f.problems.len()), (2, 0), "{f:?}");
    let i = Item::default();
    assert_eq!(contents(&t, r"C:\Data\Old\Sub\b.txt"), (0..100).map(|n| i.byte(n)).collect::<Vec<_>>());
}

#[test]
fn unsuitable_destinations_are_refused() {
    let t = Test::new(Disk::sample());
    let places = places();
    let ask = |paths: &[&str], to: &str| prepare(&t.plan(paths), Target::New(to.into()), &t.tools(&places));
    assert!(matches!(ask(&[OLD], r"C:\Data\Old\Sub"), Err(Refusal::InsideSource)));
    assert!(matches!(ask(&[OLD], OLD), Err(Refusal::InsideSource)));
    assert!(matches!(ask(&[OLD], r"C:\Windows"), Err(Refusal::NotSuitable)));
    assert!(matches!(ask(&[OLD], r"E:\missing"), Err(Refusal::System(_))));
    assert!(ask(&[OLD], r"C:\Data").unwrap().same_disk);
    assert!(!ask(&[OLD], r"E:\").unwrap().same_disk);
    t.disk.0.lock().unwrap().usb.disk = 0;
    assert!(ask(&[OLD], r"E:\").unwrap().same_disk, "another partition of the same disk");

    let d = Disk::sample();
    d.set(r"C:\Data\film.mkv", Item { size: 5 << 30, id: 70, modified: 7, links: 1, ..Default::default() });
    d.0.lock().unwrap().usb.file_system = "FAT32";
    let t = Test::new(d);
    let film = r"C:\Data\film.mkv";
    let r = prepare(&t.plan(&[film, OLD]), new(), &t.tools(&places));
    assert_eq!(r.unwrap_err(), Refusal::TooLarge(vec![film.into()]));
}

#[test]
fn originals_that_changed_or_hold_more_stay() {
    let link = Item { attributes: ATTR_DIRECTORY | ATTR_REPARSE, tag: 0xA000_0003, ..Default::default() };
    type Change = fn(&Disk);
    let changed: Change = |d| d.change(r"C:\Data\Old\a.txt", |i| i.modified += 1);
    let new_file: Change = |d| d.set(r"C:\Data\Old\new.txt", Item { modified: 9, ..Default::default() });
    let busy: Change = |d| d.0.lock().unwrap().in_use.push(r"C:\Data\Old\a.txt".into());
    for (n, change) in [changed, new_file, busy].into_iter().enumerate() {
        let t = Test::new(Disk::sample());
        let plan = t.plan(&[OLD]);
        change(&t.disk);
        let r = go(&t, &plan, new(), After::Recycle, &CancelToken::default());
        assert!(matches!(&r.results[0].outcome, BackupOutcome::Stayed(_)), "case {n}: {r:?}");
        assert_eq!(t.disk.gone(), (vec![], vec![]), "case {n}");
    }
    for (name, item, why) in [
        (r"C:\Data\Old\junction", link, Problem::LinkNotCopied),
        (
            r"C:\Data\Old\x.streams",
            Item { size: 5, id: 60, modified: 7, links: 1, ..Default::default() },
            Problem::ExtraData,
        ),
    ] {
        for after in [After::Recycle, After::Keep] {
            let d = Disk::sample();
            d.set(name, item);
            let t = Test::new(d);
            let r = backup(&t, &[OLD], after);
            let expected = match after {
                After::Keep => BackupOutcome::Copied,
                _ => BackupOutcome::Stayed(vec![(name.into(), why.clone())]),
            };
            assert_eq!(r.results[0].outcome, expected);
            assert!(t.disk.has(r"C:\Data\Old\a.txt"));
        }
    }
}

#[test]
fn restoring_checks_the_copy_and_never_writes_into_windows() {
    let t = Test::new(Disk::sample());
    backup(&t, &[OLD, BIG], After::Recycle);
    t.disk.0.lock().unwrap().data.get_mut(&at(r"C\Data\big.iso")).unwrap()[5] ^= 1;
    // A list that was changed to lead somewhere else.
    let list = at("manifest.jsonl");
    let text = String::from_utf8(contents(&t, &list)).unwrap();
    let text = text.replace(r"C:\\Data\\Old", r"C:\\Windows\\Old");
    {
        let mut s = t.disk.0.lock().unwrap();
        s.items.get_mut(&list).unwrap().size = text.len() as u64;
        s.data.insert(list, text.into_bytes());
    }
    let r = restore_all(&t, &RestoreTo::Original);
    assert_eq!((r.restored, r.problems.len()), (0, 5), "{r:?}");
    assert!(r.problems.contains(&(BIG.into(), Problem::BadCopy)));
    assert!(!t.disk.has(BIG) && !t.disk.has(r"C:\Windows\Old"));
    no_parts(&t);
}

#[test]
fn a_backup_from_disk_never_covers_protected_items() {
    let t = Test::new(Disk::sample());
    let places = places();
    let tools = t.tools(&places);
    let paths: Vec<WinPath> = [r"C:\Windows", r"C:\Windows\x.dll", r"C:\gone", OLD].map(WinPath::from).into();
    let cancel = CancelToken::default();
    let plan = review(DraftPlan::from_disk(&paths, &tools, &cancel).unwrap(), &tools, &cancel).unwrap();
    let problems: Vec<_> = plan.items().iter().map(|i| i.problem.clone()).collect();
    assert_eq!(problems, [Some(Problem::Protected), Some(Problem::Protected), None]);
    let f = plan.figures();
    assert_eq!((f.items, f.files, f.allocated, f.freed), (1, 2, 12288, 12288));
}
