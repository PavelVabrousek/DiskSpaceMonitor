//! The folder tree.

use super::{Action, Columns, ListState, ROW, item_menu, line, list, moved, row_base, symbol};
use crate::session::Session;
use crate::style::palette;
use crate::text;
use eframe::egui::{Align2, Color32, Id, Key, Modifiers, Rect, Shape, Ui, pos2, vec2};

const INDENT: f32 = 16.0;

struct Cells {
    name: Rect,
    size: Rect,
    share: Rect,
    files: Option<Rect>,
    changed: Option<Rect>,
}

/// Less important columns disappear when the panel is narrow.
fn cells(row: Rect) -> Cells {
    let mut c = Columns::new(row);
    let changed = (row.width() > 560.0).then(|| c.right(92.0));
    let files = (row.width() > 440.0).then(|| c.right(82.0));
    let share = c.right(84.0);
    let size = c.right(84.0);
    Cells { name: c.rest(), size, share, files, changed }
}

fn id() -> Id {
    Id::unique("folder tree")
}

pub fn show(ui: &mut Ui, s: &mut Session, state: &mut ListState, out: &mut Vec<Action>) {
    let p = palette(ui);
    let (_, head) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let c = cells(head);
    let title = |r: Rect, a: Align2, t: &str| line(ui.painter(), r, a, t, 12.0, p.quiet);
    title(c.name, Align2::LEFT_CENTER, text::NAME);
    title(c.size, Align2::RIGHT_CENTER, text::SIZE);
    title(c.share, Align2::RIGHT_CENTER, text::SHARE);
    c.files.map(|r| title(r, Align2::RIGHT_CENTER, text::FILES));
    c.changed.map(|r| title(r, Align2::RIGHT_CENTER, text::CHANGED));
    ui.painter().hline(head.x_range(), head.bottom(), (1.0, p.line));

    let Some(rows) = s.layout.as_ref().map(|l| l.rows.clone()) else { return };
    let at = s.selected.and_then(|n| rows.iter().position(|r| r.node == n));
    let reveal = s.reveal.tree.then_some(at).flatten();
    if at.is_some() || s.is_settled() {
        s.reveal.tree = false;
    }
    let mut clicked = false;
    let area = list(ui, id(), state, rows.len(), reveal, |ui, i, rect, focused| {
        let r = rows[i];
        let item = s.item(r.node);
        let label = format!("{}, {}", item.name, item.size_text);
        let resp = row_base(ui, id().with(r.node), rect, s.selected == Some(r.node), focused, &p, &label);
        let c = cells(rect);
        let quiet = item.size == 0 || !item.note.is_empty();
        let ink = if quiet { p.quiet } else { p.text };
        let y = rect.center().y;
        let x = c.name.left() + f32::from(r.level.min(40)) * INDENT;
        let arrow = Rect::from_center_size(pos2(x + 6.0, y), vec2(18.0, ROW));
        if item.can_enter {
            let points = if r.open {
                [vec2(-4.5, -2.5), vec2(4.5, -2.5), vec2(0.0, 3.5)]
            } else {
                [vec2(-2.5, -4.5), vec2(3.5, 0.0), vec2(-2.5, 4.5)]
            };
            let points = points.map(|v| arrow.center() + v).to_vec();
            ui.painter().add(Shape::convex_polygon(points, p.quiet, (0.0, Color32::TRANSPARENT)));
        }
        symbol(ui.painter(), pos2(x + 25.0, y), &item, &p);
        let mut name = c.name;
        name.min.x = x + 38.0;
        let used = line(ui.painter(), name, Align2::LEFT_CENTER, &item.name, 13.5, ink);
        name.min.x += used + 8.0;
        line(ui.painter(), name, Align2::LEFT_CENTER, item.note, 12.0, p.quiet);
        line(ui.painter(), c.size, Align2::RIGHT_CENTER, &item.size_text, 13.0, ink);
        if item.share > 0.0 {
            let bar = Rect::from_min_max(pos2(c.share.left(), y - 8.0), pos2(c.share.right(), y + 8.0));
            let mut part = bar;
            part.set_width((bar.width() * item.share.min(1.0)).max(1.0));
            ui.painter().rect_filled(bar, 2.0, p.raised);
            ui.painter().rect_filled(part, 2.0, p.accent.gamma_multiply(0.35));
            let percent = format!("{:.1} %", item.share * 100.0);
            line(ui.painter(), c.share.shrink2(vec2(4.0, 0.0)), Align2::RIGHT_CENTER, &percent, 12.0, ink);
        }
        c.files.map(|r| line(ui.painter(), r, Align2::RIGHT_CENTER, &item.files, 12.5, p.quiet));
        c.changed.map(|r| line(ui.painter(), r, Align2::RIGHT_CENTER, &item.changed, 12.5, p.quiet));

        if resp.clicked() {
            clicked = true;
            let on_arrow = resp.interact_pointer_pos().is_some_and(|m| arrow.contains(m));
            if item.can_enter && on_arrow {
                s.set_open(r.node, !r.open);
            } else {
                s.select(r.node);
            }
        }
        if resp.double_clicked() && !resp.interact_pointer_pos().is_some_and(|m| arrow.contains(m)) {
            if item.can_enter {
                s.set_open(r.node, true);
                s.zoom_to(r.node);
            } else if !item.is_dir {
                out.push(Action::ShowInExplorer(r.node));
            }
        }
        if resp.secondary_clicked() {
            s.select(r.node);
        }
        resp.context_menu(|ui| item_menu(ui, s, r.node, out));
    });
    if clicked {
        area.request_focus();
    }
    if !area.has_focus() {
        return;
    }
    if let Some(i) = moved(ui, at, rows.len(), state) {
        s.select(rows[i].node);
        return;
    }
    let Some(i) = at else { return };
    let node = rows[i].node;
    let item = s.item(node);
    let pressed = |k| ui.input_mut(|x| x.consume_key(Modifiers::NONE, k));
    if pressed(Key::ArrowRight) && item.can_enter {
        if s.is_open(node) {
            if let Some(next) = rows.get(i + 1).filter(|n| n.level > rows[i].level) {
                s.select(next.node);
            }
        } else {
            s.set_open(node, true);
        }
    } else if pressed(Key::ArrowLeft) {
        if s.is_open(node) && item.can_enter {
            s.set_open(node, false);
        } else if let Some(up) = rows[..i].iter().rev().find(|r| r.level < rows[i].level) {
            s.select(up.node);
        }
    } else if pressed(Key::Enter) && item.can_enter {
        s.zoom_to(node);
    }
}
