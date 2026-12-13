//! Home, the start page: the board in the middle, the live cards in a column on the right
//! (under the board in a narrow window), and how the Checkup stands.

use super::dashboard::{self, Names, Part};
use super::theme::{self, icon};
use crate::sensors::Sensor;
use egui::{RichText, Ui};

/// Width of the card column.
const CARDS_W: f32 = 300.0;
/// Narrower than this, the cards go under the board in two columns.
const WIDE: f32 = 900.0;

/// Where a click on Home leads.
pub enum Go {
    Overview,
    Part(Part),
}

#[derive(Clone, Copy)]
pub struct Checkup {
    pub bad: usize,
    pub warn: usize,
    pub loading: bool,
}

impl Checkup {
    fn text(&self) -> (String, egui::Color32) {
        let pal = theme::p();
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        match (self.bad, self.warn) {
            (0, 0) if self.loading => (format!("{} Checking…", icon::HOURGLASS), pal.weak),
            (0, 0) => (format!("{} All good", icon::CHECK_CIRCLE), pal.good),
            (0, w) => (format!("{} {}", icon::WARNING, count(w, "warning")), pal.warn),
            (b, 0) => (format!("{} {}", icon::WARNING_CIRCLE, count(b, "problem")), pal.bad),
            (b, w) => (format!("{} {}, {}", icon::WARNING_CIRCLE, count(b, "problem"), count(w, "warning")), pal.bad),
        }
    }
}

#[derive(Default)]
pub struct HomeUi {}

impl HomeUi {
    pub fn show(&mut self, ui: &mut Ui, snap: &[Sensor], now: f64, names: &Names, checkup: Checkup) -> Option<Go> {
        let mut go = None;
        let wide = ui.available_width() >= WIDE;
        if wide {
            let ev = egui::Panel::right("home-cards")
                .resizable(false)
                .show_separator_line(false)
                .exact_size(CARDS_W)
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 10, ..Default::default() }))
                .show(ui, |ui| {
                    let h = ui.available_height();
                    super::smooth::vertical(ui, "home-cards", false, |ui| dashboard::show(ui, snap, now, names, 1, h))
                })
                .inner;
            go = go.or(ev.clicked.map(Go::Part));
        }
        ui.horizontal(|ui| {
            let (text, color) = checkup.text();
            if ui.button(RichText::new(text).color(color)).on_hover_text("Checkup: what the other tabs marked yellow or red. Opens the Overview.").clicked() {
                go = Some(Go::Overview);
            }
        });
        if !wide {
            let ev = super::smooth::vertical(ui, "home", false, |ui| dashboard::show(ui, snap, now, names, 2, 0.0));
            go = go.or(ev.clicked.map(Go::Part));
        }
        go
    }
}
