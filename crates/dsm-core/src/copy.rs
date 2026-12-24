//! Copying one file so that the copy is proven to be the same as the original.

use crate::cleanup::Problem;
use crate::duplicates::{ContentHash, hash_all};
use crate::path::WinPath;
use crate::platform::*;
use crate::scan::CancelToken;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// FAT keeps modified times in steps of two seconds.
const TIME_STEP: u64 = 2 * 10_000_000;
const BUFFER: usize = 1 << 20;

#[derive(Debug, Default)]
pub struct CopyProgress {
    pub files: AtomicU64,
    /// Every byte counts twice: when it is copied, and when it is read back.
    pub steps: AtomicU64,
}

#[derive(Debug)]
pub(crate) enum CopyError {
    /// The original cannot be read, or this one file cannot be copied.
    File(Problem),
    /// The destination does not work.
    Drive(SysError),
    Cancelled,
}

/// True if a file with these facts can still be the one that was written with this time.
pub(crate) fn same_age(a: i64, b: i64) -> bool {
    a.abs_diff(b) <= TIME_STEP
}

/// True if the error is about the whole drive, so other files would fail as well.
pub(crate) fn is_drive_lost(e: &SysError) -> bool {
    // Write protected, not ready, full (two codes), device errors, unplugged.
    matches!(e.code, 19 | 21 | 39 | 112 | 31 | 433 | 1117 | 1167)
}

pub(crate) struct Copier<'a> {
    writer: &'a dyn Writer,
    pub progress: &'a CopyProgress,
    pub cancel: &'a CancelToken,
    /// Folders that are known to exist.
    folders: HashSet<WinPath>,
    buf: Vec<u8>,
}

impl<'a> Copier<'a> {
    pub fn new(writer: &'a dyn Writer, progress: &'a CopyProgress, cancel: &'a CancelToken) -> Self {
        Self { writer, progress, cancel, folders: HashSet::new(), buf: Vec::new() }
    }

    /// Creates a folder and those around it. Returns true if this one is new.
    pub fn folder(&mut self, path: &WinPath) -> Result<bool, SysError> {
        if self.folders.contains(path) {
            return Ok(false);
        }
        let new = match self.writer.create_folder(path) {
            // 3: the folder around it is missing.
            Err(e) if matches!(e.code, 2 | 3) => {
                let Some(up) = path.parent() else { return Err(e) };
                self.folder(&up)?;
                self.writer.create_folder(path)?
            }
            r => r?,
        };
        self.folders.insert(path.clone());
        Ok(new)
    }

    pub fn stamp_folder(&self, path: &WinPath, stamp: &Stamp) -> Result<(), SysError> {
        self.writer.stamp_folder(path, stamp)
    }

    /// Reads everything and returns its hash.
    pub fn hash(&mut self, f: &mut dyn OpenContent, size: u64) -> Result<ContentHash, CopyError> {
        let (cancel, steps) = (self.cancel, &self.progress.steps);
        let tick = |n| {
            steps.fetch_add(n, Relaxed);
            !cancel.is_cancelled()
        };
        let r = hash_all(f, size, tick, &mut self.buf);
        if cancel.is_cancelled() { Err(CopyError::Cancelled) } else { r.map_err(CopyError::File) }
    }

    /// Copies `from` to `to`, or to a name with a number if that exists. Returns the final
    /// place and the hash. The copy gets its name only after it was read back from the drive
    /// and found equal. `known` is the hash that the original must have.
    pub fn file(
        &mut self,
        from: &mut dyn OpenContent,
        size: u64,
        known: Option<&ContentHash>,
        part: &WinPath,
        to: &WinPath,
        stamp: &Stamp,
    ) -> Result<(WinPath, ContentHash), CopyError> {
        let mut new = self.writer.create_part(part).map_err(CopyError::Drive)?;
        let mut hasher = blake3::Hasher::new();
        self.buf.resize(BUFFER, 0);
        let mut at = 0;
        while at < size {
            if self.cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            let want = usize::try_from(size - at).unwrap_or(BUFFER).min(BUFFER);
            let n = from.read_at(at, &mut self.buf[..want]).map_err(|e| CopyError::File(e.into()))?;
            let Some(data) = self.buf.get(..n).filter(|d| !d.is_empty()) else {
                return Err(CopyError::File(Problem::Changed));
            };
            hasher.update(data);
            new.write(data).map_err(CopyError::Drive)?;
            at += n as u64;
            self.progress.steps.fetch_add(n as u64, Relaxed);
        }
        let hash = *hasher.finalize().as_bytes();
        if known.is_some_and(|k| *k != hash) {
            return Err(CopyError::File(Problem::BadCopy));
        }
        let mut written = new.finish().map_err(CopyError::Drive)?;
        let there = written.facts().map_err(CopyError::Drive)?.logical;
        let read = self.hash(&mut *written, size).map_err(|e| match e {
            // A drive that cannot return what it just took is no place for a backup.
            CopyError::File(Problem::System(e)) => CopyError::Drive(e),
            CopyError::File(_) => CopyError::File(Problem::BadCopy),
            e => e,
        })?;
        if there != size || read != hash {
            return Err(CopyError::File(Problem::BadCopy));
        }
        for n in 1..1000 {
            let name = if n == 1 { to.clone() } else { numbered(to, n) };
            match written.keep_as(&name, stamp) {
                Ok(()) => return Ok((name, hash)),
                Err(e) if is_taken(&e) => {
                    if self.is_same(&name, size, stamp.modified, &hash)? {
                        return Ok((name, hash));
                    }
                }
                Err(e) => return Err(CopyError::Drive(e)),
            }
        }
        Err(CopyError::File(Problem::System(SysError { operation: "name the copy", path: to.to_string(), code: 183 })))
    }

    /// True if the file is already there with the same time and contents, for example because
    /// the app stopped right before it could note that.
    pub fn is_same(&mut self, path: &WinPath, size: u64, time: i64, hash: &ContentHash) -> Result<bool, CopyError> {
        let Ok(mut f) = self.writer.open_direct(path) else { return Ok(false) };
        let steps = self.progress.steps.load(Relaxed);
        let same = f.facts().is_ok_and(|x| x.logical == size && same_age(x.modified, time))
            && match self.hash(&mut *f, size) {
                Ok(h) => h == *hash,
                Err(CopyError::Cancelled) => return Err(CopyError::Cancelled),
                Err(_) => false,
            };
        // This was no planned work.
        self.progress.steps.store(steps, Relaxed);
        Ok(same)
    }
}

/// `a.txt` becomes `a (2).txt`.
pub(crate) fn numbered(path: &WinPath, n: u32) -> WinPath {
    let name = path.name();
    let dot = name.iter().rposition(|c| *c == b'.').filter(|d| *d > 0).unwrap_or(name.len());
    let start = path.as_bytes().len() - name.len();
    let (stem, ending) = name.split_at(dot);
    let number = format!(" ({n})");
    WinPath::from_bytes([&path.as_bytes()[..start], stem, number.as_bytes(), ending].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (p, q) in
            [(r"C:\a.b\c.txt", r"C:\a.b\c (2).txt"), (r"C:\a.b\c", r"C:\a.b\c (2)"), (r"C:\.git", r"C:\.git (2)")]
        {
            assert_eq!(numbered(&p.into(), 2), q.into());
        }
    }
}
