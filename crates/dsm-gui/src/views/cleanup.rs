//! The cleanup list with its review, progress and result.

use super::{Columns, ListState, ROW, line, list};
use crate::cleaning::{Cleaning, Stage};
use crate::style::{Palette, palette};
use crate::text;
use dsm_core::cleanup::*;
use dsm_core::export::format_size;
use eframe::egui::{
    self, Align, Align2, Button, Color32, Frame, Id, Layout, Modal, ProgressBar, RichText, Role, ScrollArea, Sense, Ui,
    WidgetInfo, pos2, vec2,
};
use std::sync::atomic::Ordering::Relaxed;

pub enum Request {
    Review,
    Run(Method, Figures),
    BackUp,
    OpenLog,
    RecycleBin,
}

pub fn show(ctx: &egui::Context, c: &mut Cleaning, state: &mut ListState, checked: Option<bool>) -> Option<Request> {
    let mut request = None;
    let mut close = false;
    let modal = Modal::new(Id::unique("cleanup")).show(ctx, |ui| {
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 80.0).min(860.0));
        ui.heading(text::CLEANUP);
        ui.add_space(4.0);
        let height = (size.y - 330.0).clamp(120.0, 420.0);
        match &c.stage {
            Stage::Unchecked if c.list.nodes().is_empty() => {
                ui.label(text::CLEANUP_EMPTY);
                ui.add_space(8.0);
                close = ui.button(text::CLOSE).clicked();
            }
            Stage::Unchecked => {
                request = Some(Request::Review);
                ui.ctx().request_repaint();
            }
            Stage::Reviewing(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(text::REVIEWING);
                });
                ui.add_space(8.0);
                close = ui.button(text::CLOSE).clicked();
            }
            Stage::Running { method, items, progress, cancel } => {
                let done = progress.items.load(Relaxed);
                ui.label(text::cleaning(*method, done, *items));
                ui.add(ProgressBar::new(done as f32 / (*items).max(1) as f32).desired_height(12.0));
                ui.add_space(8.0);
                if cancel.is_cancelled() {
                    ui.label(text::STOPPING);
                } else if ui.button(text::STOP_AFTER).clicked() {
                    cancel.cancel();
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            Stage::Done(report) => {
                let next = result(ui, report, height, checked);
                match next {
                    Some(Next::Back) => c.stage = Stage::Unchecked,
                    Some(Next::Close) => close = true,
                    Some(Next::Ask(r)) => request = Some(r),
                    None => {}
                }
            }
            Stage::Ready(_) => (request, close) = ready(ui, c, state, height),
        }
    });
    let escape = modal.should_close() && !c.is_running();
    if close || escape {
        c.open = false;
        if matches!(c.stage, Stage::Done(_)) {
            c.stage = Stage::Unchecked;
        }
        c.confirm_delete = false;
    }
    request
}

fn ready(ui: &mut Ui, c: &mut Cleaning, state: &mut ListState, height: f32) -> (Option<Request>, bool) {
    let Stage::Ready(plan) = &c.stage else { return (None, false) };
    let p = palette(ui);
    let mut request = None;
    let mut take_off = None;
    let mut toggle = None;
    // The first row number of every item, so that only visible rows are looked at.
    let mut starts = Vec::with_capacity(plan.items().len());
    let mut rows = 0;
    for i in plan.items() {
        starts.push(rows);
        rows += 1 + if c.expanded.contains(&i.node) { i.contents().len() } else { 0 };
    }
    Frame::new().stroke((1.0, p.line)).corner_radius(6.0).inner_margin(4.0).show(ui, |ui| {
        ui.set_height(height.min(rows as f32 * ROW + 2.0));
        list(ui, Id::unique("cleanup rows"), state, rows, None, |ui, row, rect, _| {
            let at = starts.partition_point(|s| *s <= row) - 1;
            let i = &plan.items()[at];
            if row > starts[at] {
                if let Some(path) = i.contents().nth(row - starts[at] - 1) {
                    let mut r = rect;
                    r.min.x += 44.0;
                    line(ui.painter(), r, Align2::LEFT_CENTER, &path.to_string(), 12.0, p.quiet);
                }
                return;
            }
            match item(ui, i, rect, c.expanded.contains(&i.node), &p) {
                Some(Click::TakeOff) => take_off = Some(i.node),
                Some(Click::Toggle) => toggle = Some(i.node),
                None => {}
            }
        });
    });
    ui.add_space(6.0);
    let f = plan.figures();
    ui.label(RichText::new(text::selected(&f)).strong());
    if f.items > 0 {
        ui.label(text::frees(&format_size(f.freed)));
        if f.freed < f.allocated {
            ui.weak(text::HARD_LINKS);
        }
    }
    if plan.items().iter().any(|i| i.synced && i.problem.is_none()) {
        ui.colored_label(p.warning, text::SYNCED);
    }
    if f.items < plan.items().len() {
        ui.colored_label(p.warning, text::left_out(plan.items().len() - f.items));
    }
    ui.add_space(10.0);
    let mut close = false;
    let mut clear = false;
    let mut confirm = c.confirm_delete;
    if confirm {
        Frame::new().stroke((1.5, p.danger)).corner_radius(6.0).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text::confirm_delete(&f)).strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = RichText::new(text::delete_now(f.items)).color(Color32::WHITE);
                if ui.add(Button::new(label).fill(p.danger_fill)).clicked() {
                    request = Some(Request::Run(Method::Delete, f));
                }
                if ui.button(text::CANCEL).clicked() {
                    confirm = false;
                }
            });
        });
    } else {
        ui.horizontal(|ui| {
            let label = RichText::new(text::RECYCLE).color(if f.items > 0 { Color32::WHITE } else { p.quiet });
            let mut b = Button::new(label);
            if f.items > 0 {
                b = b.fill(p.button);
            }
            if ui.add_enabled(f.items > 0, b).clicked() {
                request = Some(Request::Run(Method::Recycle, f));
            }
            if ui.add_enabled(f.items > 0, Button::new(text::BACK_UP_BUTTON)).clicked() {
                request = Some(Request::BackUp);
            }
            close = ui.button(text::CLOSE).clicked();
            clear = ui.button(text::CLEAR_LIST).clicked();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = RichText::new(text::DELETE).color(p.danger);
                confirm = ui.add_enabled(f.items > 0, Button::new(label)).clicked();
            });
        });
    }
    c.confirm_delete = confirm;
    if let Some(n) = toggle
        && !c.expanded.remove(&n)
    {
        c.expanded.insert(n);
    }
    if let Some(n) = take_off {
        c.list.take_off(n);
        c.changed();
    }
    if clear {
        c.list.clear();
        c.changed();
    }
    (request, close)
}

enum Click {
    TakeOff,
    Toggle,
}

fn item(ui: &mut Ui, i: &PlanItem, rect: egui::Rect, open: bool, p: &Palette) -> Option<Click> {
    let mut click = None;
    let id = Id::unique("cleanup item").with(i.node);
    let path = i.path.to_string();
    let mut c = Columns::new(rect);
    let cross = c.right(36.0);
    let size = c.right(84.0);
    let note = c.right(if i.problem.is_some() { 330.0 } else { 90.0 });
    let mut name = c.rest();

    let r = ui.interact(cross, id.with("off"), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, text::take_off(&path)));
    if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(cross, 4.0, p.hover);
    }
    let m = cross.center();
    for d in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
        ui.painter().line_segment([m - d, m + d], (1.4, p.quiet));
    }
    if r.on_hover_text(text::TAKE_OFF).clicked() {
        click = Some(Click::TakeOff);
    }
    if i.is_dir && i.contents().len() > 0 {
        let arrow = egui::Rect::from_center_size(pos2(name.left() + 6.0, rect.center().y), vec2(20.0, ROW));
        let r = ui.interact(arrow, id.with("open"), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::Button, true, open, text::contents_of(&path)));
        super::arrow(ui.painter(), arrow.center(), open, p.quiet);
        if r.clicked() {
            click = Some(Click::Toggle);
        }
    }
    name.min.x += 18.0;
    line(ui.painter(), name, Align2::LEFT_CENTER, &path, 13.5, if i.problem.is_some() { p.quiet } else { p.text });
    ui.interact(name, id, Sense::hover()).on_hover_text(&path);
    line(ui.painter(), size, Align2::RIGHT_CENTER, &format_size(i.allocated), 13.0, p.text);
    match &i.problem {
        Some(x) => {
            let t = x.to_string();
            line(ui.painter(), note, Align2::RIGHT_CENTER, &t, 12.5, p.warning);
            let r = ui.interact(note, id.with("note"), Sense::hover());
            r.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{path}: {t}")));
            r.on_hover_text(t);
        }
        None if i.keeper().is_some() => {
            let t = text::keeps(&i.keeper().map(ToString::to_string).unwrap_or_default());
            line(ui.painter(), note, Align2::RIGHT_CENTER, text::DUPLICATE, 12.5, p.quiet);
            ui.interact(note, id.with("note"), Sense::hover()).on_hover_text(t);
        }
        None if i.is_dir => {
            line(ui.painter(), note, Align2::RIGHT_CENTER, &text::files(i.files), 12.5, p.quiet);
        }
        None => {}
    }
    click
}

enum Next {
    Close,
    Back,
    Ask(Request),
}

fn result(ui: &mut Ui, r: &CleanupReport, height: f32, checked: Option<bool>) -> Option<Next> {
    let p = palette(ui);
    let removed = r.results.iter().filter(|x| x.outcome == Outcome::Removed);
    let (n, bytes) = removed.fold((0usize, 0u64), |(n, b), x| (n + 1, b + x.allocated));
    ui.label(RichText::new(text::removed(r.method, n, &format_size(bytes))).strong());
    if r.not_started > 0 {
        ui.label(text::not_started(r.not_started));
    }
    let change = format_size(r.free_change.unsigned_abs());
    ui.label(text::free_change(r.free_change, &change));
    if r.method == Method::Recycle && n > 0 {
        ui.label(text::BIN_HINT);
    }
    match checked {
        Some(true) => _ = ui.label(text::SIZES_UPDATED),
        Some(false) => _ = ui.label(text::UPDATING_SIZES),
        None => {}
    }
    let problems = r.results.iter().filter(|x| x.outcome != Outcome::Removed);
    if n < r.results.len() {
        ui.add_space(8.0);
        ui.colored_label(p.warning, text::stayed(r.results.len() - n));
        ScrollArea::vertical().max_height(height * 0.7).auto_shrink([false, true]).show(ui, |ui| {
            for x in problems.take(500) {
                match &x.outcome {
                    Outcome::Skipped(why) => {
                        ui.label(format!("{}: {why}", x.path));
                    }
                    Outcome::Partly(left) => {
                        ui.label(text::partly(&x.path.to_string(), left.len()));
                        for (path, why) in left.iter().take(50) {
                            ui.weak(format!("    {path}: {why}"));
                        }
                    }
                    Outcome::Removed => {}
                }
            }
        });
    }
    ui.add_space(10.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if ui.button(text::CLOSE).clicked() {
            next = Some(Next::Close);
        }
        if (n < r.results.len() || r.not_started > 0) && ui.button(text::BACK_TO_LIST).clicked() {
            next = Some(Next::Back);
        }
        if r.method == Method::Recycle && ui.button(text::RECYCLE_BIN).clicked() {
            next = Some(Next::Ask(Request::RecycleBin));
        }
        if ui.button(text::OPEN_LOG).clicked() {
            next = Some(Next::Ask(Request::OpenLog));
        }
    });
    next
}
