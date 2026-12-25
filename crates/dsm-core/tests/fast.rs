//! The fast scan on a file table in memory, compared with the standard scan.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod common;

use common::table::{Entry, Image};
use common::{Disk, Item};
use dsm_core::fast::{FastDisk, FastError, finish, receive_table};
use dsm_core::ntfs::ROOT;
use dsm_core::path::WinPath;
use dsm_core::platform::*;
use dsm_core::scan::{CancelToken, Scan, ScanOptions};
use dsm_core::tree::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn drive(d: &Disk) -> VolumeInfo {
    d.resolve_root(&r"C:\".into()).unwrap().volume
}

/// The file table of the disk.
fn image(d: &Disk) -> Image {
    let mut image = Image::new();
    let mut numbers = HashMap::from([("C:".to_owned(), ROOT)]);
    for (path, i) in &d.0.lock().unwrap().items {
        let (folder, name) = path.rsplit_once('\\').unwrap();
        let e = Entry {
            is_dir: i.attributes & ATTR_DIRECTORY != 0,
            attributes: i.attributes & !ATTR_DIRECTORY,
            tag: i.tag,
            size: i.size,
            allocated: i.size.next_multiple_of(4096),
            modified: i.modified,
        };
        let n = image.add(numbers[folder], name, e);
        numbers.insert(path.clone(), n);
    }
    image
}

fn list(platform: Arc<dyn ScanPlatform>, from: &str) -> Vec<(String, u64, u64, u32, i64, u8)> {
    let s = Scan::start(platform, &[from.into()], ScanOptions::default(), CancelToken::default()).unwrap();
    let tree = s.tree.clone();
    s.wait().unwrap();
    let t = tree.read().unwrap();
    let mut v: Vec<_> = t
        .descendants(NodeId::TOP)
        .map(|n| {
            let size = |m| t.size(n, m);
            let flags = u8::from(t.has(n, flag::DIR)) | u8::from(t.has(n, flag::LINK)) << 1;
            (
                t.path(n).to_string(),
                size(SizeMode::Logical),
                size(SizeMode::Allocated),
                t.attributes(n),
                t.modified(n),
                flags,
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn both_scans_show_the_same() {
    let d = Disk::sample();
    d.set(r"C:\Data\Žluťoučký kůň 😀", Item { attributes: ATTR_DIRECTORY, ..Default::default() });
    d.set(
        r"C:\Data\Žluťoučký kůň 😀\úpěl.txt",
        Item { size: 12345, id: 90, modified: 99, links: 1, ..Default::default() },
    );
    let link = Item { attributes: ATTR_DIRECTORY | ATTR_REPARSE, tag: 0xA000_0003, id: 91, ..Default::default() };
    d.set(r"C:\Data\link", link);
    for i in 0..300 {
        d.set(
            &format!(r"C:\Data\Old\many {i}"),
            Item { size: i * 100, id: 100 + u128::from(i), links: 1, ..Default::default() },
        );
    }
    let drive = drive(&d);
    let fast = || Arc::new(FastDisk::new(d.clone(), &drive, image(&d).table(&drive).unwrap()));
    let want = list(d.clone(), r"C:\");
    assert!(want.len() > 310);
    assert_eq!(list(fast(), r"C:\"), want);
    // Starting in a folder finds the way from the root.
    assert_eq!(list(fast(), r"C:\Data\Old"), list(d.clone(), r"C:\Data\Old"));
}

#[test]
fn cloud_folders_are_asked_from_windows() {
    let d = Disk::sample();
    let image = image(&d);
    let drive = drive(&d);
    let mut tagged = image;
    let cloud = tagged.add(
        ROOT,
        "Cloud",
        Entry { is_dir: true, attributes: ATTR_REPARSE, tag: 0x9000_601A, ..Default::default() },
    );
    tagged.add(cloud, "only in the table", Entry { size: 1, ..Default::default() });
    let fast = FastDisk::new(d.clone(), &drive, tagged.table(&drive).unwrap());
    let read = |path: &str| {
        let mut l = Listing::default();
        fast.read_dir(&path.into(), &|| false, &mut l).unwrap();
        l.entries.iter().map(|e| String::from_utf8_lossy(l.name(e)).into_owned()).collect::<Vec<_>>()
    };
    // Windows does not know this folder here, so the table has to do.
    assert_eq!(read(r"C:\Cloud"), ["only in the table"]);
    d.set(r"C:\Cloud", Item { attributes: ATTR_DIRECTORY, ..Default::default() });
    d.set(r"C:\Cloud\from Windows", Item { size: 5, ..Default::default() });
    assert_eq!(read(r"C:\Cloud"), ["from Windows"]);
}

#[test]
fn a_damaged_record_is_left_out() {
    let d = Disk::sample();
    let drive = drive(&d);
    let mut i = image(&d);
    let n = i.add(ROOT, "half written", Entry { size: 1, ..Default::default() });
    i.damage(n);
    let fast = FastDisk::new(d.clone(), &drive, i.table(&drive).unwrap());
    assert_eq!(list(Arc::new(fast), r"C:\"), list(d, r"C:\"));
}

#[test]
fn nothing_that_arrives_is_trusted() {
    let d = Disk::sample();
    let drive = drive(&d);
    let done = AtomicU64::new(0);
    let sent = image(&d).sent();
    let get = |b: &[u8]| receive_table(b, &drive, &done, &CancelToken::default()).map(|_| ());
    assert_eq!(get(&sent), Ok(()));
    assert_eq!(done.load(Ordering::Relaxed), 32);
    let malformed = |b: &[u8]| matches!(get(b), Err(FastError::Malformed(_)));
    for n in 0..sent.len() {
        assert!(malformed(&sent[..n]), "cut off after {n} bytes");
    }
    let with = |at: usize, new: &[u8]| {
        let mut b = sent.clone();
        b[at..at + new.len()].copy_from_slice(new);
        b
    };
    assert!(malformed(&with(0, b"X")), "another greeting");
    assert!(malformed(&with(8, &[0xFF; 4])), "more files than the drive can hold");
    assert!(malformed(&with(8, &[31])), "fewer records than were sent");
    assert!(malformed(&with(12, &[0xFE, 0xFF, 0xFF, 0xFF])), "a huge block");
    // Whatever changes on the way, it ends with an answer.
    let mut x = 1u32;
    for _ in 0..20_000 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let _ = get(&with((x >> 8) as usize % (sent.len() - 1), &[x as u8, (x >> 4) as u8]));
    }

    let error = SysError { operation: "read file table", path: r"C:\".into(), code: 21 };
    for (e, want) in [
        (FastError::System(SysError { path: "from the helper".into(), ..error.clone() }), FastError::System(error)),
        (FastError::NotSupported, FastError::NotSupported),
    ] {
        let mut b = Vec::new();
        finish(&mut b, Some(&e)).unwrap();
        assert_eq!(get(&b), Err(want));
    }
    let mut b = Vec::new();
    finish(&mut b, None).unwrap();
    assert!(malformed(&b), "done without any files");
    let stop = CancelToken::default();
    stop.cancel();
    assert_eq!(receive_table(&sent[..], &drive, &done, &stop).map(|_| ()), Err(FastError::Cancelled));
}

#[test]
fn other_drives_are_read_in_the_standard_way() {
    let d = Disk::sample();
    let drive = drive(&d);
    let fast = FastDisk::new(d.clone(), &drive, image(&d).table(&drive).unwrap());
    d.set(r"D:\file", Item { size: 5, ..Default::default() });
    let mut l = Listing::default();
    fast.read_dir(&WinPath::from(r"D:\"), &|| false, &mut l).unwrap();
    assert_eq!((l.entries.len(), fast.has_exact_sizes(&r"D:\file".into())), (1, false));
    assert!(fast.has_exact_sizes(&r"C:\Data".into()));
}
