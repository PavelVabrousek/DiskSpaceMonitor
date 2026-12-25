//! Safety rules of the cleanup, on a disk that exists only in memory.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::*;
use dsm_core::cleanup::*;
use dsm_core::log::{self, ActionLog};
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;
use dsm_core::tree::NodeId;
use std::sync::Mutex;

#[test]
fn list_refuses_protected_items_and_never_nests() {
    let d = Disk::sample();
    d.set(
        r"C:\Data\junction",
        Item { attributes: ATTR_DIRECTORY | ATTR_REPARSE, tag: 0xA000_0003, ..Default::default() },
    );
    let t = Test::new(d);
    let tree = t.tree.read().unwrap();
    let mut l = CleanupList::default();
    for (p, why) in [
        (r"C:\", Problem::Protected),
        (r"C:\Windows", Problem::Protected),
        (r"C:\Windows\x.dll", Problem::Protected),
        (r"C:\Data\junction", Problem::Link),
    ] {
        assert_eq!(l.add(&tree, &places(), &t.found, t.node(p)), Err(why), "{p}");
    }
    for p in [r"C:\Data\Old\a.txt", r"C:\Data\big.iso", r"C:\Data\Old", r"C:\Data\Old\Sub\b.txt"] {
        l.add(&tree, &places(), &t.found, t.node(p)).unwrap();
    }
    assert_eq!(l.nodes(), [t.node(r"C:\Data\big.iso"), t.node(r"C:\Data\Old")]);
}

#[test]
fn recycles_and_logs() {
    let t = Test::new(Disk::sample());
    let plan = t.plan(&[r"C:\Data\big.iso", r"C:\Data\Old"]);
    let f = plan.figures();
    assert_eq!((f.items, f.files, f.allocated, f.freed), (2, 3, 8192 + 8192 + 4096, 20480));
    let r = t.run(plan, Method::Recycle);
    assert!(r.results.iter().all(|x| x.outcome == Outcome::Removed), "{r:?}");
    assert_eq!(t.disk.gone(), (vec![r"C:\Data\big.iso".into(), r"C:\Data\Old".into()], vec![]));
    let expected = [r"start C:\Data\big.iso", r"done C:\Data\big.iso", r"start C:\Data\Old", r"done C:\Data\Old"];
    assert_eq!(t.events(), expected);
    assert!(log::unfinished(&t.log).unwrap().is_empty());

    let nodes: Vec<NodeId> = r.results.iter().map(|x| x.node).collect();
    let mut tree = t.tree.write().unwrap();
    tree.remove(&nodes);
    assert_eq!(tree.totals(NodeId::TOP).files, 1);
    assert_eq!(tree.totals(NodeId::TOP).allocated, 12288);
}

#[test]
fn deletes_a_folder_from_the_inside_out() {
    let t = Test::new(Disk::sample());
    let r = t.run(t.plan(&[r"C:\Data\Old"]), Method::Delete);
    assert_eq!(r.results[0].outcome, Outcome::Removed);
    assert_eq!(r.free_change, 4);
    let (bin, deleted) = t.disk.gone();
    assert!(bin.is_empty());
    assert_eq!(deleted.last().unwrap(), r"C:\Data\Old");
    assert!(t.disk.has(r"C:\Data\big.iso"));
}

#[test]
fn approval_needs_the_figures_that_were_shown() {
    let t = Test::new(Disk::sample());
    let plan = t.plan(&[r"C:\Data\Old"]);
    let wrong = Figures { files: 1, ..plan.figures() };
    assert!(plan.approve(Method::Delete, wrong).is_none());
}

#[test]
fn success_counts_only_if_the_item_is_gone() {
    for method in [Method::Recycle, Method::Delete] {
        for (size, outcome) in [
            // Still the same file.
            (8000, Outcome::Skipped(Problem::NotGone)),
            // A program created a new one at once.
            (1, Outcome::Removed),
        ] {
            let t = Test::new(Disk::sample());
            let plan = t.plan(&[r"C:\Data\big.iso"]);
            t.disk.0.lock().unwrap().comes_back = Some(size);
            assert_eq!(t.run(plan, method).results[0].outcome, outcome);
        }
    }
}

#[test]
fn anything_that_changed_is_skipped() {
    type Change = fn(&Disk);
    let cases: [(&str, Change, Problem); 7] = [
        (r"C:\Data\big.iso", |d| d.change(r"C:\Data\big.iso", |i| i.size += 1), Problem::Changed),
        (r"C:\Data\big.iso", |d| d.change(r"C:\Data\big.iso", |i| i.modified += 1), Problem::Changed),
        (r"C:\Data\big.iso", |d| d.change(r"C:\Data\big.iso", |i| i.id = 99), Problem::Changed),
        (r"C:\Data\Old", |d| d.set(r"C:\Data\Old\Sub\new.txt", Item::default()), Problem::Changed),
        (r"C:\Data\Old", |d| d.change(r"C:\Data\Old\Sub\b.txt", |i| i.modified += 1), Problem::Changed),
        (r"C:\Data\Old", |d| _ = d.0.lock().unwrap().items.remove(r"C:\Data\Old\a.txt"), Problem::Changed),
        (r"C:\Data\big.iso", |d| _ = d.0.lock().unwrap().items.remove(r"C:\Data\big.iso"), Problem::Missing),
    ];
    for (n, (path, change, problem)) in cases.into_iter().enumerate() {
        for method in [Method::Recycle, Method::Delete] {
            // Changed after the review.
            let t = Test::new(Disk::sample());
            let plan = t.plan(&[path]);
            change(&t.disk);
            let r = t.run(plan, method);
            assert_eq!(r.results[0].outcome, Outcome::Skipped(problem.clone()), "case {n}");
            assert_eq!(t.disk.gone(), (vec![], vec![]), "case {n}");
        }
        // Changed between the scan and the review.
        let t = Test::new(Disk::sample());
        change(&t.disk);
        let plan = t.plan(&[path]);
        assert_eq!(plan.items()[0].problem, Some(problem), "case {n}");
        assert_eq!(plan.figures(), Figures::default());
    }
}

#[test]
fn real_location_decides_about_protection() {
    let t = Test::new(Disk::sample());
    let plan = t.plan(&[r"C:\Data\big.iso"]);
    t.disk.0.lock().unwrap().real.insert(r"C:\Data\big.iso".into(), r"C:\Windows\big.iso".into());
    let r = t.run(plan, Method::Delete);
    assert_eq!(r.results[0].outcome, Outcome::Skipped(Problem::Protected));
    assert!(t.disk.has(r"C:\Data\big.iso"));
}

#[test]
fn folder_swapped_for_a_link_protects_its_target() {
    let t = Test::new(Disk::sample());
    let plan = t.plan(&[r"C:\Data\Old"]);
    t.disk.0.lock().unwrap().real.insert(r"C:\Data\Old\a.txt".into(), r"C:\Other\a.txt".into());
    let r = t.run(plan, Method::Delete);
    let left = vec![(r"C:\Data\Old\a.txt".into(), Problem::Changed)];
    assert_eq!(r.results[0].outcome, Outcome::Partly(left));
    assert!(t.disk.has(r"C:\Data\Old\a.txt"));
}

#[test]
fn a_file_in_use_stays_and_is_reported() {
    let t = Test::new(Disk::sample());
    t.disk.0.lock().unwrap().in_use.push(r"C:\Data\Old\a.txt".into());
    let r = t.run(t.plan(&[r"C:\Data\Old", r"C:\Data\big.iso"]), Method::Delete);
    let Outcome::Partly(left) = &r.results[0].outcome else { panic!("{r:?}") };
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].1.to_string(), "in use by another program");
    assert!(t.disk.has(r"C:\Data\Old\a.txt") && !t.disk.has(r"C:\Data\Old\Sub"));
    assert_eq!(r.results[1].outcome, Outcome::Removed);
    assert!(t.events().contains(&r"partly C:\Data\Old".to_string()));
}

#[test]
fn never_deletes_when_recycling_is_impossible() {
    let t = Test::new(Disk::sample());
    t.disk.0.lock().unwrap().no_bin = true;
    let r = t.run(t.plan(&[r"C:\Data\big.iso"]), Method::Recycle);
    assert_eq!(r.results[0].outcome, Outcome::Skipped(Problem::CannotRecycle));
    assert!(t.disk.has(r"C:\Data\big.iso"));
}

#[test]
fn stops_between_items() {
    let t = Test::new(Disk::sample());
    let plan = t.plan(&[r"C:\Data\big.iso", r"C:\Data\Old"]);
    let (seen, cancel) = (plan.figures(), CancelToken::default());
    t.disk.0.lock().unwrap().after_first = Some(cancel.clone());
    let r = t.carry_out(plan.approve(Method::Recycle, seen).unwrap(), &cancel);
    assert_eq!((r.results.len(), r.not_started), (1, 1));
    assert!(t.disk.has(r"C:\Data\Old\a.txt"));
}

#[test]
fn cloud_and_unread_items_are_not_removed() {
    let d = Disk::sample();
    let cloud = ATTR_REPARSE | ATTR_RECALL_ON_DATA_ACCESS;
    d.set(r"C:\Data\Old\Sub\online.jpg", Item { size: 10, attributes: cloud, tag: 0x9000_001A, ..Default::default() });
    d.set(r"C:\Data\synced.jpg", Item { size: 10, attributes: ATTR_REPARSE, tag: 0x9000_001A, ..Default::default() });
    let t = Test::new(d);
    let plan = t.plan(&[r"C:\Data\Old", r"C:\Data\synced.jpg"]);
    assert_eq!(plan.items()[0].problem, Some(Problem::CloudOnly));
    assert_eq!((plan.items()[1].problem.clone(), plan.items()[1].synced), (None, true));

    let sub = t.node(r"C:\Data\Old\Sub");
    t.tree.write().unwrap().exclude(sub);
    let plan = t.plan(&[r"C:\Data\Old"]);
    assert_eq!(plan.items()[0].problem, Some(Problem::NotFullyScanned));
}

#[test]
fn hard_links_free_space_only_with_their_last_name() {
    let d = Disk::sample();
    let two = Item { size: 8000, id: 50, modified: 7, links: 2, ..Default::default() };
    d.set(r"C:\Data\one", two);
    d.set(r"C:\Data\two", two);
    let t = Test::new(d);
    for one in [r"C:\Data\one", r"C:\Data\two"] {
        assert_eq!(t.plan(&[one, r"C:\Data\Old\a.txt"]).figures().freed, 8192);
    }
    let both = t.plan(&[r"C:\Data\one", r"C:\Data\two"]);
    assert_eq!(both.figures().freed, 8192);
    let nodes = [t.node(r"C:\Data\one")];
    let before = t.tree.read().unwrap().totals(NodeId::TOP).allocated;
    t.tree.write().unwrap().remove(&nodes);
    assert_eq!(t.tree.read().unwrap().totals(NodeId::TOP).allocated, before, "the other name still uses the space");
}

#[test]
fn unfinished_items_are_found_after_a_crash() {
    let t = Test::new(Disk::sample());
    let mut l = ActionLog::open(&t.log).unwrap();
    l.write(log::Kind::Recycle, log::Event::Start, "a", 1, String::new()).unwrap();
    l.write(log::Kind::Recycle, log::Event::Done, "a", 1, String::new()).unwrap();
    l.write(log::Kind::Delete, log::Event::Start, "b", 2, String::new()).unwrap();
    drop(l);
    let mut raw = std::fs::OpenOptions::new().append(true).open(&t.log).unwrap();
    std::io::Write::write_all(&mut raw, b"{\"time\":\"cut of").unwrap();
    let open = log::unfinished(&t.log).unwrap();
    assert_eq!(open.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["b"]);
    ActionLog::open(&t.log).unwrap().write(log::Kind::Delete, log::Event::Noticed, "b", 0, String::new()).unwrap();
    assert!(log::unfinished(&t.log).unwrap().is_empty());
}

struct Bin(Mutex<BinInfo>);
impl RecycleBin for Bin {
    fn info(&self, _: &str) -> Result<BinInfo, SysError> {
        Ok(*self.0.lock().unwrap())
    }
    fn empty(&self, _: &str, _: &Permit) -> Result<(), SysError> {
        *self.0.lock().unwrap() = BinInfo::default();
        Ok(())
    }
}

#[test]
fn bin_is_emptied_only_with_the_contents_that_were_shown() {
    let t = Test::new(Disk::sample());
    let bin = Bin(Mutex::new(BinInfo { size: 10, items: 2 }));
    let mut l = ActionLog::open(&t.log).unwrap();
    let old = BinInfo { size: 5, items: 1 };
    assert_eq!(empty_bin(&bin, r"C:\", old, &mut l), Err(Problem::Changed));
    assert_eq!(empty_bin(&bin, r"C:\", BinInfo { size: 10, items: 2 }, &mut l), Ok(()));
    assert_eq!(bin.info("").unwrap(), BinInfo::default());
}
