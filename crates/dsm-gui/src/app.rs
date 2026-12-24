//! The window: puts the views together and carries out what they ask for.

use crate::session::Session;
use crate::views::{Action, ListState, bars, largest, map, start, tree, types};
use crate::{style, text};
use dsm_core::exclude::Exclusions;
use dsm_core::path::WinPath;
use dsm_core::platform::{ScanPlatform, Shell, SysError, VolumeInfo};
use dsm_core::scan::Phase;
use dsm_core::tree::{NodeId, SizeMode};
use eframe::egui::{
    self, Align, Button, CentralPanel, Context, Event, Frame, Key, Layout, Margin, Modifiers, Panel, ScrollArea,
    TextEdit, ThemePreference, Ui, Window,
};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Results of work on other threads.
enum Message {
    Drives(Vec<VolumeInfo>),
    Folder(WinPath),
    Failed(String),
}

pub struct App {
    platform: Arc<dyn ScanPlatform>,
    shell: Arc<dyn Shell>,
    ctx: Context,
    sender: Sender<Message>,
    messages: Receiver<Message>,

    drives: Option<Vec<start::Drive>>,
    start_error: Option<String>,
    session: Option<Session>,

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
}

impl App {
    pub fn new(ctx: &Context, platform: Arc<dyn ScanPlatform>, shell: Arc<dyn Shell>) -> Self {
        style::install(ctx);
        let (sender, messages) = channel();
        let app = Self {
            platform,
            shell,
            ctx: ctx.clone(),
            sender,
            messages,
            drives: None,
            start_error: None,
            session: None,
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
        };
        app.load_drives();
        app
    }

    pub fn scan(&mut self, folders: Vec<WinPath>) {
        match Session::start(self.platform.clone(), &self.ctx, folders, &self.exclusions, self.mode) {
            Ok(s) => {
                self.session = Some(s);
                self.start_error = None;
                self.notice = None;
                self.show_skipped = false;
                (self.tree, self.largest, self.types) = Default::default();
                self.map = map::MapState::default();
                self.tree.take_focus = true;
            }
            Err(e) => {
                self.session = None;
                self.start_error = Some(e);
            }
        }
    }

    /// True if no work is running and everything shown is up to date.
    pub fn is_settled(&self) -> bool {
        self.session.as_ref().map_or(self.drives.is_some(), Session::is_settled)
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
        let platform = self.platform.clone();
        self.in_background(move || Some(Message::Drives(platform.volumes())));
    }

    fn receive(&mut self) {
        while let Ok(m) = self.messages.try_recv() {
            match m {
                Message::Drives(v) => self.drives = Some(start::drives(v)),
                Message::Folder(f) => self.scan(vec![f]),
                Message::Failed(e) => self.notice = Some((e, Instant::now())),
            }
        }
        if self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(10)) {
            self.notice = None;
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
                if let Err(e) = self.shell.properties(&s.path(n)) {
                    self.notice = Some((text::could_not(text::PROPERTIES, &e.to_string()), Instant::now()));
                }
                return;
            }
            Action::CopyPath(n) => {
                self.ctx.copy_text(s.path(n).to_string());
                self.notice = Some((text::COPIED.into(), Instant::now()));
                return;
            }
            Action::Rescan(n) => {
                s.rescan(self.platform.clone(), n, &self.exclusions);
                return;
            }
            Action::Exclude(n) => {
                let pattern = Exclusions::exactly(&s.path(n));
                if !self.exclusions.contains(&pattern) {
                    self.exclusions.push(pattern);
                }
                s.exclude(n);
                return;
            }
        };
        let (shell, path) = (self.shell.clone(), s.path(n));
        self.in_background(move || {
            call(&*shell, &path).err().map(|e| Message::Failed(text::could_not(name, &e.to_string())))
        });
    }

    fn keys(&mut self, ui: &Ui, actions: &mut Vec<Action>) {
        let Some(s) = &mut self.session else { return };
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
        if ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Copy)))
            && let Some(n) = s.selected
        {
            actions.push(Action::CopyPath(n));
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let mut close = false;
        let mut again = None;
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
                    again = Some(s.folders.clone());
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
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(text::VIEW, |ui| self.view_menu(ui));
                if ui.button(text::EXCLUSIONS).clicked() {
                    self.show_exclusions = !self.show_exclusions;
                }
            });
        });
        if close {
            // Dropping the session does not wait: its threads notice and end by themselves.
            if let Some(s) = self.session.take() {
                s.stop();
            }
            self.drives = None;
            self.load_drives();
        }
        if let Some(folders) = again {
            self.scan(folders);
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
        if let Some(s) = &mut self.session {
            s.update(&ctx);
        }
        self.keys(ui, &mut actions);
        Panel::top("toolbar").frame(bar).show(ui, |ui| self.toolbar(ui));

        let notice = self.notice.as_ref().map(|n| n.0.as_str());
        if let Some(s) = &mut self.session {
            Panel::top("filters").frame(bar.fill(p.surface)).show(ui, |ui| bars::filters(ui, s));
            Panel::bottom("status")
                .frame(bar.inner_margin(Margin::symmetric(10, 3)))
                .show(ui, |ui| bars::status(ui, s, notice, &mut self.show_skipped));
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
                match start::show(ui, self.drives.as_mut(), self.start_error.as_deref()) {
                    Some(start::Choice::Scan(folders)) => self.scan(folders),
                    Some(start::Choice::PickFolder) => {
                        let shell = self.shell.clone();
                        self.in_background(move || shell.pick_folder().map(Message::Folder));
                    }
                    Some(start::Choice::Refresh) => {
                        self.drives = None;
                        self.load_drives();
                    }
                    None => {}
                }
            });
        }
        self.windows(&ctx);
        for a in actions {
            self.run(a);
        }
    }
}
