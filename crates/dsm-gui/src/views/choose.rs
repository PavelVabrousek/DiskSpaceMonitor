//! Lists in which the user picks what goes: duplicates, old files, installers, empty folders.

use super::{Action, Columns, ListState, ROW, item_menu, line, list, moved, row_base};
use crate::reclaim::{Kind, Page, Row};
use crate::session::Session;
use crate::style::{Palette, palette};
use crate::text;
use dsm_core::duplicates::Keep;
use dsm_core::export::{format_size, format_time};
use dsm_core::path::WinPath;
use dsm_core::tree::NodeId;
use eframe::egui::{
    self, Align2, Id, Key, Modifiers, Painter, Rect, RichText, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};

pub enum Request {
    Choose(Keep),
    /// Ask for a folder whose copies stay.
    KeepIn,
    /// Ask for a folder whose copies are never selected.
    Protect,
    Unprotect(WinPath),
    ChooseNone,
    ShowFolders(bool),
    Forget,
    All(Kind, bool),
}

fn check_box(p: &Painter, rect: Rect, on: bool, c: &Palette) {
    let b = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
    if on {
        p.rect_filled(b, 3.0, c.button);
        let at = |x: f32, y: f32| pos2(b.left() + x, b.top() + y);
        p.line(vec![at(3.5, 7.8), at(6.4, 10.8), at(11.6, 4.6)], Stroke::new(1.8, egui::Color32::WHITE));
    } else {
        p.rect(b, 3.0, c.surface, Stroke::new(1.2, c.quiet), egui::StrokeKind::Inside);
    }
}

fn head(ui: &mut Ui, s: &mut Session, title: &str) {
    if ui.button(text::BACK).clicked() {
        s.reclaim.page = Page::Cards;
    }
    ui.heading(title);
}

pub fn duplicates(ui: &mut Ui, s: &mut Session, state: &mut ListState, out: &mut Vec<Action>, ask: &mut Vec<Request>) {
    let p = palette(ui);
    let found = s.reclaim.found.clone();
    ui.horizontal(|ui| {
        head(ui, s, text::DUPLICATES);
        let count = |folders: bool| found.groups().iter().filter(|g| g.is_folder() == folders).count();
        for (folders, name) in [(false, text::FILES), (true, text::FOLDERS_TAB)] {
            let label = format!("{name} ({})", text::thousands(count(folders) as u64));
            if ui.selectable_label(s.reclaim.show_folders == folders, label).clicked() {
                ask.push(Request::ShowFolders(folders));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(text::FORGET).on_hover_text(text::FORGET_HINT).clicked() {
                ask.push(Request::Forget);
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(text::KEEP);
        if ui.button(text::KEEP_NEWEST).clicked() {
            ask.push(Request::Choose(Keep::Newest));
        }
        if ui.button(text::KEEP_OLDEST).clicked() {
            ask.push(Request::Choose(Keep::Oldest));
        }
        if ui.button(text::KEEP_IN).on_hover_text(text::KEEP_IN_HINT).clicked() {
            ask.push(Request::KeepIn);
        }
        if ui.button(text::CHOOSE_NONE).clicked() {
            ask.push(Request::ChooseNone);
        }
        ui.separator();
        if ui.button(text::PROTECT).on_hover_text(text::PROTECT_HINT).clicked() {
            ask.push(Request::Protect);
        }
        for f in &found.shielded {
            let label = text::protected_folder(&f.to_string());
            if ui.button(label).on_hover_text(text::UNPROTECT).clicked() {
                ask.push(Request::Unprotect(f.clone()));
            }
        }
    });
    let (n, size) = s.chosen_copies();
    ui.horizontal(|ui| {
        ui.label(RichText::new(text::chosen(n, &format_size(size))).strong());
        ui.weak(text::LAST_COPY_HINT);
        if !found.skipped.is_empty() {
            let first: Vec<String> = found.skipped.iter().take(20).map(|(f, e)| format!("{f}: {e}")).collect();
            ui.add(egui::Label::new(text::not_compared(found.skipped.len())).sense(Sense::hover()))
                .on_hover_text(first.join("\n"));
        }
    });
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), (1.0, p.line));
    ui.add_space(3.0);
    if s.reclaim.rows.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| ui.weak(text::NO_DUPLICATES));
        return;
    }
    let rows = std::mem::take(&mut s.reclaim.rows);
    choose_rows(ui, s, state, rows.len(), out, |ui, s, i, rect| match rows[i] {
        Row::Group(g) => {
            let g = &found.groups()[g];
            ui.painter().rect_filled(rect.shrink2(vec2(0.0, 1.0)), 4.0, p.raised);
            let mut c = Columns::new(rect);
            let wasted = c.right(220.0);
            let each = c.right(230.0);
            let name = g.copies().first().map(|c| c.path.to_string()).unwrap_or_default();
            let name = name.rsplit('\\').next().unwrap_or_default().to_owned();
            line(ui.painter(), c.rest(), Align2::LEFT_CENTER, &name, 13.5, p.text);
            let copies = text::copies(g.copies().len(), &format_size(g.size()), g.is_folder().then(|| g.files()));
            line(ui.painter(), each, Align2::RIGHT_CENTER, &copies, 12.5, p.quiet);
            let t = text::can_free(&format_size(g.wasted()));
            line(ui.painter(), wasted, Align2::RIGHT_CENTER, &t, 12.5, p.text);
            let r = ui.interact(rect, Id::unique("group").with(g.copies().first().map(|c| c.node)), Sense::hover());
            r.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{name}: {copies}, {t}")));
            None
        }
        Row::Copy(g, k) => {
            let copy = &found.groups()[g].copies()[k];
            let listed = s.cleaning.contains(copy.node);
            let state = if listed {
                text::GOES
            } else if found.is_shielded(&copy.path) {
                text::IS_PROTECTED
            } else if s.is_listed_with_folder(copy.node) {
                text::FOLDER_LISTED
            } else {
                text::STAYS
            };
            let day = format_time(copy.modified).get(..10).unwrap_or_default().to_owned();
            Some(Line { node: copy.node, path: copy.path.to_string(), listed, size: String::new(), day, state })
        }
    });
    s.reclaim.rows = rows;
}

pub fn items(
    ui: &mut Ui,
    s: &mut Session,
    k: Kind,
    state: &mut ListState,
    out: &mut Vec<Action>,
    ask: &mut Vec<Request>,
) {
    let (title, about) = text::kind(k);
    ui.horizontal(|ui| {
        head(ui, s, title);
        if ui.button(text::ADD_ALL).clicked() {
            ask.push(Request::All(k, true));
        }
        if ui.button(text::CHOOSE_NONE).clicked() {
            ask.push(Request::All(k, false));
        }
        ui.add(egui::Label::new(RichText::new(about).weak()).truncate());
    });
    let nodes = s.reclaim.finds.as_ref().map(|f| f.of(k).nodes.clone()).unwrap_or_default();
    if nodes.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| ui.weak(text::NONE));
        return;
    }
    choose_rows(ui, s, state, nodes.len(), out, |_, s, i, _| {
        let n = nodes[i];
        let item = s.item(n);
        let listed = s.cleaning.contains(n);
        Some(Line {
            node: n,
            path: item.path.clone(),
            listed,
            size: if k == Kind::EmptyFolders { String::new() } else { item.size_text.clone() },
            day: item.changed.clone(),
            state: if listed { text::GOES } else { "" },
        })
    });
}

struct Line {
    node: NodeId,
    path: String,
    listed: bool,
    size: String,
    day: String,
    state: &'static str,
}

/// Rows with a check box. `describe` draws a heading itself and returns `None` for it.
fn choose_rows(
    ui: &mut Ui,
    s: &mut Session,
    state: &mut ListState,
    count: usize,
    out: &mut Vec<Action>,
    mut describe: impl FnMut(&mut Ui, &mut Session, usize, Rect) -> Option<Line>,
) {
    let p = palette(ui);
    let id = Id::unique("choose");
    let at = s.reclaim.at.filter(|i| *i < count);
    let mut new = None;
    let key = ui.memory(|m| m.has_focus(id)).then(|| moved(ui, at, count, state)).flatten();
    let toggle = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
    let shown = key.or(at);
    let area = list(ui, id, state, count, key, |ui, i, rect, focused| {
        let Some(l) = describe(ui, s, i, rect) else {
            if shown == Some(i) && focused {
                ui.painter().rect_stroke(rect, 4.0, (1.0, p.accent), egui::StrokeKind::Inside);
            }
            return;
        };
        let label = if l.size.is_empty() { l.path.clone() } else { format!("{}, {}", l.path, l.size) };
        let r = row_base(ui, id.with(l.node), rect, shown == Some(i), focused, &p, &label);
        let mut c = Columns::new(rect);
        let day = c.right(92.0);
        let size = c.right(90.0);
        let note = c.right(150.0);
        let mut name = c.rest();
        let tick = Rect::from_min_size(name.min + vec2(6.0, 0.0), vec2(24.0, ROW));
        let t = ui.interact(tick, id.with(l.node).with("tick"), Sense::click());
        t.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, l.listed, text::select(&l.path)));
        check_box(ui.painter(), tick, l.listed, &p);
        name.min.x += 40.0;
        line(ui.painter(), name, Align2::LEFT_CENTER, &l.path, 13.0, if l.listed { p.quiet } else { p.text });
        let color = if l.listed { p.accent } else { p.quiet };
        line(ui.painter(), note, Align2::RIGHT_CENTER, l.state, 12.5, color);
        line(ui.painter(), size, Align2::RIGHT_CENTER, &l.size, 13.0, p.text);
        line(ui.painter(), day, Align2::RIGHT_CENTER, &l.day, 12.5, p.quiet);
        if t.clicked() || (toggle && shown == Some(i)) {
            out.push(Action::Cleanup(l.node));
        }
        if r.clicked() || r.secondary_clicked() || t.clicked() {
            new = Some(i);
        }
        if r.double_clicked() {
            out.push(Action::ShowInExplorer(l.node));
        }
        r.on_hover_text(&l.path).context_menu(|ui| item_menu(ui, s, l.node, out));
    });
    if new.is_some() {
        area.request_focus();
    }
    s.reclaim.at = new.or(shown);
}
