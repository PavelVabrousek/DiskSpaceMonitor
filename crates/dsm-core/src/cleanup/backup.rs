//! Copying items of a reviewed plan to another drive, and removing the originals only after
//! every copy was read back and found equal.
//!
//! [`prepare`] checks the destination, [`BackupPlan::approve`] needs the figures the user saw,
//! and [`back_up`] works item by item. An original goes the same way as in every cleanup, with
//! the same checks, after its copies were confirmed.

use super::*;
use crate::copy::{Copier, CopyError, CopyProgress, is_drive_lost, numbered, same_age};
use crate::export::format_time;
pub use crate::manifest::After;
use crate::manifest::{self, Backup, FOLDER_PREFIX, FileEntry, Line, ManifestWriter, place_of};
use std::collections::hash_map::Entry;

/// Where to put the copies.
#[derive(Clone, Debug)]
pub enum Target {
    /// A new folder is created in this one.
    New(WinPath),
    /// Goes on with a backup that was interrupted.
    Continue(Backup),
}

impl Target {
    pub fn folder(&self) -> &WinPath {
        match self {
            Self::New(f) => f,
            Self::Continue(b) => &b.folder,
        }
    }
}

/// Why a backup cannot start there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    InsideSource,
    /// A Windows folder or a drive that cannot be written.
    NotSuitable,
    NoSpace {
        needed: u64,
        free: u64,
    },
    /// The file system cannot hold these files.
    TooLarge(Vec<WinPath>),
    NothingToDo,
    System(SysError),
}

/// Figures shown to the user. An approval must repeat them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    pub items: usize,
    pub files: u64,
    pub size: u64,
}

/// A backup that can start.
#[derive(Clone, Debug)]
pub struct BackupPlan {
    items: Vec<PlanItem>,
    target: Target,
    pub volume: VolumeInfo,
    pub load: Load,
    /// The copies would be on the same disk as an original, so they do not help if it fails.
    pub same_disk: bool,
    /// Files whose copies will no longer be encrypted.
    pub encrypted: u64,
}

struct Source<'p> {
    path: &'p WinPath,
    expected: &'p Expected,
    size: u64,
}

/// The item itself and everything inside. Folders come before their contents.
fn sources(i: &PlanItem) -> impl DoubleEndedIterator<Item = Source<'_>> {
    let first = Source { path: &i.path, expected: &i.expected, size: if i.is_dir { 0 } else { i.logical } };
    std::iter::once(first).chain(i.inside.iter().map(|x| Source { path: &x.path, expected: &x.expected, size: x.size }))
}

impl Source<'_> {
    fn is_file(&self) -> bool {
        !self.expected.is_dir && !self.expected.is_link
    }
}

/// Checks the destination for all items without a problem.
pub fn prepare(plan: &ReviewedPlan, target: Target, tools: &Tools<'_>) -> Result<BackupPlan, Refusal> {
    let items: Vec<PlanItem> = plan.items.iter().filter(|i| i.problem.is_none()).cloned().collect();
    if items.is_empty() {
        return Err(Refusal::NothingToDo);
    }
    let root = tools.platform.resolve_root(target.folder()).map_err(Refusal::System)?;
    let volume = root.volume;
    if volume.kind == DriveKind::Optical || tools.places.is_system(&root.path) {
        return Err(Refusal::NotSuitable);
    }
    let mut same_disk = false;
    for i in &items {
        let real = tools.remover.hold(&i.path, Purpose::Look).map(|h| h.facts().real_path.clone()).ok();
        let real = real.as_ref().unwrap_or(&i.path);
        if root.path.is_within(real) || root.path.is_within(&i.path) {
            return Err(Refusal::InsideSource);
        }
        let from = real.parent().and_then(|p| tools.platform.resolve_root(&p).ok());
        same_disk |= from.is_some_and(|f| f.volume.shares_disk_with(&volume));
    }
    let old = known_files(&target);
    let step = volume.cluster.max(4096);
    // Room for the manifest and for folders the file system has to extend.
    let mut needed = 1 << 20;
    let mut load = Load { items: items.len(), ..Default::default() };
    let mut too_large = Vec::new();
    for s in items.iter().flat_map(sources) {
        needed += 1000;
        if !s.is_file() {
            needed += step;
            continue;
        }
        load.files += 1;
        load.size += s.size;
        if old.get(s.path).is_some_and(|f| f.size == s.size) {
            continue;
        }
        needed += s.size.next_multiple_of(step);
        if volume.largest_file().is_some_and(|l| s.size > l) {
            too_large.push(s.path.clone());
        }
    }
    if !too_large.is_empty() {
        return Err(Refusal::TooLarge(too_large));
    }
    if needed > volume.free {
        return Err(Refusal::NoSpace { needed, free: volume.free });
    }
    let encrypted = items.iter().map(|i| i.encrypted).sum();
    // From here on use the true location, so a link cannot change the destination.
    let target = match target {
        Target::New(_) => Target::New(root.path),
        Target::Continue(b) => Target::Continue(Backup { folder: root.path, ..b }),
    };
    Ok(BackupPlan { items, target, volume, load, same_disk, encrypted })
}

fn known_files(t: &Target) -> HashMap<WinPath, FileEntry> {
    match t {
        Target::New(_) => HashMap::new(),
        Target::Continue(b) => b.files.iter().map(|f| (f.entry.original.clone(), f.clone())).collect(),
    }
}

impl BackupPlan {
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// `seen` are the figures the user agreed to.
    pub fn approve(self, after: After, seen: Load) -> Option<ApprovedBackup> {
        (seen == self.load).then_some(ApprovedBackup { plan: self, after })
    }
}

/// The user agreed to this backup.
#[derive(Debug)]
pub struct ApprovedBackup {
    plan: BackupPlan,
    after: After,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupOutcome {
    /// Copied and checked. The original stays, as the user chose.
    Copied,
    /// Copied and checked, and the original was removed.
    Moved,
    /// The original stays for these reasons. Other files of the item may be in the backup.
    Stayed(Vec<(WinPath, Problem)>),
    /// Everything was copied, but only a part of the original could be removed.
    Partly(Vec<(WinPath, Problem)>),
}

#[derive(Clone, Debug)]
pub struct BackupResult {
    pub path: WinPath,
    pub files: u64,
    pub allocated: u64,
    pub outcome: BackupOutcome,
}

/// Why a backup ended early.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    /// The destination is full, was unplugged or does not work.
    Drive(SysError),
    Log(String),
}

#[derive(Clone, Debug)]
pub struct BackupReport {
    /// `None` if it could not even be created.
    pub folder: Option<WinPath>,
    pub after: After,
    pub results: Vec<BackupResult>,
    /// Items that were not finished. Their originals are all there.
    pub not_finished: usize,
    pub stopped: Option<Stop>,
    /// Change in free space on the drives of the originals.
    pub free_change: i64,
}

/// Copies the items one by one. Whatever happens, an original is only removed after all its
/// copies were checked. `now` names the new folder.
pub fn back_up(
    approved: ApprovedBackup,
    tools: &Tools<'_>,
    writer: &dyn Writer,
    log: &mut ActionLog,
    progress: &CopyProgress,
    cancel: &CancelToken,
    now: i64,
) -> BackupReport {
    let ApprovedBackup { plan, after } = approved;
    let mut report =
        BackupReport { folder: None, after, results: Vec::new(), not_finished: 0, stopped: None, free_change: 0 };
    let before = free_on(&plan.items, tools);
    let name = plan.target.folder().to_string();
    let line = |log: &mut ActionLog, folder: &str, event, message| {
        log.write(Kind::Backup, event, folder, plan.load.size, message).map_err(|e| Stop::Log(e.to_string()))
    };
    let mut work = || -> Result<(), Stop> {
        let mut job = Job::start(&plan, after, tools, writer, progress, cancel, now)?;
        report.folder = Some(job.folder.clone());
        line(log, &job.folder.to_string(), Event::Start, String::new())?;
        for i in &plan.items {
            let result = job.item(i, log);
            if result.is_err() {
                // What was copied so far does not have to be copied again. If the drive is
                // gone, continuing finds those files anyway.
                let _ = job.manifest.flush();
            }
            let (outcome, log_failed) = result?;
            report.results.push(BackupResult { path: i.path.clone(), files: i.files, allocated: i.allocated, outcome });
            if log_failed {
                return Err(Stop::Log(String::new()));
            }
        }
        job.manifest.flush().map_err(Stop::Drive)
    };
    report.stopped = work().err();
    let (event, message) = match &report.stopped {
        None => (Event::Done, String::new()),
        Some(Stop::Cancelled) => (Event::Partly, "stopped by the user".into()),
        Some(Stop::Drive(e)) => (Event::Failed, e.to_string()),
        Some(Stop::Log(e)) => (Event::Failed, e.clone()),
    };
    let folder = report.folder.as_ref().map_or(name, ToString::to_string);
    if let Err(e) = line(log, &folder, event, message) {
        report.stopped.get_or_insert(e);
    }
    report.not_finished = plan.items.len() - report.results.len();
    report.free_change = free_on(&plan.items, tools) - before;
    report
}

struct Job<'a> {
    tools: &'a Tools<'a>,
    after: After,
    folder: WinPath,
    part: WinPath,
    copier: Copier<'a>,
    manifest: ManifestWriter<'a>,
    /// Files from an earlier attempt.
    old: HashMap<WinPath, FileEntry>,
    /// Of the items in the manifest.
    numbers: HashMap<WinPath, u32>,
}

impl<'a> Job<'a> {
    fn start(
        plan: &BackupPlan,
        after: After,
        tools: &'a Tools<'a>,
        writer: &'a dyn Writer,
        progress: &'a CopyProgress,
        cancel: &'a CancelToken,
        now: i64,
    ) -> Result<Self, Stop> {
        let (folder, again) = match &plan.target {
            Target::Continue(b) => (b.folder.clone(), true),
            Target::New(base) => (new_folder(writer, base, now).map_err(Stop::Drive)?, false),
        };
        let mut manifest = ManifestWriter::new(writer, &folder, again);
        manifest.start(now, after).map_err(Stop::Drive)?;
        let items = match &plan.target {
            Target::Continue(b) => &b.items[..],
            Target::New(_) => &[],
        };
        let mut numbers: HashMap<WinPath, u32> = items.iter().zip(0..).map(|(i, n)| (i.path.clone(), n)).collect();
        let mut next = items.len() as u32;
        // All of them now, so an interrupted backup knows what is left.
        for i in &plan.items {
            if let Entry::Vacant(v) = numbers.entry(i.path.clone()) {
                let number = *v.insert(next);
                next += 1;
                manifest.push(&Line::Item { number, path: i.path.clone() }).map_err(Stop::Drive)?;
            }
        }
        manifest.flush().map_err(Stop::Drive)?;
        Ok(Self {
            tools,
            after,
            part: folder.join(b"unfinished.part"),
            folder,
            copier: Copier::new(writer, progress, cancel),
            manifest,
            old: known_files(&plan.target),
            numbers,
        })
    }

    /// The second value is true if nothing else may be removed, because the log failed.
    fn item(&mut self, i: &PlanItem, log: &mut ActionLog) -> Result<(BackupOutcome, bool), Stop> {
        let number = self.numbers.get(&i.path).copied().unwrap_or(u32::MAX);
        let mut problems = Vec::new();
        let mut copies = Vec::new();
        for s in sources(i) {
            if self.copier.cancel.is_cancelled() {
                return Err(Stop::Cancelled);
            }
            match self.source(&s, number) {
                Ok(Some(f)) => copies.push(f),
                Ok(None) => {}
                Err(CopyError::File(p)) => problems.push((s.path.clone(), p)),
                Err(CopyError::Cancelled) => return Err(Stop::Cancelled),
                Err(CopyError::Drive(e)) if self.is_lost(&e) => return Err(Stop::Drive(e)),
                Err(CopyError::Drive(e)) => problems.push((s.path.clone(), Problem::System(e))),
            }
            self.copier.progress.files.fetch_add(u64::from(s.is_file()), Relaxed);
        }
        self.stamp_folders(i);
        self.manifest.flush().map_err(Stop::Drive)?;
        if self.after == After::Keep {
            // Only what a removal would lose, so it is no reason to complain here.
            problems.retain(|(_, p)| !matches!(p, Problem::ExtraData | Problem::LinkNotCopied));
        }
        if !problems.is_empty() {
            return Ok((BackupOutcome::Stayed(problems), false));
        }
        let method = match self.after {
            After::Keep => {
                self.manifest.push(&Line::Done { item: number }).map_err(Stop::Drive)?;
                return Ok((BackupOutcome::Copied, false));
            }
            After::Recycle => Method::Recycle,
            After::Delete => Method::Delete,
        };
        if let Some(lost) = copies.iter().find(|f| !self.is_there(f)) {
            // Tells a missing drive from a single missing file.
            self.tools.platform.resolve_root(&self.folder).map_err(Stop::Drive)?;
            let stayed = vec![(lost.entry.original.clone(), Problem::CopyMissing)];
            return Ok((BackupOutcome::Stayed(stayed), false));
        }
        let (outcome, log_failed) = remove_and_log(i, method, self.tools, log);
        let outcome = match outcome {
            Outcome::Removed => BackupOutcome::Moved,
            Outcome::Partly(left) => BackupOutcome::Partly(left),
            Outcome::Skipped(p) => return Ok((BackupOutcome::Stayed(vec![(i.path.clone(), p)]), log_failed)),
        };
        if outcome == BackupOutcome::Moved {
            self.manifest.push(&Line::Done { item: number }).map_err(Stop::Drive)?;
        }
        Ok((outcome, log_failed))
    }

    /// Copies one file or creates one folder.
    fn source(&mut self, s: &Source<'_>, item: u32) -> Result<Option<FileEntry>, CopyError> {
        let file = |e: SysError| CopyError::File(e.into());
        if s.expected.is_link {
            return Err(CopyError::File(Problem::LinkNotCopied));
        }
        let place = place_of(s.path).ok_or(CopyError::File(Problem::Protected))?;
        let to = self.folder.join(place.as_bytes());
        let held = self.tools.remover.hold(s.path, Purpose::Look).map_err(file)?;
        if !s.expected.fits(held.facts()) {
            return Err(CopyError::File(Problem::Changed));
        }
        let stamp = held.facts().stamp();
        if s.expected.is_dir {
            self.copier.folder(&to).map_err(CopyError::Drive)?;
            let entry = manifest::Entry::new(item, s.path.clone(), place, &stamp);
            self.manifest.push(&Line::Folder(entry)).map_err(CopyError::Drive)?;
            return Ok(None);
        }
        // Nobody can write to the original while it is read.
        let mut from = self.tools.contents.open_content(s.path, Guard::Unchanged).map_err(file)?;
        let facts = from.facts().map_err(file)?;
        if !s.expected.matches(false, false, facts.logical, facts.modified, facts.file_id) {
            return Err(CopyError::File(Problem::Changed));
        }
        let extra = self.after != After::Keep && from.has_extra_data().map_err(file)?;
        let entry = match self.earlier(s.path, &facts)? {
            Some(f) => f,
            None => {
                if let Some(up) = to.parent() {
                    self.copier.folder(&up).map_err(CopyError::Drive)?;
                }
                let (at, hash) = self.copier.file(&mut *from, facts.logical, None, &self.part, &to, &stamp)?;
                let inside = at.as_bytes().get(self.folder.join(b"x").as_bytes().len() - 1..).unwrap_or_default();
                let entry = manifest::Entry::new(item, s.path.clone(), WinPath::from_bytes(inside.to_vec()), &stamp);
                let f = FileEntry { entry, size: facts.logical, hash };
                self.manifest.push(&Line::File(f.clone())).map_err(CopyError::Drive)?;
                f
            }
        };
        if extra { Err(CopyError::File(Problem::ExtraData)) } else { Ok(Some(entry)) }
    }

    /// The copy of an earlier attempt, if it is still good. It is read again, because an
    /// interruption can damage what was written shortly before.
    fn earlier(&mut self, original: &WinPath, facts: &ContentFacts) -> Result<Option<FileEntry>, CopyError> {
        let Some(f) = self.old.remove(original) else { return Ok(None) };
        if f.size != facts.logical || f.entry.modified != facts.modified {
            return Ok(None);
        }
        let path = self.folder.join(f.entry.copy.as_bytes());
        if !self.copier.is_same(&path, f.size, f.entry.modified, &f.hash)? {
            return Ok(None);
        }
        self.copier.progress.steps.fetch_add(2 * f.size, Relaxed);
        Ok(Some(f))
    }

    fn is_there(&self, f: &FileEntry) -> bool {
        let path = self.folder.join(f.entry.copy.as_bytes());
        let facts = self.tools.contents.open_content(&path, Guard::None).and_then(|o| o.facts());
        facts.is_ok_and(|x| x.logical == f.size && same_age(x.modified, f.entry.modified))
    }

    /// Writing into a folder changes its time, so this comes last, from the inside out.
    fn stamp_folders(&self, i: &PlanItem) {
        for s in sources(i).rev().filter(|s| s.expected.is_dir && !s.expected.is_link) {
            if let Some(place) = place_of(s.path)
                && let Ok(h) = self.tools.remover.hold(s.path, Purpose::Look)
            {
                // The time of a folder is not worth stopping for. The manifest has it too.
                let _ = self.copier.stamp_folder(&self.folder.join(place.as_bytes()), &h.facts().stamp());
            }
        }
    }

    /// True if going on with other files makes no sense.
    fn is_lost(&self, e: &SysError) -> bool {
        is_drive_lost(e) || self.tools.platform.resolve_root(&self.folder).is_err()
    }
}

fn new_folder(writer: &dyn Writer, base: &WinPath, now: i64) -> Result<WinPath, SysError> {
    let day = format_time(now);
    let first = base.join(format!("{FOLDER_PREFIX}{}", day.get(..10).unwrap_or_default()).as_bytes());
    for n in 1..1000 {
        let path = if n == 1 { first.clone() } else { numbered(&first, n) };
        match writer.create_folder(&path) {
            Ok(true) => return Ok(path),
            Ok(false) => {}
            Err(e) if is_taken(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Err(SysError { operation: "create folder", path: first.to_string(), code: 183 })
}
