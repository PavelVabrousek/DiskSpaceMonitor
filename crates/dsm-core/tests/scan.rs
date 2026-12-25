//! The scanner against a simulated disk, including failures that are hard to cause for real.
#![allow(clippy::unwrap_used, clippy::panic)]
use dsm_core::exclude::Exclusions;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::scan::*;
use dsm_core::stats;
use dsm_core::tree::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Default)]
struct Item {
    attributes: u32,
    tag: u32,
    size: u64,
    entry_size: Option<u64>, // what the folder entry claims, if it is out of date
    no_space: bool,          // the folder entry says that nothing is allocated
    id: u128,
}

#[derive(Default)]
struct FakeDisk {
    items: Mutex<BTreeMap<String, Item>>,
    denied: Vec<String>,
    crash: Option<String>,
    cancel_at: Option<(String, CancelToken)>,
    probed: Mutex<Vec<String>>,
    read: Mutex<Vec<String>>,
    fs: &'static str,
}

impl FakeDisk {
    fn new() -> Self {
        Self { fs: "NTFS", ..Default::default() }
    }
    fn put(&self, path: &str, i: Item) -> &Self {
        self.items.lock().unwrap().insert(path.into(), i);
        self
    }
    fn dir(&self, path: &str) -> &Self {
        self.put(path, Item { attributes: ATTR_DIRECTORY, ..Default::default() })
    }
    fn file(&self, path: &str, size: u64, id: u128) -> &Self {
        self.put(path, Item { size, id, ..Default::default() })
    }
}

fn allocated(size: u64) -> u64 {
    size.next_multiple_of(4096)
}

impl DirectoryReader for FakeDisk {
    fn read_dir(&self, path: &WinPath, _: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        let p = path.to_string();
        self.read.lock().unwrap().push(p.clone());
        if let Some((at, token)) = &self.cancel_at
            && *at == p
        {
            token.cancel();
        }
        assert_ne!(self.crash.as_ref(), Some(&p), "simulated crash");
        if self.denied.contains(&p) {
            return Err(SysError { operation: "open folder", path: p, code: 5 });
        }
        let base = if p.ends_with('\\') { p } else { p + "\\" };
        for (k, i) in self.items.lock().unwrap().iter() {
            if let Some(name) = k.strip_prefix(&base).filter(|n| !n.is_empty() && !n.contains('\\')) {
                let start = out.names.len() as u32;
                out.names.extend_from_slice(name.as_bytes());
                let size = i.entry_size.unwrap_or(i.size);
                out.entries.push(RawEntry {
                    name: start..out.names.len() as u32,
                    attributes: i.attributes,
                    reparse_tag: i.tag,
                    logical: size,
                    allocated: if i.no_space { 0 } else { allocated(size) },
                    modified: 1,
                    file_id: i.id,
                    touched: 0,
                });
            }
        }
        Ok(())
    }
}

impl FileProbe for FakeDisk {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError> {
        let p = path.to_string();
        self.probed.lock().unwrap().push(p.clone());
        let items = self.items.lock().unwrap();
        let i = items.get(&p).ok_or(SysError { operation: "open file", path: p, code: 2 })?;
        Ok(FileFacts { logical: i.size, allocated: allocated(i.size), links: 1 })
    }
}

impl VolumeProvider for FakeDisk {
    fn volumes(&self) -> Vec<VolumeInfo> {
        vec![]
    }
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        let p = path.to_string();
        if p.len() > 3 && !self.items.lock().unwrap().contains_key(&p) {
            return Err(SysError { operation: "open folder", path: p, code: 2 });
        }
        Ok(RootInfo {
            path: path.clone(),
            is_volume_root: p.len() == 3,
            volume: VolumeInfo {
                root: p[..3].into(),
                label: String::new(),
                file_system: self.fs.into(),
                kind: DriveKind::Fixed,
                total: 1 << 30,
                free: (1 << 30) - (1 << 20),
                serial: u64::from(p.as_bytes()[0]),
                seek_penalty: Some(false),
                file_table: Some(4096),
                cluster: 4096,
                disk: None,
                external: false,
            },
        })
    }
}

struct Done {
    disk: Arc<FakeDisk>,
    tree: Arc<RwLock<Tree>>,
    summary: ScanSummary,
}

fn scan_with(disk: FakeDisk, roots: &[&str], options: ScanOptions, cancel: CancelToken) -> Done {
    let disk = Arc::new(disk);
    let roots: Vec<WinPath> = roots.iter().map(|r| WinPath::from(*r)).collect();
    let scan = Scan::start(disk.clone(), &roots, options, cancel).unwrap();
    let tree = scan.tree.clone();
    Done { disk, tree, summary: scan.wait().unwrap() }
}

fn scan(disk: FakeDisk) -> Done {
    scan_with(disk, &[r"C:\"], ScanOptions::default(), CancelToken::default())
}

fn find(t: &Tree, path: &str) -> NodeId {
    t.descendants(NodeId::TOP).find(|n| t.path(*n).to_string() == path).unwrap_or_else(|| panic!("{path} missing"))
}

/// Recomputes every folder total from the files and compares it with the running totals.
fn check_totals(t: &Tree) {
    for n in t.descendants(NodeId::TOP).chain([NodeId::TOP]).filter(|n| t.has(*n, flag::DIR)) {
        let mut want = Totals::default();
        want.unread += u64::from(t.has(n, flag::UNREAD));
        for c in t.descendants(n) {
            want.unread += u64::from(t.has(c, flag::UNREAD));
            if t.has(c, flag::LINK | flag::EXCLUDED | flag::REMOVED) {
                continue;
            }
            if t.has(c, flag::DIR) {
                want.folders += 1;
                continue;
            }
            want.files += 1;
            if !t.has(c, flag::COUNTED_ELSEWHERE) {
                want.logical += t.size(c, SizeMode::Logical);
                want.allocated += t.size(c, SizeMode::Allocated);
            }
        }
        assert_eq!(t.totals(n), want, "totals of {}", t.path(n));
    }
}

#[test]
fn totals_and_order() {
    let d = FakeDisk::new();
    d.dir(r"C:\a").dir(r"C:\a\b").file(r"C:\a\b\x.txt", 5000, 1).file(r"C:\a\y.TXT", 100, 2).file(r"C:\z", 1, 3);
    let r = scan(d);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    let top = t.totals(NodeId::TOP);
    assert_eq!((top.logical, top.allocated, top.files, top.folders), (5101, 8192 + 4096 + 4096, 3, 3));
    let types = stats::file_types(&t, NodeId::TOP, SizeMode::Logical);
    assert_eq!((types[0].extension.as_str(), types[0].files, types[0].logical), ("txt", 2, 5100));
    let big = stats::largest_files(&t, NodeId::TOP, SizeMode::Logical, 2);
    assert_eq!(big.iter().map(|n| t.name(*n)).collect::<Vec<_>>(), ["x.txt", "y.TXT"]);
    let b = &stats::drive_balance(&t)[0];
    assert_eq!(b.unaccounted, (1 << 20) - 16384 - 4096);
}

#[test]
fn hard_links_count_once_with_the_true_size() {
    let d = FakeDisk::new();
    d.dir(r"C:\a").dir(r"C:\b").file(r"C:\a\one", 9000, 7);
    d.put(r"C:\b\two", Item { size: 9000, entry_size: Some(10), id: 7, ..Default::default() });
    let r = scan(d);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).logical, 9000);
    assert_eq!(t.totals(NodeId::TOP).files, 2);
    let (one, two) = (find(&t, r"C:\a\one"), find(&t, r"C:\b\two"));
    assert!(!t.has(one, flag::COUNTED_ELSEWHERE) && t.has(two, flag::COUNTED_ELSEWHERE));
    assert_eq!(t.size(two, SizeMode::Logical), 9000, "the old size in the folder entry was corrected");
}

#[test]
fn hard_links_that_agree_are_not_opened() {
    let d = FakeDisk::new();
    d.file(r"C:\one", 9000, 7).file(r"C:\two", 9000, 7);
    let r = scan(d);
    assert!(r.disk.probed.lock().unwrap().is_empty());
    assert_eq!(r.tree.read().unwrap().totals(NodeId::TOP).logical, 9000);
}

#[test]
fn ids_are_ignored_where_they_are_unreliable() {
    let d = FakeDisk { fs: "FAT32", ..Default::default() };
    d.file(r"C:\one", 10, 7).file(r"C:\two", 10, 7);
    assert_eq!(scan(d).tree.read().unwrap().totals(NodeId::TOP).logical, 20);
}

#[test]
fn same_id_on_two_drives_is_not_a_link() {
    let d = FakeDisk::new();
    d.file(r"C:\one", 10, 7).file(r"D:\two", 10, 7);
    let r = scan_with(d, &[r"C:\", r"D:\"], ScanOptions::default(), CancelToken::default());
    assert_eq!(r.tree.read().unwrap().totals(NodeId::TOP).logical, 20);
}

#[test]
fn wide_ids_are_compared_completely() {
    let d = FakeDisk::new();
    d.file(r"C:\one", 10, 7).file(r"C:\two", 10, 7 | 1 << 64).file(r"C:\x", 10, 9 | 1 << 64).file(
        r"C:\y",
        10,
        9 | 1 << 64,
    );
    assert_eq!(scan(d).tree.read().unwrap().totals(NodeId::TOP).logical, 30);
}

#[test]
fn links_are_shown_but_not_entered_and_cloud_folders_are_entered() {
    let d = FakeDisk::new();
    let link = |tag| Item { attributes: ATTR_DIRECTORY | ATTR_REPARSE, tag, ..Default::default() };
    d.put(r"C:\junction", link(0xA000_0003)).file(r"C:\junction\inside", 10, 1);
    d.put(r"C:\unknown", link(0)).file(r"C:\unknown\inside", 10, 2);
    d.put(r"C:\OneDrive", link(0x9000_601A)).file(r"C:\OneDrive\local", 10, 3);
    let online = Item { attributes: ATTR_DIRECTORY | ATTR_RECALL_ON_DATA_ACCESS, ..Default::default() };
    d.put(r"C:\online", online).file(r"C:\online\inside", 10, 4);
    let r = scan(d);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).logical, 10);
    assert!(t.has(find(&t, r"C:\junction"), flag::LINK));
    let read = r.disk.read.lock().unwrap();
    assert!(!read.iter().any(|p| p.contains("junction") || p.contains("unknown") || p.contains("online")));
}

#[test]
fn cloud_only_files_are_never_opened() {
    let d = FakeDisk::new();
    let a = ATTR_SPARSE | ATTR_RECALL_ON_DATA_ACCESS;
    d.put(r"C:\c", Item { attributes: a, size: 50, id: 1, ..Default::default() });
    d.put(r"C:\s", Item { attributes: ATTR_SPARSE, size: 50, id: 2, ..Default::default() });
    assert_eq!(*scan(d).disk.probed.lock().unwrap(), [r"C:\s"]);
}

#[test]
fn files_that_claim_to_use_no_space_are_checked() {
    let d = FakeDisk::new();
    d.put(r"C:\hidden", Item { size: 9000, no_space: true, id: 1, ..Default::default() });
    d.put(r"C:\tiny", Item { size: 500, no_space: true, id: 2, ..Default::default() });
    let r = scan(d);
    assert_eq!(*r.disk.probed.lock().unwrap(), [r"C:\hidden"]);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).allocated, 12288);
}

#[test]
fn unreadable_and_crashing_folders_do_not_stop_the_scan() {
    let mut d = FakeDisk::new();
    d.denied.push(r"C:\secret".into());
    d.crash = Some(r"C:\crash".into());
    d.dir(r"C:\secret").file(r"C:\secret\x", 10, 1).dir(r"C:\crash").dir(r"C:\ok").file(r"C:\ok\y", 7, 2);
    let r = scan(d);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert_eq!((t.totals(NodeId::TOP).logical, t.totals(NodeId::TOP).unread), (7, 2));
    let skipped: Vec<_> = t.skipped().iter().map(|(n, e)| (t.path(*n).to_string(), e.code)).collect();
    assert_eq!(skipped, [(r"C:\crash".into(), 0), (r"C:\secret".into(), 5)]);
}

#[test]
fn excluded_items_are_listed_but_not_counted() {
    let d = FakeDisk::new();
    d.dir(r"C:\skip").file(r"C:\skip\x", 10, 1).file(r"C:\a.iso", 10, 2).file(r"C:\b", 3, 3);
    let options = ScanOptions { exclusions: Exclusions::new(&["*.iso", r"C:\skip"]).unwrap(), ..Default::default() };
    let r = scan_with(d, &[r"C:\"], options, CancelToken::default());
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).logical, 3);
    assert_eq!(*r.disk.read.lock().unwrap(), [r"C:\"]);
}

#[test]
fn cancelling_stops_early_and_keeps_correct_totals() {
    let cancel = CancelToken::default();
    let mut d = FakeDisk::new();
    for i in 0..500 {
        d.dir(&format!(r"C:\{i}")).dir(&format!(r"C:\{i}\sub")).file(&format!(r"C:\{i}\sub\f"), 1, i + 1);
    }
    d.cancel_at = Some((r"C:\250".into(), cancel.clone()));
    let r = scan_with(d, &[r"C:\"], ScanOptions { threads: Some(4), ..Default::default() }, cancel);
    assert!(r.summary.cancelled);
    let t = r.tree.read().unwrap();
    check_totals(&t);
    assert!(t.totals(NodeId::TOP).files < 500);
}

#[test]
fn nested_starting_folders_are_counted_once() {
    let d = FakeDisk::new();
    d.dir(r"C:\a").file(r"C:\a\x", 10, 1);
    let r = scan_with(d, &[r"C:\a", r"C:\", r"c:\"], ScanOptions::default(), CancelToken::default());
    let t = r.tree.read().unwrap();
    assert_eq!((t.roots().count(), t.totals(NodeId::TOP).logical), (1, 10));
}

#[test]
fn a_missing_starting_folder_is_an_error() {
    let r =
        Scan::start(Arc::new(FakeDisk::new()), &[r"C:\nope".into()], ScanOptions::default(), CancelToken::default());
    assert!(matches!(r, Err(ScanError::Root(SysError { code: 2, .. }))));
}

#[test]
fn rescan_replaces_one_folder_and_corrects_everything_above() {
    let mut d = FakeDisk::new();
    d.denied.push(r"C:\a\denied".into());
    d.dir(r"C:\a").dir(r"C:\a\denied").dir(r"C:\a\old").file(r"C:\a\old\x", 100, 1).file(r"C:\a\link", 50, 9);
    d.dir(r"C:\b").file(r"C:\b\link", 50, 9).file(r"C:\b\keep", 5, 2);
    let r = scan(d);
    assert_eq!(r.tree.read().unwrap().totals(NodeId::TOP).logical, 155);
    let a = find(&r.tree.read().unwrap(), r"C:\a");

    r.disk.items.lock().unwrap().retain(|k, _| !k.starts_with(r"C:\a\"));
    r.disk.dir(r"C:\a\new").file(r"C:\a\new\y", 7, 3);
    let go = |cancel: &CancelToken| rescan(&*r.disk, &r.tree, a, &ScanOptions::default(), &Progress::default(), cancel);
    let stopped = CancelToken::default();
    stopped.cancel();
    assert!(go(&stopped).unwrap().cancelled);
    assert_eq!(r.tree.read().unwrap().totals(NodeId::TOP).logical, 155, "a cancelled rescan changes nothing");

    go(&CancelToken::default()).unwrap();
    let t = r.tree.read().unwrap();
    check_totals(&t);
    // The remaining name of the linked file now carries its size.
    assert_eq!((t.totals(NodeId::TOP).logical, t.totals(NodeId::TOP).files), (7 + 50 + 5, 3));
    assert!(!t.has(find(&t, r"C:\b\link"), flag::HARD_LINK));
    assert!(t.skipped().is_empty());
    assert_eq!(t.path(a).to_string(), r"C:\a");
}

#[test]
fn recheck_corrects_single_items_without_a_new_scan() {
    let d = FakeDisk::new();
    d.dir(r"C:\a").file(r"C:\a\gone", 100, 1).file(r"C:\a\grown", 10, 2).file(r"C:\a\same", 1, 3);
    d.dir(r"C:\a\folder").file(r"C:\a\folder\old", 1000, 4);
    d.dir(r"C:\a\lost").file(r"C:\a\lost\x", 5000, 5);
    d.dir(r"C:\b").file(r"C:\b\keep", 7, 6);
    let r = scan(d);

    r.disk.items.lock().unwrap().retain(|k, _| !k.starts_with(r"C:\a\gone") && !k.starts_with(r"C:\a\lost"));
    r.disk.file(r"C:\a\grown", 9000, 2).file(r"C:\a\folder\new", 2000, 7);
    r.disk.read.lock().unwrap().clear();
    let go = |paths: &[&str]| {
        let paths: Vec<WinPath> = paths.iter().map(|p| (*p).into()).collect();
        recheck(&*r.disk, &r.tree, &paths, &ScanOptions::default(), &Progress::default(), &CancelToken::default())
    };
    // Something inside a folder that is gone, and something the scan never saw.
    go(&[r"C:\a\gone", r"C:\a\grown", r"C:\a\lost\x", r"C:\a\lost", r"C:\a\folder", r"C:\never\seen"]).unwrap();
    assert!(!r.disk.read.lock().unwrap().iter().any(|p| p == r"C:\" || p == r"C:\b"), "read more than needed");
    let t = r.tree.read().unwrap();
    check_totals(&t);
    let all = t.totals(NodeId::TOP);
    assert_eq!((all.logical, all.files, all.folders), (9000 + 1 + 1000 + 2000 + 7, 5, 4));
    assert!(dsm_core::finds::find(&t, &r"C:\a\lost".into()).is_none());
}

#[test]
fn many_threads_give_the_same_totals() {
    let build = || {
        let d = FakeDisk::new();
        for i in 0..40u128 {
            d.dir(&format!(r"C:\{i}"));
            for j in 0..20u128 {
                d.file(&format!(r"C:\{i}\{j}"), (i * j) as u64, 1 + i * j % 97);
            }
        }
        d
    };
    let run = |n| {
        let r = scan_with(
            build(),
            &[r"C:\"],
            ScanOptions { threads: Some(n), ..Default::default() },
            CancelToken::default(),
        );
        let t = r.tree.read().unwrap();
        check_totals(&t);
        t.totals(NodeId::TOP)
    };
    assert_eq!(run(1), run(16));
}

#[test]
fn excluding_an_item_afterwards_corrects_everything_above() {
    let d = FakeDisk::new();
    d.dir(r"C:\a").dir(r"C:\a\b").file(r"C:\a\b\x", 100, 1).file(r"C:\a\b\link", 50, 9).file(r"C:\c", 5, 2);
    d.dir(r"C:\z").file(r"C:\z\link", 50, 9);
    let r = scan(d);
    let mut t = r.tree.write().unwrap();
    assert_eq!(t.totals(NodeId::TOP).logical, 155);
    let b = find(&t, r"C:\a\b");
    t.exclude(b);
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).logical, 55, "the other name now carries the linked file");
    t.exclude(b);
    let c = find(&t, r"C:\c");
    t.exclude(c);
    check_totals(&t);
    assert_eq!(t.totals(NodeId::TOP).logical, 50);
}

#[test]
fn walking_in_batches_visits_everything_once() {
    let d = FakeDisk::new();
    for i in 0..30 {
        d.dir(&format!(r"C:\{i}")).file(&format!(r"C:\{i}\f"), 1, 0).file(&format!(r"C:\{i}\g"), 1, 0);
    }
    let r = scan(d);
    let t = r.tree.read().unwrap();
    let mut seen = Vec::new();
    let mut w = t.walk(NodeId::TOP);
    while w.next_batch(&t, 7, |n| seen.push(n)) {}
    seen.sort();
    let mut all: Vec<_> = t.descendants(NodeId::TOP).collect();
    all.sort();
    assert_eq!(seen, all);
}

#[test]
fn filters_combine() {
    use dsm_core::filter::*;
    let d = FakeDisk::new();
    d.file(r"C:\Report 1.PDF", 5000, 1)
        .file(r"C:\report 2.txt", 50, 2)
        .file(r"C:\film.mp4", 9000, 3)
        .dir(r"C:\reports");
    let r = scan(d);
    let t = r.tree.read().unwrap();
    let hits = |f: Filter| {
        let m = f.compile();
        let mut v: Vec<_> =
            t.descendants(NodeId::TOP).filter(|n| m.matches(&t, *n, SizeMode::Logical)).map(|n| t.name(n)).collect();
        v.sort();
        v
    };
    assert_eq!(hits(Filter::default()).len(), 3);
    assert_eq!(hits(Filter { name: "REPORT".into(), ..Default::default() }), ["Report 1.PDF", "report 2.txt"]);
    assert_eq!(hits(Filter { name: "report*.txt".into(), ..Default::default() }), ["report 2.txt"]);
    assert_eq!(hits(Filter { name: "report".into(), min_size: Some(100), ..Default::default() }), ["Report 1.PDF"]);
    let video = Some(TypeFilter::Category(stats::Category::Video));
    assert_eq!(hits(Filter { kind: video.clone(), ..Default::default() }), ["film.mp4"]);
    assert!(hits(Filter { kind: video, max_size: Some(100), ..Default::default() }).is_empty());
    assert_eq!(hits(Filter { before: Some(2), ..Default::default() }).len(), 3);
    assert!(hits(Filter { after: Some(2), ..Default::default() }).is_empty());
    assert!(hits(Filter { name: "[*".into(), ..Default::default() }).is_empty());
}

#[test]
fn treemap_shows_all_the_space() {
    use dsm_core::treemap::*;
    let d = FakeDisk::new();
    d.dir(r"C:\a").file(r"C:\a\big", 600_000, 1).file(r"C:\a\mid", 200_000, 2).file(r"C:\b", 200_000, 3);
    for i in 0..200 {
        d.file(&format!(r"C:\a\tiny{i}"), 1, 0);
    }
    let r = scan(d);
    let t = r.tree.read().unwrap();
    let root = t.roots().next().unwrap().0;
    let cells = layout(&t, root, SizeMode::Logical, 500.0, 400.0);
    let area = |c: &Cell| c.block.w * c.block.h;
    let b = cells.iter().find(|c| t.name(c.node) == "b").unwrap();
    assert!((area(b) - 500.0 * 400.0 * 0.2).abs() < 50.0);
    assert!(cells.iter().any(|c| matches!(c.kind, CellKind::Rest { items: 200, size: 200 })));
    let a = cells.iter().position(|c| t.name(c.node) == "a").unwrap();
    let big = cells.iter().position(|c| t.name(c.node) == "big").unwrap();
    assert!(a < big, "a folder comes before its contents");
    assert!(layout(&t, root, SizeMode::Logical, 0.0, 0.0).is_empty());
}
