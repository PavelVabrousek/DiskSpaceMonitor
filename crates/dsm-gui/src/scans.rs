//! Saved scans, exports and the comparison of two scans. All work runs on other threads.

use crate::reclaim::Work;
use crate::session::Session;
use crate::views::ListState;
use crate::{System, text};
use dsm_core::compare::{Change, Comparison, compare};
use dsm_core::export::{Report, format_time, write_csv};
use dsm_core::log::scans_folder;
use dsm_core::platform::Shell;
use dsm_core::saved::{self, About, SavedScan};
use dsm_core::scan::ScanSummary;
use dsm_core::tree::{SizeMode, Tree};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::time::Duration;

/// The page with saved scans.
#[derive(Default)]
pub struct State {
    pub open: bool,
    /// `None` while the folder is read.
    pub list: Option<Vec<Row>>,
    /// What is being done right now.
    pub working: Option<&'static str>,
    /// A file is being written, so the window should not close yet.
    pub writing: bool,
    pub message: Option<String>,
}

/// A saved scan, with texts for display.
pub struct Row {
    pub scan: SavedScan,
    pub names: String,
    pub taken: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
}

pub enum Answer {
    List(Result<Vec<Row>, String>),
    /// What to tell the user, or nothing if they changed their mind.
    Written(Option<String>),
    Opened(Box<(About, Tree)>),
    Compared(Box<Page>),
    Failed(String),
}

/// Such as `2026-12-25 11:51`, as the clock showed it here.
pub fn local(shell: &dyn Shell, ticks: i64) -> String {
    format_time(shell.local_time(ticks)).replace('T', " ").get(..16).unwrap_or_default().to_owned()
}

pub fn list(system: &System) -> Work<Answer> {
    let system = system.clone();
    Box::new(move || {
        let Some(log) = &system.log else { return Answer::List(Err(text::NO_LOG_FOLDER.into())) };
        let row = |scan: SavedScan| Row {
            names: scan.about.names.join(", "),
            taken: local(&*system.shell, scan.about.taken),
            scan,
        };
        let found = saved::list(&scans_folder(log));
        Answer::List(found.map(|l| l.into_iter().map(row).collect()).map_err(|e| e.to_string()))
    })
}

/// Copying the tree is quick. Nobody has to wait while the copy is written.
fn copy(s: &Session) -> impl FnOnce() -> Tree + Send + 'static {
    let tree = s.tree.clone();
    move || tree.read().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn save(s: &Session, system: &System) -> Work<Answer> {
    let (system, about, tree) = (system.clone(), s.about(), copy(s));
    Box::new(move || {
        let Some(log) = &system.log else { return Answer::Failed(text::NO_LOG_FOLDER.into()) };
        let time = system.shell.local_time(about.taken);
        match saved::save(&tree(), &about, &scans_folder(log), time) {
            Ok(_) => Answer::Written(Some(text::SCAN_SAVED.into())),
            Err(e) => Answer::Failed(text::could_not(text::SAVE_SCAN, &e.to_string())),
        }
    })
}

pub fn export(s: &Session, system: &System, format: Format, mode: SizeMode) -> Work<Answer> {
    let (system, about, tree) = (system.clone(), s.about(), copy(s));
    Box::new(move || {
        let tree = tree();
        let ending = if format == Format::Csv { "csv" } else { "json" };
        let name = saved::file_name(&tree, system.shell.local_time(about.taken));
        let Some(path) = system.shell.pick_new_file(&format!("{name}.{ending}"), ending) else {
            return Answer::Written(None);
        };
        let path = path.to_string();
        let done = saved::create_new(Path::new(&path), |out| match format {
            Format::Csv => write_csv(&tree, out),
            Format::Json => Report::new(&tree, &summary(&about), mode, 1000).write_json(out),
        });
        match done {
            Ok(()) => Answer::Written(Some(text::exported(&path))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Answer::Failed(text::file_exists(&path)),
            Err(e) => Answer::Failed(text::could_not(text::EXPORT, &e.to_string())),
        }
    })
}

/// Only finished scans are saved.
pub fn summary(a: &About) -> ScanSummary {
    ScanSummary {
        cancelled: false,
        elapsed: Duration::from_millis(a.milliseconds),
        unconfirmed_sizes: a.unconfirmed_sizes,
    }
}

pub fn open(path: PathBuf) -> Work<Answer> {
    Box::new(move || match saved::open(&path) {
        Ok(s) => Answer::Opened(Box::new(s)),
        Err(e) => Answer::Failed(text::could_not(text::OPEN_SAVED, &e.to_string())),
    })
}

/// Compares the scan on the screen with a saved one. The older one is the starting point.
pub fn compare_with(s: &Session, system: &System, path: PathBuf) -> Work<Answer> {
    let (system, about, tree) = (system.clone(), s.about(), copy(s));
    Box::new(move || {
        let (other_about, other) = match saved::open(&path) {
            Ok(x) => x,
            Err(e) => return Answer::Failed(text::could_not(text::COMPARE, &e.to_string())),
        };
        let shown = (about, tree());
        let saved = (other_about, other);
        let (old, new) = if saved.0.taken <= shown.0.taken { (saved, shown) } else { (shown, saved) };
        let [Some(allocated), Some(logical)] =
            [SizeMode::Allocated, SizeMode::Logical].map(|m| compare(&old.1, &new.1, m))
        else {
            return Answer::Failed(text::NOTHING_IN_COMMON.into());
        };
        let when = |a: &About| local(&*system.shell, a.taken);
        Answer::Compared(Box::new(Page::new([allocated, logical], &old.0, &new.0, when(&old.0), when(&new.0))))
    })
}

// ---- the comparison on the screen ---------------------------------------------------------

/// A visible line: which change, and how deep it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub change: u32,
    pub level: u16,
}

pub struct Page {
    /// By allocated size, and by logical size.
    data: [Comparison; 2],
    mode: SizeMode,
    pub before: String,
    pub after: String,
    /// Reasons why a difference may not be real.
    pub notes: Vec<String>,
    pub shrunk_first: bool,
    open: HashSet<u32>,
    pub lines: Vec<Line>,
    pub selected: Option<usize>,
    pub tree: ListState,
    pub files: ListState,
    /// Positions in the list of files, in the order they are shown.
    pub order: Vec<u32>,
    pub selected_file: Option<usize>,
}

impl Page {
    fn new(data: [Comparison; 2], old: &About, new: &About, before: String, after: String) -> Self {
        let first = &data[0];
        let mut notes = Vec::new();
        if !first.other_drives.is_empty() {
            notes.push(text::other_drive(&first.other_drives.join(", ")));
        }
        if !first.only_once.is_empty() {
            notes.push(text::only_once(&first.only_once.join(", ")));
        }
        let same = |a: &[String], b: &[String]| a.iter().collect::<HashSet<_>>() == b.iter().collect::<HashSet<_>>();
        if !same(&old.exclusions, &new.exclusions) {
            notes.push(text::OTHER_EXCLUSIONS.into());
        }
        if old.fast != new.fast {
            notes.push(text::OTHER_KIND.into());
        }
        let mut p = Self {
            data,
            mode: SizeMode::Allocated,
            before,
            after,
            notes,
            shrunk_first: false,
            open: HashSet::new(),
            lines: Vec::new(),
            selected: None,
            tree: ListState::with_focus(),
            files: ListState::default(),
            order: Vec::new(),
            selected_file: None,
        };
        p.start();
        p
    }

    fn start(&mut self) {
        self.open = self.data().roots.iter().copied().collect();
        self.selected = None;
        self.selected_file = None;
        self.arrange();
    }

    pub fn data(&self) -> &Comparison {
        &self.data[usize::from(self.mode == SizeMode::Logical)]
    }

    pub fn change(&self, n: u32) -> Option<&Change> {
        self.data().changes.get(n as usize)
    }

    /// Before and after, over everything that was compared.
    pub fn total(&self) -> (u64, u64) {
        let d = self.data();
        d.roots.iter().filter_map(|r| self.change(*r)).fold((0, 0), |a, c| (a.0 + c.before, a.1 + c.after))
    }

    pub fn set_mode(&mut self, mode: SizeMode) {
        if self.mode != mode {
            self.mode = mode;
            self.start();
        }
    }

    pub fn set_shrunk_first(&mut self, on: bool) {
        if self.shrunk_first != on {
            self.shrunk_first = on;
            self.selected = None;
            self.selected_file = None;
            self.arrange();
        }
    }

    pub fn is_open(&self, n: u32) -> bool {
        self.open.contains(&n)
    }

    pub fn set_open(&mut self, n: u32, open: bool) {
        let selected = self.selected.and_then(|i| self.lines.get(i)).map(|l| l.change);
        if open {
            self.open.insert(n);
        } else {
            self.open.remove(&n);
        }
        self.arrange();
        self.selected = selected.and_then(|s| self.lines.iter().position(|l| l.change == s));
    }

    fn arrange(&mut self) {
        let d = self.data();
        let mut lines = Vec::new();
        // The last one on the stack comes first.
        let mut stack: Vec<Line> = d.roots.iter().rev().map(|r| Line { change: *r, level: 0 }).collect();
        while let Some(l) = stack.pop() {
            lines.push(l);
            let Some(c) = d.changes.get(l.change as usize).filter(|_| self.open.contains(&l.change)) else { continue };
            let inside = c.inside.iter().map(|i| Line { change: *i, level: l.level.saturating_add(1) });
            // The lists start with the largest growth.
            if self.shrunk_first { stack.extend(inside) } else { stack.extend(inside.rev()) }
        }
        let mut order: Vec<u32> = (0..d.files.len() as u32).collect();
        let grown = |i: &u32| d.files[*i as usize].difference();
        if self.shrunk_first {
            order.sort_by_key(grown);
        } else {
            order.sort_by_key(|i| std::cmp::Reverse(grown(i)));
        }
        (self.lines, self.order) = (lines, order);
    }
}
