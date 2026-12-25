//! The window: puts the views together and carries out what they ask for.

use crate::backup;
use crate::cleaning::{Cleaning, Stage, Work};
use crate::reclaim::{Finds, Page, PlaceStage};
use crate::scans;
use crate::session::Session;
use crate::views::fast::{self, FastScan, Reading};
use crate::views::{
    Action, ListState, backup as backup_view, bars, bin, choose, cleanup, compare, largest, map, reclaim,
    scans as scans_view, start, tree, types,
};
use crate::{style, text};
use dsm_core::cleanup::known::{Known, Measured, PlaceReport, look};
use dsm_core::cleanup::{CleanupReport, ReviewedPlan, Tools, empty_bin};
use dsm_core::duplicates::{Duplicates, Keep};
use dsm_core::exclude::Exclusions;
use dsm_core::fast::{FastDisk, FastError, FastSource};
use dsm_core::log::{self, ActionLog, Event as LogEvent, Line};
use dsm_core::ntfs::Table;
use dsm_core::path::WinPath;
use dsm_core::platform::{
    BinInfo, ContentReader, RecycleBin, Remover, ScanPlatform, Shell, SysError, VolumeInfo, Writer,
};
use dsm_core::protect::Places;
use dsm_core::restore::RestoreTo;
use dsm_core::scan::{CancelToken, Phase};
use dsm_core::settings::{Settings, Theme};
use dsm_core::tree::{NodeId, SizeMode};
use eframe::egui::{
    self, Align, Button, CentralPanel, Context, Event, Frame, Key, Layout, Margin, Modifiers, Panel, ScrollArea,
    TextEdit, ThemePreference, Ui, Window,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Everything the window needs from the operating system.
#[derive(Clone)]
pub struct System {
    pub disk: Arc<dyn ScanPlatform>,
    pub shell: Arc<dyn Shell>,
    pub remover: Arc<dyn Remover>,
    pub contents: Arc<dyn ContentReader>,
    pub bin: Arc<dyn RecycleBin>,
    pub writer: Arc<dyn Writer>,
    /// Reads the file table of a drive for the fast scan.
    pub fast: Arc<dyn FastSource>,
    pub places: Arc<Places>,
    /// The file that records every removal. Nothing is removed without it.
    pub log: Option<PathBuf>,
}

impl System {
    pub(crate) fn tools(&self) -> Tools<'_> {
        Tools { platform: &*self.disk, remover: &*self.remover, contents: &*self.contents, places: &self.places }
    }
}

/// Results of work on other threads. A number tells for which scan they are.
enum Message {
    Drives(Vec<VolumeInfo>),
    Folder(WinPath),
    /// The file table, for the request with this number.
    Table(u64, Box<Result<Table, FastError>>),
    Scans(Box<scans::Answer>),
    Failed(String),
    Reviewed(u64, Option<ReviewedPlan>),
    Cleaned(CleanupReport),
    Bins(bin::Bins),
    Emptied(Option<String>, Vec<WinPath>),
    Unfinished(Vec<Line>),
    Searched(u64, Option<Duplicates>),
    Finds(u64, u64, Finds),
    Measured(u64, Measured),
    AllMeasured(u64),
    PlaceChecked(u64, Option<Measured>),
    PlaceCleaned(u64, PlaceReport, Vec<WinPath>),
    KeepIn(WinPath),
    Protect(WinPath),
    Backup(u64, Box<backup::Answer>),
    BackupPlace(WinPath),
    OpenBackup(WinPath),
    RestoreFolder(WinPath),
}

pub struct App {
    system: System,
    ctx: Context,
    sender: Sender<Message>,
    messages: Receiver<Message>,

    drives: Option<Vec<start::Drive>>,
    start_error: Option<String>,
    session: Option<Session>,
    fast: Option<FastScan>,
    scans: scans::State,
    comparison: Option<scans::Page>,
    /// The last settings in the file, and since when they differ from those in use.
    stored: Settings,
    unsaved_since: Option<Instant>,
    /// Counts reads of a file table, so a cancelled one is not taken for the current one.
    fast_number: u64,

    mode: SizeMode,
    theme: ThemePreference,
    exclusions: Vec<String>,
    new_exclusion: String,
    exclusion_error: Option<String>,
    show_exclusions: bool,
    show_skipped: bool,
    notice: Option<(String, Instant)>,

    tree: ListState,
    largest: ListState,
    types: ListState,
    map: map::MapState,
    review: ListState,
    choose: ListState,
    place: ListState,
    bins: bin::BinState,
    backup: backup::State,
    unfinished: Vec<Line>,
    /// The window was closed during a cleanup and closes when the current item is done.
    closing: bool,
}

impl App {
    pub fn new(ctx: &Context, system: System) -> Self {
        style::install(ctx);
        let (sender, messages) = channel();
        let mut app = Self {
            system,
            ctx: ctx.clone(),
            sender,
            messages,
            drives: None,
            start_error: None,
            session: None,
            fast: None,
            fast_number: 0,
            scans: scans::State::default(),
            comparison: None,
            stored: Settings::default(),
            unsaved_since: None,
            mode: SizeMode::default(),
            theme: ThemePreference::System,
            exclusions: Vec::new(),
            new_exclusion: String::new(),
            exclusion_error: None,
            show_exclusions: false,
            show_skipped: false,
            notice: None,
            tree: ListState::default(),
            largest: ListState::default(),
            types: ListState::default(),
            map: map::MapState::default(),
            review: ListState::default(),
            choose: ListState::default(),
            place: ListState::default(),
            bins: bin::BinState::default(),
            backup: backup::State::default(),
            unfinished: Vec::new(),
            closing: false,
        };
        app.load_settings();
        app.load_drives();
        if let Some(path) = app.system.log.clone() {
            app.in_background(move || match log::unfinished(&path) {
                Ok(l) if l.is_empty() => None,
                Ok(l) => Some(Message::Unfinished(l)),
                Err(e) => Some(Message::Failed(e.to_string())),
            });
        }
        app
    }

    pub fn scan(&mut self, folders: Vec<WinPath>) {
        self.scan_with(self.system.disk.clone(), folders);
    }

    /// Reads the file table of a drive. Windows may ask the user for administrator rights.
    fn read_table(&mut self, drive: VolumeInfo) {
        self.fast_number += 1;
        let reading = Reading { done: Arc::default(), cancel: CancelToken::default(), since: Instant::now() };
        let (number, source, done, cancel) =
            (self.fast_number, self.system.fast.clone(), reading.done.clone(), reading.cancel.clone());
        self.fast = Some(FastScan { drive: drive.clone(), reading: Some(reading) });
        self.in_background(move || {
            let read = std::panic::AssertUnwindSafe(|| source.read_table(&drive, &done, &cancel));
            // Whatever goes wrong, the window must get an answer and go on with the standard scan.
            let table = std::panic::catch_unwind(read);
            let table = table.unwrap_or(Err(FastError::Malformed("reading it stopped unexpectedly")));
            Some(Message::Table(number, Box::new(table)))
        });
    }

    /// Scans with the file table, or in the standard way if there is none.
    fn received_table(&mut self, number: u64, table: Result<Table, FastError>) {
        if number != self.fast_number {
            return;
        }
        let Some(FastScan { drive, reading: Some(reading) }) = self.fast.take() else { return };
        let folders = vec![WinPath::from(drive.root.as_str())];
        match table {
            Ok(t) => {
                self.scan_with(Arc::new(FastDisk::new(self.system.disk.clone(), &drive, t)), folders);
                if let Some(s) = &mut self.session {
                    s.fast = Some((drive, reading.since.elapsed()));
                }
            }
            Err(e) => {
                self.scan(folders);
                self.notice = Some((text::no_fast_scan(&e.to_string()), Instant::now()));
            }
        }
    }

    fn fast_request(&mut self, r: fast::Request) {
        let Some(f) = self.fast.take() else { return };
        match r {
            fast::Request::Start => self.read_table(f.drive),
            fast::Request::Standard => self.scan(vec![WinPath::from(f.drive.root.as_str())]),
            fast::Request::Cancel => {
                if let Some(r) = f.reading {
                    r.cancel.cancel();
                }
            }
        }
    }

    fn scan_with(&mut self, disk: Arc<dyn ScanPlatform>, folders: Vec<WinPath>) {
        match Session::start(disk, &self.ctx, folders, &self.exclusions, self.mode) {
            Ok(s) => {
                self.show_session(s);
            }
            Err(e) => {
                self.session = None;
                self.start_error = Some(e);
            }
        }
    }

    fn show_session(&mut self, s: Session) {
        self.session = Some(s);
        self.comparison = None;
        self.start_error = None;
        self.notice = None;
        self.show_skipped = false;
        (self.tree, self.largest, self.types) = Default::default();
        self.map = map::MapState::default();
        self.tree.take_focus = true;
    }

    // ---- settings ------------------------------------------------------------------

    fn load_settings(&mut self) {
        let Some(log) = &self.system.log else { return };
        match Settings::load(&log::settings_path(log)) {
            Ok(s) => {
                self.mode = s.size;
                self.theme = match s.theme {
                    Theme::System => ThemePreference::System,
                    Theme::Light => ThemePreference::Light,
                    Theme::Dark => ThemePreference::Dark,
                };
                if s.theme != Theme::System {
                    self.ctx.set_theme(self.theme);
                }
                self.ctx.set_zoom_factor(s.zoom_percent as f32 / 100.0);
                self.exclusions.clone_from(&s.exclusions);
                self.stored = s;
            }
            // The file stays as it is until the user changes a setting.
            Err(e) => self.start_error = Some(text::could_not(text::READ_SETTINGS, &e.to_string())),
        }
    }

    fn settings(&self) -> Settings {
        Settings {
            size: self.mode,
            theme: match self.theme {
                ThemePreference::System => Theme::System,
                ThemePreference::Light => Theme::Light,
                ThemePreference::Dark => Theme::Dark,
            },
            zoom_percent: (self.ctx.zoom_factor() * 100.0).round() as u32,
            exclusions: self.exclusions.clone(),
        }
    }

    /// Writes changed settings after a moment without further changes, or `now`.
    fn keep_settings(&mut self, now: bool) {
        let s = self.settings();
        if s == self.stored {
            self.unsaved_since = None;
            return;
        }
        let since = *self.unsaved_since.get_or_insert_with(Instant::now);
        let wait = Duration::from_millis(500);
        if !now && since.elapsed() < wait {
            self.ctx.request_repaint_after(wait);
            return;
        }
        self.unsaved_since = None;
        if let Some(log) = &self.system.log
            && let Err(e) = s.save(&log::settings_path(log))
        {
            self.notice = Some((text::could_not(text::KEEP_SETTINGS, &e.to_string()), Instant::now()));
        }
        // Without this, a failure would come back in every frame.
        self.stored = s;
    }

    // ---- saved scans ---------------------------------------------------------------

    fn scans_job(&mut self, working: &'static str, writing: bool, work: crate::reclaim::Work<scans::Answer>) {
        self.scans.working = Some(working);
        self.scans.writing = writing;
        self.scans.message = None;
        self.in_background(move || {
            // Whatever goes wrong, the window must get an answer.
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            let failed = |_| scans::Answer::Failed(text::STOPPED_UNEXPECTEDLY.into());
            Some(Message::Scans(Box::new(done.unwrap_or_else(failed))))
        });
    }

    fn load_scans(&mut self) {
        let work = scans::list(&self.system);
        self.in_background(move || Some(Message::Scans(Box::new(work()))));
    }

    fn scans_request(&mut self, r: scans_view::Request) {
        use scans_view::Request as R;
        let shown = self.session.as_ref().filter(|s| s.is_complete());
        match (r, shown) {
            (R::Open(path), _) => self.scans_job(text::OPENING, false, scans::open(path)),
            (R::Save, Some(s)) => {
                let work = scans::save(s, &self.system);
                self.scans_job(text::SAVING, true, work);
            }
            (R::Export(f), Some(s)) => {
                let work = scans::export(s, &self.system, f, self.mode);
                self.scans_job(text::EXPORTING, true, work);
            }
            (R::Compare(path), Some(s)) => {
                let work = scans::compare_with(s, &self.system, path);
                self.scans_job(text::COMPARING, false, work);
            }
            (R::ShowFolder, _) => {
                let (shell, log) = (self.system.shell.clone(), self.system.log.clone());
                self.in_background(move || {
                    let folder = log::scans_folder(&log?);
                    let done = std::fs::create_dir_all(&folder).map_err(|e| e.to_string());
                    let open = |()| shell.open(&WinPath::from(folder.to_str()?)).err().map(|e| e.to_string());
                    let e = done.map_or_else(Some, open)?;
                    Some(Message::Scans(Box::new(scans::Answer::Failed(text::could_not(text::SCANS_FOLDER, &e)))))
                });
            }
            _ => {}
        }
    }

    fn scans_answer(&mut self, a: scans::Answer) {
        use scans::Answer as A;
        if !matches!(a, A::List(_)) {
            self.scans.working = None;
            self.scans.writing = false;
        }
        match a {
            A::List(Ok(l)) => self.scans.list = Some(l),
            A::List(Err(e)) => {
                self.scans.list = Some(Vec::new());
                self.scans.message = Some(e);
            }
            A::Written(m) => {
                self.scans.message = m;
                self.load_scans();
            }
            A::Failed(e) => self.scans.message = Some(e),
            A::Opened(o) => {
                let (about, tree) = *o;
                let taken = scans::local(&*self.system.shell, about.taken);
                if let Some(s) = &self.session {
                    s.stop();
                }
                self.show_session(Session::from_saved(&self.ctx, about, tree, taken, self.mode));
                self.scans.open = false;
            }
            A::Compared(p) => {
                self.comparison = Some(*p);
                self.scans.open = false;
            }
        }
    }

    /// True if no work is running and everything shown is up to date.
    pub fn is_settled(&self) -> bool {
        self.session.as_ref().map_or(self.drives.is_some(), Session::is_settled)
            && (!self.bins.open || self.bins.bins.is_some())
            && self.backup.is_settled()
            && self.scans.working.is_none()
            && (!self.scans.open || self.scans.list.is_some())
            && self.fast.as_ref().is_none_or(|f| f.reading.is_none())
    }

    /// What the scan is doing, or `None` on the start screen.
    pub fn phase(&self) -> Option<Phase> {
        self.session.as_ref().map(|s| s.progress.phase())
    }

    /// Runs `work` on another thread, because drives and other programs can be slow to answer.
    fn in_background(&self, work: impl FnOnce() -> Option<Message> + Send + 'static) {
        let (sender, ctx) = (self.sender.clone(), self.ctx.clone());
        let started = std::thread::Builder::new().name("request".into()).spawn(move || {
            if let Some(m) = work() {
                // Sending fails only if the window is already closed.
                let _ = sender.send(m);
                ctx.request_repaint();
            }
        });
        if let Err(e) = started {
            let _ = self.sender.send(Message::Failed(e.to_string()));
        }
    }

    fn load_drives(&self) {
        let platform = self.system.disk.clone();
        self.in_background(move || Some(Message::Drives(platform.volumes())));
    }

    fn load_bins(&mut self) {
        self.bins.bins = None;
        let system = self.system.clone();
        self.in_background(move || {
            let read = |v: VolumeInfo| {
                let info = system.bin.info(&v.root).map_err(|e| e.to_string());
                (v.root, info)
            };
            Some(Message::Bins(system.disk.volumes().into_iter().map(read).collect()))
        });
    }

    fn empty_bins(&mut self, which: Vec<(String, BinInfo)>) {
        self.bins.bins = None;
        let system = self.system.clone();
        self.in_background(move || {
            let run = || -> Result<(), String> {
                let path = system.log.as_ref().ok_or(text::NO_LOG_FOLDER)?;
                let mut log = ActionLog::open(path).map_err(|e| e.to_string())?;
                for (root, seen) in &which {
                    let r = empty_bin(&*system.bin, root, *seen, &mut log);
                    r.map_err(|e| text::could_not(&text::empty_drive(root), &e.to_string()))?;
                }
                Ok(())
            };
            let drives = which.iter().map(|(root, _)| root.as_str().into()).collect();
            Some(Message::Emptied(run().err(), drives))
        });
    }

    fn receive(&mut self) {
        while let Ok(m) = self.messages.try_recv() {
            match m {
                Message::Drives(v) => self.drives = Some(start::drives(v)),
                Message::Folder(f) => self.scan(vec![f]),
                Message::Scans(a) => self.scans_answer(*a),
                Message::Table(n, t) => self.received_table(n, *t),
                Message::Reviewed(n, plan) => {
                    if let Some(s) = &mut self.session {
                        s.cleaning.reviewed(n, plan);
                    }
                }
                Message::Cleaned(report) => {
                    if let Some(s) = &mut self.session {
                        s.cleaned(report);
                    }
                    self.load_bins();
                }
                Message::Bins(b) => self.bins.bins = Some(b),
                Message::Emptied(problem, drives) => {
                    if let Some(s) = &mut self.session {
                        s.check_drives(drives.iter());
                    }
                    self.bins.message = problem;
                    self.load_bins();
                }
                Message::Failed(e) => self.notice = Some((e, Instant::now())),
                Message::Unfinished(l) => self.unfinished = l,
                Message::Backup(n, a) if self.backup.is_current(n) => self.backup_answer(*a),
                Message::BackupPlace(f) => {
                    let job = self.backup.choose_place(f, &self.system);
                    self.backup_job(job);
                }
                Message::OpenBackup(f) => {
                    let job = self.backup.open(f, &self.system);
                    self.backup_job(Some(job));
                }
                Message::RestoreFolder(f) => {
                    if let backup::Stage::Show(o) = &mut self.backup.stage {
                        o.to = RestoreTo::Folder(f);
                    }
                }
                m => self.receive_finds(m),
            }
        }
        if self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(10)) {
            self.notice = None;
        }
    }

    fn backup_job(&self, job: Option<Work<(u64, Option<backup::Answer>)>>) {
        if let Some(job) = job {
            self.in_background(move || {
                let (n, answer) = job();
                Some(Message::Backup(n, Box::new(answer?)))
            });
        }
    }

    fn backup_answer(&mut self, a: backup::Answer) {
        match &a {
            backup::Answer::Copied(r) => {
                if let Some(s) = &mut self.session {
                    s.backed_up(r);
                }
                self.load_bins();
            }
            backup::Answer::Restored(r) if r.restored > 0 => {
                if let Some(s) = &mut self.session {
                    s.changed_outside(&self.backup.restored_into);
                }
            }
            _ => {}
        }
        self.backup.receive(a);
    }

    fn backup_request(&mut self, r: backup_view::Request) {
        use backup_view::Request as R;
        let job = match r {
            R::Place(f) => self.backup.choose_place(f, &self.system),
            R::PickPlace => return self.pick(Message::BackupPlace),
            R::Drives => Some(self.backup.load_drives(&self.system)),
            R::Start(seen) => self.or_notice(|b, s| b.start_copy(seen, s)),
            R::Open(f) => Some(self.backup.open(f, &self.system)),
            R::PickBackup => return self.pick(Message::OpenBackup),
            R::Find => Some(self.backup.find(&self.system, None)),
            R::Continue => self.backup.resume(&self.system),
            R::Restore => self.or_notice(|b, s| b.start_restore(s)),
            R::PickRestoreFolder => return self.pick(Message::RestoreFolder),
            R::Explorer(f) => {
                let shell = self.system.shell.clone();
                return self.in_background(move || {
                    let e = shell.show_in_explorer(&f).err()?;
                    Some(Message::Failed(text::could_not(text::SHOW_IN_EXPLORER, &e.to_string())))
                });
            }
            R::OpenLog => return self.open_log(),
        };
        self.backup_job(job);
    }

    fn or_notice<T>(&mut self, f: impl FnOnce(&mut backup::State, &System) -> Result<T, String>) -> Option<T> {
        f(&mut self.backup, &self.system).map_err(|e| self.notice = Some((e, Instant::now()))).ok()
    }

    /// Results for the page that shows where space can be freed.
    fn receive_finds(&mut self, m: Message) {
        let system = self.system.clone();
        let Some(s) = &mut self.session else { return };
        let id = s.reclaim.id;
        match m {
            Message::Searched(i, found) if i == id => {
                s.searched(found);
                self.choose = ListState::with_focus();
            }
            Message::Finds(i, number, f) if i == id => s.loaded_finds(number, f),
            Message::Measured(i, m) if i == id => s.measured(m),
            Message::AllMeasured(i) if i == id => s.reclaim.measuring = false,
            Message::PlaceChecked(i, Some(m)) if i == id => {
                s.measured(m.clone());
                if let Some(d) = s.reclaim.place.as_mut().filter(|d| d.known == m.known) {
                    d.stage = PlaceStage::Ready(m);
                }
            }
            Message::PlaceCleaned(i, report, folders) if i == id => {
                let known = report.known;
                if let Some(d) = &mut s.reclaim.place {
                    d.stage = PlaceStage::Done(report);
                }
                s.changed_outside(&folders);
                self.measure(vec![known]);
            }
            Message::KeepIn(folder) => {
                let other = s.choose(&system, &Keep::InFolder(folder));
                if other > 0 {
                    self.notice = Some((text::no_copy_there(other), Instant::now()));
                }
            }
            Message::Protect(folder) => s.shield(folder, true),
            _ => {}
        }
    }

    /// Finds out how much is in known places such as the temporary folder.
    fn measure(&mut self, which: Vec<Known>) {
        let Some(s) = &mut self.session else { return };
        s.reclaim.measuring = true;
        let (id, system, sender, ctx) = (s.reclaim.id, self.system.clone(), self.sender.clone(), self.ctx.clone());
        self.in_background(move || {
            for k in which {
                if let Some(m) = look(k, &system.tools(), crate::reclaim::now(), &CancelToken::default()) {
                    sender.send(Message::Measured(id, m)).ok()?;
                    ctx.request_repaint();
                }
            }
            Some(Message::AllMeasured(id))
        });
    }

    fn load_finds(&mut self) {
        let Some(s) = &mut self.session else { return };
        let work = s.load_finds(&self.system);
        self.in_background(move || {
            let (id, number, f) = work();
            Some(Message::Finds(id, number, f))
        });
    }

    fn open_reclaim(&mut self) {
        self.comparison = None;
        let Some(s) = self.session.as_mut().filter(|s| s.can_change()) else { return };
        s.reclaim.open = true;
        s.reclaim.page = Page::Cards;
        self.load_finds();
        self.measure(Known::all().collect());
        self.load_bins();
    }

    fn open_log(&self) {
        let (shell, log) = (self.system.shell.clone(), self.system.log.clone());
        self.in_background(move || {
            let path = WinPath::from(log?.to_str()?);
            let e = shell.open(&path).err()?;
            Some(Message::Failed(text::could_not(text::OPEN_LOG, &e.to_string())))
        });
    }

    fn pick(&self, done: fn(WinPath) -> Message) {
        let shell = self.system.shell.clone();
        self.in_background(move || shell.pick_folder().map(done));
    }

    fn reclaim_request(&mut self, r: reclaim::Request) {
        let Some(s) = &mut self.session else { return };
        match r {
            reclaim::Request::Search => {
                if s.reclaim.search.is_none() && !s.is_busy() {
                    let work = s.start_search(&self.system);
                    self.in_background(move || {
                        let (id, found) = work();
                        Some(Message::Searched(id, found))
                    });
                }
            }
            reclaim::Request::Finds => self.load_finds(),
            reclaim::Request::Bins => self.bins.open = true,
            reclaim::Request::Settings => {
                let shell = self.system.shell.clone();
                self.in_background(move || {
                    let e = shell.storage_settings().err()?;
                    Some(Message::Failed(text::could_not(text::OPEN_SETTINGS, &e.to_string())))
                });
            }
            reclaim::Request::Check(k) => {
                self.place = ListState::default();
                let work = s.check_place(&self.system, k);
                self.in_background(move || {
                    let (id, m) = work();
                    Some(Message::PlaceChecked(id, m))
                });
            }
            reclaim::Request::Clean => match s.clean_place(&self.system) {
                Ok(work) => self.in_background(move || {
                    let (id, report, folders) = work();
                    Some(Message::PlaceCleaned(id, report, folders))
                }),
                Err(e) => self.notice = Some((e, Instant::now())),
            },
            reclaim::Request::OpenLog => self.open_log(),
        }
    }

    fn choose_request(&mut self, r: choose::Request) {
        let Some(s) = &mut self.session else { return };
        if s.is_busy() || s.cleaning.is_running() {
            return;
        }
        match r {
            choose::Request::Choose(k) => _ = s.choose(&self.system, &k),
            choose::Request::KeepIn => self.pick(Message::KeepIn),
            choose::Request::Protect => self.pick(Message::Protect),
            choose::Request::Unprotect(f) => s.shield(f, false),
            choose::Request::ChooseNone => s.choose_none(),
            choose::Request::ShowFolders(on) => {
                s.reclaim.show_folders = on;
                s.reclaim.make_rows();
                self.choose = ListState::with_focus();
            }
            choose::Request::Forget => s.forget_duplicates(),
            choose::Request::All(k, on) => {
                if let Some(p) = s.list_all(&self.system, k, on) {
                    self.notice = Some((text::could_not(text::ADD_TO_LIST, &p.to_string()), Instant::now()));
                }
            }
        }
    }

    fn run(&mut self, action: Action) {
        let Some(s) = &mut self.session else { return };
        type Call = fn(&dyn Shell, &WinPath) -> Result<(), SysError>;
        let (n, name, call): (NodeId, &'static str, Call) = match action {
            Action::Open(n) => (n, text::OPEN, |s, p| s.open(p)),
            Action::ShowInExplorer(n) => (n, text::SHOW_IN_EXPLORER, |s, p| s.show_in_explorer(p)),
            Action::Properties(n) => {
                // This one must run here, because its window belongs to this thread.
                if let Err(e) = self.system.shell.properties(&s.path(n)) {
                    self.notice = Some((text::could_not(text::PROPERTIES, &e.to_string()), Instant::now()));
                }
                return;
            }
            Action::CopyPath(n) => {
                self.ctx.copy_text(s.path(n).to_string());
                self.notice = Some((text::COPIED.into(), Instant::now()));
                return;
            }
            Action::Cleanup(n) => {
                if !s.can_change() || s.cleaning.is_running() {
                    return;
                }
                let c = &mut s.cleaning;
                let result = if c.list.contains(n) {
                    c.list.take_off(n);
                    Ok(())
                } else {
                    let t = s.tree.read().unwrap_or_else(std::sync::PoisonError::into_inner);
                    c.list.add(&t, &self.system.places, &s.reclaim.found, n)
                };
                match result {
                    Ok(()) => c.changed(),
                    Err(e) => {
                        self.notice = Some((text::could_not(text::ADD_TO_LIST, &e.to_string()), Instant::now()));
                    }
                }
                return;
            }
            Action::Rescan(n) => {
                s.rescan(self.system.disk.clone(), n, &self.exclusions);
                return;
            }
            Action::Exclude(n) => {
                if !s.can_change() {
                    return;
                }
                let pattern = Exclusions::exactly(&s.path(n));
                if !self.exclusions.contains(&pattern) {
                    self.exclusions.push(pattern);
                }
                s.exclude(n);
                return;
            }
        };
        let (shell, path) = (self.system.shell.clone(), s.path(n));
        self.in_background(move || {
            call(&*shell, &path).err().map(|e| Message::Failed(text::could_not(name, &e.to_string())))
        });
    }

    fn keys(&mut self, ui: &Ui, actions: &mut Vec<Action>) {
        let Some(s) = &mut self.session else { return };
        if s.cleaning.open
            || s.reclaim.open
            || self.bins.open
            || self.backup.open
            || self.scans.open
            || self.comparison.is_some()
            || !self.unfinished.is_empty()
        {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            ui.memory_mut(|m| m.request_focus(bars::search_id()));
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            actions.push(Action::Rescan(s.scope));
        }
        if ui.memory(|m| m.has_focus(bars::search_id())) || self.show_exclusions {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
            s.zoom_out();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete))
            && let Some(n) = s.selected
        {
            actions.push(Action::Cleanup(n));
        }
        if ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Copy)))
            && let Some(n) = s.selected
        {
            actions.push(Action::CopyPath(n));
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let mut close = false;
        let mut again = None;
        let mut open_bins = false;
        let mut open_reclaim = false;
        let mut open_backups = false;
        let mut open_scans = false;
        let busy = self.session.as_ref().is_some_and(Session::is_busy);
        ui.horizontal(|ui| {
            if let Some(s) = &self.session {
                if ui.button(text::DRIVES).clicked() {
                    close = true;
                }
                if s.is_busy() {
                    if ui.button(text::STOP).clicked() {
                        s.stop();
                    }
                } else if ui.button(text::RESCAN).on_hover_text(text::RESCAN_HINT).clicked() {
                    again = Some((s.folders.clone(), s.fast.clone()));
                }
                ui.separator();
            }
            for (mode, name, hint) in [
                (SizeMode::Allocated, text::ON_DISK, text::ON_DISK_HINT),
                (SizeMode::Logical, text::LOGICAL, text::LOGICAL_HINT),
            ] {
                if ui.selectable_label(self.mode == mode, name).on_hover_text(hint).clicked() {
                    self.mode = mode;
                    if let Some(s) = &mut self.session {
                        s.set_mode(mode);
                    }
                }
            }
            if let Some(s) = &mut self.session {
                ui.separator();
                let exploring = !s.reclaim.open && self.comparison.is_none();
                if ui.selectable_label(exploring, text::EXPLORE).clicked() {
                    self.comparison = None;
                    s.reclaim.open = false;
                }
                let free = ui.add_enabled(s.can_change(), Button::selectable(s.reclaim.open, text::RECLAIM));
                open_reclaim = free.clicked();
                ui.separator();
                let label = text::cleanup_button(s.cleaning.list.nodes().len());
                if ui.add_enabled(s.can_change(), Button::new(label)).clicked() {
                    s.cleaning.open = true;
                }
            }
            if ui.button(text::RECYCLE_BIN).clicked() {
                open_bins = true;
            }
            if ui.add_enabled(!busy, Button::new(text::BACKUPS)).clicked() {
                open_backups = true;
            }
            if ui.button(text::SCANS).clicked() {
                open_scans = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(text::VIEW, |ui| self.view_menu(ui));
                if ui.button(text::EXCLUSIONS).clicked() {
                    self.show_exclusions = !self.show_exclusions;
                }
            });
        });
        if open_reclaim {
            self.open_reclaim();
        }
        if open_backups {
            let job = self.backup.find(&self.system, None);
            self.backup_job(Some(job));
        }
        if open_scans {
            self.scans.open = true;
            self.load_scans();
        }
        if open_bins {
            self.bins.open = true;
            self.load_bins();
        }
        if close {
            self.comparison = None;
            // Dropping the session does not wait: its threads notice and end by themselves.
            if let Some(s) = self.session.take() {
                s.stop();
            }
            self.drives = None;
            self.load_drives();
        }
        match again {
            Some((_, Some((drive, _)))) => self.read_table(drive),
            Some((folders, None)) => self.scan(folders),
            None => {}
        }
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        for (theme, name) in [
            (ThemePreference::System, text::THEME_SYSTEM),
            (ThemePreference::Light, text::THEME_LIGHT),
            (ThemePreference::Dark, text::THEME_DARK),
        ] {
            if ui.radio_value(&mut self.theme, theme, name).clicked() {
                self.ctx.set_theme(theme);
            }
        }
        ui.separator();
        let zoom = self.ctx.zoom_factor();
        for (name, to) in [(text::LARGER, zoom + 0.1), (text::SMALLER, zoom - 0.1), (text::NORMAL, 1.0)] {
            if ui.add(Button::new(name).frame(false)).clicked() {
                self.ctx.set_zoom_factor(to.clamp(0.6, 2.5));
            }
        }
    }

    /// The cleanup list, the Recycle Bin and the notice about an interrupted cleanup.
    fn dialogs(&mut self, ctx: &Context) {
        let checked = self.session.as_ref().and_then(Session::sizes_checked);
        if let Some(s) = &mut self.session
            && s.cleaning.open
        {
            match cleanup::show(ctx, &mut s.cleaning, &mut self.review, checked) {
                Some(cleanup::Request::Review) => {
                    let work = s.cleaning.start_review(&self.system, &s.tree, s.reclaim.found.clone());
                    self.in_background(move || {
                        let (n, plan) = work();
                        Some(Message::Reviewed(n, plan))
                    });
                }
                Some(cleanup::Request::Run(method, seen)) => {
                    match s.cleaning.start_run(method, seen, &self.system, &s.tree) {
                        Ok(work) => self.in_background(move || Some(Message::Cleaned(work()))),
                        Err(e) => self.notice = Some((e, Instant::now())),
                    }
                }
                Some(cleanup::Request::BackUp) => {
                    if let Stage::Ready(plan) = &s.cleaning.stage {
                        let job = self.backup.start(plan.clone(), &self.system);
                        s.cleaning.open = false;
                        self.backup_job(Some(job));
                    }
                }
                Some(cleanup::Request::OpenLog) => self.open_log(),
                Some(cleanup::Request::RecycleBin) => {
                    s.cleaning.open = false;
                    s.cleaning.stage = Stage::Unchecked;
                    self.bins.open = true;
                }
                None => {}
            }
        }
        if let Some(s) = &mut self.session {
            let mut ask = Vec::new();
            reclaim::place(ctx, &mut s.reclaim, &mut self.place, &mut ask);
            for r in ask {
                self.reclaim_request(r);
            }
        }
        if self.backup.open
            && let Some(r) = backup_view::show(ctx, &mut self.backup)
        {
            self.backup_request(r);
        }
        if self.bins.open {
            match bin::show(ctx, &mut self.bins) {
                Some(bin::Request::Load) => self.load_bins(),
                Some(bin::Request::Empty(which)) => self.empty_bins(which),
                None => {}
            }
        }
        if self.scans.open {
            let complete = self.session.as_ref().filter(|s| s.is_complete());
            let can_save = complete.is_some_and(|s| s.saved.is_none());
            if let Some(r) = scans_view::show(ctx, &mut self.scans, can_save, complete.is_some()) {
                self.scans_request(r);
            }
        }
        if let Some(r) = self.fast.as_mut().and_then(|f| fast::show(ctx, f)) {
            self.fast_request(r);
        }
        if !self.unfinished.is_empty() {
            egui::Modal::new(egui::Id::unique("unfinished")).show(ctx, |ui| {
                ui.set_width(620.0);
                ui.heading(text::UNFINISHED);
                ui.label(text::UNFINISHED_TEXT);
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for l in &self.unfinished {
                        ui.label(&l.path);
                    }
                });
                ui.add_space(8.0);
                if ui.button(text::UNDERSTOOD).clicked() {
                    let lines = std::mem::take(&mut self.unfinished);
                    if let Some(mut log) = self.system.log.as_ref().and_then(|p| ActionLog::open(p).ok()) {
                        for l in lines {
                            // If this fails, the notice only appears again at the next start.
                            let _ = log.write(l.action, LogEvent::Noticed, &l.path, 0, String::new());
                        }
                    }
                }
            });
        }
    }

    /// Lets a running cleanup finish its current item before the window closes.
    fn close_carefully(&mut self, ctx: &Context) {
        let running = self.session.as_ref().is_some_and(|s| s.cleaning.is_running() || s.reclaim.is_cleaning())
            || self.backup.is_running()
            || self.scans.writing;
        if ctx.input(|i| i.viewport().close_requested()) {
            self.keep_settings(true);
        }
        if ctx.input(|i| i.viewport().close_requested()) && running {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
            self.backup.cancel();
            if let Some(Session { cleaning: Cleaning { stage: Stage::Running { cancel, .. }, .. }, .. }) = &self.session
            {
                cancel.cancel();
            }
            if let Some(d) = self.session.as_ref().and_then(|s| s.reclaim.place.as_ref()) {
                d.cancel.cancel();
            }
        } else if self.closing && !running {
            self.closing = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn windows(&mut self, ctx: &Context) {
        let mut open = self.show_exclusions;
        Window::new(text::EXCLUSIONS).open(&mut open).resizable(false).default_width(420.0).show(ctx, |ui| {
            ui.label(text::EXCLUSIONS_HINT);
            ui.weak(text::EXCLUSIONS_LATER);
            let mut remove = None;
            ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for (i, e) in self.exclusions.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.button(text::REMOVE).clicked() {
                            remove = Some(i);
                        }
                        ui.add(egui::Label::new(e).truncate());
                    });
                }
            });
            if let Some(i) = remove {
                self.exclusions.remove(i);
            }
            ui.horizontal(|ui| {
                let field = ui.add(TextEdit::singleline(&mut self.new_exclusion).desired_width(320.0));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let new = self.new_exclusion.trim().to_owned();
                if (ui.button(text::ADD).clicked() || enter) && !new.is_empty() {
                    match Exclusions::new(&[&new]) {
                        Ok(_) => {
                            self.exclusions.push(new);
                            self.new_exclusion.clear();
                            self.exclusion_error = None;
                        }
                        Err(e) => self.exclusion_error = Some(e.to_string()),
                    }
                }
            });
            if let Some(e) = &self.exclusion_error {
                ui.colored_label(ui.visuals().warn_fg_color, e);
            }
        });
        self.show_exclusions = open;

        let Some(s) = &self.session else { return };
        let mut open = self.show_skipped;
        Window::new(text::SKIPPED_TITLE).open(&mut open).default_size([640.0, 360.0]).show(ctx, |ui| {
            ScrollArea::both().auto_shrink(false).show_rows(ui, 18.0, s.skipped.len(), |ui, range| {
                for f in &s.skipped[range] {
                    ui.add(egui::Label::new(f).extend());
                }
            });
        });
        self.show_skipped = open;
    }
}

/// Keeps a panel at its size. Otherwise it would shrink while its list is still empty.
fn fill(ui: &mut Ui) {
    ui.expand_to_include_rect(ui.max_rect());
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.receive();
        let ctx = self.ctx.clone();
        let p = style::palette(ui);
        let bar = Frame::new().fill(p.raised).inner_margin(Margin::symmetric(10, 7));
        let pane = Frame::new().fill(p.surface).inner_margin(Margin { left: 4, right: 4, top: 6, bottom: 2 });
        let mut actions = Vec::new();
        let mut reclaims = Vec::new();
        let mut choices = Vec::new();
        if let Some(s) = &mut self.session {
            s.update(&ctx);
            s.check_changes(&self.system.disk, &self.exclusions);
        }
        self.keep_settings(false);
        if let Some(c) = &mut self.comparison {
            c.set_mode(self.mode);
        }
        self.keys(ui, &mut actions);
        Panel::top("toolbar").frame(bar).show(ui, |ui| self.toolbar(ui));

        let notice = self.notice.as_ref().map(|n| n.0.as_str());
        if let Some(s) = &mut self.session {
            if !s.reclaim.open && self.comparison.is_none() {
                Panel::top("filters").frame(bar.fill(p.surface)).show(ui, |ui| bars::filters(ui, s));
            }
            Panel::bottom("status")
                .frame(bar.inner_margin(Margin::symmetric(10, 3)))
                .show(ui, |ui| bars::status(ui, s, notice, &mut self.show_skipped));
        }
        let mut request = None;
        if let Some(c) = &mut self.comparison {
            let frame = pane.inner_margin(Margin::symmetric(8, 8));
            CentralPanel::no_frame().frame(frame).show(ui, |ui| request = compare::show(ui, c));
        } else if let Some(s) = self.session.as_mut().filter(|s| s.reclaim.open) {
            CentralPanel::no_frame().frame(pane.inner_margin(Margin::symmetric(8, 8))).show(ui, |ui| {
                match s.reclaim.page {
                    Page::Cards => reclaim::show(ui, s, self.bins.bins.as_ref(), &mut reclaims),
                    Page::Duplicates => choose::duplicates(ui, s, &mut self.choose, &mut actions, &mut choices),
                    Page::Items(k) => choose::items(ui, s, k, &mut self.choose, &mut actions, &mut choices),
                }
            });
        } else if let Some(s) = &mut self.session {
            let width = ui.available_width();
            Panel::left("tree")
                .frame(pane)
                .default_size((width * 0.36).clamp(320.0, 580.0))
                .min_size(280.0)
                .max_size(width * 0.6)
                .resizable(true)
                .show(ui, |ui| {
                    fill(ui);
                    tree::show(ui, s, &mut self.tree, &mut actions)
                });
            Panel::right("types")
                .frame(pane)
                .default_size(270.0)
                .min_size(240.0)
                .max_size((width * 0.35).max(240.0))
                .resizable(true)
                .show(ui, |ui| {
                    fill(ui);
                    types::show(ui, s, &mut self.types)
                });
            let height = ui.available_height();
            Panel::bottom("largest")
                .frame(pane)
                .default_size(height * 0.33)
                .min_size(110.0)
                .max_size(height * 0.7)
                .resizable(true)
                .show(ui, |ui| {
                    fill(ui);
                    largest::show(ui, s, &mut self.largest, &mut actions)
                });
            CentralPanel::no_frame().frame(pane).show(ui, |ui| {
                map::breadcrumb(ui, s);
                map::show(ui, s, &mut self.map, &mut actions);
            });
        } else {
            CentralPanel::no_frame().frame(pane).show(ui, |ui| {
                match start::show(ui, self.drives.as_mut(), self.start_error.as_deref(), self.exclusions.len()) {
                    Some(start::Choice::Scan(folders)) => self.scan(folders),
                    Some(start::Choice::Fast(drive)) => self.fast = Some(FastScan { drive, reading: None }),
                    Some(start::Choice::PickFolder) => {
                        let shell = self.system.shell.clone();
                        self.in_background(move || shell.pick_folder().map(Message::Folder));
                    }
                    Some(start::Choice::Exclusions) => self.show_exclusions = true,
                    Some(start::Choice::Refresh) => {
                        self.drives = None;
                        self.load_drives();
                    }
                    None => {}
                }
            });
        }
        match request {
            Some(compare::Request::Close) => self.comparison = None,
            Some(compare::Request::Copy(p)) => ctx.copy_text(p),
            Some(compare::Request::ShowInExplorer(p)) => {
                let shell = self.system.shell.clone();
                self.in_background(move || {
                    let e = shell.show_in_explorer(&WinPath::from(p.as_str())).err()?;
                    Some(Message::Failed(text::could_not(text::SHOW_IN_EXPLORER, &e.to_string())))
                });
            }
            None => {}
        }
        self.windows(&ctx);
        self.dialogs(&ctx);
        self.close_carefully(&ctx);
        for r in reclaims {
            self.reclaim_request(r);
        }
        for r in choices {
            self.choose_request(r);
        }
        for a in actions {
            self.run(a);
        }
    }
}
