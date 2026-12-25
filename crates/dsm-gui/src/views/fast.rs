//! Asks before the fast scan and shows its progress.

use crate::style::palette;
use crate::text;
use dsm_core::platform::VolumeInfo;
use dsm_core::scan::CancelToken;
use eframe::egui::{Align, Button, Color32, Context, Id, Layout, Modal, Spinner};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Reading the file table, before the scan itself.
pub struct Reading {
    pub done: Arc<AtomicU64>,
    pub cancel: CancelToken,
    /// When the first data arrived. Waiting for the user is not part of the scan.
    pub since: Instant,
}

pub struct FastScan {
    pub drive: VolumeInfo,
    /// `None` until the user agrees.
    pub reading: Option<Reading>,
}

pub enum Request {
    Start,
    Standard,
    Cancel,
}

pub fn show(ctx: &Context, f: &mut FastScan) -> Option<Request> {
    let mut request = None;
    let modal = Modal::new(Id::unique("fast scan")).show(ctx, |ui| {
        let p = palette(ui);
        ui.set_width(540.0);
        ui.heading(text::fast_scan_of(f.drive.root.trim_end_matches('\\')));
        ui.add_space(6.0);
        if let Some(r) = &mut f.reading {
            let done = r.done.load(Ordering::Relaxed);
            if done == 0 {
                r.since = Instant::now();
            }
            ui.horizontal(|ui| {
                ui.add(Spinner::new());
                ui.label(if done == 0 { text::FAST_WAITING.to_owned() } else { text::fast_read(done) });
            });
            ui.add_space(12.0);
            if ui.button(text::CANCEL).clicked() {
                request = Some(Request::Cancel);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        ui.label(text::FAST_WHY);
        ui.add_space(8.0);
        for line in text::FAST_FACTS {
            ui.label(format!("•  {line}"));
        }
        ui.add_space(8.0);
        ui.weak(text::FAST_FALLBACK);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button(text::CANCEL).clicked() {
                request = Some(Request::Cancel);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = eframe::egui::RichText::new(text::FAST_CONTINUE).color(Color32::WHITE);
                if ui.add(Button::new(label).fill(p.button)).clicked() {
                    request = Some(Request::Start);
                }
                if ui.button(text::FAST_STANDARD).clicked() {
                    request = Some(Request::Standard);
                }
            });
        });
    });
    // A click beside the window must not stop a scan that has started.
    if f.reading.is_none() && modal.should_close() { Some(Request::Cancel) } else { request }
}
