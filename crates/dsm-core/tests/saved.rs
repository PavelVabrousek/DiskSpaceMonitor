//! Saved scans, the comparison of two scans, and settings.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::{Disk, Item};
use dsm_core::compare::{Change, Comparison, Kind, compare};
use dsm_core::export::write_csv;
use dsm_core::finds::find;
use dsm_core::platform::*;
use dsm_core::saved::{self, About, SavedError};
use dsm_core::scan::{CancelToken, Scan, ScanOptions};
use dsm_core::settings::{Settings, Theme};
use dsm_core::tree::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("dsm-saved-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let p = std::env::temp_dir().join(name);
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scan(d: &Arc<Disk>, from: &str) -> Tree {
    let s = Scan::start(d.clone(), &[from.into()], ScanOptions::default(), CancelToken::default()).unwrap();
    let tree = s.tree.clone();
    s.wait().unwrap();
    tree.read().unwrap().clone()
}

fn file(size: u64, id: u128) -> Item {
    Item { size, id, links: 1, modified: 7, ..Default::default() }
}

fn folder() -> Item {
    Item { attributes: ATTR_DIRECTORY, ..Default::default() }
}

/// Everything a tree says, without the numbers of its nodes.
fn all(t: &Tree) -> (Vec<String>, Totals, Vec<SysError>) {
    let mut v: Vec<_> = t
        .descendants(NodeId::TOP)
        .filter(|n| !t.has(*n, flag::REMOVED))
        .map(|n| {
            let sizes = (t.size(n, SizeMode::Logical), t.size(n, SizeMode::Allocated));
            let rest = (t.flags(n), t.attributes(n), t.modified(n), t.file_id(n), t.totals(n), t.extension_name(n));
            format!("{:?} {sizes:?} {rest:?}", t.path(n).as_bytes())
        })
        .collect();
    v.sort();
    (v, t.totals(NodeId::TOP), t.skipped().iter().map(|(_, e)| e.clone()).collect())
}

fn sample() -> Tree {
    let d = Disk::sample();
    d.set(r"C:\Data\Žluťoučký 😀", folder());
    d.set(r"C:\Data\Žluťoučký 😀\úpěl.txt", file(12345, 90));
    d.set(r"C:\Data\one.bin", file(70_000, 1 << 70 | 5));
    d.set(r"C:\Data\two.bin", file(70_000, 1 << 70 | 5));
    let link = Item { attributes: ATTR_DIRECTORY | ATTR_REPARSE, tag: 0xA000_0003, id: 91, ..Default::default() };
    d.set(r"C:\Data\link", link);
    for i in 0..500 {
        d.set(&format!(r"C:\Data\Old\many {i}"), file(i * 100, 100 + u128::from(i)));
    }
    let mut t = scan(&d, r"C:\");
    t.remove(&[find(&t, &r"C:\Data\Old\Sub".into()).unwrap(), find(&t, &r"C:\Data\Old\many 7".into()).unwrap()]);
    t.exclude(find(&t, &r"C:\Windows".into()).unwrap());
    t
}

#[test]
fn a_saved_scan_is_the_same() {
    let t = sample();
    let f = Folder::new();
    let about = About { taken: 134_426_631_682_396_335, exclusions: vec!["*.iso".into()], ..Default::default() };
    let path = saved::save(&t, &about, &f.0, about.taken).unwrap();
    assert_eq!(path.file_name().unwrap(), "C 2026-12-25 09-06-08.dsmscan");
    let second = saved::save(&t, &about, &f.0, about.taken).unwrap();
    assert_eq!(second.file_name().unwrap(), "C 2026-12-25 09-06-08 (2).dsmscan");
    let (got, back) = saved::open(&path).unwrap();
    assert_eq!(all(&back), all(&t));
    assert_eq!((got.files, got.names.len(), &got.exclusions), (t.totals(NodeId::TOP).files, 1, &about.exclusions));

    std::fs::write(f.0.join("other.dsmscan"), "something else").unwrap();
    std::fs::write(f.0.join("notes.txt"), "a text").unwrap();
    let list = saved::list(&f.0).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].size > 100 && list[0].about == got);
    assert!(saved::list(&f.0.join("missing")).unwrap().is_empty());

    let e = saved::create_new(&path, |_| Ok(())).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "a file is never replaced");
    let broken = f.0.join("broken");
    assert!(saved::create_new(&broken, |_| Err(std::io::ErrorKind::StorageFull.into())).is_err());
    assert!(!broken.exists() && path.exists(), "an incomplete file does not stay");

    let mut csv = Vec::new();
    write_csv(&t, &mut csv).unwrap();
    let csv = String::from_utf8(csv).unwrap();
    assert!(
        csv.contains("many 8") && !csv.contains("many 7\"") && !csv.contains(r"many 7,") && !csv.contains(r"Old\Sub")
    );
}

#[test]
fn unreadable_folders_are_saved_too() {
    struct Closed(Arc<Disk>);
    impl DirectoryReader for Closed {
        fn read_dir(
            &self,
            p: &dsm_core::path::WinPath,
            c: &dyn Fn() -> bool,
            out: &mut Listing,
        ) -> Result<(), SysError> {
            if p.name() == b"Old" {
                return Err(SysError { operation: "open folder", path: p.to_string(), code: 5 });
            }
            self.0.read_dir(p, c, out)
        }
    }
    impl FileProbe for Closed {
        fn probe(&self, p: &dsm_core::path::WinPath) -> Result<FileFacts, SysError> {
            self.0.probe(p)
        }
    }
    impl VolumeProvider for Closed {
        fn volumes(&self) -> Vec<VolumeInfo> {
            self.0.volumes()
        }
        fn resolve_root(&self, p: &dsm_core::path::WinPath) -> Result<RootInfo, SysError> {
            self.0.resolve_root(p)
        }
    }
    let d = Disk::sample();
    let s = Scan::start(Arc::new(Closed(d.clone())), &[r"C:\".into()], ScanOptions::default(), CancelToken::default())
        .unwrap();
    let tree = s.tree.clone();
    s.wait().unwrap();
    let t = tree.read().unwrap();
    let mut b = Vec::new();
    saved::write(&t, &About::default(), &mut b).unwrap();
    let (_, back) = saved::read(&b[..]).unwrap();
    assert_eq!(all(&back), all(&t));
    assert_eq!((back.totals(NodeId::TOP).unread, back.skipped().len()), (1, 1));

    // What only one scan could read did not necessarily grow.
    let c = compare(&back, &scan(&d, r"C:\"), SizeMode::Allocated).unwrap();
    let old = by_name(&c, "Old");
    assert!(old.uncertain && old.difference() > 0);
}

#[test]
fn damaged_files_are_refused() {
    let mut b = Vec::new();
    saved::write(&sample(), &About::default(), &mut b).unwrap();
    assert!(saved::read(&b[..]).is_ok());
    assert!(matches!(saved::read(&b"PK\x03\x04 something"[..]), Err(SavedError::NotAScan)));
    for n in (0..b.len()).step_by(7) {
        assert!(saved::read(&b[..n]).is_err(), "cut off after {n} bytes");
    }
    // Whatever changes, reading ends with an answer and without a crash. In the compressed part,
    // the check sum notices every change that matters.
    let want = all(&sample());
    let start = 12 + u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    for i in 8..b.len() {
        let mut x = b.clone();
        x[i] ^= 1 << (i % 8);
        if let Ok((_, t)) = saved::read(&x[..]) {
            assert!(i < start || all(&t) == want, "a change at {i} of {} was not noticed", b.len());
        }
    }
}

fn by_name<'a>(c: &'a Comparison, name: &str) -> &'a Change {
    c.changes.iter().find(|x| x.name == name).unwrap_or_else(|| panic!("{name} missing"))
}

#[test]
fn comparison_shows_what_grew() {
    let d = Disk::sample();
    d.set(r"C:\Same", folder());
    d.set(r"C:\Same\x", file(5000, 60));
    d.set(r"C:\Swap", folder());
    d.set(r"C:\Swap\out", file(1 << 20, 61));
    let old = scan(&d, r"C:\");
    d.change(r"C:\Data\big.iso", |i| i.size = 80_000);
    d.set(r"C:\Data\New", folder());
    d.set(r"C:\Data\New\deep", folder());
    d.set(r"C:\Data\New\deep\film.mp4", file(5 << 20, 62));
    d.set(r"C:\Swap\in", file((1 << 20) - 4096, 63));
    {
        let mut s = d.0.lock().unwrap();
        s.items.remove(r"C:\Swap\out");
        s.items.remove(r"C:\Data\Old\a.txt");
        // Only the letter case changes.
        let i = s.items.remove(r"C:\Data\Old\Sub\b.txt").unwrap();
        s.items.insert(r"C:\Data\Old\Sub\B.TXT".into(), i);
    }
    let new = scan(&d, r"C:\");
    let c = compare(&old, &new, SizeMode::Allocated).unwrap();
    let names = |list: &[u32]| list.iter().map(|i| c.changes[*i as usize].name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&c.roots), [r"C:\"]);
    let root = &c.changes[c.roots[0] as usize];
    let total = |t: &Tree| t.totals(NodeId::TOP).allocated;
    assert_eq!((root.before, root.after), (total(&old), total(&new)));
    assert_eq!(names(&root.inside), ["Data", "Swap"], "the largest growth first, and nothing that stayed the same");
    assert_eq!(names(&by_name(&c, "Data").inside), ["New", "big.iso", "Old"]);
    let new_folder = by_name(&c, "New");
    assert_eq!((new_folder.kind, new_folder.before, new_folder.after), (Kind::New, 0, 5 << 20));
    assert_eq!(by_name(&c, "a.txt").kind, Kind::Gone);
    assert!(!c.changes.iter().any(|x| x.name.eq_ignore_ascii_case("b.txt")), "the same file in another case");
    // The sum of the parts is the whole, everywhere.
    for x in c.changes.iter().filter(|x| x.is_dir) {
        let inside: i64 = x.inside.iter().map(|i| c.changes[*i as usize].difference()).sum();
        assert_eq!(inside, x.difference(), "{}", x.path);
    }
    let files: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        files,
        [r"C:\Data\New\deep\film.mp4", r"C:\Swap\out", r"C:\Swap\in", r"C:\Data\big.iso", r"C:\Data\Old\a.txt"]
    );
    assert!(c.files.iter().all(|f| !f.uncertain) && c.only_once.is_empty() && c.other_drives.is_empty());
    let none = compare(&new, &new, SizeMode::Logical).unwrap();
    assert!(none.files.is_empty() && none.changes.len() == 1);
}

#[test]
fn parts_and_other_drives_are_compared_carefully() {
    let d = Disk::sample();
    let whole = scan(&d, r"C:\");
    d.set(r"C:\Data\Old\more", file(9000, 70));
    let part = scan(&d, r"C:\Data");
    for (a, b, sign) in [(&whole, &part, 1), (&part, &whole, -1)] {
        let c = compare(a, b, SizeMode::Logical).unwrap();
        let root = &c.changes[c.roots[0] as usize];
        assert_eq!((c.roots.len(), root.name.as_str(), root.difference()), (1, r"C:\Data", 9000 * sign));
        assert!(c.only_once.is_empty());
    }
    let other = scan(&d, r"C:\Windows");
    assert!(compare(&part, &other, SizeMode::Logical).is_none(), "nothing in common");
}

#[test]
fn many_small_changes_are_put_together() {
    let d = Disk::sample();
    let old = scan(&d, r"C:\");
    for i in 0..1200u64 {
        d.set(&format!(r"C:\Data\f{i}"), file(4096 * (i + 1), 1000 + u128::from(i)));
    }
    let c = compare(&old, &scan(&d, r"C:\"), SizeMode::Allocated).unwrap();
    let data = by_name(&c, "Data");
    assert_eq!((data.inside.len(), c.files.len()), (501, 1000));
    let rest = c.changes.iter().find(|x| matches!(x.kind, Kind::Rest(_))).unwrap();
    assert_eq!((rest.kind, rest.after), (Kind::Rest(700), 4096 * (700 * 701 / 2)));
}

#[test]
fn settings_are_remembered() {
    let f = Folder::new();
    let path = f.0.join("sub").join("settings.json");
    assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    let mut s = Settings {
        size: SizeMode::Logical,
        theme: Theme::Dark,
        zoom_percent: 120,
        exclusions: vec!["*.iso".into(), r"C:\Hry".into()],
    };
    s.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), s);
    s.zoom_percent = 9000;
    s.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap().zoom_percent, 250);
    // A file from another version may miss something or have more.
    std::fs::write(&path, r#"{"theme":"light","future":1}"#).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), Settings { theme: Theme::Light, ..Settings::default() });
    std::fs::write(&path, "{").unwrap();
    assert!(Settings::load(&path).is_err());
}
