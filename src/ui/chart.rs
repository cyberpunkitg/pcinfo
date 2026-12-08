//! Task Manager style charts drawn straight with the painter: a frame, a light grid, the
//! line and a translucent area under it. Cheap enough to have dozens on screen at once.

use crate::sensors::{Sensor, Unit};
use egui::{Align2, Color32, FontId, Mesh, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

/// Accent colours per device, close to what Task Manager uses.
pub const CPU: Color32 = Color32::from_rgb(64, 156, 222);
pub const MEMORY: Color32 = Color32::from_rgb(170, 90, 230);
pub const DISK: Color32 = Color32::from_rgb(110, 190, 60);
pub const NET: Color32 = Color32::from_rgb(230, 140, 60);
pub const GPU: Color32 = Color32::from_rgb(220, 80, 150);
/// Second series on the same chart (write speed, upload, hotspot...).
pub const SECOND: Color32 = Color32::from_rgb(240, 200, 80);
pub const THIRD: Color32 = Color32::from_rgb(90, 210, 200);

/// Header colour of a sensor tile, by kind of value (OCCT colours its tiles by category).
pub fn unit_color(u: Unit) -> Color32 {
    match u {
        Unit::Celsius => Color32::from_rgb(52, 120, 196),
        Unit::Millivolt | Unit::Volt => Color32::from_rgb(40, 100, 160),
        Unit::Ampere => Color32::from_rgb(170, 110, 40),
        Unit::Watt => Color32::from_rgb(196, 150, 40),
        Unit::Rpm => Color32::from_rgb(120, 64, 176),
        Unit::MHz => Color32::from_rgb(184, 58, 122),
        Unit::Percent => Color32::from_rgb(40, 150, 136),
        Unit::Bytes | Unit::BytesPerSec => Color32::from_rgb(100, 88, 210),
        Unit::Microsecond => Color32::from_rgb(200, 80, 70),
        Unit::Millisecond => Color32::from_rgb(60, 160, 200),
        Unit::Dbm => Color32::from_rgb(120, 190, 90),
        Unit::Mbps => Color32::from_rgb(90, 150, 220),
    }
}

pub struct Series<'a> {
    pub sensor: &'a Sensor,
    pub color: Color32,
    pub fill: bool,
}

impl<'a> Series<'a> {
    pub fn fill(sensor: &'a Sensor, color: Color32) -> Self {
        Series { sensor, color, fill: true }
    }
    pub fn line(sensor: &'a Sensor, color: Color32) -> Self {
        Series { sensor, color, fill: false }
    }
}

/// A round number at or above `v` (1, 1.5, 2, 2.5, 3, 4, 5, 6, 7, 8 × 10ⁿ), for the top of a scale.
pub fn nice_ceiling(v: f64) -> f64 {
    if v <= 0.0 || !v.is_finite() {
        return 1.0;
    }
    let p = 10f64.powf(v.log10().floor());
    for m in [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 10.0] {
        if m * p >= v {
            return m * p;
        }
    }
    10.0 * p
}

/// Top of the scale for these series over the window: 100 for percentages, otherwise the
/// highest value with some headroom, rounded.
pub fn scale_max(series: &[Series], now: f64, window: f64) -> f64 {
    if series.iter().all(|s| s.sensor.unit == Unit::Percent) {
        return 100.0;
    }
    let top = series
        .iter()
        .flat_map(|s| s.sensor.history.iter().filter(|v| now - v[0] <= window).map(|v| v[1]))
        .fold(0.0f64, f64::max);
    // A floor per unit, so a fan at 0 rpm or an idle link does not get a "1 rpm" scale.
    let floor = match series.first().map(|s| s.sensor.unit) {
        Some(Unit::Rpm) => 1000.0,
        Some(Unit::MHz) => 500.0,
        Some(Unit::Celsius) => 50.0,
        Some(Unit::Watt) => 50.0,
        Some(Unit::Millivolt) => 500.0,
        Some(Unit::Volt) => 0.5,
        Some(Unit::Ampere) => 10.0,
        Some(Unit::BytesPerSec) => 16.0 * 1024.0,
        Some(Unit::Bytes) => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    let v = (top * 1.1).max(floor);
    match series.first().map(|s| s.sensor.unit) {
        // Round in KB/MB/GB steps, so the scale reads "2 MB/s" rather than "1.9 MB/s".
        Some(Unit::Bytes | Unit::BytesPerSec) => {
            let step = 1024f64.powf(v.log(1024.0).floor().max(0.0));
            nice_ceiling(v / step) * step
        }
        _ => nice_ceiling(v),
    }
}

/// The plot area itself. `window` seconds of history fill the width, newest on the right.
pub fn plot(ui: &mut Ui, size: Vec2, series: &[Series], now: f64, window: f64, y_max: f64, grid: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let p = ui.painter_at(rect.expand(1.0));
    let accent = series.first().map_or(Color32::GRAY, |s| s.color);
    p.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    if grid {
        let g = Stroke::new(1.0, accent.gamma_multiply(0.16));
        for i in 1..10 {
            let x = rect.left() + rect.width() * i as f32 / 10.0;
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], g);
        }
        for i in 1..5 {
            let y = rect.top() + rect.height() * i as f32 / 5.0;
            p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], g);
        }
    }
    let y_max = if y_max > 0.0 { y_max } else { 1.0 };
    let to_screen = |age: f64, v: f64| -> Pos2 {
        let x = rect.right() - (age / window) as f32 * rect.width();
        let y = rect.bottom() - ((v / y_max).clamp(0.0, 1.0) as f32) * rect.height();
        pos2(x, y)
    };
    for s in series {
        let pts: Vec<Pos2> = s
            .sensor
            .history
            .iter()
            .filter(|v| now - v[0] <= window + 2.0)
            // Points just past either edge are kept and clipped by the painter, so the line
            // slides in and out instead of piling up at the edges.
            .map(|v| to_screen(now - v[0], v[1]))
            .collect();
        if pts.len() < 2 {
            continue;
        }
        if s.fill {
            let mut m = Mesh::default();
            let c = s.color.gamma_multiply(0.22);
            for w in pts.windows(2) {
                let i = m.vertices.len() as u32;
                m.colored_vertex(w[0], c);
                m.colored_vertex(w[1], c);
                m.colored_vertex(pos2(w[1].x, rect.bottom()), c);
                m.colored_vertex(pos2(w[0].x, rect.bottom()), c);
                m.add_triangle(i, i + 1, i + 2);
                m.add_triangle(i, i + 2, i + 3);
            }
            p.add(Shape::mesh(m));
        }
        p.add(Shape::line(pts, Stroke::new(1.5, s.color)));
    }
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, accent.gamma_multiply(0.75)), StrokeKind::Inside);

    // Hover: a marker line and the values at that moment.
    if let Some(pos) = resp.hover_pos() {
        let age = ((rect.right() - pos.x) / rect.width()) as f64 * window;
        p.line_segment([pos2(pos.x, rect.top()), pos2(pos.x, rect.bottom())], Stroke::new(1.0, ui.visuals().text_color().gamma_multiply(0.5)));
        let lines: Vec<String> = series
            .iter()
            .filter_map(|s| {
                let t = now - age;
                let v = s.sensor.history.iter().min_by(|a, b| (a[0] - t).abs().total_cmp(&(b[0] - t).abs()))?;
                Some(format!("{}: {}", s.sensor.name, s.sensor.unit.format(v[1])))
            })
            .collect();
        if !lines.is_empty() {
            return resp.on_hover_text(format!("{:.0} s ago\n{}", age, lines.join("\n")));
        }
    }
    resp
}

/// A chart with Task Manager labels: title and scale top above, the time span and 0 below.
pub fn labelled(ui: &mut Ui, title: &str, size: Vec2, series: &[Series], now: f64, window: f64, y_max: Option<f64>) {
    let y_max = y_max.unwrap_or_else(|| scale_max(series, now, window));
    let unit = series.first().map(|s| s.sensor.unit);
    let weak = ui.visuals().weak_text_color();
    let font = FontId::proportional(12.0);
    let (head, _) = ui.allocate_exact_size(vec2(size.x, 16.0), Sense::hover());
    let p = ui.painter();
    p.text(head.left_center(), Align2::LEFT_CENTER, title, font.clone(), weak);
    if let Some(u) = unit {
        p.text(head.right_center(), Align2::RIGHT_CENTER, scale_text(u, y_max), font.clone(), weak);
    }
    plot(ui, size, series, now, window, y_max, true);
    let (foot, _) = ui.allocate_exact_size(vec2(size.x, 14.0), Sense::hover());
    let p = ui.painter();
    p.text(foot.left_center(), Align2::LEFT_CENTER, format!("{window:.0} seconds"), FontId::proportional(11.0), weak);
    p.text(foot.right_center(), Align2::RIGHT_CENTER, "0", FontId::proportional(11.0), weak);
    if series.len() > 1 {
        legend(ui, series);
    }
}

pub fn scale_text(u: Unit, v: f64) -> String {
    match u {
        Unit::Percent => "100%".into(),
        _ => u.format(v).replace(".0 ", " "),
    }
}

/// Coloured marks with series names under a chart.
pub fn legend(ui: &mut Ui, series: &[Series]) {
    ui.horizontal_wrapped(|ui| {
        for s in series {
            let (r, _) = ui.allocate_exact_size(vec2(14.0, 3.0), Sense::hover());
            ui.painter().rect_filled(r, 0.0, s.color);
            ui.label(egui::RichText::new(format!("{} {}", s.sensor.name, s.sensor.unit.format(s.sensor.value))).small().weak());
            ui.add_space(8.0);
        }
    });
}

/// A small coloured square whose brightness follows a 0–100 value (per-thread load map).
pub fn heat_cell(ui: &mut Ui, size: f32, value: f64, accent: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let t = (value / 100.0).clamp(0.0, 1.0) as f32;
    let base = ui.visuals().extreme_bg_color;
    ui.painter().rect_filled(rect, 1.0, base.lerp_to_gamma(accent, 0.12 + 0.88 * t));
    rect
}

/// A thin bar showing value/max, under the big numbers of the summary strip.
pub fn bar(ui: &mut Ui, width: f32, frac: f64, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 1.0, ui.visuals().extreme_bg_color);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0) as f32);
    p.rect_filled(fill, 1.0, color);
}
