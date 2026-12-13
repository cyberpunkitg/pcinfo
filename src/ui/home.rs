//! Home, the start page: the board in the middle, the live cards in a column on the right
//! (under the board in a narrow window), and how the Checkup stands.

use super::board_view::BoardView;
use super::dashboard::{self, Names, Part};
use super::home_side::{self, Busy, Side};
use super::theme::{self, icon};
use crate::board::DeviceId;
use crate::board::watch::Board;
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
    Device(DeviceId),
    Tab(super::Tab),
    /// A game's page, by its key in the Games tab.
    Game(String),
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
pub struct HomeUi {
    board: BoardView,
    /// The card under the mouse, to light up its place on the board.
    part: Option<Part>,
    busy: Busy,
    /// When the crash and play histories were read last.
    read: Option<std::time::Instant>,
}

impl HomeUi {
    /// Whether the crash and play histories should be read again: every half hour while Home is
    /// on the screen, as PC Info may run in the tray for days.
    pub fn histories_due(&mut self) -> bool {
        let due = self.read.is_some_and(|t| t.elapsed().as_secs() >= 1800);
        if due || self.read.is_none() {
            self.read = Some(std::time::Instant::now());
        }
        due
    }

    pub fn show(&mut self, ui: &mut Ui, board: &Board, snap: &[Sensor], now: f64, names: &Names, side: &Side) -> Option<Go> {
        let mut go = None;
        let mut part = None;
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
            part = ev.hovered;
            go = go.or(ev.clicked.map(Go::Part));
        }
        ui.horizontal(|ui| {
            let (text, color) = side.checkup.text();
            if ui.button(RichText::new(text).color(color)).on_hover_text("Checkup: what the other tabs marked yellow or red. Opens the Overview.").clicked() {
                go = Some(Go::Overview);
            }
        });
        let t = board.get();
        let mut from_side = None;
        let mut beside = |ui: &mut Ui, h: f32| from_side = home_side::show(ui, h, side, snap, &self.busy);
        let mut draw = |ui: &mut Ui, part: Option<Part>| match &t {
            Some(t) => self.board.show(ui, board, t, snap, part, &mut beside),
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Looking at the board…");
                });
                None
            }
        };
        let device = if wide {
            let h = ui.available_height();
            super::smooth::vertical(ui, "home", false, |ui| {
                ui.set_max_height(h);
                draw(ui, part)
            })
        } else {
            let h = ui.available_height();
            let (device, ev) = super::smooth::vertical(ui, "home", false, |ui| {
                // The cards come after the board, so they light it up one frame later.
                let device = ui.scope(|ui| {
                    ui.set_max_height(h);
                    draw(ui, self.part)
                });
                ui.add_space(8.0);
                (device.inner, dashboard::show(ui, snap, now, names, 2, 0.0))
            });
            part = ev.hovered;
            go = go.or(ev.clicked.map(Go::Part));
            device
        };
        if part != self.part {
            self.part = part;
            ui.ctx().request_repaint();
        }
        go.or(device.map(Go::Device)).or(from_side)
    }
}
