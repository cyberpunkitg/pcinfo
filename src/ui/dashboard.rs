//! The top of Overview: a card per main part (CPU, each GPU, RAM, drives) with its name,
//! one big live number, a few small ones and a sparkline of the last minute.

use super::theme::{self, icon};
use crate::sensors::Sensor;
use egui::{Color32, RichText, Ui};

struct Card {
    icon: &'static str,
    title: String,
    name: String,
    big: String,
    big_label: &'static str,
    small: Vec<(&'static str, String)>,
    /// (seconds, value) of the big number, for the sparkline; values 0..=max.
    spark: Vec<[f64; 2]>,
    spark_max: f64,
    hot: bool,
}

fn get<'a>(snap: &'a [Sensor], id: &str) -> Option<&'a Sensor> {
    snap.iter().find(|s| s.id == id)
}

fn val(snap: &[Sensor], id: &str) -> Option<f64> {
    get(snap, id).map(|s| s.value).filter(|v| v.is_finite())
}

fn spark_of(snap: &[Sensor], id: &str, now: f64) -> Vec<[f64; 2]> {
    get(snap, id).map(|s| s.history.iter().filter(|p| now - p[0] <= 60.0).copied().collect()).unwrap_or_default()
}

fn cards(snap: &[Sensor], now: f64, names: &Names) -> Vec<Card> {
    let mut out = Vec::new();
    // CPU
    if let Some(load) = val(snap, "cpu.load") {
        let mut small = Vec::new();
        let temp = val(snap, "cpu.temp");
        if let Some(t) = temp {
            small.push(("Temp", format!("{t:.0} °C")));
        }
        if let Some(c) = val(snap, "cpu.clock.avg") {
            small.push(("Clock", format!("{:.2} GHz", c / 1000.0)));
        }
        if let Some(p) = val(snap, "cpu.power").or_else(|| val(snap, "cpu.ppt")) {
            small.push(("Power", format!("{p:.0} W")));
        }
        out.push(Card {
            icon: icon::CPU,
            title: "CPU".into(),
            name: names.cpu.clone(),
            big: format!("{load:.0}%"),
            big_label: "load",
            small,
            spark: spark_of(snap, "cpu.load", now),
            spark_max: 100.0,
            hot: temp.zip(val(snap, "cpu.temp.limit")).is_some_and(|(t, l)| l > 0.0 && t >= l - 5.0),
        });
    }
    // Each GPU with a usage reading.
    for s in snap.iter().filter(|s| crate::sensors::alerts::matches("gpu.*.usage", &s.id)) {
        let g = &s.id[4..s.id.len() - 6];
        let k = |key: &str| val(snap, &format!("gpu.{g}.{key}"));
        let mut small = Vec::new();
        let temp = k("temp");
        if let Some(t) = temp {
            small.push(("Temp", format!("{t:.0} °C")));
        }
        if let Some(c) = k("clock") {
            small.push(("Clock", format!("{c:.0} MHz")));
        }
        if let Some(p) = k("tbp").or_else(|| k("power")) {
            small.push(("Power", format!("{p:.0} W")));
        }
        out.push(Card {
            icon: icon::GRAPHICS_CARD,
            title: "GPU".into(),
            name: g.to_string(),
            big: format!("{:.0}%", s.value),
            big_label: "usage",
            small,
            spark: spark_of(snap, &s.id, now),
            spark_max: 100.0,
            hot: k("hotspot").is_some_and(|h| h >= 100.0) || temp.is_some_and(|t| t >= 85.0),
        });
    }
    // RAM
    if let Some(load) = val(snap, "mem.load") {
        let gb = |id: &str| val(snap, id).map(|b| b / 1024f64.powi(3));
        let mut small = Vec::new();
        if let (Some(u), Some(t)) = (gb("mem.used"), gb("mem.total")) {
            small.push(("Used", format!("{u:.1} / {t:.0} GB")));
        }
        if let Some(d) = names.ram_speed.clone() {
            small.push(("Speed", d));
        }
        out.push(Card {
            icon: icon::MEMORY,
            title: "Memory".into(),
            name: names.ram.clone(),
            big: format!("{load:.0}%"),
            big_label: "used",
            small,
            spark: spark_of(snap, "mem.load", now),
            spark_max: 100.0,
            hot: load >= 90.0,
        });
    }
    // Drives: the hottest one and how many.
    let temps: Vec<&Sensor> = snap.iter().filter(|s| crate::sensors::alerts::matches("disk.*.temp", &s.id)).collect();
    if let Some(hot) = temps.iter().max_by(|a, b| a.value.total_cmp(&b.value)) {
        let mut small = vec![("Drives", temps.len().to_string())];
        let active: f64 = snap.iter().filter(|s| s.id.starts_with("disk.") && s.id.ends_with(".active")).map(|s| s.value).fold(0.0, f64::max);
        small.push(("Busiest", format!("{active:.0}% active")));
        out.push(Card {
            icon: icon::HARD_DRIVES,
            title: "Storage".into(),
            name: hot.name.split_once(": ").map_or(hot.name.clone(), |(_, n)| n.to_string()),
            big: format!("{:.0}°", hot.value),
            big_label: "hottest",
            small,
            spark: spark_of(snap, &hot.id, now),
            spark_max: 90.0,
            hot: hot.value >= 65.0,
        });
    }
    out
}

/// Names from the collected Overview (the sensors only know ids).
#[derive(Default, Clone)]
pub struct Names {
    pub cpu: String,
    pub ram: String,
    pub ram_speed: Option<String>,
}

pub fn show(ui: &mut Ui, snap: &[Sensor], now: f64, names: &Names) {
    let list = cards(snap, now, names);
    if list.is_empty() {
        return;
    }
    let gap = 10.0;
    let w = ui.available_width();
    let per_row = ((w + gap) / (215.0 + gap)).floor().clamp(1.0, list.len() as f64 as f32) as usize;
    let cw = (w - gap * (per_row as f32 - 1.0)) / per_row as f32;
    for row in list.chunks(per_row) {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for c in row {
                ui.allocate_ui_with_layout(egui::vec2(cw, 150.0), egui::Layout::top_down(egui::Align::Min), |ui| card(ui, c));
            }
        });
        ui.add_space(gap);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(1000));
}

fn card(ui: &mut Ui, c: &Card) {
    let stroke = if c.hot { theme::p().warn } else { theme::p().line };
    egui::Frame::new().fill(theme::p().card).stroke(egui::Stroke::new(1.0, stroke)).corner_radius(10.0).inner_margin(12.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(c.icon).size(16.0).color(theme::p().accent));
            ui.label(RichText::new(&c.title).size(12.0).strong().color(theme::p().weak));
        });
        ui.add(egui::Label::new(RichText::new(&c.name).size(13.5).color(theme::p().text)).truncate()).on_hover_text(&c.name);
        ui.horizontal(|ui| {
            let col = if c.hot { theme::p().warn } else { theme::p().text };
            ui.label(RichText::new(&c.big).size(30.0).strong().color(col));
            ui.label(RichText::new(c.big_label).size(12.0).color(theme::p().weak));
        });
        sparkline(ui, &c.spark, c.spark_max, ui.available_width());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            // One label per pair, so the wrapping row can move a whole pair to the next line.
            for (k, v) in &c.small {
                let mut job = egui::text::LayoutJob::default();
                job.append(k, 0.0, egui::TextFormat { font_id: egui::FontId::proportional(11.0), color: theme::p().weak, valign: egui::Align::Center, ..Default::default() });
                job.append(v, 4.0, egui::TextFormat { font_id: egui::FontId::proportional(12.5), color: theme::p().text, valign: egui::Align::Center, ..Default::default() });
                ui.add(egui::Label::new(job).extend());
            }
        });
    });
}

fn sparkline(ui: &mut Ui, pts: &[[f64; 2]], max: f64, w: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 34.0), egui::Sense::hover());
    let p = ui.painter();
    p.line_segment([rect.left_bottom(), rect.right_bottom()], egui::Stroke::new(1.0, theme::p().line));
    if pts.len() < 2 {
        return;
    }
    let t1 = pts[pts.len() - 1][0];
    let t0 = t1 - 60.0;
    let at = |q: &[f64; 2]| {
        let x = rect.left() + ((q[0] - t0) / 60.0).clamp(0.0, 1.0) as f32 * rect.width();
        let y = rect.bottom() - (q[1] / max).clamp(0.0, 1.0) as f32 * (rect.height() - 2.0);
        egui::pos2(x, y)
    };
    let line: Vec<egui::Pos2> = pts.iter().map(at).collect();
    // Fill under the line.
    let c = theme::p().chart;
    let fill = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 40);
    let mut mesh = egui::Mesh::default();
    for (i, q) in line.iter().enumerate() {
        mesh.colored_vertex(*q, fill);
        mesh.colored_vertex(egui::pos2(q.x, rect.bottom()), Color32::TRANSPARENT);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    p.add(mesh);
    p.add(egui::Shape::line(line, egui::Stroke::new(1.6, c)));
}
