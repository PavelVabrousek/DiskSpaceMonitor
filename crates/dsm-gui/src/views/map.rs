//! The treemap.

use super::{Action, item_menu, line};
use crate::session::Session;
use crate::style::{Palette, palette};
use crate::text;
use dsm_core::export::format_size;
use dsm_core::tree::NodeId;
use dsm_core::treemap::{Block, CellKind, HEADER};
use eframe::egui::{Align2, Color32, Mesh, Pos2, Rect, Role, Sense, Shape, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use std::sync::Arc;

/// The colored blocks. They are built once per layout and then only sent to the graphics card.
#[derive(Default)]
pub struct MapState {
    mesh: Arc<Mesh>,
    built_for: Option<(u64, Rect, bool)>,
    /// Item under the mouse when the menu was opened.
    menu: Option<NodeId>,
}

pub fn show(ui: &mut Ui, s: &mut Session, state: &mut MapState, out: &mut Vec<Action>) {
    let p = palette(ui);
    let area = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(area, Sense::click());
    s.set_map_size(area.width(), area.height());
    let painter = ui.painter_at(area);
    let Some(layout) = s.layout.take() else {
        line(&painter, area, Align2::CENTER_CENTER, text::WORKING, 13.5, p.quiet);
        return;
    };
    let origin = area.min;
    // While the window is resized, the last layout is stretched until the new one is ready.
    let k = area.size() / vec2(layout.size.0.max(1.0), layout.size.1.max(1.0));
    let place = |b: Block| Rect::from_min_size(origin + vec2(b.x, b.y) * k, vec2(b.w, b.h) * k);

    let key = (layout.number, area, ui.visuals().dark_mode);
    if state.built_for != Some(key) {
        state.built_for = Some(key);
        let mut mesh = Mesh::default();
        mesh.reserve_triangles(layout.tiles.len() * 2);
        mesh.reserve_vertices(layout.tiles.len() * 4);
        for t in &layout.tiles {
            // A thin gap separates neighbors of the same color.
            let r = place(t.cell.block);
            let gap = if r.width().min(r.height()) > 4.0 { 0.5 } else { 0.0 };
            mesh.add_colored_rect(r.shrink(gap), color(t, &p));
        }
        state.mesh = Arc::new(mesh);
    }
    painter.rect_filled(area, 0.0, p.surface);
    painter.add(Shape::mesh(state.mesh.clone()));

    if layout.tiles.len() <= 1 && s.is_settled() {
        line(&painter, area, Align2::CENTER_CENTER, text::EMPTY_FOLDER, 13.5, p.quiet);
    }
    for t in &layout.tiles {
        let b = t.cell.block;
        let r = place(b);
        match t.cell.kind {
            CellKind::Folder { header: true } if b.w > 40.0 => {
                let item = s.item(t.cell.node);
                let head = Rect::from_min_size(r.min, vec2(b.w, HEADER)).shrink2(vec2(5.0, 0.0));
                let used = line(&painter, head, Align2::LEFT_CENTER, &item.name, 12.0, p.text);
                if head.width() > used + 70.0 {
                    line(&painter, head, Align2::RIGHT_CENTER, &item.size_text, 11.5, p.quiet);
                }
            }
            CellKind::File | CellKind::SmallFolder | CellKind::Rest { .. } if b.w > 48.0 && b.h > 18.0 => {
                let ink = Palette::ink(color(t, &p));
                let ink = if t.matches { ink } else { ink.gamma_multiply(0.5) };
                let (name, size) = match t.cell.kind {
                    CellKind::Rest { items, size } => (text::rest(items), format_size(size)),
                    _ => {
                        let i = s.item(t.cell.node);
                        (i.name.clone(), i.size_text.clone())
                    }
                };
                let inner = r.shrink2(vec2(5.0, 2.0));
                let first = Rect::from_min_size(inner.min, vec2(inner.width(), 16.0));
                line(&painter, first, Align2::LEFT_CENTER, &name, 12.0, ink);
                if b.h > 36.0 {
                    line(&painter, first.translate(vec2(0.0, 15.0)), Align2::LEFT_CENTER, &size, 11.5, ink);
                }
            }
            _ => {}
        }
    }

    let hit = |at: Pos2| {
        let (x, y) = ((at.x - origin.x) / k.x, (at.y - origin.y) / k.y);
        // Contents come after their folder, so the last match is the innermost one.
        layout.tiles.iter().rev().find(|t| t.cell.block.contains(x, y))
    };
    let outline = |r: Rect, inner: Color32, width: f32| {
        painter.rect_stroke(r, 0.0, (width + 2.0, p.surface), StrokeKind::Inside);
        painter.rect_stroke(r, 0.0, (width, inner), StrokeKind::Inside);
    };
    if let Some(n) = s.selected.filter(|n| *n != layout.zoom)
        && let Some(t) = layout.tiles.iter().find(|t| t.cell.node == n && !matches!(t.cell.kind, CellKind::Rest { .. }))
    {
        outline(place(t.cell.block), p.text, 2.0);
    }

    let under = resp.hover_pos().and_then(hit);
    if let Some(t) = under {
        if !matches!(t.cell.kind, CellKind::Folder { .. }) {
            outline(place(t.cell.block), p.accent, 1.5);
        }
        let item = s.item(t.cell.node);
        resp.clone().on_hover_ui_at_pointer(|ui| {
            ui.set_max_width(520.0);
            match t.cell.kind {
                CellKind::Rest { items, size } => {
                    ui.label(format!("{}, {}", text::rest(items), format_size(size)));
                    ui.weak(&item.path);
                }
                _ => {
                    ui.label(&item.path);
                    ui.weak(match item.category {
                        Some(c) => format!("{}, {}", item.size_text, text::category(c)),
                        None => format!("{}, {} {}", item.size_text, item.files, text::FILES.to_lowercase()),
                    });
                }
            }
        });
        if resp.double_clicked() {
            // A block inside a folder enters that folder, one level at a time.
            let target = s.child_towards(layout.zoom, t.cell.node);
            if let Some(n) = target {
                s.zoom_to(n);
            }
        } else if resp.clicked() || resp.secondary_clicked() {
            s.select(t.cell.node);
        }
        if resp.secondary_clicked() {
            state.menu = Some(t.cell.node);
        }
    }
    let label = s.item(layout.zoom).path.clone();
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, text::map_of(&label)));
    if let Some(n) = state.menu {
        resp.context_menu(|ui| item_menu(ui, s, n, out));
    }
    s.layout = Some(layout);
}

fn color(t: &crate::worker::Tile, p: &Palette) -> Color32 {
    match t.cell.kind {
        CellKind::Folder { .. } => p.raised,
        _ => {
            let c = p.category(t.category);
            // Folders and groups drawn as one block are lighter than single files.
            let c = if t.cell.kind == CellKind::File { c } else { c.lerp_to_gamma(p.surface, 0.35) };
            if t.matches { c } else { p.faded(c) }
        }
    }
}

/// The path above the treemap. Clicking a part zooms out to it.
pub fn breadcrumb(ui: &mut Ui, s: &mut Session) {
    let crumbs = s.crumbs.clone();
    let several = s.folders.len() > 1;
    let mut go = None;
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        let can = crumbs.len() > 1 || (several && !crumbs.is_empty());
        let (r, painter) = ui.allocate_painter(vec2(26.0, 24.0), if can { Sense::click() } else { Sense::hover() });
        let p = palette(ui);
        if can && (r.hovered() || r.has_focus()) {
            painter.rect_filled(r.rect, 5.0, p.hover);
        }
        let c = r.rect.center();
        let ink = if can { p.text } else { p.line };
        painter.line_segment([c + vec2(0.0, 5.0), c - vec2(0.0, 5.0)], (1.6, ink));
        painter.line_segment([c + vec2(-4.5, -0.5), c - vec2(0.0, 5.0)], (1.6, ink));
        painter.line_segment([c + vec2(4.5, -0.5), c - vec2(0.0, 5.0)], (1.6, ink));
        r.widget_info(|| WidgetInfo::labeled(Role::Button, can, text::ZOOM_OUT));
        if r.on_hover_text(text::ZOOM_OUT_HINT).clicked() {
            s.zoom_out();
        }
        eframe::egui::ScrollArea::horizontal().stick_to_right(true).id_salt("path").show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut parts: Vec<(NodeId, String)> = Vec::new();
            if several {
                parts.push((NodeId::TOP, text::EVERYTHING.into()));
            }
            parts.extend(crumbs);
            let last = parts.len().saturating_sub(1);
            for (i, (n, name)) in parts.into_iter().enumerate() {
                if i > 0 {
                    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 24.0), Sense::hover());
                    let c = rect.center();
                    let tip = pos2(c.x + 2.0, c.y);
                    ui.painter().line_segment([c + vec2(-2.0, -4.0), tip], (1.2, p.quiet));
                    ui.painter().line_segment([c + vec2(-2.0, 4.0), tip], (1.2, p.quiet));
                }
                if i == last {
                    ui.strong(name);
                } else if ui.add(eframe::egui::Button::new(name).frame(false)).clicked() {
                    go = Some(n);
                }
            }
        });
    });
    if let Some(n) = go {
        s.zoom_to(n);
    }
}
