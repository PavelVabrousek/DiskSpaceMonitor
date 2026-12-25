//! The first screen: drives and their use.

use super::line;
use crate::style::palette;
use crate::text;
use dsm_core::export::format_size;
use dsm_core::fast::is_supported;
use dsm_core::path::WinPath;
use dsm_core::platform::VolumeInfo;
use eframe::egui::{
    Align, Align2, Button, Checkbox, Frame, Layout, ProgressBar, Rect, RichText, ScrollArea, Stroke, Ui, vec2,
};

pub struct Drive {
    pub info: VolumeInfo,
    pub chosen: bool,
    pub is_mirror: bool,
}

/// What the user chose here.
pub enum Choice {
    Scan(Vec<WinPath>),
    /// The fast scan of one drive, which needs an explanation first.
    Fast(VolumeInfo),
    PickFolder,
    Refresh,
    Exclusions,
}

/// Marks drives that repeat the figures of an earlier one, as cloud drives often do.
pub fn drives(found: Vec<VolumeInfo>) -> Vec<Drive> {
    let mut out: Vec<Drive> = Vec::new();
    for info in found {
        let is_mirror = info.total > 0
            && out.iter().any(|d| d.info.total == info.total && d.info.free.abs_diff(info.free) <= info.total / 100);
        out.push(Drive { info, chosen: false, is_mirror });
    }
    out
}

pub fn show(ui: &mut Ui, drives: Option<&mut Vec<Drive>>, error: Option<&str>, exclusions: usize) -> Option<Choice> {
    let mut choice = None;
    let p = palette(ui);
    let width = ui.available_width().min(680.0);
    let side = (ui.available_width() - width) / 2.0;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(36.0);
                ui.heading(text::APP);
                ui.label(RichText::new(text::START_HINT).color(p.quiet));
                if let Some(e) = error {
                    ui.add_space(6.0);
                    ui.colored_label(p.warning, e);
                }
                ui.add_space(14.0);
                let Some(drives) = drives else {
                    ui.weak(text::LOADING_DRIVES);
                    return;
                };
                for d in drives.iter_mut() {
                    card(ui, d, &mut choice);
                    ui.add_space(2.0);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let chosen: Vec<_> = drives.iter().filter(|d| d.chosen).map(|d| path(&d.info)).collect();
                    let button = Button::new(text::SCAN_SELECTED);
                    if ui.add_enabled(!chosen.is_empty(), button).clicked() {
                        choice = Some(Choice::Scan(chosen));
                    }
                    if ui.button(text::CHOOSE_FOLDER).clicked() {
                        choice = Some(Choice::PickFolder);
                    }
                    if ui.button(text::REFRESH).clicked() {
                        choice = Some(Choice::Refresh);
                    }
                });
                if exclusions > 0 && ui.link(text::exclusions_apply(exclusions)).clicked() {
                    choice = Some(Choice::Exclusions);
                }
            });
        });
    });
    choice
}

fn path(v: &VolumeInfo) -> WinPath {
    WinPath::from(v.root.as_str())
}

fn card(ui: &mut Ui, d: &mut Drive, choice: &mut Option<Choice>) {
    let p = palette(ui);
    let v = &d.info;
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(8.0).inner_margin(14.0).show(
        ui,
        |ui| {
            ui.horizontal(|ui| {
                let drive = v.root.trim_end_matches('\\');
                let name = if v.label.is_empty() { drive.to_owned() } else { format!("{drive}  {}", v.label) };
                ui.add_enabled(v.total > 0, Checkbox::new(&mut d.chosen, RichText::new(name).size(15.0).strong()));
                ui.weak(&v.file_system);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = RichText::new(text::SCAN).color(eframe::egui::Color32::WHITE);
                    let b = ui.add_enabled(v.total > 0, Button::new(label).fill(p.button).min_size(vec2(76.0, 28.0)));
                    if b.clicked() {
                        *choice = Some(Choice::Scan(vec![path(v)]));
                    }
                    if v.total > 0 && is_supported(v) && !d.is_mirror {
                        let b = ui.add(Button::new(text::FAST_SCAN).min_size(vec2(0.0, 28.0)));
                        if b.on_hover_text(text::FAST_HINT).clicked() {
                            *choice = Some(Choice::Fast(v.clone()));
                        }
                    }
                });
            });
            if v.total > 0 {
                let used = v.used() as f32 / v.total as f32;
                ui.add(ProgressBar::new(used).desired_height(10.0).fill(p.accent).corner_radius(3.0));
                let (_, r): (_, Rect) = ui.allocate_space(vec2(ui.available_width(), 18.0));
                let used = text::used(&format_size(v.used()), used * 100.0);
                line(ui.painter(), r, Align2::LEFT_CENTER, &used, 12.5, p.quiet);
                let free = text::free_of(&format_size(v.free), &format_size(v.total));
                line(ui.painter(), r, Align2::RIGHT_CENTER, &free, 12.5, p.text);
            }
            if d.is_mirror {
                ui.small(text::VIRTUAL_DRIVE);
            }
        },
    );
}
