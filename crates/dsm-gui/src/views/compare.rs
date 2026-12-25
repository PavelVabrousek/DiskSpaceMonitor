//! What changed between two scans: folders on the left, single files on the right.

use super::{Columns, ListState, ROW, line, list, moved, row_base};
use crate::scans::Page;
use crate::style::palette;
use crate::text;
use dsm_core::compare::{Change, Kind};
use dsm_core::export::format_size;
use eframe::egui::{self, Align2, Id, Key, Modifiers, Panel, Rect, RichText, Ui, pos2, vec2};

const INDENT: f32 = 16.0;

pub enum Request {
    Close,
    ShowInExplorer(String),
    Copy(String),
}

/// `+1.2 GB` or `-300.0 MB`.
pub fn signed(d: i64) -> String {
    let sign = match d {
        0 => "",
        1.. => "+",
        _ => "\u{2212}",
    };
    format!("{sign}{}", format_size(d.unsigned_abs()))
}

fn note(c: &Change) -> &'static str {
    match c.kind {
        Kind::New => text::NEW_ITEM,
        Kind::Gone => text::GONE_ITEM,
        _ if c.uncertain => text::UNCERTAIN,
        _ => "",
    }
}

fn menu(ui: &mut Ui, path: &str, out: &mut Option<Request>) {
    for (name, r) in
        [(text::SHOW_IN_EXPLORER, Request::ShowInExplorer(path.into())), (text::COPY_PATH, Request::Copy(path.into()))]
    {
        if ui.add(egui::Button::new(name).frame(false)).clicked() {
            *out = Some(r);
            ui.close();
        }
    }
}

pub fn show(ui: &mut Ui, s: &mut Page) -> Option<Request> {
    let mut out = None;
    let p = palette(ui);
    ui.horizontal(|ui| {
        if ui.button(text::BACK).clicked() {
            out = Some(Request::Close);
        }
        ui.label(RichText::new(text::compared(&s.before, &s.after)).size(15.0).strong());
        let (before, after) = s.total();
        let change = signed(after as i64 - before as i64);
        ui.label(text::compared_total(&change, &format_size(before), &format_size(after)));
        ui.separator();
        for (on, name) in [(false, text::GROWN_FIRST), (true, text::SHRUNK_FIRST)] {
            if ui.selectable_label(s.shrunk_first == on, name).clicked() {
                s.set_shrunk_first(on);
            }
        }
    });
    for n in &s.notes {
        ui.colored_label(p.warning, n);
    }
    ui.add_space(4.0);
    let width = ui.available_width();
    Panel::right("changed files")
        .frame(egui::Frame::new().inner_margin(egui::Margin { left: 10, ..Default::default() }))
        .default_size(width * 0.42)
        .min_size(300.0)
        .max_size(width * 0.6)
        .resizable(true)
        .show(ui, |ui| {
            ui.expand_to_include_rect(ui.max_rect());
            files(ui, s, &mut out);
        });
    folders(ui, s, &mut out);
    out
}

struct Cells {
    name: Rect,
    before: Option<Rect>,
    after: Option<Rect>,
    change: Rect,
}

fn cells(row: Rect) -> Cells {
    let mut c = Columns::new(row);
    let change = c.right(92.0);
    let wide = row.width() > 440.0;
    let after = wide.then(|| c.right(84.0));
    let before = wide.then(|| c.right(84.0));
    Cells { name: c.rest(), before, after, change }
}

fn folders(ui: &mut Ui, s: &mut Page, out: &mut Option<Request>) {
    let p = palette(ui);
    let id = Id::unique("changed folders");
    let (_, head) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let c = cells(head);
    let title = |r: Rect, a: Align2, t: &str| line(ui.painter(), r, a, t, 12.0, p.quiet);
    title(c.name, Align2::LEFT_CENTER, text::NAME);
    c.before.map(|r| title(r, Align2::RIGHT_CENTER, text::BEFORE));
    c.after.map(|r| title(r, Align2::RIGHT_CENTER, text::AFTER));
    title(c.change, Align2::RIGHT_CENTER, text::CHANGE);
    ui.painter().hline(head.x_range(), head.bottom(), (1.0, p.line));

    let mut state = std::mem::take(&mut s.tree);
    let lines = s.lines.clone();
    let mut select = None;
    let mut toggle = None;
    let page = &*s;
    let area = list(ui, id, &mut state, lines.len(), None, |ui, i, rect, focused| {
        let l = lines[i];
        let Some(x) = page.change(l.change) else { return };
        let name = if let Kind::Rest(n) = x.kind { text::small_changes(n) } else { x.name.clone() };
        let change = signed(x.difference());
        let r = row_base(ui, id.with(i), rect, page.selected == Some(i), focused, &p, &format!("{name}, {change}"));
        let c = cells(rect);
        let left = c.name.left() + f32::from(l.level.min(40)) * INDENT;
        let arrow = Rect::from_center_size(pos2(left + 6.0, rect.center().y), vec2(18.0, ROW));
        if !x.inside.is_empty() {
            super::arrow(ui.painter(), arrow.center(), page.is_open(l.change), p.quiet);
        }
        let mut at = c.name;
        at.min.x = left + 18.0;
        let ink = if x.is_dir { p.text } else { p.quiet };
        at.min.x += line(ui.painter(), at, Align2::LEFT_CENTER, &name, 13.5, ink) + 8.0;
        line(ui.painter(), at, Align2::LEFT_CENTER, note(x), 12.0, if x.uncertain { p.warning } else { p.quiet });
        let number = |r: Rect, t: &str, ink| line(ui.painter(), r, Align2::RIGHT_CENTER, t, 13.0, ink);
        c.before.map(|r| number(r, &format_size(x.before), p.quiet));
        c.after.map(|r| number(r, &format_size(x.after), p.quiet));
        number(c.change, &change, if x.difference() > 0 { p.text } else { p.quiet });
        let on_arrow = r.interact_pointer_pos().is_some_and(|m| arrow.contains(m));
        if r.clicked() || r.secondary_clicked() {
            select = Some(i);
        }
        if !x.inside.is_empty() && (r.clicked() && on_arrow || r.double_clicked() && !on_arrow) {
            toggle = Some(l.change);
        }
        r.on_hover_text(&x.path).context_menu(|ui| menu(ui, &x.path, out));
    });
    if select.is_some() {
        s.selected = select;
        area.request_focus();
    }
    if area.has_focus() {
        let at = s.selected;
        if let Some(i) = moved(ui, at, lines.len(), &state) {
            s.selected = Some(i);
            state = keep_visible(state, i);
        }
        let pressed = |k| ui.input_mut(|x| x.consume_key(Modifiers::NONE, k));
        if let Some(l) = at.and_then(|i| lines.get(i)) {
            let has_more = s.change(l.change).is_some_and(|c| !c.inside.is_empty());
            let open = s.is_open(l.change);
            if pressed(Key::ArrowRight) && has_more && !open || pressed(Key::ArrowLeft) && open {
                toggle = Some(l.change);
            }
        }
    }
    s.tree = state;
    if let Some(n) = toggle {
        let open = s.is_open(n);
        s.set_open(n, !open);
    }
}

fn keep_visible(mut state: ListState, row: usize) -> ListState {
    state.show_next = Some(row);
    state
}

fn files(ui: &mut Ui, s: &mut Page, out: &mut Option<Request>) {
    let p = palette(ui);
    let id = Id::unique("changed files");
    ui.label(RichText::new(text::CHANGED_FILES).strong());
    let mut state = std::mem::take(&mut s.files);
    let page = &*s;
    let mut select = None;
    let area = list(ui, id, &mut state, page.order.len(), None, |ui, i, rect, focused| {
        let Some(x) = page.data().files.get(page.order[i] as usize) else { return };
        let change = signed(x.difference());
        let label = format!("{}, {change}", x.path);
        let r = row_base(ui, id.with(i), rect, page.selected_file == Some(i), focused, &p, &label);
        let mut c = Columns::new(rect);
        line(ui.painter(), c.right(92.0), Align2::RIGHT_CENTER, &change, 13.0, p.text);
        line(ui.painter(), c.right(64.0), Align2::RIGHT_CENTER, note(x), 12.0, p.quiet);
        let mut at = c.rest();
        at.min.x += line(ui.painter(), at, Align2::LEFT_CENTER, &x.name, 13.5, p.text) + 8.0;
        let folder = x.path.strip_suffix(&x.name).unwrap_or_default();
        line(ui.painter(), at, Align2::LEFT_CENTER, folder, 12.0, p.quiet);
        if r.clicked() || r.secondary_clicked() {
            select = Some(i);
        }
        r.on_hover_text(&x.path).context_menu(|ui| menu(ui, &x.path, out));
    });
    let count = page.order.len();
    if select.is_some() {
        s.selected_file = select;
        area.request_focus();
    } else if area.has_focus()
        && let Some(i) = moved(ui, s.selected_file, count, &state)
    {
        s.selected_file = Some(i);
        state = keep_visible(state, i);
    }
    s.files = state;
}
