//! Renders a tree of [`Section`]s as key/value grids.

use crate::model::{Level, Section, Table};
use egui::{Color32, RichText, Ui};

pub fn level_color(ui: &Ui, l: Level) -> Option<Color32> {
    let dark = ui.visuals().dark_mode;
    match l {
        Level::Normal => None,
        Level::Good => Some(if dark { super::theme::p().good } else { Color32::from_rgb(20, 130, 40) }),
        Level::Warn => Some(if dark { super::theme::p().warn } else { Color32::from_rgb(170, 110, 0) }),
        Level::Bad => Some(if dark { super::theme::p().bad } else { Color32::from_rgb(190, 30, 30) }),
    }
}

/// The device another tab pointed at: its section, table line or row is scrolled into view
/// and outlined for a moment.
pub struct Mark {
    pub target: Target,
    /// 1 at first, fading to 0.
    pub strength: f32,
    /// Bring it into view (the first frames only, so the user can scroll away).
    pub scroll: bool,
}

pub enum Target {
    /// A section whose title starts with this.
    Section(String),
    /// The section of the PCI device at this address.
    Address(String),
    /// The line of a section's table that has these cells.
    Line { section: String, cells: Vec<String> },
    /// A key / value row.
    Row { section: String, key: String },
}

impl Mark {
    fn is_section(&self, s: &Section) -> bool {
        match &self.target {
            Target::Section(t) => s.title.starts_with(t.as_str()),
            Target::Address(a) => s.rows.iter().any(|r| r.key == "Address" && r.value == *a),
            _ => false,
        }
    }

    fn inside(&self, s: &Section) -> bool {
        self.is_section(s) || s.children.iter().any(|c| self.inside(c))
    }

    fn is_line(&self, s: &Section, line: &[String]) -> bool {
        matches!(&self.target, Target::Line { section, cells } if *section == s.title && cells.iter().all(|c| line.contains(c)))
    }

    fn is_row(&self, s: &Section, k: &str) -> bool {
        matches!(&self.target, Target::Row { section, key } if *section == s.title && key == k)
    }

    pub fn paint(&self, ui: &Ui, rect: egui::Rect) {
        let c = super::theme::p().accent;
        ui.painter().rect(rect, 8.0, c.gamma_multiply(0.05 * self.strength), egui::Stroke::new(2.0, c.gamma_multiply(self.strength)), egui::StrokeKind::Inside);
        if self.scroll {
            // A tall card starts at the top of the view, a line sits in its middle.
            let align = if rect.height() > 200.0 { egui::Align::Min } else { egui::Align::Center };
            ui.scroll_to_rect_animation(rect, Some(align), egui::style::ScrollAnimation::none());
        }
    }
}

/// Top-level sections get a card with a heading; nested ones are collapsible.
pub fn show_sections(ui: &mut Ui, sections: &[Section], id_prefix: &str) {
    show_sections_ext(ui, sections, id_prefix, None, |_, _| {});
}

/// Like [`show_sections`], calling `after_title` under each top-level heading (for live blocks).
pub fn show_sections_ext(ui: &mut Ui, sections: &[Section], id_prefix: &str, mark: Option<&Mark>, mut after_title: impl FnMut(&mut Ui, &Section)) {
    use super::theme;
    for (i, s) in sections.iter().enumerate() {
        let card = egui::Frame::new()
            .fill(theme::p().card)
            .stroke(egui::Stroke::new(1.0, theme::p().line))
            .corner_radius(10.0)
            .inner_margin(egui::Margin { left: 16, right: 14, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Stripes of the grids must differ from the card itself.
                ui.visuals_mut().faint_bg_color = theme::p().stripe;
                // Heading: an accent bar and a larger title.
                let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(egui::Rect::from_min_size(bar.min + egui::vec2(-16.0, 3.0), egui::vec2(4.0, 20.0)), 2.0, theme::p().accent);
                p.text(bar.left_center(), egui::Align2::LEFT_CENTER, &s.title, egui::FontId::proportional(19.0), theme::p().text);
                ui.add_space(4.0);
                after_title(ui, s);
                body(ui, s, &format!("{id_prefix}/{i}"), true, mark);
            });
        if let Some(m) = mark.filter(|m| m.is_section(s)) {
            m.paint(ui, card.response.rect);
        }
        ui.add_space(10.0);
    }
}

fn body(ui: &mut Ui, s: &Section, id: &str, open: bool, mark: Option<&Mark>) {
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
                    let key = ui.vertical(|ui| ui.add(egui::Label::new(RichText::new(&r.key).color(super::theme::p().weak)).extend()));
                    let mut text = RichText::new(&r.value).color(super::theme::p().text);
                    if let Some(c) = level_color(ui, r.level) {
                        text = text.color(c);
                    }
                    // Warnings explain themselves in place; other hints stay behind "(?)".
                    let inline_hint = matches!(r.level, Level::Warn | Level::Bad);
                    let value = ui.vertical(|ui| {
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
                    if let Some(m) = mark.filter(|m| m.is_row(s, &r.key)) {
                        m.paint(ui, key.response.rect.union(value.response.rect).expand(3.0));
                    }
                    ui.end_row();
                }
            },
        );
    }
    if let Some(t) = &s.table {
        table(ui, t, id, |cells| mark.filter(|m| m.is_line(s, cells)));
    }
    for (i, c) in s.children.iter().enumerate() {
        let cid = format!("{id}/{i}");
        ui.add_space(4.0);
        if mark.is_some_and(|m| m.scroll && m.inside(c)) {
            super::theme::open_section(ui, &cid);
        }
        let top = ui.cursor().min;
        super::theme::collapsing(ui, &c.title, &cid, open && !c.collapsed, |ui| body(ui, c, &cid, open, mark));
        if let Some(m) = mark.filter(|m| m.is_section(c)) {
            m.paint(ui, egui::Rect::from_min_max(top, egui::pos2(ui.max_rect().right(), ui.cursor().min.y - ui.spacing().item_spacing.y)));
        }
    }
}

/// Rows of a [`Table`]; long cells wrap so the table fits the window.
fn table<'m>(ui: &mut Ui, t: &Table, id: &str, marked: impl Fn(&[String]) -> Option<&'m Mark>) {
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
            let mut line = egui::Rect::NOTHING;
            for (i, cell) in r.cells.iter().enumerate() {
                let mut text = RichText::new(cell);
                if i == 1
                    && let Some(c) = level_color(ui, r.level)
                {
                    text = text.color(c).strong();
                }
                let c = ui.vertical(|ui| {
                    ui.set_max_width(cell_w);
                    ui.add(egui::Label::new(text).wrap());
                });
                line = line.union(c.response.rect);
            }
            if let Some(m) = marked(&r.cells) {
                m.paint(ui, line.expand2(egui::vec2(6.0, 3.0)));
            }
            ui.end_row();
        }
    });
}
