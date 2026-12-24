//! The Recycle Bins of all drives.

use crate::style::palette;
use crate::text;
use dsm_core::export::format_size;
use dsm_core::platform::BinInfo;
use eframe::egui::{self, Align, Button, Color32, Frame, Id, Layout, Modal, RichText};

/// Contents of the Recycle Bin per drive, or the reason why they are unknown.
pub type Bins = Vec<(String, Result<BinInfo, String>)>;

#[derive(Default)]
pub struct BinState {
    pub open: bool,
    /// `None` while they are read.
    pub bins: Option<Bins>,
    /// What the user is asked to confirm.
    pub confirm: Option<Vec<(String, BinInfo)>>,
    pub message: Option<String>,
}

pub enum Request {
    Load,
    Empty(Vec<(String, BinInfo)>),
}

pub fn show(ctx: &egui::Context, s: &mut BinState) -> Option<Request> {
    let mut request = None;
    let mut close = false;
    let modal = Modal::new(Id::unique("recycle bin")).show(ctx, |ui| {
        let p = palette(ui);
        ui.set_width(460.0);
        ui.heading(text::RECYCLE_BIN);
        ui.add_space(6.0);
        if let Some(m) = &s.message {
            ui.colored_label(p.warning, m);
        }
        let Some(bins) = &s.bins else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(text::WORKING);
            });
            return;
        };
        let full: Vec<(String, BinInfo)> =
            bins.iter().filter_map(|(d, i)| Some((d.clone(), *i.as_ref().ok()?))).filter(|b| b.1.items > 0).collect();
        for (drive, info) in bins {
            ui.horizontal(|ui| {
                ui.label(RichText::new(drive.trim_end_matches('\\')).strong());
                match info {
                    Ok(i) => ui.label(text::bin(i.items, &format_size(i.size))),
                    Err(e) => ui.weak(e),
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(b) = full.iter().find(|b| b.0 == *drive)
                        && ui.add_enabled(s.confirm.is_none(), Button::new(text::empty_drive(drive))).clicked()
                    {
                        s.confirm = Some(vec![b.clone()]);
                    }
                });
            });
        }
        ui.add_space(10.0);
        if let Some(ask) = s.confirm.clone() {
            Frame::new().stroke((1.5, p.danger)).corner_radius(6.0).inner_margin(12.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (items, size) = ask.iter().fold((0, 0), |a, b| (a.0 + b.1.items, a.1 + b.1.size));
                ui.label(RichText::new(text::confirm_empty(items, &format_size(size))).strong());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let label = RichText::new(text::EMPTY_NOW).color(Color32::WHITE);
                    if ui.add(Button::new(label).fill(p.danger_fill)).clicked() {
                        s.confirm = None;
                        request = Some(Request::Empty(ask));
                    }
                    if ui.button(text::CANCEL).clicked() {
                        s.confirm = None;
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                close = ui.button(text::CLOSE).clicked();
                if ui.button(text::REFRESH).clicked() {
                    request = Some(Request::Load);
                }
                if full.len() > 1 {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(text::EMPTY_ALL).clicked() {
                            s.confirm = Some(full.clone());
                        }
                    });
                }
            });
        }
    });
    if close || modal.should_close() {
        s.open = false;
        s.confirm = None;
        s.message = None;
    }
    request
}
