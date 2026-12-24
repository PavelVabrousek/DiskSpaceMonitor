//! Cards with everything that may free space.

use super::bin::Bins;
use crate::reclaim::{Kind, Page, PlaceStage, Reclaim};
use crate::session::Session;
use crate::style::{Palette, palette};
use crate::text;
use crate::views::{ListState, ROW, line, list};
use dsm_core::cleanup::known::{Known, Measured, Risk};
use dsm_core::export::format_size;
use eframe::egui::{
    self, Align2, Button, Color32, ComboBox, Frame, Id, Modal, ProgressBar, RichText, ScrollArea, Ui, vec2,
};
use std::sync::atomic::Ordering::Relaxed;

pub enum Request {
    Search,
    Finds,
    Bins,
    Settings,
    Check(Known),
    Clean,
    OpenLog,
}

/// Smallest size of a card with its border.
const CARD: egui::Vec2 = vec2(300.0, 210.0);

fn card(
    ui: &mut Ui,
    size: egui::Vec2,
    title: &str,
    risk: Option<Risk>,
    about: &str,
    content: impl FnOnce(&mut Ui, &Palette),
) {
    let p = palette(ui);
    Frame::new().fill(p.raised).stroke((1.0, p.line)).corner_radius(8.0).inner_margin(14.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        let size = size - vec2(30.0, 30.0);
        ui.set_min_size(size);
        ui.set_max_size(size);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().size(15.0));
                if let Some(r) = risk {
                    let (name, color) = match r {
                        Risk::Safe => (text::SAFE, p.accent),
                        Risk::Review => (text::REVIEW, p.warning),
                        Risk::Advanced => (text::ADVANCED, p.danger),
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(name).size(12.0).color(color)).on_hover_text(text::risk_hint(r));
                    });
                }
            });
            ui.label(RichText::new(about).size(12.5).color(p.quiet));
            // Buttons are at the bottom of every card.
            let rest = ui.available_height();
            ui.allocate_ui_with_layout(vec2(size.x, rest), egui::Layout::bottom_up(egui::Align::Min), |ui| {
                content(ui, &p);
            });
        });
    });
}

/// The large figure of a card. Added last, because the content is laid out upwards.
fn figure(ui: &mut Ui, main: &str, more: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(main).size(20.0));
        ui.weak(more);
    });
}

pub fn show(ui: &mut Ui, s: &mut Session, bins: Option<&Bins>, out: &mut Vec<Request>) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.heading(text::RECLAIM);
        ui.weak(text::RECLAIM_HINT);
    });
    ui.add_space(4.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let r = &mut s.reclaim;
        section(ui, text::IN_THIS_SCAN);
        let finds = [Kind::OldFiles, Kind::Downloads, Kind::EmptyFolders].map(Card::Items);
        let cards: Vec<Card> = std::iter::once(Card::Duplicates).chain(finds).collect();
        grid(ui, &cards, r, bins, out);
        section(ui, text::ON_THIS_COMPUTER);
        let places = (0..r.known.len()).filter(|i| is_shown(&r.known[*i])).map(Card::Known);
        let cards: Vec<Card> = std::iter::once(Card::Bin).chain(places).chain([Card::Updates]).collect();
        grid(ui, &cards, r, bins, out);
        if r.measuring {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.spinner();
                ui.weak(text::MEASURING);
            });
        } else {
            let empty: Vec<&str> =
                r.known.iter().filter(|m| m.exists && !is_shown(m)).map(|m| text::known(m.known).0).collect();
            if !empty.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(8.0);
                    ui.weak(text::nothing_to_clean(&empty.join(", ")));
                });
            }
        }
        ui.add_space(12.0);
    });
}

#[derive(Clone, Copy)]
enum Card {
    Duplicates,
    Items(Kind),
    Bin,
    /// Position in `Reclaim::known`.
    Known(usize),
    Updates,
}

/// As many cards next to each other as fit, all of the same width.
fn grid(ui: &mut Ui, cards: &[Card], r: &mut Reclaim, bins: Option<&Bins>, out: &mut Vec<Request>) {
    const GAP: f32 = 12.0;
    let width = ui.available_width() - 2.0 * GAP;
    let columns = ((width + GAP) / (CARD.x + GAP)).floor().max(1.0);
    let size = vec2(((width + GAP) / columns - GAP).min(CARD.x * 1.5), CARD.y);
    ui.spacing_mut().item_spacing.y = GAP;
    for row in cards.chunks(columns as usize) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.add_space(8.0);
            for c in row {
                match c {
                    Card::Duplicates => duplicates(ui, size, r, out),
                    Card::Items(k) => items(ui, size, r, *k, out),
                    Card::Bin => bin_card(ui, size, bins, out),
                    Card::Known(i) => known(ui, size, &r.known[*i], out),
                    Card::Updates => {
                        card(ui, size, text::UPDATES, Some(Risk::Advanced), text::UPDATES_ABOUT, |ui, _| {
                            if ui.button(text::OPEN_SETTINGS).clicked() {
                                out.push(Request::Settings);
                            }
                        })
                    }
                }
            }
        });
    }
    ui.spacing_mut().item_spacing.y = 6.0;
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(title).strong());
    });
}

fn duplicates(ui: &mut Ui, size: egui::Vec2, r: &mut Reclaim, out: &mut Vec<Request>) {
    card(ui, size, text::DUPLICATES, Some(Risk::Review), text::DUPLICATES_ABOUT, |ui, _| {
        if let Some((progress, cancel)) = &r.search {
            if ui.button(text::STOP).clicked() {
                cancel.cancel();
            }
            let (done, all) = (progress.bytes.load(Relaxed), progress.all_bytes.load(Relaxed));
            ui.add(ProgressBar::new((done as f64 / all.max(1) as f64) as f32).desired_height(10.0));
            ui.label(text::comparing(progress.full.load(Relaxed), &format_size(done), &format_size(all)));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            return;
        }
        ui.horizontal(|ui| {
            if r.searched && ui.button(text::SHOW).clicked() {
                r.page = Page::Duplicates;
            }
            if ui.button(if r.searched { text::SEARCH_AGAIN } else { text::SEARCH }).clicked() {
                out.push(Request::Search);
            }
        });
        ui.horizontal(|ui| {
            let name = |v: u64| text::MIN_SIZES.iter().find(|x| x.1 == v).map_or("", |x| x.0);
            ComboBox::from_id_salt("duplicate size").selected_text(name(r.options.min_size)).width(110.0).show_ui(
                ui,
                |ui| {
                    for (label, v) in text::MIN_SIZES {
                        ui.selectable_value(&mut r.options.min_size, v, label);
                    }
                },
            );
            ui.checkbox(&mut r.options.app_data, text::APP_DATA).on_hover_text(text::APP_DATA_HINT);
        });
        if r.searched {
            let n = r.found.groups().iter().filter(|g| !g.is_folder()).count();
            figure(ui, &format_size(r.found.wasted()), &text::groups(n));
        }
    });
}

fn items(ui: &mut Ui, size: egui::Vec2, r: &mut Reclaim, k: Kind, out: &mut Vec<Request>) {
    let (title, about) = text::kind(k);
    card(ui, size, title, Some(Risk::Review), about, |ui, _| {
        let Some(f) = &r.finds else {
            ui.weak(text::WORKING);
            return;
        };
        let i = f.of(k);
        let (n, size) = (i.nodes.len(), i.size);
        if ui.add_enabled(n > 0, Button::new(text::SHOW)).clicked() {
            r.page = Page::Items(k);
        }
        if k == Kind::OldFiles && ages(ui, r) {
            out.push(Request::Finds);
        }
        match k {
            _ if n == 0 => figure(ui, text::NONE, ""),
            Kind::EmptyFolders => figure(ui, &text::folders(n as u64), ""),
            _ => figure(ui, &format_size(size), &text::files(n as u64)),
        }
    });
}

fn ages(ui: &mut Ui, r: &mut Reclaim) -> bool {
    let before = r.age;
    ComboBox::from_id_salt("old files").selected_text(text::AGES.get(r.age).map_or("", |a| a.0)).width(200.0).show_ui(
        ui,
        |ui| {
            for (i, (label, _)) in text::AGES.iter().enumerate().filter(|(_, a)| a.1 > 0) {
                ui.selectable_value(&mut r.age, i, *label);
            }
        },
    );
    r.age != before
}

fn bin_card(ui: &mut Ui, size: egui::Vec2, bins: Option<&Bins>, out: &mut Vec<Request>) {
    card(ui, size, text::RECYCLE_BIN, Some(Risk::Review), text::BIN_ABOUT, |ui, _| {
        let Some(bins) = bins else {
            ui.weak(text::WORKING);
            return;
        };
        if ui.button(text::OPEN_BIN).clicked() {
            out.push(Request::Bins);
        }
        let read = bins.iter().filter_map(|b| b.1.as_ref().ok());
        let (n, size) = read.fold((0, 0), |a, b| (a.0 + b.items, a.1 + b.size));
        if n == 0 { figure(ui, text::EMPTY, "") } else { figure(ui, &format_size(size), &text::items(n)) }
    });
}

fn is_shown(m: &Measured) -> bool {
    m.files > 0
}

fn known(ui: &mut Ui, size: egui::Vec2, m: &Measured, out: &mut Vec<Request>) {
    let (title, about) = text::known(m.known);
    card(ui, size, title, Some(m.known.risk()), about, |ui, p| {
        if ui.button(text::CLEAN).clicked() {
            out.push(Request::Check(m.known));
        }
        if let Some(x) = &m.problem {
            ui.colored_label(p.warning, x.to_string());
        }
        figure(ui, &format_size(m.allocated), &text::files(m.files));
    });
}

/// The dialog that cleans one known place.
pub fn place(ctx: &egui::Context, r: &mut Reclaim, state: &mut ListState, out: &mut Vec<Request>) {
    let running = r.is_cleaning();
    let Some(d) = &mut r.place else { return };
    let mut close = false;
    let (title, about) = text::known(d.known);
    let modal = Modal::new(Id::unique("known place")).show(ctx, |ui| {
        let p = palette(ui);
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 80.0).min(760.0));
        ui.heading(title);
        ui.label(about);
        ui.add_space(6.0);
        match &d.stage {
            PlaceStage::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(text::MEASURING);
                });
                close = ui.button(text::CLOSE).clicked();
            }
            PlaceStage::Ready(m) => {
                let paths: Vec<_> = m.paths().collect();
                Frame::new().stroke((1.0, p.line)).corner_radius(6.0).inner_margin(4.0).show(ui, |ui| {
                    ui.set_height((paths.len() as f32 * ROW + 2.0).min((size.y - 380.0).clamp(96.0, 320.0)));
                    list(ui, Id::unique("known files"), state, paths.len(), None, |ui, i, rect, _| {
                        let rect = rect.shrink2(vec2(6.0, 0.0));
                        line(ui.painter(), rect, Align2::LEFT_CENTER, &paths[i].to_string(), 12.5, p.quiet);
                    });
                });
                ui.add_space(6.0);
                let (files, size) = (text::files(m.files), format_size(m.allocated));
                ui.label(RichText::new(format!("{files}, {size}")).strong());
                if m.recent > 0 {
                    ui.label(text::recent(m.recent));
                }
                if m.unread > 0 {
                    ui.weak(text::NEEDS_ADMIN);
                }
                if let Some(x) = &m.problem {
                    ui.colored_label(p.warning, x.to_string());
                }
                ui.add_space(8.0);
                let can = m.files > 0 && m.problem.is_none();
                if d.confirm && can {
                    Frame::new().stroke((1.5, p.danger)).corner_radius(6.0).inner_margin(12.0).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(text::confirm_place(&files, &size)).strong());
                        ui.horizontal(|ui| {
                            let label = RichText::new(text::delete_files(&files)).color(Color32::WHITE);
                            if ui.add(Button::new(label).fill(p.danger_fill)).clicked() {
                                out.push(Request::Clean);
                            }
                            if ui.button(text::CANCEL).clicked() {
                                d.confirm = false;
                            }
                        });
                    });
                } else {
                    ui.horizontal(|ui| {
                        close = ui.button(text::CLOSE).clicked();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = RichText::new(text::DELETE).color(p.danger);
                            if ui.add_enabled(can, Button::new(label)).clicked() {
                                d.confirm = true;
                            }
                        });
                    });
                }
            }
            PlaceStage::Running { files, progress } => {
                let done = progress.items.load(Relaxed);
                ui.label(text::deleting(done, *files));
                ui.add(ProgressBar::new(done as f32 / (*files).max(1) as f32).desired_height(12.0));
                if d.cancel.is_cancelled() {
                    ui.label(text::STOPPING);
                } else if ui.button(text::STOP).clicked() {
                    d.cancel.cancel();
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
            PlaceStage::Done(x) => {
                ui.label(RichText::new(text::deleted(&text::files(x.files), &format_size(x.allocated))).strong());
                if x.stopped {
                    ui.label(text::STOPPED);
                }
                if !x.stayed.is_empty() {
                    ui.colored_label(p.warning, text::files_stayed(x.stayed.len()));
                    ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                        for (path, why) in x.stayed.iter().take(500) {
                            ui.label(format!("{path}: {why}"));
                        }
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    close = ui.button(text::CLOSE).clicked();
                    if ui.button(text::OPEN_LOG).clicked() {
                        out.push(Request::OpenLog);
                    }
                });
            }
        }
    });
    if close || (modal.should_close() && !running) {
        d.cancel.cancel();
        r.place = None;
    }
}
