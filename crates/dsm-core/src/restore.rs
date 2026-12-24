//! Copying files of a backup back. Existing files are never replaced, and the backup stays.

use crate::cleanup::Problem;
use crate::copy::{Copier, CopyError, CopyProgress, is_drive_lost};
use crate::log::{ActionLog, Event, Kind};
use crate::manifest::{Backup, Entry};
use crate::path::WinPath;
use crate::platform::*;
use crate::protect::Places;
use crate::scan::CancelToken;
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreTo {
    /// Where the files were.
    Original,
    /// This folder, with one folder inside for each original drive.
    Folder(WinPath),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreStop {
    Cancelled,
    NoSpace {
        drive: String,
        needed: u64,
        free: u64,
    },
    /// A drive does not exist, is full or was unplugged.
    Drive(SysError),
    Log(String),
}

#[derive(Clone, Debug, Default)]
pub struct RestoreReport {
    pub restored: u64,
    pub size: u64,
    /// The same file was there already.
    pub there: u64,
    /// Restored under a new name, because another file has the old one.
    pub renamed: Vec<WinPath>,
    pub problems: Vec<(WinPath, Problem)>,
    pub stopped: Option<RestoreStop>,
}

pub struct RestoreTools<'a> {
    pub platform: &'a dyn ScanPlatform,
    pub contents: &'a dyn ContentReader,
    pub writer: &'a dyn Writer,
    pub places: &'a Places,
}

/// Restores the items with these numbers.
pub fn restore(
    backup: &Backup,
    items: &[usize],
    to: &RestoreTo,
    tools: &RestoreTools<'_>,
    log: &mut ActionLog,
    progress: &CopyProgress,
    cancel: &CancelToken,
) -> RestoreReport {
    let mut report = RestoreReport::default();
    let folder = backup.folder.to_string();
    if let Err(e) = log.write(Kind::Restore, Event::Start, &folder, 0, String::new()) {
        report.stopped = Some(RestoreStop::Log(e.to_string()));
        return report;
    }
    let mut job = Job { backup, to, tools, copier: Copier::new(tools.writer, progress, cancel), report };
    let stopped = job.run(items).err();
    let mut report = job.report;
    report.stopped = stopped;
    let event = match &report.stopped {
        None if report.problems.is_empty() => Event::Done,
        None | Some(RestoreStop::Cancelled) => Event::Partly,
        Some(_) => Event::Failed,
    };
    let message = format!("{} restored, {} not", report.restored, report.problems.len());
    if let Err(e) = log.write(Kind::Restore, event, &folder, report.size, message) {
        report.stopped.get_or_insert(RestoreStop::Log(e.to_string()));
    }
    report
}

struct Job<'a> {
    backup: &'a Backup,
    to: &'a RestoreTo,
    tools: &'a RestoreTools<'a>,
    copier: Copier<'a>,
    report: RestoreReport,
}

impl Job<'_> {
    fn place(&self, e: &Entry) -> WinPath {
        match self.to {
            RestoreTo::Original => e.original.clone(),
            // The original name, which can differ from the name of the copy.
            RestoreTo::Folder(f) => {
                f.join(crate::manifest::place_of(&e.original).unwrap_or_else(|| e.copy.clone()).as_bytes())
            }
        }
    }

    /// The list of a backup can be changed by others, so it must not lead into Windows.
    fn is_allowed(&self, path: &WinPath) -> bool {
        !self.tools.places.is_system(path) && (self.to != &RestoreTo::Original || !self.tools.places.protects(path))
    }

    fn run(&mut self, items: &[usize]) -> Result<(), RestoreStop> {
        self.check_space(items)?;
        let backup = self.backup;
        let mut new = Vec::new();
        for e in backup.folders.iter().filter(|e| items.contains(&(e.item as usize))) {
            let to = self.place(e);
            // A folder can be protected itself, such as Documents. Then it exists anyway.
            if self.tools.places.is_system(&to) {
                self.report.problems.push((to, Problem::Protected));
                continue;
            }
            match self.copier.folder(&to) {
                Ok(true) => new.push((to, e.stamp())),
                Ok(false) => {}
                Err(e) => self.failed(to, e)?,
            }
        }
        for f in backup.files.iter().filter(|f| items.contains(&(f.entry.item as usize))) {
            if self.copier.cancel.is_cancelled() {
                return Err(RestoreStop::Cancelled);
            }
            let to = self.place(&f.entry);
            match self.file(f, &to) {
                Ok(()) => {}
                Err(CopyError::Cancelled) => return Err(RestoreStop::Cancelled),
                Err(CopyError::File(p)) => self.report.problems.push((to, p)),
                Err(CopyError::Drive(e)) => self.failed(to, e)?,
            }
            self.copier.progress.files.fetch_add(1, Relaxed);
        }
        for (path, stamp) in new.iter().rev() {
            // Not worth stopping for.
            let _ = self.copier.stamp_folder(path, stamp);
        }
        Ok(())
    }

    fn file(&mut self, f: &crate::manifest::FileEntry, to: &WinPath) -> Result<(), CopyError> {
        let copy = self.backup.path_of(&f.entry);
        let stamp = f.entry.stamp();
        let up = to.parent().filter(|_| self.is_allowed(to)).ok_or(CopyError::File(Problem::Protected))?;
        self.copier.folder(&up).map_err(CopyError::Drive)?;
        // A link on the way could lead somewhere else.
        let real = self.tools.platform.resolve_root(&up).map_err(CopyError::Drive)?.path.join(to.name());
        if !self.is_allowed(&real) {
            return Err(CopyError::File(Problem::Protected));
        }
        if self.copier.is_same(&real, f.size, f.entry.modified, &f.hash)? {
            self.report.there += 1;
            self.copier.progress.steps.fetch_add(2 * f.size, Relaxed);
            return Ok(());
        }
        let missing = |_| CopyError::File(Problem::CopyMissing);
        let mut from = self.tools.contents.open_content(&copy, Guard::Unchanged).map_err(missing)?;
        if from.facts().map_err(missing)?.logical != f.size {
            return Err(CopyError::File(Problem::CopyMissing));
        }
        let part = up.join(b"DiskSpaceMonitor-restore.part");
        let (at, _) = self.copier.file(&mut *from, f.size, Some(&f.hash), &part, &real, &stamp)?;
        self.report.restored += 1;
        self.report.size += f.size;
        if at != real {
            self.report.renamed.push(at);
        }
        Ok(())
    }

    /// Goes on after a problem with one file, but not after one with the whole drive.
    fn failed(&mut self, path: WinPath, e: SysError) -> Result<(), RestoreStop> {
        if is_drive_lost(&e) || self.tools.platform.resolve_root(&self.backup.folder).is_err() {
            return Err(RestoreStop::Drive(e));
        }
        self.report.problems.push((path, Problem::System(e)));
        Ok(())
    }

    fn check_space(&self, items: &[usize]) -> Result<(), RestoreStop> {
        let mut needed: HashMap<WinPath, u64> = HashMap::new();
        for f in self.backup.files.iter().filter(|f| items.contains(&(f.entry.item as usize))) {
            let root = match self.to {
                RestoreTo::Folder(p) => p.clone(),
                RestoreTo::Original => root_of(&f.entry.original),
            };
            // Probably the same file, which is compared later.
            if self.tools.platform.probe(&self.place(&f.entry)).is_ok_and(|x| x.logical == f.size) {
                continue;
            }
            *needed.entry(root).or_default() += f.size.next_multiple_of(4096);
        }
        for (root, needed) in needed {
            let volume = self.tools.platform.resolve_root(&root).map_err(RestoreStop::Drive)?.volume;
            if needed > volume.free {
                return Err(RestoreStop::NoSpace { drive: volume.root, needed, free: volume.free });
            }
        }
        Ok(())
    }
}

/// `C:\` or `\\server\share`.
fn root_of(path: &WinPath) -> WinPath {
    let mut at = path.clone();
    let network = path.as_bytes().starts_with(br"\\");
    while let Some(up) = at.parent() {
        if network && up.as_bytes().iter().filter(|c| **c == b'\\').count() < 3 {
            break;
        }
        at = up;
    }
    at
}
