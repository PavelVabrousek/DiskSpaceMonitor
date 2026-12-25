//! Saved scans: save, export, open and compare.

use crate::scans::{Format, State};
use crate::style::palette;
use crate::text;
use dsm_core::export::format_size;
use eframe::egui::{Align, Button, Context, Id, Layout, Modal, RichText, ScrollArea};
use std::path::PathBuf;

pub enum Request {
    Save,
    Export(Format),
    Open(PathBuf),
    Compare(PathBuf),
    ShowFolder,
}

/// `can_save`: a finished scan is on the screen. `can_compare`: also true for an opened one.
pub fn show(ctx: &Context, s: &mut State, can_save: bool, can_compare: bool) -> Option<Request> {
    let mut request = None;
    let mut close = false;
    let modal = Modal::new(Id::unique("saved scans")).show(ctx, |ui| {
        let p = palette(ui);
        ui.set_width(680.0);
        ui.heading(text::SCANS);
        ui.label(RichText::new(text::SCANS_HINT).color(p.quiet));
        ui.add_space(8.0);
        let idle = s.working.is_none();
        ui.add_enabled_ui(idle && can_compare, |ui| {
            ui.horizontal(|ui| {
                let hint = if can_compare { text::ALREADY_SAVED } else { text::SCAN_FIRST };
                let save = ui.add_enabled(can_save, Button::new(text::SAVE_SCAN));
                if save.on_disabled_hover_text(hint).clicked() {
                    request = Some(Request::Save);
                }
                for (f, name, hint) in [
                    (Format::Csv, text::EXPORT_CSV, text::EXPORT_CSV_HINT),
                    (Format::Json, text::EXPORT_JSON, text::EXPORT_JSON_HINT),
                ] {
                    if ui.button(name).on_hover_text(hint).on_disabled_hover_text(text::SCAN_FIRST).clicked() {
                        request = Some(Request::Export(f));
                    }
                }
            });
        });
        ui.add_space(8.0);
        ui.separator();
        match &s.list {
            None => _ = ui.weak(text::WORKING),
            Some(l) if l.is_empty() => _ = ui.weak(text::NO_SCANS),
            Some(l) => {
                ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                    for r in l {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&r.taken).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let b = ui.add_enabled(idle && can_compare, Button::new(text::COMPARE));
                                if b.on_disabled_hover_text(text::COMPARE_HOW).clicked() {
                                    request = Some(Request::Compare(r.scan.path.clone()));
                                }
                                if ui.add_enabled(idle, Button::new(text::OPEN_SAVED)).clicked() {
                                    request = Some(Request::Open(r.scan.path.clone()));
                                }
                                let a = &r.scan.about;
                                ui.label(text::saved_facts(&format_size(a.allocated), a.files));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(eframe::egui::Label::new(&r.names).truncate());
                                });
                            });
                        });
                    }
                });
            }
        }
        ui.add_space(8.0);
        if let Some(w) = s.working {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(w);
            });
        } else if let Some(m) = &s.message {
            ui.label(m);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            close = ui.button(text::CLOSE).clicked();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(text::SCANS_FOLDER).on_hover_text(text::SCANS_FOLDER_HINT).clicked() {
                    request = Some(Request::ShowFolder);
                }
            });
        });
    });
    if close || modal.should_close() {
        s.open = false;
        s.message = None;
    }
    request
}
