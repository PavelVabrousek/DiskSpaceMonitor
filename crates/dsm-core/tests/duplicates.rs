//! Duplicates, and the rule that one copy always stays.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::*;
use dsm_core::cleanup::*;
use dsm_core::duplicates::*;
use dsm_core::finds;
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;
use dsm_core::tree::NodeId;
use std::sync::Arc;

const BIG: u64 = 300_000;

/// Files are given as path, size, seed and the position of a byte that differs.
fn disk(files: &[(&str, u64, u8, Option<u64>)]) -> Arc<Disk> {
    let d = Disk::default();
    let mut id = 100;
    let mut next = || {
        id += 1;
        id
    };
    for (n, (path, size, seed, odd)) in files.iter().enumerate() {
        let mut at = path.rfind('\\').unwrap();
        while at > 2 {
            if !d.has(&path[..at]) {
                let folder = Item { attributes: ATTR_DIRECTORY, id: next(), modified: 5, ..Default::default() };
                d.set(&path[..at], folder);
            }
            at = path[..at].rfind('\\').unwrap();
        }
        let (size, seed, odd, modified) = (*size, *seed, *odd, 10 + n as i64);
        d.set(path, Item { size, seed, odd, modified, id: next(), links: 1, ..Default::default() });
    }
    Arc::new(d)
}

fn options() -> Options {
    Options { min_size: 1, app_data: false }
}

fn search_with(d: Arc<Disk>, o: Options) -> Test {
    let mut t = Test::new(d);
    let s = Search::new(&t.tree.read().unwrap(), &places(), &o, Vec::new());
    t.found = s.run(&*t.disk, &SearchProgress::default(), &CancelToken::default()).unwrap();
    t
}

fn search(files: &[(&str, u64, u8, Option<u64>)]) -> Test {
    search_with(disk(files), options())
}

fn groups(t: &Test) -> Vec<Vec<String>> {
    t.found.groups().iter().map(|g| g.copies().iter().map(|c| c.path.to_string()).collect()).collect()
}

fn add(t: &Test, list: &mut CleanupList, path: &str) -> Result<(), Problem> {
    list.add(&t.tree.read().unwrap(), &places(), &t.found, t.node(path))
}

#[test]
fn same_size_with_other_contents_never_matches() {
    // One byte differs: at the start, at the end, and at places that only the last step reads.
    let edge = 64 << 10;
    for odd in [0, edge - 1, edge, BIG / 2, BIG - edge - 1, BIG - edge, BIG - 1] {
        let t = search(&[(r"C:\a\one.bin", BIG, 1, None), (r"C:\b\one.bin", BIG, 1, Some(odd))]);
        assert!(t.found.groups().is_empty(), "byte {odd}");
    }
    for (size, odd) in [(1, 0), (100, 50), (2 * edge, edge), (2 * edge + 1, edge)] {
        let t = search(&[(r"C:\a\x", size, 1, None), (r"C:\b\x", size, 1, Some(odd)), (r"C:\c\x", size, 1, None)]);
        assert_eq!(groups(&t), [[r"C:\a\x", r"C:\c\x"]], "size {size}, byte {odd}");
    }
}

#[test]
fn finds_equal_files_whatever_their_names() {
    let t = search(&[
        (r"C:\a\one.bin", BIG, 1, None),
        (r"C:\b\two.dat", BIG, 1, None),
        (r"C:\c\three", BIG, 1, None),
        (r"C:\a\small", 5000, 2, None),
        (r"C:\b\small", 5000, 2, None),
        (r"C:\a\alone", 777, 3, None),
        (r"C:\a\empty", 0, 0, None),
        (r"C:\b\empty", 0, 0, None),
    ]);
    assert_eq!(groups(&t), [vec![r"C:\a\one.bin", r"C:\b\two.dat", r"C:\c\three"], vec![r"C:\a\small", r"C:\b\small"]]);
    let allocated = BIG.next_multiple_of(4096);
    assert_eq!(t.found.groups()[0].wasted(), 2 * allocated);
    assert_eq!(t.found.wasted(), 2 * allocated + 8192);
    assert!(!t.disk.0.lock().unwrap().read.iter().any(|p| p.contains("alone") || p.contains("empty")));
}

#[test]
fn leaves_out_links_cloud_files_and_system_folders() {
    let d = disk(&[
        (r"C:\a\x", BIG, 1, None),
        (r"C:\b\x", BIG, 1, None),
        (r"C:\b\second name", BIG, 1, None),
        (r"C:\b\online", BIG, 1, None),
        (r"C:\Windows\x", BIG, 1, None),
        (r"C:\ProgramData\x", BIG, 1, None),
        (r"C:\Users\Ann\AppData\Local\x", BIG, 1, None),
    ]);
    let id = d.0.lock().unwrap().items[r"C:\b\x"].id;
    d.change(r"C:\b\second name", |i| i.id = id);
    d.change(r"C:\b\online", |i| i.attributes = ATTR_RECALL_ON_DATA_ACCESS);
    let t = search_with(d.clone(), options());
    // The first name of the linked file stands for both.
    assert_eq!(groups(&t), [[r"C:\a\x", r"C:\b\second name"]]);
    let t = search_with(d, Options { app_data: true, ..options() });
    assert_eq!(t.found.groups()[0].copies().len(), 4);

    let local = r"C:\Users\Ann\AppData\Local";
    let files = [r"\a\x", r"\b\x"].map(|n| format!("{local}{n}"));
    let mut t = Test::scan(disk(&files.each_ref().map(|f| (f.as_str(), 9000, 1, None))), local);
    let s = Search::new(&t.tree.read().unwrap(), &places(), &options(), Vec::new());
    t.found = s.run(&*t.disk, &SearchProgress::default(), &CancelToken::default()).unwrap();
    assert_eq!(groups(&t), [files], "a scan of only this folder");
}

#[test]
fn a_file_that_changes_while_it_is_read_is_no_duplicate() {
    let d = disk(&[(r"C:\a\x", BIG, 1, None), (r"C:\b\x", BIG, 1, None)]);
    d.0.lock().unwrap().writer = Some(r"C:\b\x".into());
    let t = search_with(d, options());
    assert!(t.found.groups().is_empty());
    assert_eq!(t.found.skipped, [(r"C:\b\x".into(), Problem::Changed)]);
}

#[test]
fn a_cancelled_search_has_no_result() {
    let t = Test::new(disk(&[(r"C:\a\x", BIG, 1, None), (r"C:\b\x", BIG, 1, None)]));
    let s = Search::new(&t.tree.read().unwrap(), &places(), &options(), Vec::new());
    let cancel = CancelToken::default();
    cancel.cancel();
    assert!(s.run(&*t.disk, &SearchProgress::default(), &cancel).is_none());
}

#[test]
fn no_choice_takes_every_copy() {
    let t = search(&[(r"C:\a\x", 9000, 1, None), (r"C:\b\x", 9000, 1, None), (r"C:\c\x", 9000, 1, None)]);
    let g = &t.found.groups()[0];
    let [a, b, c] = [r"C:\a\x", r"C:\b\x", r"C:\c\x"].map(|p| t.node(p));
    let none: &[_] = &[];
    assert_eq!(g.choose(&Keep::Newest, none), Some(vec![a, b]));
    assert_eq!(g.choose(&Keep::Oldest, none), Some(vec![b, c]));
    assert_eq!(g.choose(&Keep::InFolder(r"C:\B".into()), none), Some(vec![a, c]));
    assert_eq!(g.choose(&Keep::InFolder(r"C:\".into()), none), Some(vec![]));
    assert_eq!(g.choose(&Keep::InFolder(r"C:\other".into()), none), None);
    assert_eq!(g.choose(&Keep::Newest, &[r"C:\a".into()]), Some(vec![b]));
    assert_eq!(g.choose(&Keep::Newest, &[r"C:\".into()]), Some(vec![]));
}

#[test]
fn the_last_copy_cannot_be_selected() {
    let paths = [r"C:\a\x", r"C:\b\x", r"C:\c\x"];
    let t = search(&paths.map(|p| (p, 9000, 1, None)));
    // Every order of adding the copies one by one.
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let mut l = CleanupList::default();
        assert_eq!(add(&t, &mut l, paths[order[0]]), Ok(()));
        assert_eq!(add(&t, &mut l, paths[order[1]]), Ok(()));
        assert_eq!(add(&t, &mut l, paths[order[2]]), Err(Problem::LastCopy));
        // Taking the whole folder instead is found when the plan is made.
        add(&t, &mut l, &paths[order[2]][..4]).unwrap();
        let plan = t.review(&l);
        assert_eq!(plan.figures().items, 1);
        for method in [Method::Recycle, Method::Delete] {
            let t = search(&paths.map(|p| (p, 9000, 1, None)));
            t.run(t.review(&l), method);
            assert!(paths.iter().any(|p| t.disk.has(p)), "{order:?}");
        }
    }
}

#[test]
fn folders_cannot_take_every_copy_together() {
    let t = search(&[(r"C:\a\x", 9000, 1, None), (r"C:\b\y", 9000, 1, None), (r"C:\b\z", 50, 4, None)]);
    let mut l = CleanupList::default();
    add(&t, &mut l, r"C:\a").unwrap();
    add(&t, &mut l, r"C:\b").unwrap();
    let plan = t.review(&l);
    assert_eq!(plan.items()[0].problem, None);
    assert_eq!(plan.items()[1].problem, Some(Problem::AllCopies));
}

#[test]
fn copies_in_a_protected_folder_stay() {
    let mut t = search(&[(r"C:\a\x", 9000, 1, None), (r"C:\b\x", 9000, 1, None)]);
    t.found.shielded.push(r"C:\a".into());
    let mut l = CleanupList::default();
    assert_eq!(add(&t, &mut l, r"C:\a\x"), Err(Problem::Shielded));
    // Protected after it was selected.
    t.found.shielded.clear();
    add(&t, &mut l, r"C:\a\x").unwrap();
    t.found.shielded.push(r"C:\a".into());
    assert_eq!(t.review(&l).items()[0].problem, Some(Problem::Shielded));
}

#[test]
fn a_duplicate_goes_only_while_the_other_copy_is_unchanged() {
    type Change = fn(&Disk);
    let files = [(r"C:\a\x", BIG, 1, None), (r"C:\b\x", BIG, 1, None)];
    let changes: [Change; 4] = [
        |d| _ = d.0.lock().unwrap().items.remove(r"C:\b\x"),
        |d| d.change(r"C:\b\x", |i| i.modified += 1),
        |d| d.change(r"C:\b\x", |i| i.size -= 1),
        |d| d.change(r"C:\b\x", |i| i.id += 1000),
    ];
    for (n, change) in changes.into_iter().enumerate() {
        for method in [Method::Recycle, Method::Delete] {
            let t = search(&files);
            let plan = t.plan(&[r"C:\a\x"]);
            assert_eq!(plan.items()[0].keeper().unwrap().to_string(), r"C:\b\x");
            change(&t.disk);
            let r = t.run(plan, method);
            assert_eq!(r.results[0].outcome, Outcome::Skipped(Problem::LastCopy), "case {n}");
            assert!(t.disk.has(r"C:\a\x"));
        }
        let t = search(&files);
        change(&t.disk);
        assert_eq!(t.plan(&[r"C:\a\x"]).items()[0].problem, Some(Problem::LastCopy), "case {n}");
    }
    let t = search(&files);
    let r = t.run(t.plan(&[r"C:\a\x"]), Method::Delete);
    assert_eq!(r.results[0].outcome, Outcome::Removed);
    assert!(t.disk.has(r"C:\b\x") && !t.disk.has(r"C:\a\x"));
    assert!(t.disk.0.lock().unwrap().guarded.is_empty());
}

#[test]
fn another_copy_can_step_in() {
    let t = search(&[(r"C:\a\x", 9000, 1, None), (r"C:\b\x", 9000, 1, None), (r"C:\c\x", 9000, 1, None)]);
    let plan = t.plan(&[r"C:\a\x"]);
    t.disk.change(r"C:\b\x", |i| i.modified += 1);
    assert_eq!(t.run(plan, Method::Delete).results[0].outcome, Outcome::Removed);
}

#[test]
fn without_file_ids_the_contents_are_read_again() {
    // Neither size nor time shows that these files changed.
    for changed in [r"C:\a\x", r"C:\b\x"] {
        let d = disk(&[(r"C:\a\x", BIG, 1, None), (r"C:\b\x", BIG, 1, None)]);
        d.0.lock().unwrap().no_ids = true;
        let t = search_with(d, options());
        let plan = t.plan(&[r"C:\a\x"]);
        t.disk.change(changed, |i| i.odd = Some(BIG / 2));
        let r = t.run(plan, Method::Delete);
        assert_eq!(r.results[0].outcome, Outcome::Skipped(Problem::LastCopy), "{changed}");
    }
}

#[test]
fn a_selected_copy_stays_when_its_group_is_forgotten() {
    let mut t = search(&[(r"C:\a\x", 9000, 1, None), (r"C:\b\x", 9000, 1, None)]);
    let mut l = CleanupList::default();
    add(&t, &mut l, r"C:\a\x").unwrap();
    let other = t.node(r"C:\b\x");
    t.tree.write().unwrap().remove(&[other]);
    t.found.drop_outdated(&t.tree.read().unwrap());
    assert!(t.found.groups().is_empty());
    assert_eq!(t.review(&l).items()[0].problem, Some(Problem::LastCopy));
}

fn two_folders(odd: Option<u64>) -> Vec<(&'static str, u64, u8, Option<u64>)> {
    vec![
        (r"C:\a\Trip\img\1.jpg", BIG, 1, None),
        (r"C:\a\Trip\img\2.jpg", 200, 2, None),
        (r"C:\a\Trip\empty.txt", 0, 0, None),
        (r"C:\b\Trip copy\img\1.jpg", BIG, 1, None),
        (r"C:\b\Trip copy\img\2.jpg", 200, 2, odd),
        (r"C:\b\Trip copy\empty.txt", 0, 0, None),
        (r"C:\b\other", 1, 0, None),
    ]
}

#[test]
fn finds_identical_folders_and_shows_only_the_outer_ones() {
    // The small file is below the limit, but the folder needs it.
    let t = search_with(disk(&two_folders(None)), Options { min_size: 1000, app_data: false });
    let g: Vec<_> = t.found.groups().iter().map(|g| (g.is_folder(), g.files())).collect();
    assert_eq!(g, [(true, 3), (false, 1)]);
    assert_eq!(groups(&t)[0], [r"C:\a\Trip", r"C:\b\Trip copy"]);
    let t = search_with(disk(&two_folders(Some(100))), Options { min_size: 1000, app_data: false });
    assert_eq!(groups(&t), [[r"C:\a\Trip\img\1.jpg", r"C:\b\Trip copy\img\1.jpg"]]);
}

#[test]
fn files_of_tools_count_only_as_part_of_a_folder() {
    let t = search(&[
        (r"C:\a\app\.git\pack", 9000, 1, None),
        (r"C:\a\app\main.rs", 50, 2, None),
        (r"C:\b\app\.git\pack", 9000, 1, None),
        (r"C:\b\app\main.rs", 50, 2, None),
        (r"C:\c\.git\pack", 9000, 1, None),
    ]);
    let g = groups(&t);
    assert_eq!(g, [[r"C:\a", r"C:\b"], [r"C:\a\app\main.rs", r"C:\b\app\main.rs"]]);
    let r = t.run(t.plan(&[r"C:\a"]), Method::Delete);
    assert_eq!(r.results[0].outcome, Outcome::Removed);
}

#[test]
fn an_identical_folder_goes_only_while_the_other_is_complete() {
    let t = search(&two_folders(None));
    let plan = t.plan(&[r"C:\a\Trip"]);
    let r = t.run(plan, Method::Delete);
    assert_eq!(r.results[0].outcome, Outcome::Removed);
    assert!(t.disk.has(r"C:\b\Trip copy\img\2.jpg"));

    let t = search(&two_folders(None));
    let plan = t.plan(&[r"C:\a\Trip"]);
    t.disk.0.lock().unwrap().items.remove(r"C:\b\Trip copy\img\2.jpg");
    assert_eq!(t.run(plan, Method::Delete).results[0].outcome, Outcome::Skipped(Problem::LastCopy));

    // A file of the other folder is in the list, so that folder is not complete any more.
    let t = search(&two_folders(None));
    let mut l = CleanupList::default();
    add(&t, &mut l, r"C:\a\Trip").unwrap();
    add(&t, &mut l, r"C:\b\Trip copy\img\1.jpg").unwrap_err();
    l.clear();
    add(&t, &mut l, r"C:\b\Trip copy\img\1.jpg").unwrap();
    add(&t, &mut l, r"C:\a\Trip").unwrap();
    assert!(t.review(&l).items().iter().all(|i| i.problem == Some(Problem::LastCopy)));
}

#[test]
fn other_finds() {
    const DAY: i64 = 24 * 3600 * 10_000_000;
    let d = disk(&[
        (r"C:\Users\Ann\Downloads\old.zip", 5000, 1, None),
        (r"C:\Users\Ann\Downloads\app\setup.exe", 9000, 1, None),
        (r"C:\Users\Ann\Downloads\new.zip", 7000, 1, None),
        (r"C:\Users\Ann\Downloads\letter.pdf", 7000, 1, None),
        (r"C:\Users\Ann\Videos\film.mp4", BIG, 1, None),
        (r"C:\Windows\big.dll", BIG, 1, None),
        (r"C:\Users\Ann\AppData\Local\big.dat", BIG, 1, None),
        (r"C:\Data\none\below\x", 1, 1, None),
        (r"C:\Data\full\x", 1, 1, None),
        (r"C:\Data\full\.git\refs\tags\x", 1, 1, None),
    ]);
    d.0.lock().unwrap().items.remove(r"C:\Data\none\below\x");
    d.0.lock().unwrap().items.remove(r"C:\Data\full\.git\refs\tags\x");
    d.change(r"C:\Users\Ann\Downloads\new.zip", |i| i.modified = 95 * DAY);
    let t = Test::new(d);
    let tree = t.tree.read().unwrap();
    let names = |v: Vec<NodeId>| v.iter().map(|n| tree.path(*n).to_string()).collect::<Vec<_>>();
    assert_eq!(
        names(finds::old_downloads(&tree, &places(), 100 * DAY)),
        [r"C:\Users\Ann\Downloads\app\setup.exe", r"C:\Users\Ann\Downloads\old.zip"]
    );
    assert_eq!(names(finds::old_large_files(&tree, &places(), 100_000, DAY)), [r"C:\Users\Ann\Videos\film.mp4"]);
    assert_eq!(names(finds::empty_folders(&tree, &places())), [r"C:\Data\none"]);
}
