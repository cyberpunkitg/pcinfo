//! Renders a tree of [`Section`]s as key/value grids.

use crate::model::{Level, Section, Table};
use egui::{Color32, RichText, Ui};

pub fn level_color(ui: &Ui, l: Level) -> Option<Color32> {
    let dark = ui.visuals().dark_mode;
    match l {
        Level::Normal => None,
        Level::Good => Some(if dark { Color32::from_rgb(110, 200, 120) } else { Color32::from_rgb(20, 130, 40) }),
        Level::Warn => Some(if dark { Color32::from_rgb(240, 190, 70) } else { Color32::from_rgb(170, 110, 0) }),
        Level::Bad => Some(if dark { Color32::from_rgb(255, 110, 100) } else { Color32::from_rgb(190, 30, 30) }),
    }
}

/// Top-level sections get a heading; nested ones are collapsible.
pub fn show_sections(ui: &mut Ui, sections: &[Section], id_prefix: &str) {
    show_sections_ext(ui, sections, id_prefix, |_, _| {});
}

/// Like [`show_sections`], calling `after_title` under each top-level heading (for live blocks).
pub fn show_sections_ext(ui: &mut Ui, sections: &[Section], id_prefix: &str, mut after_title: impl FnMut(&mut Ui, &Section)) {
    for (i, s) in sections.iter().enumerate() {
        ui.add_space(6.0);
        ui.heading(&s.title);
        after_title(ui, s);
        body(ui, s, &format!("{id_prefix}/{i}"), true);
        ui.add_space(4.0);
        ui.separator();
    }
}

fn body(ui: &mut Ui, s: &Section, id: &str, open: bool) {
    if let Some(note) = &s.note {
        ui.label(RichText::new(note).italics().weak());
    }
    if !s.rows.is_empty() {
        // Long values (instruction lists, hints) wrap instead of running off a narrow window.
        let value_w = (ui.available_width() - 220.0).clamp(260.0, 900.0);
        egui::Grid::new(format!("{id}/grid")).num_columns(2).striped(true).spacing([24.0, 4.0]).min_col_width(180.0).show(
            ui,
            |ui| {
                for r in &s.rows {
                    // Top-aligned like the value cell, so multi-line values line up with their key.
                    ui.vertical(|ui| ui.add(egui::Label::new(RichText::new(&r.key).strong()).extend()));
                    let mut text = RichText::new(&r.value);
                    if let Some(c) = level_color(ui, r.level) {
                        text = text.color(c);
                    }
                    // Warnings explain themselves in place; other hints stay behind "(?)".
                    let inline_hint = matches!(r.level, Level::Warn | Level::Bad);
                    ui.vertical(|ui| {
                        ui.set_max_width(value_w);
                        match &r.hint {
                            Some(h) if inline_hint => {
                                ui.add(egui::Label::new(text).wrap());
                                ui.add(egui::Label::new(RichText::new(h).weak()).wrap());
                            }
                            Some(h) => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.add(egui::Label::new(text).wrap());
                                    ui.label(RichText::new("(?)").weak()).on_hover_text(h);
                                });
                            }
                            None => {
                                ui.add(egui::Label::new(text).wrap());
                            }
                        }
                    });
                    ui.end_row();
                }
            },
        );
    }
    if let Some(t) = &s.table {
        table(ui, t, id);
    }
    for (i, c) in s.children.iter().enumerate() {
        let cid = format!("{id}/{i}");
        egui::CollapsingHeader::new(RichText::new(&c.title).strong())
            .id_salt(&cid)
            .default_open(open && !c.collapsed)
            .show(ui, |ui| body(ui, c, &cid, open));
    }
}

/// Rows of a [`Table`]; long cells wrap so the table fits the window.
fn table(ui: &mut Ui, t: &Table, id: &str) {
    if t.rows.is_empty() {
        return;
    }
    let n = t.columns.len().max(1);
    // Short columns (time, code) stay narrow; the rest share the width that is left.
    let cell_w = ((ui.available_width() - 40.0) / n as f32).clamp(120.0, 520.0);
    ui.add_space(2.0);
    egui::Grid::new(format!("{id}/table")).num_columns(n).striped(true).spacing([18.0, 5.0]).show(ui, |ui| {
        for c in &t.columns {
            ui.label(RichText::new(c).weak());
        }
        ui.end_row();
        for r in &t.rows {
            for (i, cell) in r.cells.iter().enumerate() {
                let mut text = RichText::new(cell);
                if i == 1
                    && let Some(c) = level_color(ui, r.level)
                {
                    text = text.color(c).strong();
                }
                ui.vertical(|ui| {
                    ui.set_max_width(cell_w);
                    ui.add(egui::Label::new(text).wrap());
                });
            }
            ui.end_row();
        }
    });
}
