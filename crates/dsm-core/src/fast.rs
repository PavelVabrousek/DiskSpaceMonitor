//! The fast scan: folders come from the file table of the drive instead of from Windows.

use crate::ntfs::{Builder, Geometry, Part, ROOT, Table, Volume, read_table};
use crate::path::WinPath;
use crate::platform::*;
use crate::scan::CancelToken;
use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

/// Why there is no file table. The standard scan works in all these cases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastError {
    /// The user did not agree to administrator rights.
    Declined,
    Cancelled,
    /// Not a local NTFS drive.
    NotSupported,
    System(SysError),
    /// The data cannot be right.
    Malformed(&'static str),
}

impl fmt::Display for FastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declined => f.write_str("administrator rights were not granted"),
            Self::Cancelled => f.write_str("it was cancelled"),
            Self::NotSupported => f.write_str("it works only for local NTFS drives"),
            Self::System(e) => e.fmt(f),
            Self::Malformed(what) => write!(f, "the file table could not be understood: {what}"),
        }
    }
}

impl std::error::Error for FastError {}

/// Reads the file table of a drive.
pub trait FastSource: Send + Sync {
    /// `drive` is a root such as `C:\`. Counts the records in `done`.
    fn read_table(&self, drive: &VolumeInfo, done: &AtomicU64, cancel: &CancelToken) -> Result<Table, FastError>;
}

/// True if the fast scan can work for this drive.
pub fn is_supported(v: &VolumeInfo) -> bool {
    matches!(v.kind, DriveKind::Fixed | DriveKind::Removable)
        && v.file_system.eq_ignore_ascii_case("NTFS")
        && matches!(v.root.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\'])
}

// ---- from the helper with administrator rights to the program ------------------------------

const GREETING: &[u8; 8] = b"DSMFAST1";
/// Takes the place of a length after the last block.
const END: u32 = u32::MAX;
/// Blocks are far smaller. A larger one can only be an error.
const LARGEST_BLOCK: u32 = 1 << 26;

fn lost<T>(r: std::io::Result<T>) -> Result<T, FastError> {
    r.map_err(|_| FastError::Malformed("it ended too early"))
}

/// Reads the table and writes it to `out`, block by block. Runs with administrator rights.
pub fn send_table(v: &dyn Volume, g: &Geometry, threads: usize, out: impl Write + Send) -> std::io::Result<()> {
    let out = Mutex::new(out);
    let lock = || out.lock().unwrap_or_else(PoisonError::into_inner);
    let mut result = Err(FastError::Malformed("its size"));
    if let Some(records) = g.records() {
        lock().write_all(&[&GREETING[..], &records.to_le_bytes()].concat())?;
        // If the program is gone, or does not want more, writing fails and all threads stop.
        let send = |block: &[u8], records: u64| {
            let head = [(block.len() as u32).to_le_bytes(), (records as u32).to_le_bytes()].concat();
            let mut out = lock();
            out.write_all(&head).and_then(|()| out.write_all(block)).map_err(|_| FastError::Cancelled)
        };
        result = read_table(v, g, threads, &CancelToken::default(), send);
    }
    finish(&mut *lock(), result.err().as_ref())
}

/// Tells the program that this was all, or why it could not be done.
pub fn finish(out: &mut impl Write, problem: Option<&FastError>) -> std::io::Result<()> {
    let (kind, code) = match problem {
        None => (0u32, 0),
        Some(FastError::System(e)) => (1, e.code),
        Some(FastError::NotSupported) => (2, 0),
        Some(_) => (3, 0),
    };
    out.write_all(&[END.to_le_bytes(), kind.to_le_bytes(), code.to_le_bytes()].concat())?;
    out.flush()
}

/// The other side of [`send_table`]. Trusts nothing that arrives.
pub fn receive_table(
    mut from: impl Read,
    drive: &VolumeInfo,
    done: &AtomicU64,
    cancel: &CancelToken,
) -> Result<Table, FastError> {
    let bad = FastError::Malformed;
    fn number(from: &mut impl Read) -> Result<u32, FastError> {
        let mut b = [0; 4];
        lost(from.read_exact(&mut b))?;
        Ok(u32::from_le_bytes(b))
    }
    let (mut first, mut second) = (number(&mut from)?, number(&mut from)?);
    let mut builder = None;
    if first != END {
        if [first.to_le_bytes(), second.to_le_bytes()].concat() != GREETING {
            return Err(bad("an unexpected start"));
        }
        let records = number(&mut from)?;
        // A record takes at least 512 bytes on the drive.
        if u64::from(records) > drive.total / 512 {
            return Err(bad("its size"));
        }
        builder = Some((Builder::new(records), records));
        (first, second) = (number(&mut from)?, number(&mut from)?);
    }
    let mut block = Vec::new();
    let mut seen = 0u64;
    while first != END {
        let Some((b, _)) = &mut builder else { return Err(bad("an unexpected start")) };
        if cancel.is_cancelled() {
            return Err(FastError::Cancelled);
        }
        if first > LARGEST_BLOCK {
            return Err(bad("a block that is too long"));
        }
        block.resize(first as usize, 0);
        lost(from.read_exact(&mut block))?;
        let mut rest = &block[..];
        while !rest.is_empty() {
            let part = Part::decode(&mut rest).ok_or(bad("a file that is cut off"))?;
            b.add(part).map_err(|_| bad("files that do not fit together"))?;
        }
        seen += u64::from(second);
        done.store(seen, Relaxed);
        (first, second) = (number(&mut from)?, number(&mut from)?);
    }
    let code = number(&mut from)?;
    match (second, builder) {
        (0, Some((b, records))) if seen == u64::from(records) => {
            b.finish().map_err(|_| bad("files that do not fit together"))
        }
        (1, _) => Err(FastError::System(SysError { operation: "read file table", path: drive.root.clone(), code })),
        (2, _) => Err(FastError::NotSupported),
        _ => Err(bad("some of it is missing")),
    }
}

/// Answers for one drive from its file table, and for everything else from Windows.
pub struct FastDisk {
    windows: Arc<dyn ScanPlatform>,
    drive: WinPath,
    table: Table,
    /// Folders whose parents were listed, but not yet they themselves.
    known: Mutex<HashMap<WinPath, u32>>,
}

impl FastDisk {
    pub fn new(windows: Arc<dyn ScanPlatform>, drive: &VolumeInfo, table: Table) -> Self {
        let drive = WinPath::from(drive.root.as_str());
        let known = Mutex::new(HashMap::from([(drive.clone(), ROOT)]));
        Self { windows, drive, table, known }
    }

    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<WinPath, u32>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn find(&self, path: &WinPath) -> Option<u32> {
        if let Some(n) = self.known().remove(path) {
            return Some(n);
        }
        let rest = path.as_bytes().get(self.drive.as_bytes().len()..)?;
        let mut names = rest.split(|b| *b == b'\\').filter(|n| !n.is_empty());
        names.try_fold(ROOT, |at, n| self.table.folder(at, n))
    }

    /// Asks Windows, and gets the exact sizes right away.
    fn ask_windows(&self, path: &WinPath, stop: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        let first = out.entries.len();
        let r = self.windows.read_dir(path, stop, out);
        for i in first..out.entries.len() {
            let e = &out.entries[i];
            let special =
                e.attributes & (ATTR_SPARSE | ATTR_COMPRESSED) != 0 || e.allocated == 0 && e.logical >= SMALLEST_HIDDEN;
            if special
                && !(e.is_dir() || e.is_link() || e.is_cloud_only() || stop())
                && let Ok(f) = self.windows.probe(&path.join(out.name(e)))
            {
                (out.entries[i].logical, out.entries[i].allocated) = (f.logical, f.allocated);
            }
        }
        r
    }
}

impl DirectoryReader for FastDisk {
    fn read_dir(&self, path: &WinPath, stop: &dyn Fn() -> bool, out: &mut Listing) -> Result<(), SysError> {
        let folder = if path.is_within(&self.drive) { self.find(path) } else { None };
        let Some(folder) = folder else { return self.windows.read_dir(path, stop, out) };
        if self.table.needs_windows(folder) {
            let first = (out.names.len(), out.entries.len());
            if self.ask_windows(path, stop, out).is_ok() {
                return Ok(());
            }
            // The table knows more than nothing.
            out.names.truncate(first.0);
            out.entries.truncate(first.1);
        }
        let mut sub = Vec::new();
        self.table.list(folder, out, &mut sub);
        self.known().extend(sub.into_iter().map(|(name, n)| (path.join(&name), n)));
        Ok(())
    }

    fn has_exact_sizes(&self, path: &WinPath) -> bool {
        path.is_within(&self.drive)
    }
}

impl FileProbe for FastDisk {
    fn probe(&self, path: &WinPath) -> Result<FileFacts, SysError> {
        self.windows.probe(path)
    }
}

impl VolumeProvider for FastDisk {
    fn volumes(&self) -> Vec<VolumeInfo> {
        self.windows.volumes()
    }
    fn resolve_root(&self, path: &WinPath) -> Result<RootInfo, SysError> {
        self.windows.resolve_root(path)
    }
}
