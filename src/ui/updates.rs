//! The Updates tab: what the driver and BIOS sources found, with a link to each download
//! page and "Check now". Nothing is installed from here.

use super::theme::{self, icon};
use crate::updates::{Status, UpdateItem};
use egui::{RichText, Ui};

pub fn show(ui: &mut Ui) {
    let st = crate::updates::state();
    theme::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} Driver and BIOS updates", icon::CLOUD_ARROW_DOWN)).strong().size(16.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if st.running {
                    ui.spinner();
                    ui.label(RichText::new("checking…").weak());
                } else if ui.button(format!("{} Check now", icon::ARROWS_CLOCKWISE)).clicked() {
                    crate::updates::check_now();
                }
            });
        });
        let when = st.report.as_ref().and_then(|r| chrono::DateTime::from_timestamp(r.checked_at, 0)).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string());
        ui.label(
            RichText::new(match when {
                Some(w) => format!("Last check {w}. Checked once a day in the background; PC Info only links to the download page and never installs drivers or a BIOS."),
                None => "Not checked yet: the first check runs about a minute after start, or press Check now.".into(),
            })
            .weak()
            .small(),
        );
    });
    let Some(report) = st.report else { return };
    for p in &report.providers {
        ui.add_space(8.0);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.name).strong().size(14.5));
                if p.beta {
                    ui.label(RichText::new(" beta ").small().color(egui::Color32::BLACK).background_color(ui.visuals().warn_fg_color))
                        .on_hover_text("Unofficial source: the web service the maker's own page or app uses, not a documented API. It may stop working or answer differently.");
                }
            });
            if let Some(e) = &p.error {
                ui.label(RichText::new(format!("Could not check: {e}")).color(ui.visuals().warn_fg_color));
                return;
            }
            if p.items.is_empty() {
                ui.label(RichText::new("Nothing found: no driver update offered.").weak());
                return;
            }
            egui::Grid::new(("updates-grid", &p.name)).num_columns(6).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                for h in ["Component", "Installed", "Latest", "Status", "Severity", ""] {
                    ui.label(RichText::new(h).small().weak());
                }
                ui.end_row();
                for i in &p.items {
                    row(ui, i);
                    ui.end_row();
                }
            });
        });
    }
}

fn row(ui: &mut Ui, i: &UpdateItem) {
    let warn = ui.visuals().warn_fg_color;
    let (status, color) = match i.status {
        _ if i.critical_bios() => ("Critical update", theme::p().bad),
        Status::Available => ("Update available", warn),
        Status::UpToDate => ("Up to date", theme::p().good),
        Status::Unknown => ("Not compared", theme::p().weak),
    };
    let comp = ui.label(&i.component);
    if let Some(n) = &i.note {
        comp.on_hover_text(n);
    }
    ui.label(i.current.as_deref().unwrap_or("—"));
    ui.label(match (&i.latest, &i.date) {
        (Some(l), Some(d)) => format!("{l} ({d})"),
        (Some(l), None) => l.clone(),
        (None, _) => "—".into(),
    });
    ui.colored_label(color, status);
    ui.label(i.severity.as_deref().unwrap_or("—"));
    match &i.url {
        Some(u) => {
            if ui.button(format!("{} Open download page", icon::ARROW_SQUARE_OUT)).on_hover_text(u).clicked() {
                crate::collect::gaming::open(u);
            }
        }
        None => {
            ui.label("");
        }
    }
}

/// Lines for the Overview's Checkup: (title, value, critical) for each update found.
pub fn checkup_items() -> Vec<(String, String, bool)> {
    let Some(r) = crate::updates::state().report else { return Vec::new() };
    r.available()
        .map(|i| {
            let v = match (&i.current, &i.latest) {
                (Some(c), Some(l)) => format!("{c} → {l}"),
                (None, Some(l)) => format!("{l} available"),
                _ => "update available".into(),
            };
            (i.component.clone(), v, i.critical_bios())
        })
        .collect()
}
