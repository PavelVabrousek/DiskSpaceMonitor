//! Filters above the views and the status line below them.

use crate::session::Session;
use crate::style::palette;
use crate::text;
use dsm_core::export::format_size;
use dsm_core::filter::{Filter, TypeFilter};
use dsm_core::scan::Phase;
use eframe::egui::{Align, ComboBox, Id, Key, Label, Layout, Sense, TextEdit, Ui};

pub fn search_id() -> Id {
    Id::unique("search")
}

pub fn filters(ui: &mut Ui, s: &mut Session) {
    let mut f = s.filter.clone();
    ui.horizontal_wrapped(|ui| {
        let search = TextEdit::singleline(&mut f.name).id(search_id()).hint_text(text::SEARCH_HINT);
        let r = ui.add(search.desired_width(300.0));
        if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            f.name.clear();
        }
        let size = |v: Option<u64>| text::SIZES.iter().find(|x| Some(x.2) == v);
        ComboBox::from_id_salt(text::FILTER_SIZE_MIN)
            .selected_text(size(f.min_size).map_or(text::ANY_SIZE, |x| x.0))
            .width(110.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.min_size, None, text::ANY_SIZE);
                for (over, _, v) in text::SIZES {
                    ui.selectable_value(&mut f.min_size, Some(v), over);
                }
            })
            .response
            .on_hover_text(text::FILTER_SIZE_MIN);
        ComboBox::from_id_salt(text::FILTER_SIZE_MAX)
            .selected_text(size(f.max_size).map_or(text::NO_LIMIT, |x| x.1))
            .width(120.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut f.max_size, None, text::NO_LIMIT);
                for (_, under, v) in text::SIZES {
                    ui.selectable_value(&mut f.max_size, Some(v), under);
                }
            })
            .response
            .on_hover_text(text::FILTER_SIZE_MAX);
        let mut age = s.age;
        ComboBox::from_id_salt(text::FILTER_AGE)
            .selected_text(age.and_then(|i| text::AGES.get(i)).map_or(text::ANY_AGE, |x| x.0))
            .width(180.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut age, None, text::ANY_AGE);
                for (i, (label, _)) in text::AGES.iter().enumerate() {
                    ui.selectable_value(&mut age, Some(i), *label);
                }
            })
            .response
            .on_hover_text(text::FILTER_AGE);
        if let Some(kind) = &f.kind {
            let name = match kind {
                TypeFilter::Category(c) => text::category(*c).to_owned(),
                TypeFilter::Extension(e) if e.is_empty() => text::NO_EXTENSION.to_owned(),
                TypeFilter::Extension(e) => format!(".{e}"),
            };
            if ui.button(text::only(&name)).on_hover_text(text::REMOVE).clicked() {
                f.kind = None;
            }
        }
        if !f.is_empty() && ui.button(text::CLEAR_FILTERS).clicked() {
            f = Filter::default();
            age = None;
        }
        s.set_filter(f);
        if age != s.age {
            s.set_age(age);
        }
    });
}

pub fn status(ui: &mut Ui, s: &Session, notice: Option<&str>, show_skipped: &mut bool) {
    let p = palette(ui);
    ui.horizontal(|ui| {
        if let Some(taken) = &s.saved {
            ui.colored_label(p.warning, text::saved_from(taken));
            ui.separator();
        }
        if s.is_busy() {
            ui.spinner();
            ui.label(match s.progress.phase() {
                Phase::Reading => text::reading(s.progress.items(), &format_size(s.progress.allocated())),
                _ => text::checking(s.progress.items()),
            });
        } else if let Some(x) = &s.summary {
            if x.cancelled {
                ui.colored_label(p.warning, text::stopped(s.totals.files));
            } else {
                let before = s.fast.as_ref().map_or(std::time::Duration::ZERO, |f| f.1);
                ui.label(text::done(s.totals.files, s.totals.folders, (x.elapsed + before).as_secs_f64()));
            }
        }
        if !s.skipped.is_empty() {
            ui.separator();
            if ui.link(text::unread_folders(s.skipped.len())).clicked() {
                *show_skipped = !*show_skipped;
            }
        }
        for b in s.balance.iter().filter(|b| b.unaccounted > 1 << 30) {
            ui.separator();
            let drive = b.drive.trim_end_matches('\\');
            let t = text::unaccounted(drive, &format_size(b.unaccounted.unsigned_abs()));
            let table = b.file_table.map(format_size);
            let hint = text::unaccounted_hint(&format_size(b.used), &format_size(b.found), table.as_deref());
            ui.add(Label::new(t).sense(Sense::hover())).on_hover_text(hint);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(e) = &s.error {
                ui.colored_label(p.warning, e);
            } else if let Some(n) = notice {
                ui.label(n);
            }
        });
    });
}
