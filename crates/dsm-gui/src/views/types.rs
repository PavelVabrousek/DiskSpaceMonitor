//! Categories and file types of the described folder. It is also the legend of the treemap.

use super::{ListState, ROW, line, list, row_base};
use crate::session::Session;
use crate::style::{Palette, palette};
use crate::text;
use dsm_core::export::format_size;
use dsm_core::filter::TypeFilter;
use dsm_core::stats::Category;
use dsm_core::tree::SizeMode;
use eframe::egui::{Align2, Id, Key, Modifiers, Rect, RichText, Ui, pos2, vec2};

struct Line {
    kind: TypeFilter,
    name: String,
    category: Category,
    files: u64,
    size: u64,
}

pub fn show(ui: &mut Ui, s: &mut Session, state: &mut ListState) {
    let p = palette(ui);
    let scope = s.figures.as_ref().map_or(s.scope, |f| f.scope);
    let folder = s.item(scope).name.clone();
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.add(eframe::egui::Label::new(RichText::new(text::in_folder(text::TYPES, &folder)).strong()).truncate());
    });
    let Some(f) = &s.figures else {
        ui.weak(text::WORKING);
        return;
    };
    let of = |logical, allocated| if s.mode == SizeMode::Logical { logical } else { allocated };
    let total: u64 = f.categories.iter().map(|(_, c)| of(c.logical, c.allocated)).sum();
    let categories: Vec<Line> = f
        .categories
        .iter()
        .map(|(c, x)| Line {
            kind: TypeFilter::Category(*c),
            name: text::category(*c).into(),
            category: *c,
            files: x.files,
            size: of(x.logical, x.allocated),
        })
        .collect();
    let types: Vec<_> =
        f.types.iter().map(|t| (t.extension.clone(), t.category, t.files, of(t.logical, t.allocated))).collect();

    let mut chosen = None;
    let selected = s.filter.kind.clone();
    for l in &categories {
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW + 4.0));
        if draw(ui, rect, l, total, selected.as_ref() == Some(&l.kind), false, &p) {
            chosen = Some(l.kind.clone());
        }
    }
    ui.add_space(4.0);
    ui.separator();
    let at = match &selected {
        Some(TypeFilter::Extension(e)) => types.iter().position(|t| t.0 == *e),
        _ => None,
    };
    let area = list(ui, Id::unique("file types"), state, types.len(), None, |ui, i, rect, focused| {
        let (ext, category, files, size) = &types[i];
        let l = Line {
            kind: TypeFilter::Extension(ext.clone()),
            name: if ext.is_empty() { text::NO_EXTENSION.into() } else { format!(".{ext}") },
            category: *category,
            files: *files,
            size: *size,
        };
        if draw(ui, rect, &l, total, at == Some(i), focused, &p) {
            chosen = Some(l.kind);
        }
    });
    if area.has_focus() {
        if let Some(i) = super::moved(ui, at, types.len(), state) {
            // Moving never switches the filter off, only clicking the same type again does.
            if at != Some(i) {
                chosen = Some(TypeFilter::Extension(types[i].0.clone()));
            }
        } else if ui.input_mut(|x| x.consume_key(Modifiers::NONE, Key::Escape)) {
            chosen = selected.clone();
        }
    }
    if let Some(kind) = chosen {
        if matches!(kind, TypeFilter::Extension(_)) {
            area.request_focus();
        }
        let mut f = s.filter.clone();
        f.kind = (selected.as_ref() != Some(&kind)).then_some(kind);
        s.set_filter(f);
    }
}

fn draw(ui: &Ui, rect: Rect, l: &Line, total: u64, selected: bool, focused: bool, p: &Palette) -> bool {
    let size = format_size(l.size);
    let label = format!("{}, {size}, {}", l.name, text::files(l.files));
    let r = row_base(ui, Id::unique("type").with(&l.name), rect, selected, focused, p, &label);
    let y = rect.center().y;
    let inner = rect.shrink2(vec2(8.0, 0.0));
    let square = Rect::from_center_size(pos2(inner.left() + 6.0, y), vec2(11.0, 11.0));
    ui.painter().rect_filled(square, 2.0, p.category(l.category));
    let right = Rect::from_min_max(pos2(inner.right() - 74.0, rect.top()), inner.max - vec2(4.0, 0.0));
    let middle = Rect::from_min_max(pos2(right.left() - 50.0, rect.top()), pos2(right.left(), rect.bottom()));
    line(ui.painter(), right, Align2::RIGHT_CENTER, &size, 13.0, p.text);
    let share = if total == 0 { 0.0 } else { l.size as f64 / total as f64 * 100.0 };
    if share >= 0.05 {
        line(ui.painter(), middle, Align2::RIGHT_CENTER, &format!("{share:.1} %"), 12.0, p.quiet);
    }
    let name = Rect::from_min_max(pos2(inner.left() + 20.0, rect.top()), pos2(middle.left() + 8.0, rect.bottom()));
    line(ui.painter(), name, Align2::LEFT_CENTER, &l.name, 13.5, p.text);
    let clicked = r.clicked();
    r.on_hover_text(text::files(l.files));
    clicked
}
