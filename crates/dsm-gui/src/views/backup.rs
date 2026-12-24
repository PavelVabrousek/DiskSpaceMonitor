//! The dialogs for backing up and restoring.

use crate::backup::{Check, Opened, Running, Stage, State};
use crate::style::{Palette, palette};
use crate::text;
use dsm_core::cleanup::Problem;
use dsm_core::cleanup::backup::{After, BackupOutcome, BackupPlan, BackupReport, Load, Target};
use dsm_core::export::format_size;
use dsm_core::path::WinPath;
use dsm_core::platform::{DriveKind, VolumeInfo};
use dsm_core::restore::{RestoreReport, RestoreTo};
use eframe::egui::{
    self, Align, Button, Checkbox, Color32, Frame, Id, Layout, Modal, ProgressBar, RichText, ScrollArea, Ui,
};
use std::sync::atomic::Ordering::Relaxed;

pub enum Request {
    /// Checks this folder as a destination.
    Place(WinPath),
    PickPlace,
    Drives,
    Start(Load),
    Open(WinPath),
    PickBackup,
    Find,
    Continue,
    Restore,
    PickRestoreFolder,
    Explorer(WinPath),
    OpenLog,
}

type Asked = Option<Request>;

pub fn show(ctx: &egui::Context, s: &mut State) -> Asked {
    let mut ask = None;
    let mut close = false;
    let modal = Modal::new(Id::unique("backup")).show(ctx, |ui| {
        let size = ui.ctx().content_rect().size();
        ui.set_width((size.x - 80.0).min(760.0));
        let height = (size.y - 420.0).clamp(100.0, 360.0);
        let restoring = matches!(
            s.stage,
            Stage::Find { .. } | Stage::Opening | Stage::Show(_) | Stage::Restoring(_) | Stage::Restored(_)
        );
        ui.heading(if restoring { text::BACKUPS } else { text::BACK_UP });
        ui.add_space(6.0);
        let State { stage, drives, after, confirm, .. } = s;
        match stage {
            Stage::Prepare { plan, place, check } => {
                let sources: Vec<&WinPath> =
                    plan.items().iter().filter(|i| i.problem.is_none()).map(|i| &i.path).collect();
                let left_out = plan.items().len() - sources.len();
                match place {
                    Some(t @ Target::Continue(_)) => {
                        ui.label(text::continues(&t.folder().to_string()));
                    }
                    _ => destination(ui, drives.as_deref(), &sources, place.as_ref(), height, &mut ask),
                }
                ui.add_space(8.0);
                if left_out > 0 {
                    ui.colored_label(palette(ui).warning, text::backup_left_out(left_out));
                }
                close = check_result(ui, check, after, confirm, &mut ask);
            }
            Stage::Copying(r) => running(ui, r, text::COPYING),
            Stage::Restoring(r) => running(ui, r, text::RESTORING),
            Stage::Copied(r) => close = copied(ui, r, height, &mut ask),
            Stage::Restored(r) => close = restored(ui, r, height, &mut ask),
            Stage::Find { found, message } => {
                close = find(ui, found.as_deref(), message.as_deref(), height, &mut ask);
            }
            Stage::Opening => {
                wait(ui, text::WORKING);
                ui.add_space(8.0);
                close = ui.button(text::CLOSE).clicked();
            }
            Stage::Show(o) => close = opened(ui, o, height, &mut ask),
        }
    });
    if close || (modal.should_close() && !s.is_running()) {
        s.close();
    }
    ask
}

fn wait(ui: &mut Ui, what: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(what);
    });
}

fn main_button(ui: &mut Ui, label: &str, enabled: bool, fill: Color32) -> bool {
    let p = palette(ui);
    let mut b = Button::new(RichText::new(label).color(if enabled { Color32::WHITE } else { p.quiet }));
    if enabled {
        b = b.fill(fill);
    }
    ui.add_enabled(enabled, b).clicked()
}

// ---- backing up ---------------------------------------------------------------------------

fn destination(
    ui: &mut Ui,
    drives: Option<&[VolumeInfo]>,
    sources: &[&WinPath],
    place: Option<&Target>,
    height: f32,
    ask: &mut Asked,
) {
    ui.label(text::BACKUP_WHERE);
    ui.add_space(4.0);
    let Some(drives) = drives else {
        wait(ui, text::LOADING_DRIVES);
        return;
    };
    let chosen = place.map(|t| t.folder().to_string());
    let from: Vec<&VolumeInfo> =
        drives.iter().filter(|v| sources.iter().any(|p| p.is_within(&v.root.as_str().into()))).collect();
    let mut sorted: Vec<&VolumeInfo> = drives.iter().filter(|v| v.kind != DriveKind::Optical).collect();
    sorted.sort_by_key(|v| (!v.external, from.iter().any(|f| f.shares_disk_with(v))));
    ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        for v in sorted {
            let same = from.iter().any(|f| f.shares_disk_with(v));
            drive(ui, v, same, chosen.as_ref() == Some(&v.root), ask);
        }
    });
    ui.horizontal(|ui| {
        if ui.button(text::OTHER_FOLDER).clicked() {
            *ask = Some(Request::PickPlace);
        }
        if ui.button(text::REFRESH).clicked() {
            *ask = Some(Request::Drives);
        }
    });
    if let Some(c) = chosen.filter(|c| !drives.iter().any(|v| v.root == *c)) {
        ui.label(text::chosen_folder(&c));
    }
}

fn drive(ui: &mut Ui, v: &VolumeInfo, same: bool, chosen: bool, ask: &mut Asked) {
    let p = palette(ui);
    let line = if v.external { p.accent } else { p.line };
    Frame::new().stroke((1.0, line)).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
        ui.horizontal(|ui| {
            let name = v.root.trim_end_matches('\\');
            let name = if v.label.is_empty() { name.to_owned() } else { format!("{name}  {}", v.label) };
            if ui.radio(chosen, RichText::new(name).strong()).clicked() {
                *ask = Some(Request::Place(v.root.as_str().into()));
            }
            if v.external {
                ui.colored_label(p.accent, text::EXTERNAL);
            } else if v.kind == DriveKind::Network {
                ui.weak(text::NETWORK);
            }
            if same {
                ui.weak(text::SAME_DISK);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.weak(text::free_of(&format_size(v.free), &format_size(v.total)));
            });
        });
    });
    ui.add_space(2.0);
}

/// Returns true if the dialog should close.
fn check_result(ui: &mut Ui, check: &Check, after: &mut After, confirm: &mut bool, ask: &mut Asked) -> bool {
    let p = palette(ui);
    let plan = match check {
        Check::NotYet => None,
        Check::Working => {
            wait(ui, text::CHECKING_PLACE);
            None
        }
        Check::Done(Err(e)) => {
            ui.colored_label(p.warning, text::refusal(e));
            None
        }
        Check::Done(Ok(plan)) => Some(plan),
    };
    if let Some(plan) = plan {
        figures(ui, plan, &p);
        ui.add_space(6.0);
        ui.label(text::ORIGINALS);
        for (a, name) in [
            (After::Recycle, text::AFTER_RECYCLE),
            (After::Keep, text::AFTER_KEEP),
            (After::Delete, text::AFTER_DELETE),
        ] {
            if ui.radio_value(after, a, name).clicked() {
                *confirm = false;
            }
        }
    }
    ui.add_space(10.0);
    if let (true, Some(plan)) = (*confirm, plan) {
        Frame::new().stroke((1.5, p.danger)).corner_radius(6.0).inner_margin(12.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text::confirm_backup_delete(&plan.load)).strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if main_button(ui, text::BACK_UP_AND_DELETE, true, p.danger_fill) {
                    *ask = Some(Request::Start(plan.load));
                }
                if ui.button(text::CANCEL).clicked() {
                    *confirm = false;
                }
            });
        });
        return false;
    }
    let mut close = false;
    ui.horizontal(|ui| {
        if main_button(ui, text::START_BACKUP, plan.is_some(), p.button)
            && let Some(plan) = plan
        {
            if *after == After::Delete {
                *confirm = true;
            } else {
                *ask = Some(Request::Start(plan.load));
            }
        }
        close = ui.button(text::CLOSE).clicked();
    });
    close
}

fn figures(ui: &mut Ui, plan: &BackupPlan, p: &Palette) {
    ui.label(RichText::new(text::load(&plan.load)).strong());
    if plan.same_disk {
        ui.colored_label(p.warning, text::SAME_DISK_WARNING);
    }
    if plan.encrypted > 0 {
        ui.colored_label(p.warning, text::encrypted(plan.encrypted));
    }
}

fn running(ui: &mut Ui, r: &Running, what: &str) {
    let (files, steps) = (r.progress.files.load(Relaxed), r.progress.steps.load(Relaxed));
    ui.label(text::copying(what, files, r.files, &format_size(steps / 2), &format_size(r.size)));
    // Small files count as well, so the bar moves for a thousand empty ones.
    let of = |n: u64, all: u64| if all == 0 { 1.0 } else { n as f32 / all as f32 };
    let share = 0.9 * of(steps / 2, r.size) + 0.1 * of(files, r.files);
    ui.add(ProgressBar::new(share.min(1.0)).desired_height(12.0));
    ui.weak(text::EVERY_COPY_IS_CHECKED);
    ui.add_space(8.0);
    if r.cancel.is_cancelled() {
        ui.label(text::STOPPING_COPY);
    } else if ui.button(text::STOP).clicked() {
        r.cancel.cancel();
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

fn problems<'a>(ui: &mut Ui, list: impl Iterator<Item = &'a (WinPath, Problem)>, height: f32) {
    ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        for (path, why) in list.take(500) {
            ui.label(format!("{path}: {why}"));
        }
    });
}

fn copied(ui: &mut Ui, r: &BackupReport, height: f32, ask: &mut Asked) -> bool {
    let p = palette(ui);
    let good = |o: &BackupOutcome| matches!(o, BackupOutcome::Copied | BackupOutcome::Moved);
    let done = r.results.iter().filter(|x| good(&x.outcome));
    let (n, files) = done.fold((0, 0), |(n, f), x| (n + 1, f + x.files));
    ui.label(RichText::new(text::backed_up(r.after, n, files)).strong());
    if let Some(s) = &r.stopped {
        ui.colored_label(p.warning, text::backup_stopped(s));
    }
    if r.not_finished > 0 {
        ui.label(text::not_finished(r.not_finished));
    }
    if let Some(f) = &r.folder {
        ui.label(text::backup_is_in(&f.to_string()));
    }
    if r.after == After::Recycle && n > 0 {
        ui.label(text::BIN_HINT);
    }
    let bad: Vec<_> = r.results.iter().filter(|x| !good(&x.outcome)).collect();
    if !bad.is_empty() {
        ui.add_space(8.0);
        ui.colored_label(p.warning, text::originals_stay(bad.len()));
        let all = bad.iter().flat_map(|x| match &x.outcome {
            BackupOutcome::Stayed(v) | BackupOutcome::Partly(v) => &v[..],
            _ => &[],
        });
        problems(ui, all, height * 0.7);
    }
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        close = ui.button(text::CLOSE).clicked();
        if let Some(f) = &r.folder {
            if (r.not_finished > 0 || !bad.is_empty()) && ui.button(text::CONTINUE_LATER).clicked() {
                *ask = Some(Request::Open(f.clone()));
            }
            if ui.button(text::SHOW_IN_EXPLORER).clicked() {
                *ask = Some(Request::Explorer(f.clone()));
            }
        }
        if ui.button(text::OPEN_LOG).clicked() {
            *ask = Some(Request::OpenLog);
        }
    });
    close
}

// ---- restoring ----------------------------------------------------------------------------

fn find(ui: &mut Ui, found: Option<&[WinPath]>, message: Option<&str>, height: f32, ask: &mut Asked) -> bool {
    if let Some(m) = message {
        ui.colored_label(palette(ui).warning, m);
        ui.add_space(4.0);
    }
    ui.label(text::BACKUPS_ABOUT);
    ui.add_space(6.0);
    match found {
        None => wait(ui, text::LOOKING_FOR_BACKUPS),
        Some([]) => _ = ui.weak(text::NO_BACKUPS),
        Some(list) => {
            ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                for f in list {
                    if ui.add(Button::new(f.to_string()).truncate()).clicked() {
                        *ask = Some(Request::Open(f.clone()));
                    }
                }
            });
        }
    }
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        if ui.button(text::CHOOSE_BACKUP).clicked() {
            *ask = Some(Request::PickBackup);
        }
        if ui.button(text::REFRESH).clicked() {
            *ask = Some(Request::Find);
        }
        close = ui.button(text::CLOSE).clicked();
    });
    close
}

fn opened(ui: &mut Ui, o: &mut Opened, height: f32, ask: &mut Asked) -> bool {
    let p = palette(ui);
    let b = o.backup.clone();
    ui.label(RichText::new(b.folder.to_string()).strong());
    ui.weak(text::made_at(&b.started));
    if !o.unfinished.is_empty() {
        ui.add_space(6.0);
        Frame::new().stroke((1.0, p.warning)).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.colored_label(p.warning, text::unfinished_backup(o.unfinished.len()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(text::CONTINUE).clicked() {
                        *ask = Some(Request::Continue);
                    }
                });
            });
        });
    }
    ui.add_space(6.0);
    ui.label(text::RESTORE_WHAT);
    ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        for (n, i) in b.items.iter().enumerate() {
            ui.horizontal(|ui| {
                let mut on = o.chosen.contains(&n);
                if ui.add_enabled(i.files > 0 || i.done, Checkbox::new(&mut on, i.path.to_string())).changed() {
                    if on {
                        o.chosen.insert(n);
                    } else {
                        o.chosen.remove(&n);
                    }
                }
                ui.weak(format!("{}, {}", text::files(i.files), format_size(i.size)));
            });
        }
    });
    ui.add_space(6.0);
    ui.label(text::RESTORE_WHERE);
    if ui.radio(o.to == RestoreTo::Original, text::TO_ORIGINAL).clicked() {
        o.to = RestoreTo::Original;
    }
    let label = match &o.to {
        RestoreTo::Folder(f) => text::to_folder(&f.to_string()),
        RestoreTo::Original => text::TO_FOLDER.into(),
    };
    if ui.radio(o.to != RestoreTo::Original, label).clicked() {
        *ask = Some(Request::PickRestoreFolder);
    }
    ui.weak(text::RESTORE_HINT);
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        if main_button(ui, text::RESTORE, !o.chosen.is_empty(), p.button) {
            *ask = Some(Request::Restore);
        }
        if ui.button(text::BACK).clicked() {
            *ask = Some(Request::Find);
        }
        close = ui.button(text::CLOSE).clicked();
    });
    close
}

fn restored(ui: &mut Ui, r: &RestoreReport, height: f32, ask: &mut Asked) -> bool {
    let p = palette(ui);
    ui.label(RichText::new(text::restored(r.restored, &format_size(r.size))).strong());
    if r.there > 0 {
        ui.label(text::there(r.there));
    }
    if let Some(s) = &r.stopped {
        ui.colored_label(p.warning, text::restore_stopped(s));
    }
    if !r.renamed.is_empty() {
        ui.add_space(6.0);
        ui.label(text::renamed(r.renamed.len()));
        ScrollArea::vertical().id_salt("renamed").max_height(height * 0.4).show(ui, |ui| {
            for f in r.renamed.iter().take(500) {
                ui.weak(f.to_string());
            }
        });
    }
    if !r.problems.is_empty() {
        ui.add_space(6.0);
        ui.colored_label(p.warning, text::not_restored(r.problems.len()));
        problems(ui, r.problems.iter(), height * 0.6);
    }
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        close = ui.button(text::CLOSE).clicked();
        if ui.button(text::OPEN_LOG).clicked() {
            *ask = Some(Request::OpenLog);
        }
    });
    close
}
