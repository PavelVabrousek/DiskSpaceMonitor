//! State of the page that shows where space can be freed.

use crate::session::Session;
use crate::{System, text};
use dsm_core::cleanup::known::{Known, Measured, PlaceReport, clean, look};
use dsm_core::cleanup::{CleanupProgress, Problem};
use dsm_core::duplicates::{Duplicates, Keep, Options, Search, SearchProgress};
use dsm_core::filter::TICKS_PER_DAY;
use dsm_core::finds;
use dsm_core::log::ActionLog;
use dsm_core::path::WinPath;
use dsm_core::scan::CancelToken;
use dsm_core::tree::{NodeId, SizeMode, Tree, flag};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Cards,
    Duplicates,
    Items(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    OldFiles,
    Downloads,
    EmptyFolders,
}

#[derive(Clone, Debug, Default)]
pub struct Items {
    pub nodes: Vec<NodeId>,
    pub size: u64,
}

impl Items {
    fn new(t: &Tree, nodes: Vec<NodeId>) -> Self {
        let size = nodes.iter().map(|n| t.size(*n, SizeMode::Allocated)).sum();
        Self { nodes, size }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Finds {
    pub old_files: Items,
    pub downloads: Items,
    pub empty_folders: Items,
}

impl Finds {
    pub fn of(&self, k: Kind) -> &Items {
        match k {
            Kind::OldFiles => &self.old_files,
            Kind::Downloads => &self.downloads,
            Kind::EmptyFolders => &self.empty_folders,
        }
    }
}

/// One line of the duplicates: a group, or the position of a copy in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Group(usize),
    Copy(usize, usize),
}

/// Cleaning one known place, from the check to the result.
pub enum PlaceStage {
    Checking,
    Ready(Measured),
    Running { files: u64, progress: Arc<CleanupProgress> },
    Done(PlaceReport),
}

pub struct PlaceDialog {
    pub known: Known,
    pub stage: PlaceStage,
    pub cancel: CancelToken,
    pub confirm: bool,
}

pub struct Reclaim {
    /// Tells results for this scan from those of an earlier one.
    pub id: u64,
    pub open: bool,
    pub page: Page,
    pub options: Options,
    pub search: Option<(Arc<SearchProgress>, CancelToken)>,
    /// A search has finished, even if it found nothing.
    pub searched: bool,
    pub found: Arc<Duplicates>,
    pub show_folders: bool,
    pub rows: Vec<Row>,
    /// The line with the keyboard.
    pub at: Option<usize>,
    /// Chosen copies and their size, for this state of the cleanup list.
    chosen: Option<(u64, usize, u64)>,
    /// Position in `text::AGES`.
    pub age: usize,
    pub finds: Option<Finds>,
    finds_number: u64,
    pub known: Vec<Measured>,
    pub measuring: bool,
    pub place: Option<PlaceDialog>,
}

impl Default for Reclaim {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Relaxed),
            open: false,
            page: Page::default(),
            options: Options { min_size: 1 << 20, app_data: false },
            search: None,
            searched: false,
            found: Arc::default(),
            show_folders: false,
            rows: Vec::new(),
            at: None,
            chosen: None,
            age: 3,
            finds: None,
            finds_number: 0,
            known: Vec::new(),
            measuring: false,
            place: None,
        }
    }
}

impl Drop for Reclaim {
    fn drop(&mut self) {
        if let Some((_, c)) = &self.search {
            c.cancel();
        }
    }
}

/// The current time as Windows counts it.
pub fn now() -> i64 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    (unix + 11_644_473_600) * 10_000_000
}

pub type Work<T> = Box<dyn FnOnce() -> T + Send>;

impl Reclaim {
    pub fn is_settled(&self) -> bool {
        let place = self.place.as_ref().map(|p| &p.stage);
        self.search.is_none()
            && !self.measuring
            && (!self.open || self.finds.is_some())
            && !matches!(place, Some(PlaceStage::Checking | PlaceStage::Running { .. }))
    }

    pub fn is_cleaning(&self) -> bool {
        self.place.as_ref().is_some_and(|p| matches!(p.stage, PlaceStage::Running { .. }))
    }

    /// Shows a new or changed result.
    pub fn set_found(&mut self, found: Duplicates) {
        self.found = Arc::new(found);
        self.make_rows();
    }

    pub fn make_rows(&mut self) {
        self.rows.clear();
        self.chosen = None;
        self.at = None;
        for (i, g) in self.found.groups().iter().enumerate().filter(|(_, g)| g.is_folder() == self.show_folders) {
            self.rows.push(Row::Group(i));
            self.rows.extend((0..g.copies().len()).map(|k| Row::Copy(i, k)));
        }
    }

    pub fn node(&self, r: Row) -> Option<NodeId> {
        let Row::Copy(g, c) = r else { return None };
        Some(self.found.groups().get(g)?.copies().get(c)?.node)
    }

    /// Drops everything that was removed or replaced.
    pub fn drop_outdated(&mut self, t: &Tree) {
        if self.searched {
            let mut d = (*self.found).clone();
            d.drop_outdated(t);
            self.set_found(d);
        }
        if let Some(f) = &mut self.finds {
            for i in [&mut f.old_files, &mut f.downloads, &mut f.empty_folders] {
                let mut nodes = std::mem::take(&mut i.nodes);
                nodes.retain(|n| !t.has(*n, flag::REMOVED | flag::EXCLUDED));
                *i = Items::new(t, nodes);
            }
        }
    }
}

impl Session {
    pub fn start_search(&mut self, system: &System) -> Work<(u64, Option<Duplicates>)> {
        let (progress, cancel) = (Arc::new(SearchProgress::default()), CancelToken::default());
        let r = &mut self.reclaim;
        r.search = Some((progress.clone(), cancel.clone()));
        let (id, options, shielded) = (r.id, r.options, r.found.shielded.clone());
        let (tree, system) = (self.tree.clone(), system.clone());
        Box::new(move || {
            let search = {
                let t = tree.read().unwrap_or_else(PoisonError::into_inner);
                Search::new(&t, &system.places, &options, shielded)
            };
            (id, search.run(&*system.contents, &progress, &cancel))
        })
    }

    /// `None` if the search was stopped. Then the earlier result stays.
    pub fn searched(&mut self, found: Option<Duplicates>) {
        self.reclaim.search = None;
        if let Some(mut d) = found {
            // The tree can have changed during the search.
            d.drop_outdated(&self.tree.read().unwrap_or_else(PoisonError::into_inner));
            let r = &mut self.reclaim;
            r.searched = true;
            r.show_folders &= d.groups().iter().any(|g| g.is_folder());
            r.set_found(d);
            r.page = Page::Duplicates;
        }
    }

    /// Selects copies by a rule in all groups on the screen. Returns how many groups the rule
    /// says nothing about.
    pub fn choose(&mut self, system: &System, keep: &Keep) -> usize {
        let t = self.tree.read().unwrap_or_else(PoisonError::into_inner);
        let found = self.reclaim.found.clone();
        let shown = found.groups().iter().filter(|g| g.is_folder() == self.reclaim.show_folders);
        let mut other = 0;
        let (mut off, mut on) = (HashSet::new(), Vec::new());
        for g in shown {
            match g.choose(keep, &found.shielded) {
                Some(v) => {
                    off.extend(g.copies().iter().map(|c| c.node));
                    on.extend(v);
                }
                None => other += 1,
            }
        }
        let list = &mut self.cleaning.list;
        list.take_off_all(&off);
        for n in on {
            // What cannot be removed, such as a protected place, simply stays.
            let _ = list.add(&t, &system.places, &found, n);
        }
        drop(t);
        self.cleaning.changed();
        other
    }

    pub fn choose_none(&mut self) {
        let r = &self.reclaim;
        let all: HashSet<NodeId> = r.rows.iter().filter_map(|x| r.node(*x)).collect();
        self.cleaning.list.take_off_all(&all);
        self.cleaning.changed();
    }

    /// Protects the copies in a folder, or ends that. Selected copies there leave the list.
    pub fn shield(&mut self, folder: WinPath, on: bool) {
        let found = Arc::make_mut(&mut self.reclaim.found);
        found.shielded.retain(|f| *f != folder);
        if on {
            found.shielded.push(folder);
        }
        let hit = found.groups().iter().flat_map(|g| g.copies()).filter(|c| found.is_shielded(&c.path));
        let off: HashSet<NodeId> = hit.map(|c| c.node).collect();
        self.cleaning.list.take_off_all(&off);
        self.cleaning.changed();
    }

    pub fn forget_duplicates(&mut self) {
        self.choose_none();
        let r = &mut self.reclaim;
        r.searched = false;
        r.page = Page::Cards;
        r.set_found(r.found.forget());
    }

    /// Number and size of the copies on the screen that are in the cleanup list.
    pub fn chosen_copies(&mut self) -> (usize, u64) {
        let version = self.cleaning.version;
        let r = &self.reclaim;
        if let Some((v, n, size)) = r.chosen
            && v == version
        {
            return (n, size);
        }
        let shown = r.found.groups().iter().filter(|g| g.is_folder() == r.show_folders).flat_map(|g| g.copies());
        let (n, size) =
            shown.filter(|c| self.cleaning.contains(c.node)).fold((0, 0), |(n, size), c| (n + 1, size + c.allocated));
        self.reclaim.chosen = Some((version, n, size));
        (n, size)
    }

    pub fn load_finds(&mut self, system: &System) -> Work<(u64, u64, Finds)> {
        let r = &mut self.reclaim;
        r.finds = None;
        r.finds_number += 1;
        let (id, number, age) = (r.id, r.finds_number, r.age);
        let (tree, system) = (self.tree.clone(), system.clone());
        Box::new(move || {
            let t = tree.read().unwrap_or_else(PoisonError::into_inner);
            let days = text::AGES.get(age).map_or(365, |a| a.1.abs());
            let old = finds::old_large_files(&t, &system.places, text::LARGE, now() - days * TICKS_PER_DAY);
            let f = Finds {
                old_files: Items::new(&t, old),
                downloads: Items::new(&t, finds::old_downloads(&t, &system.places, now())),
                empty_folders: Items::new(&t, finds::empty_folders(&t, &system.places)),
            };
            (id, number, f)
        })
    }

    pub fn loaded_finds(&mut self, number: u64, f: Finds) {
        if number == self.reclaim.finds_number {
            self.reclaim.finds = Some(f);
        }
    }

    /// Adds all items of a list, or takes all off.
    pub fn list_all(&mut self, system: &System, k: Kind, on: bool) -> Option<Problem> {
        let nodes = self.reclaim.finds.as_ref().map(|f| f.of(k).nodes.clone()).unwrap_or_default();
        let mut problem = None;
        if on {
            let t = self.tree.read().unwrap_or_else(PoisonError::into_inner);
            for n in nodes {
                problem = self.cleaning.list.add(&t, &system.places, &self.reclaim.found, n).err().or(problem);
            }
        } else {
            self.cleaning.list.take_off_all(&nodes.into_iter().collect());
        }
        self.cleaning.changed();
        problem
    }

    // ---- known places --------------------------------------------------------------

    pub fn check_place(&mut self, system: &System, known: Known) -> Work<(u64, Option<Measured>)> {
        let cancel = CancelToken::default();
        self.reclaim.place =
            Some(PlaceDialog { known, stage: PlaceStage::Checking, cancel: cancel.clone(), confirm: false });
        let (id, system) = (self.reclaim.id, system.clone());
        Box::new(move || (id, look(known, &system.tools(), now(), &cancel)))
    }

    /// Starts deleting what the dialog shows.
    pub fn clean_place(&mut self, system: &System) -> Result<Work<(u64, PlaceReport, Vec<WinPath>)>, String> {
        let path = system.log.clone().ok_or(text::NO_LOG_FOLDER)?;
        let mut log = ActionLog::open(&path).map_err(|e| Problem::Log(e.to_string()).to_string())?;
        let changed = || text::LIST_CHANGED.to_owned();
        let d = self.reclaim.place.as_mut().ok_or_else(changed)?;
        let PlaceStage::Ready(m) = &d.stage else { return Err(changed()) };
        let (seen, roots) = (m.figures(), m.roots().cloned().collect());
        let plan = m.clone().approve(seen).ok_or_else(changed)?;
        let progress = Arc::new(CleanupProgress::default());
        d.stage = PlaceStage::Running { files: plan.files(), progress: progress.clone() };
        d.confirm = false;
        let (id, system, cancel) = (self.reclaim.id, system.clone(), d.cancel.clone());
        Ok(Box::new(move || (id, clean(plan, &system.tools(), &mut log, now(), &progress, &cancel), roots)))
    }

    pub fn measured(&mut self, m: Measured) {
        let v = &mut self.reclaim.known;
        match v.iter_mut().find(|x| x.known == m.known) {
            Some(x) => *x = m,
            None => v.push(m),
        }
    }
}
