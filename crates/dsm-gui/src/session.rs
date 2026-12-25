//! One scan and everything the views share: selection, zoom, filters and results.

use crate::cleaning::{Cleaning, Stage};
use crate::reclaim::{Reclaim, now};
use crate::text;
use crate::worker::*;
use dsm_core::cleanup::backup::{BackupOutcome, BackupReport};
use dsm_core::cleanup::{CleanupReport, Outcome, Problem};
use dsm_core::exclude::Exclusions;
use dsm_core::export::{format_size, format_time};
use dsm_core::filter::{Filter, TICKS_PER_DAY};
use dsm_core::path::WinPath;
use dsm_core::platform::{ScanPlatform, VolumeInfo};
use dsm_core::saved::About;
use dsm_core::scan::{CancelToken, Phase, Progress, Scan, ScanError, ScanOptions, ScanSummary, recheck};
use dsm_core::stats::{Category, DriveBalance, drive_balance};
use dsm_core::tree::{NodeId, SizeMode, Totals, Tree, flag};
use eframe::egui::Context;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Prepared texts of one item, kept so that a row can be drawn while the tree is busy.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub name: String,
    pub folder: String,
    pub path: String,
    pub size: u64,
    pub size_text: String,
    /// Share of the parent folder, 0 to 1.
    pub share: f32,
    pub files: String,
    pub changed: String,
    pub note: &'static str,
    pub is_dir: bool,
    pub can_enter: bool,
    /// One of the drives or folders the scan started from.
    pub is_root: bool,
    pub category: Option<Category>,
}

/// Which rows to bring into view after the selection changed somewhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reveal {
    pub tree: bool,
    pub list: bool,
}

enum Job {
    Scan(Scan),
    Rescan(JoinHandle<Result<ScanSummary, ScanError>>),
}

/// What a removal may have changed on the disk.
enum Check {
    /// Only this item, if the scan contains it.
    Item(WinPath),
    /// This folder, or the nearest known one around it.
    Around(WinPath),
    /// The Recycle Bin of a drive, given by its root.
    Bin(WinPath),
}

/// True if the scan shows something else than the disk.
fn is_outdated(p: &Problem) -> bool {
    matches!(p, Problem::Changed | Problem::Missing | Problem::NotGone)
}

pub struct Session {
    pub tree: SharedTree,
    pub progress: Arc<Progress>,
    cancel: CancelToken,
    job: Option<Job>,
    pub summary: Option<ScanSummary>,
    pub error: Option<String>,
    pub folders: Vec<WinPath>,
    /// The drive, if this is a fast scan, and how long reading its file table took.
    pub fast: Option<(VolumeInfo, Duration)>,
    /// When this was scanned, if it was opened from a file. Then it can only be looked at.
    pub saved: Option<String>,
    /// When the scan ended, or was last compared with the disk.
    taken: i64,
    saved_fast: bool,
    /// What was left out.
    exclusions: Vec<String>,

    pub mode: SizeMode,
    pub filter: Filter,
    pub age: Option<usize>,
    pub zoom: NodeId,
    pub selected: Option<NodeId>,
    expanded: Arc<HashSet<NodeId>>,
    pub reveal: Reveal,

    layout_worker: Worker<LayoutRequest, LayoutAnswer>,
    figures_worker: Worker<FiguresRequest, FiguresAnswer>,
    pub layout: Option<LayoutAnswer>,
    pub figures: Option<FiguresAnswer>,
    pub map_size: (f32, f32),
    /// Counts changes that need a new layout or new figures.
    layout_wanted: u64,
    layout_asked: u64,
    figures_wanted: u64,
    figures_asked: u64,
    next_refresh: Instant,

    /// The folder that file types and largest files describe.
    pub scope: NodeId,
    items: HashMap<NodeId, Arc<Item>>,
    /// Texts from before the last change, shown until the new ones can be read.
    old_items: HashMap<NodeId, Arc<Item>>,
    pub crumbs: Vec<(NodeId, String)>,
    pub balance: Vec<DriveBalance>,
    pub skipped: Vec<String>,
    pub cleaning: Cleaning,
    pub reclaim: Reclaim,
    /// What to compare with the disk after something was removed or restored.
    to_check: Vec<Check>,
    /// The figures of the drive are older than the last cleanup and would not add up.
    drive_outdated: bool,
    /// They cannot be corrected without a new scan.
    drive_unknown: bool,
    pub totals: Totals,
}

impl Session {
    pub fn start(
        platform: Arc<dyn ScanPlatform>,
        ctx: &Context,
        folders: Vec<WinPath>,
        exclusions: &[String],
        mode: SizeMode,
    ) -> Result<Self, String> {
        let options =
            ScanOptions { threads: None, exclusions: Exclusions::new(exclusions).map_err(|e| e.to_string())? };
        let cancel = CancelToken::default();
        let scan = Scan::start(platform, &folders, options, cancel.clone()).map_err(|e| e.to_string())?;
        let mut s = Self::new(ctx, scan.tree.clone(), scan.progress.clone(), cancel, folders, mode);
        s.job = Some(Job::Scan(scan));
        s.exclusions = exclusions.to_vec();
        Ok(s)
    }

    /// Shows a saved scan. `taken` is the text for the user.
    pub fn from_saved(ctx: &Context, about: About, tree: Tree, taken: String, mode: SizeMode) -> Self {
        let folders = tree.roots().map(|(_, r)| r.path.clone()).collect();
        let tree = Arc::new(RwLock::new(tree));
        let mut s = Self::new(ctx, tree, Arc::default(), CancelToken::default(), folders, mode);
        s.summary = Some(crate::scans::summary(&about));
        s.saved = Some(taken);
        s.taken = about.taken;
        s.saved_fast = about.fast;
        s.exclusions = about.exclusions;
        s.read_summary();
        s
    }

    fn new(
        ctx: &Context,
        tree: SharedTree,
        progress: Arc<Progress>,
        cancel: CancelToken,
        folders: Vec<WinPath>,
        mode: SizeMode,
    ) -> Self {
        let (zoom, roots) = {
            let t = tree.read().unwrap_or_else(PoisonError::into_inner);
            let roots: Vec<NodeId> = t.roots().map(|r| r.0).collect();
            (if let [one] = roots[..] { one } else { NodeId::TOP }, roots)
        };
        Self {
            progress,
            tree,
            cancel,
            job: None,
            summary: None,
            error: None,
            folders,
            fast: None,
            saved: None,
            saved_fast: false,
            taken: 0,
            exclusions: Vec::new(),
            mode,
            filter: Filter::default(),
            age: None,
            zoom,
            selected: (zoom != NodeId::TOP).then_some(zoom),
            expanded: Arc::new(roots.into_iter().collect()),
            reveal: Reveal::default(),
            layout_worker: Worker::start("layout", ctx.clone(), layout),
            figures_worker: Worker::start("figures", ctx.clone(), figures),
            layout: None,
            figures: None,
            map_size: (0.0, 0.0),
            layout_wanted: 1,
            layout_asked: 0,
            figures_wanted: 1,
            figures_asked: 0,
            next_refresh: Instant::now(),
            scope: zoom,
            items: HashMap::new(),
            old_items: HashMap::new(),
            crumbs: Vec::new(),
            balance: Vec::new(),
            skipped: Vec::new(),
            cleaning: Cleaning::default(),
            reclaim: Reclaim::default(),
            to_check: Vec::new(),
            drive_outdated: false,
            drive_unknown: false,
            totals: Totals::default(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// True if items can be removed, excluded or read again.
    pub fn can_change(&self) -> bool {
        !self.is_busy() && self.saved.is_none()
    }

    /// True if there is a complete result.
    pub fn is_complete(&self) -> bool {
        !self.is_busy() && self.summary.as_ref().is_some_and(|s| !s.cancelled)
    }

    /// What a saved scan says about itself.
    pub fn about(&self) -> About {
        let s = self.summary.as_ref();
        let before = self.fast.as_ref().map_or(Duration::ZERO, |f| f.1);
        About {
            taken: self.taken,
            milliseconds: s.map_or(0, |s| (s.elapsed + before).as_millis() as u64),
            unconfirmed_sizes: s.map_or(0, |s| s.unconfirmed_sizes),
            fast: self.fast.is_some() || self.saved_fast,
            exclusions: self.exclusions.clone(),
            ..Default::default()
        }
    }

    /// Whether the sizes were compared with the disk after the last removal. `None` if that was
    /// stopped or failed.
    pub fn sizes_checked(&self) -> Option<bool> {
        if self.is_busy() || !self.to_check.is_empty() { Some(false) } else { (!self.drive_outdated).then_some(true) }
    }

    /// True if nothing is running and all views show the current state.
    pub fn is_settled(&self) -> bool {
        self.job.is_none()
            && self.to_check.is_empty()
            && self.reclaim.is_settled()
            && !matches!(self.cleaning.stage, Stage::Reviewing(_) | Stage::Running { .. })
            && self.layout.as_ref().is_some_and(|l| l.number == self.layout_wanted)
            && self.figures.as_ref().is_some_and(|f| f.number == self.figures_wanted)
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    /// Reads one folder again.
    pub fn rescan(&mut self, platform: Arc<dyn ScanPlatform>, folder: NodeId, exclusions: &[String]) {
        let path = self.path(folder);
        self.check_on_disk(platform, vec![path], exclusions);
    }

    fn check_on_disk(&mut self, platform: Arc<dyn ScanPlatform>, paths: Vec<WinPath>, exclusions: &[String]) {
        if !self.can_change() {
            return;
        }
        let exclusions = match Exclusions::new(exclusions) {
            Ok(e) => e,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        self.cancel = CancelToken::default();
        self.progress = Arc::new(Progress::default());
        let (tree, progress, cancel) = (self.tree.clone(), self.progress.clone(), self.cancel.clone());
        let options = ScanOptions { threads: None, exclusions };
        let run = move || recheck(&*platform, &tree, &paths, &options, &progress, &cancel);
        match std::thread::Builder::new().name("rescan".into()).spawn(run) {
            Ok(h) => self.job = Some(Job::Rescan(h)),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn exclude(&mut self, n: NodeId) {
        // Changing the tree is safe only while no scan works on it.
        if !self.can_change() {
            return;
        }
        let pattern = Exclusions::exactly(&self.path(n));
        if !self.exclusions.contains(&pattern) {
            self.exclusions.push(pattern);
        }
        let parent = self.read().parent(n);
        self.tree.write().unwrap_or_else(PoisonError::into_inner).exclude(n);
        self.leave_removed();
        self.after_change();
        if let Some(p) = parent {
            self.select(p);
        }
    }

    /// Reads the tree without waiting. `None` while a scan is changing it.
    pub fn with_tree<R>(&self, f: impl FnOnce(&Tree) -> R) -> Option<R> {
        match self.tree.try_read() {
            Ok(t) => Some(f(&t)),
            Err(TryLockError::Poisoned(p)) => Some(f(&p.into_inner())),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Used for clicks only. A running scan holds the tree for a few milliseconds at most.
    fn read(&self) -> RwLockReadGuard<'_, Tree> {
        self.tree.read().unwrap_or_else(PoisonError::into_inner)
    }

    // ---- changes by the user -------------------------------------------------------

    pub fn select(&mut self, n: NodeId) {
        if self.selected == Some(n) {
            return;
        }
        self.selected = Some(n);
        self.reveal = Reveal { tree: true, list: true };
        // Open the folders above, so the item is visible in the tree.
        let (is_dir, above) = {
            let t = self.read();
            let mut v = Vec::new();
            let mut at = t.parent(n);
            while let Some(p) = at {
                v.push(p);
                at = t.parent(p);
            }
            (t.has(n, flag::DIR), v)
        };
        if above.iter().any(|p| *p != NodeId::TOP && !self.expanded.contains(p)) {
            Arc::make_mut(&mut self.expanded).extend(&above);
            self.layout_wanted += 1;
        }
        // A file inside the described folder keeps the lists as they are, so clicking through
        // the largest files does not change the list under the mouse.
        if is_dir {
            self.set_scope(n);
        } else if !above.contains(&self.scope) {
            self.set_scope(above.first().copied().unwrap_or(NodeId::TOP));
        }
    }

    fn set_scope(&mut self, n: NodeId) {
        if self.scope != n {
            self.scope = n;
            self.figures_wanted += 1;
        }
    }

    pub fn is_open(&self, n: NodeId) -> bool {
        self.expanded.contains(&n)
    }

    pub fn set_open(&mut self, n: NodeId, open: bool) {
        let set = Arc::make_mut(&mut self.expanded);
        let changed = if open { set.insert(n) } else { set.remove(&n) };
        self.layout_wanted += u64::from(changed);
    }

    pub fn zoom_to(&mut self, n: NodeId) {
        let enter = n == NodeId::TOP || self.read().has(n, flag::DIR);
        if self.zoom != n && enter {
            self.zoom = n;
            self.layout_wanted += 1;
        }
    }

    /// The folder directly inside `from` on the way to `n`.
    pub fn child_towards(&self, from: NodeId, n: NodeId) -> Option<NodeId> {
        let t = self.read();
        let mut at = n;
        loop {
            let p = t.parent(at)?;
            if p == from {
                return t.has(at, flag::DIR).then_some(at);
            }
            at = p;
        }
    }

    pub fn zoom_out(&mut self) {
        let up = {
            let t = self.read();
            t.parent(self.zoom).filter(|p| *p != NodeId::TOP || t.roots().count() > 1)
        };
        if let Some(p) = up {
            self.zoom_to(p);
        }
    }

    pub fn set_mode(&mut self, mode: SizeMode) {
        if self.mode != mode {
            self.mode = mode;
            self.after_change();
        }
    }

    pub fn set_filter(&mut self, filter: Filter) {
        if self.filter != filter {
            self.filter = filter;
            self.layout_wanted += 1;
            self.figures_wanted += 1;
        }
    }

    /// `choice` is a position in `text::AGES`.
    pub fn set_age(&mut self, choice: Option<usize>) {
        self.age = choice;
        let now = now();
        let mut f = self.filter.clone();
        (f.before, f.after) = match choice.and_then(|i| text::AGES.get(i)) {
            Some((_, days)) if *days < 0 => (None, Some(now + days * TICKS_PER_DAY)),
            Some((_, days)) => (Some(now - days * TICKS_PER_DAY), None),
            None => (None, None),
        };
        self.set_filter(f);
    }

    fn after_change(&mut self) {
        self.old_items = std::mem::take(&mut self.items);
        self.layout_wanted += 1;
        self.figures_wanted += 1;
        self.read_summary();
    }

    // ---- every frame ---------------------------------------------------------------

    /// Collects finished work and asks for new work. Never waits.
    pub fn update(&mut self, ctx: &Context) {
        if let Some(a) = self.layout_worker.answer() {
            self.layout = Some(a);
        }
        if let Some(a) = self.figures_worker.answer() {
            self.figures = Some(a);
        }
        let finished = match &self.job {
            Some(Job::Scan(s)) => s.is_finished(),
            Some(Job::Rescan(h)) => h.is_finished(),
            None => false,
        };
        if finished {
            let first = matches!(self.job, Some(Job::Scan(_)));
            let result = match self.job.take() {
                Some(Job::Scan(s)) => s.wait(),
                Some(Job::Rescan(h)) => {
                    h.join().unwrap_or_else(|_| Err(ScanError::Internal("the rescan stopped unexpectedly".into())))
                }
                None => return,
            };
            match result {
                // A stopped rescan leaves the earlier, complete result in place.
                Ok(s) if first => self.summary = Some(s),
                Ok(s) => self.drive_outdated &= s.cancelled || !self.to_check.is_empty(),
                Err(e) => self.error = Some(e.to_string()),
            }
            self.taken = now();
            self.leave_removed();
            self.after_change();
        } else if self.is_busy() {
            // Show the growing tree about once a second, less often if that is hard work.
            let phase = self.progress.phase();
            if Instant::now() >= self.next_refresh && phase == Phase::Reading {
                self.after_change();
                let effort = self.layout.as_ref().map_or(Duration::ZERO, |l| l.took)
                    + self.figures.as_ref().map_or(Duration::ZERO, |f| f.took);
                self.next_refresh = Instant::now() + Duration::from_millis(700).max(effort * 5);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.layout_asked != self.layout_wanted && self.map_size.0 > 0.0 {
            self.layout_asked = self.layout_wanted;
            self.layout_worker.ask(LayoutRequest {
                tree: self.tree.clone(),
                number: self.layout_wanted,
                mode: self.mode,
                expanded: self.expanded.clone(),
                zoom: self.zoom,
                size: self.map_size,
                filter: self.filter.clone(),
            });
        }
        if self.figures_asked != self.figures_wanted {
            self.figures_asked = self.figures_wanted;
            self.figures_worker.ask(FiguresRequest {
                tree: self.tree.clone(),
                number: self.figures_wanted,
                mode: self.mode,
                scope: self.scope,
                filter: self.filter.clone(),
            });
        }
        let crumbs = self.with_tree(|t| {
            let mut v = Vec::new();
            let mut at = Some(self.zoom);
            while let Some(n) = at.filter(|n| *n != NodeId::TOP) {
                v.push((n, t.name(n)));
                at = t.parent(n);
            }
            v.reverse();
            v
        });
        self.crumbs = crumbs.unwrap_or_else(|| std::mem::take(&mut self.crumbs));
    }

    /// Moves selection, zoom and scope away from items that no longer exist, and drops such
    /// items from the cleanup list.
    fn leave_removed(&mut self) {
        let t = self.tree.read().unwrap_or_else(PoisonError::into_inner);
        let up = |n: NodeId| {
            let mut at = n;
            while t.has(at, flag::REMOVED) {
                at = t.parent(at).unwrap_or(NodeId::TOP);
            }
            at
        };
        self.zoom = up(self.zoom);
        self.scope = up(self.scope);
        self.selected = self.selected.map(up).filter(|n| *n != NodeId::TOP);
        let dropped = self.cleaning.list.drop_outdated(&t);
        self.reclaim.drop_outdated(&t);
        drop(t);
        if dropped > 0 {
            // The result of a cleanup stays on the screen until the user closes it.
            match std::mem::replace(&mut self.cleaning.stage, Stage::Unchecked) {
                done @ Stage::Done(_) => {
                    self.cleaning.version += 1;
                    self.cleaning.stage = done;
                }
                other => {
                    self.cleaning.stage = other;
                    self.cleaning.changed();
                }
            }
        }
    }

    /// Shows the result of a cleanup. The removed items are already out of the tree.
    pub fn cleaned(&mut self, report: CleanupReport) {
        self.leave_removed();
        for r in &report.results {
            let again = match &r.outcome {
                // A folder that is being read right now may have been listed before.
                Outcome::Removed => self.job.is_some(),
                Outcome::Partly(_) => true,
                Outcome::Skipped(p) => is_outdated(p),
            };
            if again {
                self.to_check.push(Check::Item(r.path.clone()));
            }
        }
        self.taken = now();
        self.check_drives(report.results.iter().map(|r| &r.path));
        self.cleaning.stage = Stage::Done(report);
        self.after_change();
    }

    /// Takes over the result of a backup.
    pub fn backed_up(&mut self, report: &BackupReport) {
        if self.saved.is_some() {
            return;
        }
        self.taken = now();
        let (mut removed, mut touched) = (Vec::new(), Vec::new());
        for r in &report.results {
            if matches!(r.outcome, BackupOutcome::Moved | BackupOutcome::Partly(_)) {
                touched.push(&r.path);
            }
            let again = match &r.outcome {
                BackupOutcome::Copied => false,
                // A running scan would put the item back or count it wrong, so it is checked later.
                BackupOutcome::Moved if self.job.is_some() => true,
                BackupOutcome::Moved => {
                    removed.push(r.path.clone());
                    false
                }
                BackupOutcome::Partly(_) => true,
                BackupOutcome::Stayed(v) => v.iter().any(|(_, p)| is_outdated(p)),
            };
            if again {
                self.to_check.push(Check::Item(r.path.clone()));
            }
        }
        // The copies use space on their drive, which may be part of the scan too.
        if let Some(place) = report.folder.as_ref().and_then(WinPath::parent) {
            if self
                .read()
                .roots()
                .any(|(_, r)| r.is_volume_root && place.is_within(&r.path) && r.path.is_within(&place))
            {
                // Reading a whole drive again takes too long. Its figures stay hidden instead.
                self.drive_unknown = true;
            } else {
                self.to_check.push(Check::Item(place));
            }
        }
        if !removed.is_empty() {
            let gone: Vec<NodeId> = {
                let t = self.read();
                removed.iter().filter_map(|p| dsm_core::finds::find(&t, p)).collect()
            };
            self.tree.write().unwrap_or_else(PoisonError::into_inner).remove(&gone);
            self.cleaning.changed();
            self.leave_removed();
        }
        if !touched.is_empty() {
            self.check_drives(touched.into_iter());
        }
        self.after_change();
    }

    /// Reads folders again after a known place was cleaned or files were restored.
    pub fn changed_outside(&mut self, folders: &[WinPath]) {
        if self.saved.is_some() {
            return;
        }
        self.to_check.extend(folders.iter().cloned().map(Check::Around));
        self.check_drives(folders.iter());
    }

    /// Reads the Recycle Bins of these drives again, and then their free space.
    pub fn check_drives<'a>(&mut self, items: impl Iterator<Item = &'a WinPath>) {
        if self.saved.is_some() {
            return;
        }
        let roots: Vec<WinPath> =
            self.read().roots().filter(|(_, r)| r.is_volume_root).map(|(_, r)| r.path.clone()).collect();
        let letter = |p: &WinPath| p.as_bytes().first().map(u8::to_ascii_uppercase);
        let drives: HashSet<_> = items.map(letter).collect();
        self.to_check.extend(roots.into_iter().filter(|r| drives.contains(&letter(r))).map(Check::Bin));
        self.drive_outdated = true;
    }

    /// True if a folder around the item is in the cleanup list.
    pub fn is_listed_with_folder(&self, n: NodeId) -> bool {
        self.with_tree(|t| self.cleaning.list.covering(t, n).is_some_and(|c| c != n)).unwrap_or(false)
    }

    /// Compares what was changed with the disk, once nothing else is running.
    pub fn check_changes(&mut self, platform: &Arc<dyn ScanPlatform>, exclusions: &[String]) {
        if self.job.is_some() || self.cleaning.is_running() || self.to_check.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.to_check);
        let mut paths = Vec::new();
        let mut unknown = false;
        {
            let t = self.read();
            let known = |p: &WinPath| dsm_core::finds::find(&t, p);
            for c in list {
                match c {
                    Check::Item(p) => paths.push(p),
                    // Something new shows up in the folder around it.
                    Check::Around(p) => {
                        let mut around = std::iter::successors(Some(p), WinPath::parent);
                        paths.extend(around.find_map(|p| known(&p)).map(|n| t.path(n)));
                    }
                    Check::Bin(root) => {
                        let bin = root.join(b"$Recycle.Bin");
                        unknown |= known(&bin).is_none();
                        paths.push(bin);
                    }
                }
            }
        }
        // Without the Recycle Bin, the files found and the used space would not add up.
        self.drive_unknown |= unknown;
        self.check_on_disk(platform.clone(), paths, exclusions);
    }

    pub fn set_map_size(&mut self, w: f32, h: f32) {
        let new = (w.floor(), h.floor());
        if new != self.map_size {
            self.map_size = new;
            self.layout_wanted += 1;
        }
    }

    fn read_summary(&mut self) {
        let done = self.summary.as_ref().is_some_and(|s| !s.cancelled)
            && !self.is_busy()
            && !self.drive_outdated
            && !self.drive_unknown;
        let read = self.with_tree(|t| {
            let balance = if done { drive_balance(t) } else { Vec::new() };
            (t.totals(NodeId::TOP), balance, t.skipped().iter().map(|(_, e)| e.path.clone()).collect::<Vec<_>>())
        });
        if let Some((totals, balance, skipped)) = read {
            (self.totals, self.balance, self.skipped) = (totals, balance, skipped);
        }
    }

    /// Texts of an item. Older texts are used while a scan keeps the tree busy.
    pub fn item(&mut self, n: NodeId) -> Arc<Item> {
        if let Some(i) = self.items.get(&n) {
            return i.clone();
        }
        let Some(item) = self.with_tree(|t| Arc::new(describe(t, n, self.mode))) else {
            return self.old_items.get(&n).cloned().unwrap_or_default();
        };
        // Long scrolling must not collect texts without end.
        if self.items.len() > 20_000 {
            self.items.clear();
        }
        self.items.insert(n, item.clone());
        item
    }

    pub fn path(&self, n: NodeId) -> WinPath {
        self.read().path(n)
    }
}

fn describe(t: &Tree, n: NodeId, mode: SizeMode) -> Item {
    let is_dir = t.has(n, flag::DIR);
    let size = t.size(n, mode);
    let parent = t.parent(n).unwrap_or(NodeId::TOP);
    let whole = t.size(parent, mode);
    let extra = t.has(n, flag::COUNTED_ELSEWHERE);
    let note = [
        (flag::LINK, text::LINK),
        (flag::EXCLUDED, text::EXCLUDED),
        (flag::UNREAD, text::UNREAD),
        (flag::CLOUD_ONLY, text::CLOUD_ONLY),
        (flag::COUNTED_ELSEWHERE, text::COUNTED_ELSEWHERE),
    ]
    .iter()
    .find(|(f, _)| t.has(n, *f))
    .map_or("", |x| x.1);
    let modified = t.modified(n);
    Item {
        name: if n == NodeId::TOP { text::EVERYTHING.into() } else { t.name(n) },
        folder: t.path(parent).to_string(),
        path: t.path(n).to_string(),
        size,
        size_text: format_size(size),
        share: if whole == 0 || extra { 0.0 } else { (size as f64 / whole as f64) as f32 },
        files: if is_dir { text::thousands(t.totals(n).files) } else { String::new() },
        changed: format_time(modified).get(..10).unwrap_or_default().to_owned(),
        note,
        is_dir,
        is_root: parent == NodeId::TOP,
        can_enter: is_dir
            && !t.has(n, flag::LINK | flag::EXCLUDED | flag::CLOUD_ONLY)
            && t.children(n).next().is_some(),
        category: (!is_dir).then(|| Category::of_extension(t.extension_name(n))),
    }
}
