//! The standard scanner: a parallel folder walk.
//!
//! Workers read folders and send their contents to one writer thread, which is the only one
//! that changes the tree. Queues are limited, so workers wait when the writer falls behind.

use crate::exclude::Exclusions;
use crate::finds::find;
use crate::path::WinPath;
use crate::platform::*;
use crate::tree::{LinkGroup, NodeId, SizeMode, TooLarge, Tree, flag};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Tells a running job to stop. Copies share the same state.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Reading,
    /// Finding files with several names and confirming sizes.
    Checking,
    Done,
}

/// Live counters. Reading them never blocks the scan.
#[derive(Debug, Default)]
pub struct Progress {
    items: AtomicU64,
    folders: AtomicU64,
    allocated: AtomicU64,
    phase: AtomicU8,
}

impl Progress {
    pub fn items(&self) -> u64 {
        self.items.load(Relaxed)
    }
    pub fn folders(&self) -> u64 {
        self.folders.load(Relaxed)
    }
    /// Bytes seen so far, before hard links are counted once.
    pub fn allocated(&self) -> u64 {
        self.allocated.load(Relaxed)
    }
    pub fn phase(&self) -> Phase {
        match self.phase.load(Relaxed) {
            0 => Phase::Reading,
            1 => Phase::Checking,
            _ => Phase::Done,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    /// Worker threads. `None` chooses by processor count and kind of drive.
    pub threads: Option<usize>,
    pub exclusions: Exclusions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    /// A starting folder could not be used.
    Root(SysError),
    NothingToScan,
    TooLarge,
    /// The operating system did not allow another thread, or a thread failed.
    Internal(String),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root(e) => write!(f, "cannot scan this folder: {e}"),
            Self::NothingToScan => f.write_str("no folder to scan"),
            Self::TooLarge => TooLarge.fmt(f),
            Self::Internal(s) => write!(f, "internal error: {s}"),
        }
    }
}
impl std::error::Error for ScanError {}

impl From<TooLarge> for ScanError {
    fn from(_: TooLarge) -> Self {
        Self::TooLarge
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanSummary {
    pub cancelled: bool,
    pub elapsed: Duration,
    /// Files whose exact size could not be confirmed. The size from the folder entry is used.
    pub unconfirmed_sizes: u64,
}

/// A scan running in the background. The tree can be read at any time.
pub struct Scan {
    pub tree: Arc<RwLock<Tree>>,
    pub progress: Arc<Progress>,
    pub cancel: CancelToken,
    thread: JoinHandle<Result<ScanSummary, ScanError>>,
}

impl Scan {
    pub fn start(
        platform: Arc<dyn ScanPlatform>,
        folders: &[WinPath],
        options: ScanOptions,
        cancel: CancelToken,
    ) -> Result<Self, ScanError> {
        let mut roots: Vec<RootInfo> = Vec::new();
        for f in folders {
            roots.push(platform.resolve_root(f).map_err(ScanError::Root)?);
        }
        // A folder inside another starting folder would be counted twice.
        let mut keep: Vec<RootInfo> = Vec::new();
        roots.sort_by_key(|r| r.path.as_bytes().len());
        for r in roots {
            if !keep.iter().any(|k| r.path.is_within(&k.path)) {
                keep.push(r);
            }
        }
        if keep.is_empty() {
            return Err(ScanError::NothingToScan);
        }
        keep.sort_by(|a, b| a.path.cmp(&b.path));
        let tree = Arc::new(RwLock::new(Tree::new(keep)?));
        let progress = Arc::new(Progress::default());
        let (t, p, c) = (tree.clone(), progress.clone(), cancel.clone());
        let thread = std::thread::Builder::new()
            .name("tree writer".into())
            .spawn(move || run(&*platform, &t, &p, &c, &options))
            .map_err(|e| ScanError::Internal(e.to_string()))?;
        Ok(Self { tree, progress, cancel, thread })
    }

    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits until the scan is complete or has stopped after a cancel.
    pub fn wait(self) -> Result<ScanSummary, ScanError> {
        self.thread.join().unwrap_or_else(|_| Err(ScanError::Internal("the scan stopped unexpectedly".into())))
    }
}

/// Reads one folder of a finished scan again. The old contents stay until the new ones are
/// complete, and stay for good if the rescan fails or is cancelled.
pub fn rescan(
    platform: &dyn ScanPlatform,
    tree: &RwLock<Tree>,
    folder: NodeId,
    options: &ScanOptions,
    progress: &Progress,
    cancel: &CancelToken,
) -> Result<ScanSummary, ScanError> {
    let start = Instant::now();
    let path = {
        let t = read(tree);
        if folder == NodeId::TOP
            || !t.has(folder, flag::DIR)
            || t.has(folder, flag::LINK | flag::REMOVED | flag::CLOUD_ONLY)
        {
            return Err(ScanError::NothingToScan);
        }
        t.path(folder)
    };
    let root = platform.resolve_root(&path).map_err(ScanError::Root)?;
    let part = RwLock::new(Tree::new(vec![root])?);
    walk(platform, &part, progress, cancel, options)?;
    let mut summary = ScanSummary { cancelled: cancel.is_cancelled(), elapsed: start.elapsed(), unconfirmed_sizes: 0 };
    if !summary.cancelled {
        write(tree).replace_folder(folder, &read(&part))?;
        summary.unconfirmed_sizes = confirm_sizes(platform, tree, cancel, options, Some(folder))?;
        write(tree).sort_skipped();
        summary.elapsed = start.elapsed();
    }
    progress.phase.store(2, Relaxed);
    Ok(summary)
}

/// Compares single items with the disk, without a new scan: what is gone leaves the tree, a
/// file gets its current size, and a folder is read again. Ends with the current free space
/// of the drives. Paths that the tree does not contain are ignored.
pub fn recheck(
    platform: &dyn ScanPlatform,
    tree: &RwLock<Tree>,
    paths: &[WinPath],
    options: &ScanOptions,
    progress: &Progress,
    cancel: &CancelToken,
) -> Result<ScanSummary, ScanError> {
    let start = Instant::now();
    let mut unconfirmed_sizes = 0;
    let mut failed = None;
    // Items of one folder follow each other, so the folder is listed only once.
    let mut paths = paths.to_vec();
    paths.sort_by_cached_key(|p| (p.parent(), p.clone()));
    paths.dedup();
    let mut listed: Option<(WinPath, Result<Listing, SysError>)> = None;
    for path in &paths {
        if cancel.is_cancelled() {
            break;
        }
        let Some((n, flags, root)) = ({
            let t = read(tree);
            find(&t, path).and_then(|n| Some((n, t.flags(n), t.root_of(n)?.path.clone())))
        }) else {
            continue;
        };
        if flags & (flag::EXCLUDED | flag::CLOUD_ONLY) != 0 {
            continue;
        }
        // One folder that cannot be read does not keep the others from being checked.
        let mut again = || match rescan(platform, tree, n, options, progress, cancel) {
            Ok(s) => unconfirmed_sizes += s.unconfirmed_sizes,
            Err(e) => failed = Some(e),
        };
        let around = path.parent().filter(|_| !root.is_within(path));
        let Some(around) = around else {
            again();
            continue;
        };
        if listed.as_ref().is_none_or(|(p, _)| *p != around) {
            let mut l = Listing::default();
            let r = platform.read_dir(&around, &|| cancel.is_cancelled(), &mut l).map(|()| l);
            listed = Some((around.clone(), r));
            if cancel.is_cancelled() {
                break;
            }
        }
        let is_dir = flags & flag::DIR != 0;
        let is_link = flags & flag::LINK != 0;
        match listed.as_ref().map(|(_, r)| r) {
            Some(Ok(l)) => {
                let same = |e: &&RawEntry| l.name(e) == path.name();
                // Letter case may have changed.
                let alike = |e: &&RawEntry| around.join(l.name(e)).is_within(path);
                match l.entries.iter().find(same).or_else(|| l.entries.iter().find(alike)) {
                    None => write(tree).remove(&[n]),
                    Some(e) if e.is_link() || is_link || e.is_dir() != is_dir => {}
                    Some(_) if is_dir => again(),
                    Some(e) => {
                        let mut e = e.clone();
                        // The folder does not always know how much space such files use.
                        if e.attributes & (ATTR_SPARSE | ATTR_COMPRESSED) != 0
                            && !e.is_cloud_only()
                            && let Ok(f) = platform.probe(path)
                        {
                            (e.logical, e.allocated) = (f.logical, f.allocated);
                        }
                        write(tree).update_file(n, &e);
                    }
                }
            }
            // The folder around it is gone too, unless the whole drive was unplugged.
            Some(Err(e)) if matches!(e.code, 2 | 3) => {
                platform.resolve_root(&root).map_err(ScanError::Root)?;
                write(tree).remove(&[n]);
            }
            _ if is_dir && !is_link => again(),
            _ => {}
        }
    }
    refresh_volumes(platform, tree);
    progress.phase.store(2, Relaxed);
    let summary = ScanSummary { cancelled: cancel.is_cancelled(), elapsed: start.elapsed(), unconfirmed_sizes };
    failed.map_or(Ok(summary), Err)
}

/// Free space may have changed since the scan started; compare with the newest figures.
fn refresh_volumes(platform: &dyn ScanPlatform, tree: &RwLock<Tree>) {
    let roots: Vec<WinPath> = read(tree).roots().map(|(_, r)| r.path.clone()).collect();
    for (i, p) in roots.iter().enumerate() {
        if let Ok(info) = platform.resolve_root(p) {
            write(tree).refresh_volume(i, info);
        }
    }
}

fn run(
    platform: &dyn ScanPlatform,
    tree: &RwLock<Tree>,
    progress: &Progress,
    cancel: &CancelToken,
    options: &ScanOptions,
) -> Result<ScanSummary, ScanError> {
    let start = Instant::now();
    walk(platform, tree, progress, cancel, options)?;
    progress.phase.store(1, Relaxed);
    let unconfirmed_sizes = confirm_sizes(platform, tree, cancel, options, None)?;
    write(tree).sort_skipped();
    refresh_volumes(platform, tree);
    progress.phase.store(2, Relaxed);
    Ok(ScanSummary { cancelled: cancel.is_cancelled(), elapsed: start.elapsed(), unconfirmed_sizes })
}

// A poisoned lock means another thread failed while holding it. The tree is still readable,
// and that failure is reported separately.
fn read(t: &RwLock<Tree>) -> std::sync::RwLockReadGuard<'_, Tree> {
    t.read().unwrap_or_else(PoisonError::into_inner)
}
fn write(t: &RwLock<Tree>) -> std::sync::RwLockWriteGuard<'_, Tree> {
    t.write().unwrap_or_else(PoisonError::into_inner)
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn thread_count(tree: &Tree, options: &ScanOptions) -> usize {
    if let Some(n) = options.threads {
        return n.clamp(1, 64);
    }
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    let slow = |r: &RootInfo| r.volume.seek_penalty == Some(true) || r.volume.kind == DriveKind::Optical;
    let limit = tree.roots().map(|(_, r)| match r.volume.kind {
        _ if slow(r) => 2,
        DriveKind::Network => 8,
        _ => 32,
    });
    cores.min(limit.min().unwrap_or(4))
}

struct Job {
    folder: NodeId,
    path: WinPath,
}

struct Finished {
    job: Job,
    list: Listing,
    excluded: Vec<bool>,
    error: Option<SysError>,
}

/// Folders waiting to be read. The newest is taken first, which keeps the list short.
#[derive(Default)]
struct Queue {
    state: Mutex<(Vec<Job>, bool)>,
    wake: Condvar,
}

impl Queue {
    fn add(&self, jobs: Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        lock(&self.state).0.extend(jobs);
        self.wake.notify_all();
    }

    /// Waits for a folder. `None` means there is nothing left to do.
    fn take(&self) -> Option<Job> {
        let mut s = lock(&self.state);
        loop {
            if s.1 {
                return None;
            }
            if let Some(j) = s.0.pop() {
                return Some(j);
            }
            s = self.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        lock(&self.state).1 = true;
        self.wake.notify_all();
    }
}

/// Closes the queue when dropped, so workers stop on every way out.
struct CloseOnDrop<'a>(&'a Queue);
impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn walk(
    platform: &dyn ScanPlatform,
    tree: &RwLock<Tree>,
    progress: &Progress,
    cancel: &CancelToken,
    options: &ScanOptions,
) -> Result<(), ScanError> {
    let queue = Queue::default();
    let (threads, jobs) = {
        let t = read(tree);
        let jobs: Vec<Job> = t.roots().map(|(folder, r)| Job { folder, path: r.path.clone() }).collect();
        (thread_count(&t, options), jobs)
    };
    let pending = jobs.len();
    queue.add(jobs);
    let (send, receive) = sync_channel(threads * 4);
    std::thread::scope(|s| {
        let _close = CloseOnDrop(&queue);
        for i in 0..threads {
            let send = send.clone();
            let queue = &queue;
            let started = std::thread::Builder::new()
                .name(format!("scan {i}"))
                .spawn_scoped(s, move || worker(platform, queue, &send, cancel, &options.exclusions));
            match started {
                Ok(_) => {}
                Err(e) if i == 0 => return Err(ScanError::Internal(e.to_string())),
                Err(_) => break, // fewer threads are slower but still correct
            }
        }
        drop(send);
        let result = collect(tree, progress, cancel, &queue, &receive, pending);
        // After a cancel, workers may still wait to send. Let them finish their last folder.
        queue.close();
        while receive.recv().is_ok() {}
        result
    })
}

fn worker(
    platform: &dyn ScanPlatform,
    queue: &Queue,
    send: &SyncSender<Finished>,
    cancel: &CancelToken,
    exclusions: &Exclusions,
) {
    while let Some(job) = queue.take() {
        let mut list = Listing::default();
        let stop = || cancel.is_cancelled();
        // A failure in the platform layer must not leave the writer waiting forever.
        let result = catch_unwind(AssertUnwindSafe(|| platform.read_dir(&job.path, &stop, &mut list)));
        let error = match result {
            Ok(r) => r.err(),
            Err(_) => Some(SysError { operation: "read folder", path: job.path.to_string(), code: 0 }),
        };
        let excluded = list.entries.iter().map(|e| exclusions.is_excluded(&job.path, list.name(e))).collect();
        if send.send(Finished { job, list, excluded, error }).is_err() {
            return;
        }
    }
}

fn collect(
    tree: &RwLock<Tree>,
    progress: &Progress,
    cancel: &CancelToken,
    queue: &Queue,
    receive: &Receiver<Finished>,
    mut pending: usize,
) -> Result<(), ScanError> {
    while pending > 0 && !cancel.is_cancelled() {
        let next = match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(f) => f,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue, // look at `cancel` again
            Err(_) => return Err(ScanError::Internal("all scan threads stopped".into())),
        };
        let mut jobs = Vec::new();
        {
            // Short lock periods, so the interface can read in between.
            let hold = Instant::now();
            let mut t = write(tree);
            let mut next = Some(next);
            while let Some(f) = next {
                pending -= 1;
                let ids = match t.add_listing(f.job.folder, &f.list, &f.excluded, f.error) {
                    Ok(ids) => ids,
                    Err(e) => {
                        cancel.cancel();
                        return Err(e.into());
                    }
                };
                for (id, e) in ids.map(NodeId).zip(&f.list.entries) {
                    let skip = flag::LINK | flag::CLOUD_ONLY | flag::EXCLUDED;
                    if e.is_dir() && !t.has(id, skip) {
                        jobs.push(Job { folder: id, path: f.job.path.join(f.list.name(e)) });
                    }
                }
                let bytes: u64 = f.list.entries.iter().filter(|e| !e.is_dir()).map(|e| e.allocated).sum();
                progress.items.fetch_add(f.list.entries.len() as u64, Relaxed);
                progress.folders.fetch_add(1, Relaxed);
                progress.allocated.fetch_add(bytes, Relaxed);
                next = (hold.elapsed() < Duration::from_millis(4)).then(|| receive.try_recv().ok()).flatten();
            }
        }
        pending += jobs.len();
        queue.add(jobs);
    }
    Ok(())
}

/// Counts hard links once, and reads sizes again where folder entries can be wrong: files
/// whose names disagree, and sparse or compressed files, including those that only show by
/// claiming to use no space. Returns how many could not be read.
fn confirm_sizes(
    platform: &dyn ScanPlatform,
    tree: &RwLock<Tree>,
    cancel: &CancelToken,
    options: &ScanOptions,
    only_below: Option<NodeId>,
) -> Result<u64, ScanError> {
    let mut work: Vec<LinkGroup> = Vec::new();
    if cancel.is_cancelled() {
        return Ok(0);
    }
    let threads = {
        // Searching takes a while, so readers may continue meanwhile. This thread is the only
        // one that changes the tree, so nothing can change in between.
        let groups = read(tree).find_links();
        write(tree).apply_links(&groups);
        let t = read(tree);
        let sizes = |n: NodeId| (t.size(n, SizeMode::Logical), t.size(n, SizeMode::Allocated));
        let special = |n: NodeId| {
            let (logical, allocated) = sizes(n);
            t.attributes(n) & (ATTR_SPARSE | ATTR_COMPRESSED) != 0 || allocated == 0 && logical >= SMALLEST_HIDDEN
        };
        // Windows updates only the entry through which a file was changed. If all names agree,
        // none is out of date, and opening the file would only cost time.
        work.extend(groups.into_iter().filter(|g| {
            let first = g.names.first().copied().unwrap_or(NodeId::TOP);
            special(first) || g.names.iter().any(|n| sizes(*n) != sizes(first))
        }));
        let skip = flag::DIR | flag::LINK | flag::CLOUD_ONLY | flag::EXCLUDED | flag::REMOVED | flag::HARD_LINK;
        let single = t.descendants(only_below.unwrap_or(NodeId::TOP)).filter(|n| !t.has(*n, skip) && special(*n));
        work.extend(single.map(|n| LinkGroup { names: vec![n] }));
        let exact: Vec<bool> = t.roots().map(|(_, r)| platform.has_exact_sizes(&r.path)).collect();
        if exact.contains(&true) {
            work.retain(|g| {
                let root = g.names.first().and_then(|n| t.root_index(*n));
                !root.is_some_and(|i| exact.get(i) == Some(&true))
            });
        }
        // A name that is only online must not be opened.
        work.retain(|g| !g.names.iter().any(|n| t.has(*n, flag::CLOUD_ONLY)));
        let n = thread_count(&t, options);
        // Opening files mostly waits for the disk, so more threads help even on few processors.
        if options.threads.is_none() && n >= 4 { n.max(16) } else { n }
    };
    let next = AtomicUsize::new(0);
    let failed = AtomicU64::new(0);
    const BATCH: usize = 256;
    let probe_all = || {
        while !cancel.is_cancelled() {
            let at = next.fetch_add(BATCH, Relaxed);
            let Some(batch) = work.get(at..work.len().min(at + BATCH)).filter(|b| !b.is_empty()) else { return };
            let paths: Vec<WinPath> = {
                let t = read(tree);
                batch.iter().map(|g| g.names.first().map(|n| t.path(*n)).unwrap_or_default()).collect()
            };
            let facts: Vec<_> = paths
                .iter()
                .map(|p| catch_unwind(AssertUnwindSafe(|| platform.probe(p))).ok().and_then(Result::ok))
                .collect();
            let mut t = write(tree);
            for (g, f) in batch.iter().zip(facts) {
                match f {
                    Some(f) => g.names.iter().for_each(|n| t.set_sizes(*n, f.logical, f.allocated)),
                    None => {
                        failed.fetch_add(1, Relaxed);
                    }
                }
            }
        }
    };
    std::thread::scope(|s| {
        for i in 1..threads {
            // If a thread cannot start, the others do its work.
            let _ = std::thread::Builder::new().name(format!("sizes {i}")).spawn_scoped(s, probe_all);
        }
        probe_all();
    });
    Ok(failed.into_inner())
}
