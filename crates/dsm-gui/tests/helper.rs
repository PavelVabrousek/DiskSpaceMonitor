//! The fast scan with the real program as its helper. Runs only on the test computers of
//! GitHub, which have administrator rights. Elsewhere Windows would ask the user.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use dsm_core::fast::{FastDisk, FastError};
use dsm_core::platform::*;
use dsm_core::scan::CancelToken;
use dsm_windows::{FileTables, Windows};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_DiskSpaceMonitor");

#[test]
fn the_helper_sends_the_file_table() {
    if std::env::var_os("CI").is_none() {
        return;
    }
    let tables = FileTables { helper: Some(PROGRAM.into()) };
    let drive = Windows.resolve_root(&r"C:\".into()).unwrap().volume;
    let done = AtomicU64::new(0);
    let start = Instant::now();
    let table = tables.ask_helper(&drive, &done, &CancelToken::default()).unwrap();
    let count = done.load(Ordering::Relaxed);
    println!("{count} records in {:.1} s", start.elapsed().as_secs_f64());
    assert!(count > 100_000);
    let disk = FastDisk::new(Arc::new(Windows), &drive, table);
    let mut l = Listing::default();
    disk.read_dir(&r"C:\Windows".into(), &|| false, &mut l).unwrap();
    assert!(l.entries.iter().any(|e| l.name(e) == b"explorer.exe" && e.logical > 100_000));

    // Stopping in the middle ends both sides.
    let (cancel, done) = (CancelToken::default(), AtomicU64::new(0));
    let result = std::thread::scope(|s| {
        let work = s.spawn(|| tables.ask_helper(&drive, &done, &cancel).map(|_| ()));
        while done.load(Ordering::Relaxed) == 0 && !work.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        cancel.cancel();
        work.join().unwrap()
    });
    assert_eq!(result, Err(FastError::Cancelled));

    // A program that is no helper ends without an answer.
    let other = FileTables { helper: Some(r"C:\Windows\System32\whoami.exe".into()) };
    let result = other.ask_helper(&drive, &AtomicU64::new(0), &CancelToken::default()).map(|_| ());
    assert_eq!(result, Err(FastError::Malformed("the helper ended")));
}

#[test]
fn the_helper_refuses_anything_unexpected() {
    let id = "0".repeat(32);
    let own = std::process::id().to_string();
    for args in [&[][..], &["x", "C", &own], &[&id, "C:", &own], &[&id, "C", "me"], &[&id, "C", &own]] {
        // No pipe has this name, so even the right form ends at once, without a window.
        let mut p = Command::new(PROGRAM).arg("--read-file-table").args(args).spawn().unwrap();
        let start = Instant::now();
        let end = loop {
            if let Some(s) = p.try_wait().unwrap() {
                break s;
            }
            if start.elapsed() > Duration::from_secs(20) {
                p.kill().unwrap();
                panic!("still running with {args:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(end.code(), Some(1), "{args:?}");
    }
}
