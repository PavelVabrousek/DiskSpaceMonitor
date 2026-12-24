//! The largest files of the described folder.

use super::{Action, Columns, ListState, ROW, item_menu, line, list, moved, row_base, symbol};
use crate::session::Session;
use crate::style::palette;
use crate::text;
use crate::worker::LIST_LIMIT;
use dsm_core::export::format_size;
use eframe::egui::{Align2, Id, Key, Modifiers, Rect, RichText, Ui, pos2, vec2};

struct Cells {
    name: Rect,
    folder: Rect,
    size: Rect,
    changed: Rect,
}

fn cells(row: Rect) -> Cells {
    let mut c = Columns::new(row);
    let changed = c.right(92.0);
    let size = c.right(90.0);
    let folder = c.right(row.width() * 0.42);
    Cells { name: c.rest(), folder, size, changed }
}

pub fn show(ui: &mut Ui, s: &mut Session, state: &mut ListState, out: &mut Vec<Action>) {
    let p = palette(ui);
    let scope = s.figures.as_ref().map_or(s.scope, |f| f.scope);
    let folder = s.item(scope).name.clone();
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.add(eframe::egui::Label::new(RichText::new(text::in_folder(text::LARGEST, &folder)).strong()).truncate());
        if let Some(f) = &s.figures {
            let mut t = text::matches(f.matching_files, &format_size(f.matching_size));
            if s.filter.is_empty() {
                t = format!("{}, {}", text::files(f.matching_files), format_size(f.matching_size));
            }
            if f.matching_files > LIST_LIMIT as u64 {
                t = format!("{t}, {}", text::first(LIST_LIMIT));
            }
            ui.weak(t);
        }
    });
    let (_, head) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let c = cells(head);
    let title = |r: Rect, a: Align2, t: &str| line(ui.painter(), r, a, t, 12.0, p.quiet);
    title(c.name, Align2::LEFT_CENTER, text::NAME);
    title(c.folder, Align2::LEFT_CENTER, text::FOLDER);
    title(c.size, Align2::RIGHT_CENTER, text::SIZE);
    title(c.changed, Align2::RIGHT_CENTER, text::CHANGED);
    ui.painter().hline(head.x_range(), head.bottom(), (1.0, p.line));

    let Some(files) = s.figures.as_ref().map(|f| f.largest.clone()) else {
        ui.weak(text::WORKING);
        return;
    };
    if files.is_empty() {
        ui.add_space(12.0);
        ui.vertical_centered(|ui| ui.weak(if s.is_settled() { text::NOTHING_FOUND } else { text::WORKING }));
        return;
    }
    let id = Id::unique("largest files");
    let at = s.selected.and_then(|n| files.iter().position(|f| *f == n));
    let reveal = s.reveal.list.then_some(at).flatten();
    if at.is_some() || s.is_settled() {
        s.reveal.list = false;
    }
    let mut clicked = false;
    let area = list(ui, id, state, files.len(), reveal, |ui, i, rect, focused| {
        let n = files[i];
        let item = s.item(n);
        let label = format!("{}, {}", item.path, item.size_text);
        let r = row_base(ui, id.with(n), rect, s.selected == Some(n), focused, &p, &label);
        let c = cells(rect);
        symbol(ui.painter(), pos2(c.name.left() + 6.0, rect.center().y), &item, &p);
        let mut name = c.name;
        name.min.x += 20.0;
        let used = line(ui.painter(), name, Align2::LEFT_CENTER, &item.name, 13.5, p.text);
        if s.cleaning.contains(n) {
            name.min.x += used + 8.0;
            line(ui.painter(), name, Align2::LEFT_CENTER, text::LISTED, 12.0, p.accent);
        }
        line(ui.painter(), c.folder, Align2::LEFT_CENTER, &item.folder, 12.5, p.quiet);
        line(ui.painter(), c.size, Align2::RIGHT_CENTER, &item.size_text, 13.0, p.text);
        line(ui.painter(), c.changed, Align2::RIGHT_CENTER, &item.changed, 12.5, p.quiet);
        if r.clicked() || r.secondary_clicked() {
            clicked |= r.clicked();
            s.select(n);
        }
        if r.double_clicked() {
            out.push(Action::ShowInExplorer(n));
        }
        r.on_hover_text(&item.path).context_menu(|ui| item_menu(ui, s, n, out));
    });
    if clicked {
        area.request_focus();
    }
    if area.has_focus() {
        if let Some(i) = moved(ui, at, files.len(), state) {
            s.select(files[i]);
        } else if let Some(i) = at
            && ui.input_mut(|x| x.consume_key(Modifiers::NONE, Key::Enter))
        {
            out.push(Action::ShowInExplorer(files[i]));
        }
    }
}
