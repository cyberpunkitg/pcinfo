//! Renders a tree of [`Section`]s as key/value grids.

use crate::model::{Level, Section, Table};
use egui::{Color32, RichText, Ui};

pub fn level_color(ui: &Ui, l: Level) -> Option<Color32> {
    let dark = ui.visuals().dark_mode;
    match l {
        Level::Normal => None,
        Level::Good => Some(if dark { super::theme::GOOD } else { Color32::from_rgb(20, 130, 40) }),
        Level::Warn => Some(if dark { super::theme::WARN } else { Color32::from_rgb(170, 110, 0) }),
        Level::Bad => Some(if dark { super::theme::BAD } else { Color32::from_rgb(190, 30, 30) }),
    }
}

/// Top-level sections get a card with a heading; nested ones are collapsible.
pub fn show_sections(ui: &mut Ui, sections: &[Section], id_prefix: &str) {
    show_sections_ext(ui, sections, id_prefix, |_, _| {});
}

/// Like [`show_sections`], calling `after_title` under each top-level heading (for live blocks).
pub fn show_sections_ext(ui: &mut Ui, sections: &[Section], id_prefix: &str, mut after_title: impl FnMut(&mut Ui, &Section)) {
    use super::theme;
    for (i, s) in sections.iter().enumerate() {
        egui::Frame::new()
            .fill(theme::CARD)
            .stroke(egui::Stroke::new(1.0, theme::LINE))
            .corner_radius(10.0)
            .inner_margin(egui::Margin { left: 16, right: 14, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Stripes of the grids must differ from the card itself.
                ui.visuals_mut().faint_bg_color = theme::STRIPE;
                // Heading: an accent bar and a larger title.
                let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(egui::Rect::from_min_size(bar.min + egui::vec2(-16.0, 3.0), egui::vec2(4.0, 20.0)), 2.0, theme::ACCENT);
                p.text(bar.left_center(), egui::Align2::LEFT_CENTER, &s.title, egui::FontId::proportional(19.0), theme::TEXT);
                ui.add_space(4.0);
                after_title(ui, s);
                body(ui, s, &format!("{id_prefix}/{i}"), true);
            });
        ui.add_space(10.0);
    }
}

fn body(ui: &mut Ui, s: &Section, id: &str, open: bool) {
    if let Some(note) = &s.note {
        ui.label(RichText::new(note).weak().size(12.5));
    }
    if !s.rows.is_empty() {
        // Long values (instruction lists, hints) wrap instead of running off a narrow window.
        let value_w = (ui.available_width() - 220.0).clamp(260.0, 900.0);
        egui::Grid::new(format!("{id}/grid")).num_columns(2).striped(true).spacing([24.0, 4.0]).min_col_width(180.0).show(
            ui,
            |ui| {
                for r in &s.rows {
                    // Top-aligned like the value cell, so multi-line values line up with their key.
                    ui.vertical(|ui| ui.add(egui::Label::new(RichText::new(&r.key).color(super::theme::WEAK)).extend()));
                    let mut text = RichText::new(&r.value).color(super::theme::TEXT);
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
        ui.add_space(4.0);
        collapsible(ui, &c.title, &cid, open && !c.collapsed, |ui| body(ui, c, &cid, open));
    }
}

/// A subsection: a full-width header bar with a caret, and when open, its body indented
/// beside a 2 px guide line.
fn collapsible(ui: &mut Ui, title: &str, id: &str, default_open: bool, add: impl FnOnce(&mut Ui)) {
    use super::theme::{self, icon};
    let key = ui.make_persistent_id(id);
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(key, default_open));
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(key, open));
    }
    let p = ui.painter();
    let fill = if resp.hovered() { theme::CARD_HI } else { theme::HEADER };
    p.rect_filled(rect, 6.0, fill);
    let caret = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
    let cc = if open || resp.hovered() { theme::ACCENT } else { theme::WEAK };
    p.text(rect.left_center() + egui::vec2(14.0, 0.0), egui::Align2::CENTER_CENTER, caret, egui::FontId::proportional(14.0), cc);
    p.text(rect.left_center() + egui::vec2(28.0, 0.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(14.5), theme::TEXT);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let _ = resp;
    if open {
        let r = egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 0, top: 4, bottom: 2 }).show(ui, add).response;
        let x = r.rect.left() + 13.0;
        ui.painter().line_segment([egui::pos2(x, r.rect.top() + 2.0), egui::pos2(x, r.rect.bottom() - 2.0)], egui::Stroke::new(2.0, theme::GUIDE));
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
