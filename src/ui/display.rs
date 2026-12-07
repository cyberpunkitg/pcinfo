//! DDC/CI controls on the Display tab, drawn under each monitor's title.
//!
//! Sliders change the monitor live (like its own buttons), sent 150 ms after the last move
//! so a drag is not a stream of slow DDC writes. Switching the input asks first: on an
//! input with nothing connected the screen goes dark and only the monitor's buttons bring
//! it back.

use crate::ddc::{self, Ddc, Status};
use egui::{RichText, Ui};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(150);

struct Confirm {
    gdi: String,
    monitor: String,
    value: u32,
    label: String,
}

#[derive(Default)]
pub struct DisplayUi {
    ddc: Option<Ddc>,
    /// Values waiting to be sent: (gdi, code) → (value, last change).
    pending: HashMap<(String, u8), (u32, Instant)>,
    /// Values sent but not yet read back, shown meanwhile so sliders do not jump.
    sent: HashMap<(String, u8), (u32, Instant)>,
    confirm: Option<Confirm>,
}

impl DisplayUi {
    fn ddc(&mut self, ctx: &egui::Context) -> &Ddc {
        self.ddc.get_or_insert_with(|| {
            let ctx = ctx.clone();
            Ddc::start(move || ctx.request_repaint())
        })
    }

    /// Sends values whose slider has been still for [`DEBOUNCE`]. Called every frame.
    pub fn tick(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.ddc else { return };
        let due: Vec<_> = self.pending.iter().filter(|(_, (_, t))| t.elapsed() >= DEBOUNCE).map(|(k, (v, _))| (k.clone(), *v)).collect();
        for ((gdi, code), v) in due {
            d.set(&gdi, code, v);
            self.pending.remove(&(gdi.clone(), code));
            self.sent.insert((gdi, code), (v, Instant::now()));
        }
        if !self.pending.is_empty() {
            ctx.request_repaint_after(DEBOUNCE);
        }
        self.sent.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(2));
        self.confirm_dialog(ctx);
    }

    fn shown_value(&self, gdi: &str, c: &ddc::Control) -> u32 {
        let key = (gdi.to_string(), c.code);
        if let Some((v, _)) = self.pending.get(&key) {
            return *v;
        }
        match self.sent.get(&key) {
            Some((v, _)) if *v != c.current => *v,
            _ => c.current,
        }
    }

    pub fn panel(&mut self, ui: &mut Ui, gdi: &str, title: &str) {
        let ctx = ui.ctx().clone();
        let Some(m) = self.ddc(&ctx).monitor(gdi) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Looking for monitors over DDC/CI…").weak());
            });
            return;
        };
        egui::Frame::new().fill(ui.visuals().faint_bg_color).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Monitor controls (DDC/CI)").strong());
                if m.status != Status::Probing && ui.small_button("Read again").clicked() {
                    self.pending.clear();
                    self.sent.clear();
                    self.ddc(&ctx).rescan();
                }
            });
            match &m.status {
                Status::Probing => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Asking the monitor what it supports (takes a few seconds)…").weak());
                    });
                }
                Status::Unsupported(why) => {
                    ui.label(RichText::new(why).weak());
                }
                Status::Ready => self.controls(ui, gdi, title, &m),
            }
        });
        ui.add_space(4.0);
    }

    fn controls(&mut self, ui: &mut Ui, gdi: &str, title: &str, m: &ddc::Monitor) {
        ui.label(
            RichText::new("These change the monitor itself, like its own buttons. Values stay within the range the monitor reports.")
                .small()
                .weak(),
        );
        // The everyday controls first; the rest folded away.
        let main = |c: &&ddc::Control| matches!(c.code, 0x10 | 0x12 | 0x14 | 0xDC | ddc::INPUT);
        let (first, more): (Vec<&ddc::Control>, Vec<&ddc::Control>) = m.controls.iter().partition(main);
        ui.spacing_mut().slider_width = 240.0;
        self.grid(ui, gdi, title, &first, "main");
        if !more.is_empty() {
            egui::CollapsingHeader::new("More controls").id_salt(("ddc-more", gdi)).show(ui, |ui| {
                self.grid(ui, gdi, title, &more, "more");
            });
        }
        self.footer(ui, gdi, m);
    }

    fn grid(&mut self, ui: &mut Ui, gdi: &str, title: &str, list: &[&ddc::Control], part: &str) {
        egui::Grid::new(("ddc", gdi, part)).num_columns(3).min_col_width(90.0).spacing([16.0, 6.0]).show(ui, |ui| {
            for c in list {
                ui.label(c.name);
                let key = (gdi.to_string(), c.code);
                if c.continuous {
                    let mut v = self.shown_value(gdi, c);
                    let r = ui.add(egui::Slider::new(&mut v, 0..=c.max).show_value(false));
                    if r.changed() {
                        self.pending.insert(key.clone(), (v, Instant::now()));
                    }
                    // Released: send on the next tick instead of waiting.
                    if r.drag_stopped()
                        && let Some(p) = self.pending.get_mut(&key)
                    {
                        p.1 = Instant::now() - DEBOUNCE;
                    }
                    ui.label(RichText::new(format!("{v} / {}", c.max)).monospace());
                } else {
                    let cur = self.shown_value(gdi, c);
                    let mut pick = cur;
                    egui::ComboBox::from_id_salt(("ddc-list", gdi, c.code)).selected_text(ddc::value_name(c.code, cur)).show_ui(ui, |ui| {
                        for &v in &c.values {
                            ui.selectable_value(&mut pick, v, ddc::value_name(c.code, v));
                        }
                    });
                    if pick != cur {
                        if c.code == ddc::INPUT {
                            self.confirm = Some(Confirm { gdi: gdi.to_string(), monitor: title.to_string(), value: pick, label: ddc::value_name(c.code, pick) });
                        } else {
                            self.pending.insert(key, (pick, Instant::now() - DEBOUNCE));
                        }
                    }
                    ui.label("");
                }
                ui.end_row();
            }
        });
    }

    fn footer(&mut self, ui: &mut Ui, gdi: &str, m: &ddc::Monitor) {
        let changed: Vec<&ddc::Control> = m.controls.iter().filter(|c| c.code != ddc::INPUT && c.current != c.original).collect();
        ui.horizontal(|ui| {
            if ui.add_enabled(!changed.is_empty(), egui::Button::new("Restore values from when PC Info started")).clicked() {
                for c in &changed {
                    self.pending.insert((gdi.to_string(), c.code), (c.original, Instant::now() - DEBOUNCE));
                }
            }
        });
        let mut info: Vec<String> = m.info.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        if let Some(model) = &m.model {
            info.insert(0, format!("Model code: {model}"));
        }
        if !info.is_empty() {
            ui.label(RichText::new(info.join("   ·   ")).small().weak());
        }
        if let Some(e) = &m.error {
            ui.colored_label(ui.visuals().warn_fg_color, e);
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let mut decision = None;
        let r = egui::Modal::new(egui::Id::unique("ddc-input-confirm")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Switch input?");
            ui.add_space(4.0);
            ui.label(format!("{} will switch to {}.", c.monitor, c.label));
            ui.label("If nothing is connected to that input, this screen goes dark. Switch back with the monitor's own buttons.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(format!("Switch to {}", c.label)).clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
            });
        });
        if r.should_close() && decision.is_none() {
            decision = Some(false);
        }
        if let Some(yes) = decision {
            if yes {
                self.pending.insert((c.gdi.clone(), ddc::INPUT), (c.value, Instant::now() - DEBOUNCE));
            }
            self.confirm = None;
        }
    }
}
