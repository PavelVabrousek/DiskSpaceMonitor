//! The parts of the window. They draw the session and return what the user asked for.

pub mod backup;
pub mod bars;
pub mod bin;
pub mod choose;
pub mod cleanup;
pub mod compare;
pub mod fast;
pub mod largest;
pub mod map;
pub mod reclaim;
pub mod scans;
pub mod start;
pub mod tree;
pub mod types;

use crate::session::{Item, Session};
use crate::style::Palette;
use crate::text;
use dsm_core::tree::NodeId;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, EventFilter, FontId, Id, Key, Modifiers, Painter, Rect, Response, Role, ScrollArea, Sense,
    Ui, Vec2, WidgetInfo, pos2, vec2,
};

/// Something that needs the operating system or changes the scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open(NodeId),
    ShowInExplorer(NodeId),
    CopyPath(NodeId),
    /// Adds the item to the cleanup list, or takes it off.
    Cleanup(NodeId),
    Properties(NodeId),
    Rescan(NodeId),
    Exclude(NodeId),
}

pub const ROW: f32 = 24.0;

pub fn item_menu(ui: &mut Ui, s: &mut Session, n: NodeId, out: &mut Vec<Action>) {
    let item = s.item(n);
    ui.set_min_width(180.0);
    ui.weak(&item.name);
    ui.separator();
    let mut choice = |ui: &mut Ui, label: &str, enabled: bool, action: Action| {
        if ui.add_enabled(enabled, egui::Button::new(label).frame(false)).clicked() {
            out.push(action);
            ui.close();
        }
    };
    choice(ui, text::OPEN, true, Action::Open(n));
    choice(ui, text::SHOW_IN_EXPLORER, true, Action::ShowInExplorer(n));
    choice(ui, text::COPY_PATH, true, Action::CopyPath(n));
    choice(ui, text::PROPERTIES, true, Action::Properties(n));
    ui.separator();
    let idle = s.can_change();
    let listed = s.cleaning.contains(n);
    let label = if listed { text::TAKE_OFF } else { text::ADD_TO_LIST };
    choice(ui, label, idle && !item.is_root, Action::Cleanup(n));
    if item.is_dir {
        choice(ui, text::RESCAN_FOLDER, idle && item.note != text::LINK, Action::Rescan(n));
    }
    choice(ui, text::EXCLUDE, idle && !item.is_root && item.note != text::EXCLUDED, Action::Exclude(n));
    if item.can_enter && ui.add(egui::Button::new(text::ZOOM_IN).frame(false)).clicked() {
        s.zoom_to(n);
        ui.close();
    }
}

/// One line of text that ends with "…" if it does not fit. Returns the used width.
pub fn line(p: &Painter, rect: Rect, align: Align2, text: &str, size: f32, color: Color32) -> f32 {
    if text.is_empty() || rect.width() < 8.0 {
        return 0.0;
    }
    let mut job = LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
    job.wrap = TextWrapping::truncate_at_width(rect.width());
    let g = p.layout_job(job);
    let at = align.align_size_within_rect(g.size(), rect).min;
    let w = g.size().x;
    p.galley(at, g, color);
    w
}

/// Scroll position of a list with rows of equal height.
#[derive(Default)]
pub struct ListState {
    offset: f32,
    height: f32,
    /// Gives the keyboard to the list when it is drawn next.
    pub take_focus: bool,
    /// A row to bring into view when the list is drawn next.
    pub show_next: Option<usize>,
}

impl ListState {
    /// A list that starts at the top and gets the keyboard.
    pub fn with_focus() -> Self {
        Self { take_focus: true, ..Default::default() }
    }
}

/// Draws only the visible rows. The list is one stop for the Tab key; `row` gets the position,
/// the area and whether the list has the keyboard.
pub fn list(
    ui: &mut Ui,
    id: Id,
    state: &mut ListState,
    count: usize,
    reveal: Option<usize>,
    mut row: impl FnMut(&mut Ui, usize, Rect, bool),
) -> Response {
    let area = ui.interact(ui.available_rect_before_wrap(), id, Sense::focusable_noninteractive());
    if std::mem::take(&mut state.take_focus) {
        area.request_focus();
    }
    let focused = area.has_focus();
    if focused {
        // Arrows move inside the list instead of to the next control.
        let filter = EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
    }
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let mut scroll = ScrollArea::vertical().id_salt(id).auto_shrink(false);
    if let Some(i) = reveal.or(state.show_next.take()) {
        let top = i as f32 * ROW;
        if top < state.offset || top + ROW > state.offset + state.height {
            // Moving by one row scrolls by one row. A jump puts the row in the middle.
            let near = 2.0 * ROW;
            let to = if top + near >= state.offset && top < state.offset {
                top
            } else if top + ROW <= state.offset + state.height + near && top > state.offset {
                top + ROW - state.height
            } else {
                top - state.height / 2.0
            };
            scroll = scroll.vertical_scroll_offset(to.clamp(0.0, (count as f32 * ROW - state.height).max(0.0)));
        }
    }
    let out = scroll.show_rows(ui, ROW, count, |ui, range| {
        for i in range {
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
            row(ui, i, rect, focused);
        }
    });
    state.offset = out.state.clamped_offset().y;
    state.height = out.inner_rect.height();
    area
}

/// The position after a movement key, if one was pressed.
pub fn moved(ui: &Ui, at: Option<usize>, count: usize, state: &ListState) -> Option<usize> {
    let page = (state.height / ROW).max(2.0) as usize - 1;
    let last = count.checked_sub(1)?;
    ui.input_mut(|i| {
        let mut key = |k| i.consume_key(Modifiers::NONE, k);
        let Some(at) = at else { return key(Key::ArrowDown).then_some(0) };
        if key(Key::ArrowDown) {
            Some((at + 1).min(last))
        } else if key(Key::ArrowUp) {
            Some(at.saturating_sub(1))
        } else if key(Key::PageDown) {
            Some((at + page).min(last))
        } else if key(Key::PageUp) {
            Some(at.saturating_sub(page))
        } else if key(Key::Home) {
            Some(0)
        } else if key(Key::End) {
            Some(last)
        } else {
            None
        }
    })
}

/// Background, click area and accessible name of a row.
pub fn row_base(ui: &Ui, id: Id, rect: Rect, selected: bool, focused: bool, p: &Palette, name: &str) -> Response {
    let r = ui.interact(rect, id, Sense::CLICK);
    r.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, name));
    if selected {
        ui.painter().rect_filled(rect, 4.0, p.selected);
        if focused {
            ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(3.0, rect.height())), 2.0, p.accent);
        }
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.hover);
    }
    r
}

/// The mark of something that can be opened or closed.
pub fn arrow(painter: &Painter, center: egui::Pos2, open: bool, color: Color32) {
    let points = if open {
        [vec2(-4.5, -2.5), vec2(4.5, -2.5), vec2(0.0, 3.5)]
    } else {
        [vec2(-2.5, -4.5), vec2(3.5, 0.0), vec2(-2.5, 4.5)]
    };
    let points = points.map(|v| center + v).to_vec();
    painter.add(egui::Shape::convex_polygon(points, color, (0.0, Color32::TRANSPARENT)));
}

/// A folder symbol, or a square in the color of the file's category.
pub fn symbol(painter: &Painter, center: egui::Pos2, item: &Item, p: &Palette) {
    match item.category {
        Some(c) => {
            painter.rect_filled(Rect::from_center_size(center, Vec2::splat(10.0)), 2.0, p.category(c));
        }
        None => {
            let r = Rect::from_center_size(center + vec2(0.0, 1.0), vec2(14.0, 9.0));
            painter.rect_filled(Rect::from_min_size(r.min - vec2(0.0, 2.5), vec2(6.5, 5.0)), 1.5, p.quiet);
            painter.rect_filled(r, 1.5, p.quiet);
        }
    }
}

/// Cuts columns of fixed width from the right side.
pub struct Columns(Rect);

impl Columns {
    pub fn new(row: Rect) -> Self {
        Self(Rect::from_min_max(row.min + vec2(8.0, 0.0), row.max - vec2(12.0, 0.0)))
    }
    pub fn right(&mut self, width: f32) -> Rect {
        let x = self.0.right() - width;
        let r = Rect::from_min_max(pos2(x + 12.0, self.0.top()), self.0.max);
        self.0.max.x = x;
        r
    }
    pub fn rest(self) -> Rect {
        self.0
    }
}
