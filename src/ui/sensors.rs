//! Sensors tab, two views under a summary strip:
//! - Devices, like Task Manager's Performance page: CPU, memory, every disk, network and
//!   GPU in a list with live sparklines; the selected one opens big charts. The CPU shows
//!   one square per thread, arranged by core.
//! - Custom, like OCCT's monitoring: every sensor in a table; each ticked one gets its own
//!   chart tile, or "Combine" puts them on shared charts (one per unit).

use super::chart::{self, Series};
use crate::collect::cpu::Topology;
use crate::sensors::{HISTORY_SECS, Sensor, Shared, Unit};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Ui, UiBuilder, pos2, vec2};
use egui_plot::{Corner, Legend, Line, Plot, PlotPoints};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

#[derive(PartialEq, Clone, Copy)]
enum View {
    Devices,
    Custom,
}

pub struct SensorsUi {
    selected: BTreeSet<String>,
    window_secs: f64,
    view: View,
    device: String,
    combined: bool,
    cpu_name: String,
    /// Dedicated VRAM per adapter name, for the memory chart's scale.
    vram_total: HashMap<String, u64>,
    /// `--page <device key prefix | custom | combined>`: the page to open first.
    start_page: Option<String>,
    /// A sensor another tab pointed at: its id, when its outline appeared, frames scrolled.
    marked: Option<(String, Option<f64>, u8)>,
    /// Where the CSV recording went or why it did not start.
    csv_note: Option<String>,
    /// The alert settings being edited while the Alerts window is open.
    alerts: Option<crate::sensors::alerts::Settings>,
    /// The DPC / ISR window is open; Some(error) when measuring could not start.
    latency_open: bool,
    latency_error: Option<String>,
}

/// Fast lookup of the current sensors by id.
struct Lookup<'a> {
    by_id: HashMap<&'a str, &'a Sensor>,
}

impl<'a> Lookup<'a> {
    fn new(list: &[&'a Sensor]) -> Self {
        Lookup { by_id: list.iter().map(|s| (s.id.as_str(), *s)).collect() }
    }
    fn get(&self, id: &str) -> Option<&'a Sensor> {
        self.by_id.get(id).copied()
    }
    fn v(&self, id: &str) -> Option<f64> {
        self.get(id).map(|s| s.value)
    }
}

struct Device {
    key: String,
    title: String,
    sub: String,
    color: Color32,
    spark: Vec<String>,
    y_max: Option<f64>,
}

fn gb(b: f64) -> String {
    format!("{:.1}", b / 1024f64.powi(3))
}

impl SensorsUi {
    pub fn new() -> Self {
        let adapters = crate::win::adapters();
        let mut selected: BTreeSet<String> = ["cpu.load", "cpu.clock.max", "mem.load"].iter().map(|s| s.to_string()).collect();
        for a in adapters.iter().filter(|a| !a.software) {
            selected.insert(format!("gpu.{}.temp", a.name));
        }
        let cpu_name = crate::win::reg_string(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "CPU".into());
        let vram_total = adapters.into_iter().map(|a| (a.name, a.dedicated_vram)).collect();
        let args: Vec<String> = std::env::args().collect();
        let start_page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).map(|s| s.to_lowercase());
        let view = if start_page.as_deref().is_some_and(|p| p == "custom" || p == "combined") { View::Custom } else { View::Devices };
        let combined = start_page.as_deref() == Some("combined");
        SensorsUi { selected, window_secs: 60.0, view, device: "cpu".into(), combined, cpu_name, vram_total, start_page, marked: None, csv_note: None, alerts: None, latency_open: false, latency_error: None }
    }

    /// Shows one sensor: ticked, charted, and outlined in the table.
    pub fn reveal(&mut self, id: String) {
        self.view = View::Custom;
        self.selected.insert(id.clone());
        self.marked = Some((id, None, 0));
    }

    /// The outline of the marked sensor, with its id.
    fn mark(&mut self, ui: &Ui) -> Option<(String, super::sections::Mark)> {
        let now = ui.input(|i| i.time);
        let (id, since, frames) = self.marked.as_mut()?;
        let strength = super::mark_strength(now - *since.get_or_insert(now));
        if strength <= 0.0 {
            self.marked = None;
            return None;
        }
        let m = super::sections::Mark { target: super::sections::Target::Section(id.clone()), strength, scroll: *frames < 4 };
        *frames = frames.saturating_add(1);
        Some((id.clone(), m))
    }

    pub fn show(&mut self, ui: &mut Ui, store: &Shared, filter: &str, topo: &Topology) {
        // Copy what we need, so the sampler is not blocked while the UI draws.
        let (all, notes, clock, now, interval) = {
            let st = store.lock().unwrap();
            (st.snapshot.clone(), st.notes.clone(), st.now(), st.last_sample, st.interval)
        };
        // Charts run one interval behind the newest sample and move with the clock in between,
        // so they glide like Task Manager's instead of jumping once per sample. Clamped to the
        // samples we have: a late sample makes them wait, never run ahead and jump back.
        let iv = interval.as_secs_f64();
        let now = (clock - iv).clamp(now - iv, now);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(11));
        // Drop sensors that stopped reporting (process exited, device removed).
        let sensors: Vec<&Sensor> = all.iter().filter(|s| clock - s.last_t <= 10.0 + interval.as_secs_f64() * 3.0).collect();
        let l = Lookup::new(&sensors);

        self.toolbar(ui, store, interval);
        // What holds performance back right now.
        let lim = crate::sensors::limiter::verdict(&all);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Limited by:").strong());
            match &lim {
                Some(v) if v.warn => {
                    ui.colored_label(ui.visuals().warn_fg_color, &v.text);
                }
                Some(v) => {
                    ui.label(&v.text);
                }
                None => {
                    ui.label(RichText::new("nothing: the PC is not under heavy load").weak());
                }
            }
        })
        .response
        .on_hover_text("From the sensors: CPU power and current limits (PPT, TDC, EDC) and temperature limit, GPU power limit and temperature, and whether the GPU waits for the CPU (one CPU thread near 100 % while the GPU is not fully busy).");
        for n in &notes {
            ui.label(RichText::new(n).italics().weak());
        }
        self.summary(ui, &l, topo);
        ui.add_space(4.0);
        match self.view {
            View::Devices => self.devices_view(ui, &l, &sensors, now, topo),
            View::Custom => self.custom_view(ui, &sensors, now, filter),
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, store: &Shared, interval: Duration) {
        // Wraps onto a second line on narrow windows.
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.view, View::Devices, "Devices");
            ui.selectable_value(&mut self.view, View::Custom, "Custom sensors");
            ui.separator();
            ui.label("Update every");
            let mut ms = interval.as_millis() as u64;
            egui::ComboBox::from_id_salt("interval").selected_text(format!("{ms} ms")).show_ui(ui, |ui| {
                for v in [250u64, 500, 1000, 2000, 5000] {
                    ui.selectable_value(&mut ms, v, format!("{v} ms"));
                }
            });
            if ms != interval.as_millis() as u64 {
                store.lock().unwrap().interval = Duration::from_millis(ms);
            }
            ui.label("Chart window");
            egui::ComboBox::from_id_salt("window").selected_text(format!("{} s", self.window_secs)).show_ui(ui, |ui| {
                for v in [30.0, 60.0, 120.0, 300.0, HISTORY_SECS] {
                    ui.selectable_value(&mut self.window_secs, v, format!("{v} s"));
                }
            });
            if ui.button("Reset min/max/avg").clicked() {
                store.lock().unwrap().reset_stats();
            }
            ui.separator();
            match crate::sensors::csvlog::status() {
                Some((path, rows, secs)) => {
                    if ui.button(RichText::new("⏹ Stop recording").color(egui::Color32::from_rgb(230, 90, 80))).clicked() {
                        crate::sensors::csvlog::stop();
                        self.csv_note = Some(format!("Saved {}", path.display()));
                    }
                    ui.label(RichText::new(format!("recording: {rows} rows, {}:{:02}", secs / 60, secs % 60)).weak())
                        .on_hover_text(path.display().to_string());
                }
                None => {
                    if ui
                        .button("⏺ Record CSV")
                        .on_hover_text("Writes every sensor once per sample to a CSV file in Documents › PC Info reports (opens in Excel). Keeps recording while PC Info is in the tray.")
                        .clicked()
                    {
                        let sensors = store.lock().unwrap().sensors.clone();
                        self.csv_note = Some(match crate::sensors::csvlog::start(&sensors) {
                            Ok(p) => format!("Recording to {}", p.display()),
                            Err(e) => format!("Could not start recording: {e}"),
                        });
                    }
                }
            }
            ui.separator();
            if ui.button("🔔 Alerts…").on_hover_text("Windows notifications when a temperature or load stays past a limit.").clicked() {
                self.alerts = match self.alerts {
                    Some(_) => None,
                    None => Some(crate::sensors::alerts::settings()),
                };
            }
            let mut ps = crate::sensors::ping::settings();
            if ui
                .checkbox(&mut ps.internet, format!("Ping {}", ps.host))
                .on_hover_text("Also ping an internet host once a second (the router is always pinged): latency, jitter and packet loss show under Network latency.")
                .changed()
            {
                crate::sensors::ping::set_settings(ps);
            }
            let label = if crate::latency::running() { "⏱ DPC latency (measuring)" } else { "⏱ DPC latency…" };
            if ui
                .button(label)
                .on_hover_text("Which drivers hold the CPU too long in DPCs and interrupts (the cause of audio crackle and micro-stutter), like LatencyMon. Needs administrator rights.")
                .clicked()
            {
                self.latency_open = !self.latency_open;
            }
            if let Some(n) = &self.csv_note {
                ui.label(RichText::new(n).weak().small());
            }
        });
        self.alerts_window(ui.ctx());
        self.latency_window(ui.ctx());
    }

    fn latency_window(&mut self, ctx: &egui::Context) {
        use crate::latency;
        if !self.latency_open {
            return;
        }
        let mut open = true;
        egui::Window::new("DPC / ISR latency").open(&mut open).default_width(620.0).show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Drivers run deferred procedure calls (DPCs) and interrupt routines (ISRs) ahead of every program. One that takes too long                      delays audio, input and frames on that CPU. Under 500 µs is fine, over 2000 µs causes drop-outs.                      Measure while the problem happens (game, music, network load).",
                )
                .weak(),
            );
            ui.horizontal(|ui| {
                if latency::running() {
                    if ui.button("⏹ Stop").clicked() {
                        latency::stop();
                    }
                    ui.label(RichText::new("measuring; the longest values also show as sensors (DPC / ISR latency)").weak());
                } else if ui.button("▶ Start measuring").clicked() {
                    self.latency_error = latency::start().err();
                }
            });
            if let Some(e) = &self.latency_error {
                ui.colored_label(ui.visuals().warn_fg_color, e);
            }
            let top = latency::top(15);
            if top.is_empty() {
                return;
            }
            ui.add_space(6.0);
            egui::Grid::new("latency-top").num_columns(6).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                for h in ["Driver", "Kind", "Longest", "Average", "Calls", "Total"] {
                    ui.label(RichText::new(h).weak().small());
                }
                ui.end_row();
                for d in &top {
                    ui.label(&d.driver);
                    ui.label(match d.kind {
                        latency::Kind::Dpc => "DPC",
                        latency::Kind::Isr => "ISR",
                    });
                    let c = match latency::rating(d.max_us) {
                        crate::model::Level::Good => egui::Color32::from_rgb(110, 200, 120),
                        crate::model::Level::Warn => ui.visuals().warn_fg_color,
                        _ => egui::Color32::from_rgb(230, 90, 80),
                    };
                    ui.colored_label(c, format!("{:.0} µs", d.max_us));
                    ui.label(format!("{:.1} µs", d.avg_us));
                    ui.label(d.count.to_string());
                    ui.label(format!("{:.1} ms", d.total_ms));
                    ui.end_row();
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        });
        if !open {
            self.latency_open = false;
        }
    }

    fn alerts_window(&mut self, ctx: &egui::Context) {
        use crate::sensors::alerts::{self, RULES};
        let Some(edit) = &mut self.alerts else { return };
        let mut open = true;
        let mut changed = false;
        egui::Window::new("Alerts").open(&mut open).resizable(false).collapsible(false).show(ctx, |ui| {
            ui.label(RichText::new("A notification from the tray icon when a sensor stays past its limit (at most once per 10 minutes each). Works while PC Info runs, also hidden in the tray.").weak());
            ui.add_space(6.0);
            egui::Grid::new("alert-rules").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
                for h in ["", "Sensor", "Limit", "For"] {
                    ui.label(RichText::new(h).weak().small());
                }
                ui.end_row();
                for r in &RULES {
                    let mut s = edit.get(r);
                    let before = s;
                    ui.checkbox(&mut s.on, "");
                    ui.label(r.label);
                    ui.horizontal(|ui| {
                        ui.label(if r.above { "above" } else { "below" });
                        ui.add(egui::DragValue::new(&mut s.limit).range(0.0..=150.0).speed(1.0).suffix(format!(" {}", r.unit)));
                    });
                    ui.add(egui::DragValue::new(&mut s.secs).range(0..=600).suffix(" s"));
                    if s != before {
                        edit.0.insert(r.key.to_string(), s);
                        changed = true;
                    }
                    ui.end_row();
                }
            });
            let recent = alerts::recent();
            if !recent.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Latest").strong());
                for (t, text) in recent.iter().rev().take(8) {
                    ui.label(RichText::new(format!("{t}  {text}")).small());
                }
            }
        });
        if changed {
            alerts::set_settings(edit.clone());
        }
        if !open {
            self.alerts = None;
        }
    }

    // -----------------------------------------------------------------------
    // Summary strip

    fn summary(&self, ui: &mut Ui, l: &Lookup, topo: &Topology) {
        egui::Frame::new().fill(ui.visuals().faint_bg_color).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| {
            // Wraps the device groups onto new lines on narrow windows instead of overflowing.
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                // CPU
                summary_group(ui, 0, |ui| {
                    ui.add(egui::Label::new(RichText::new(&self.cpu_name).strong()).extend());
                    ui.horizontal(|ui| {
                        chip(ui, "Load", l.get("cpu.load"), 100.0, chart::CPU);
                        chip(ui, "Temperature", l.get("cpu.temp"), 100.0, chart::CPU);
                        chip(ui, "Power", l.get("cpu.power"), 0.0, chart::CPU);
                        chip(ui, "Fastest thread", l.get("cpu.clock.max"), 0.0, chart::CPU);
                        chip(ui, "Average clock", l.get("cpu.clock.avg"), 0.0, chart::CPU);
                        heat_map(ui, l, topo);
                    });
                });
                // Memory
                summary_group(ui, 1, |ui| {
                    ui.label(RichText::new("Memory").strong());
                    ui.horizontal(|ui| {
                        if let (Some(u), Some(t)) = (l.v("mem.used"), l.v("mem.total")) {
                            value_chip(ui, "In use", format!("{} / {} GB", gb(u), gb(t)), u / t, chart::MEMORY);
                        }
                        chip(ui, "Load", l.get("mem.load"), 100.0, chart::MEMORY);
                    });
                });
                // GPUs
                for (i, g) in gpu_groups(l).into_iter().enumerate() {
                    summary_group(ui, 2 + i, |ui| {
                        ui.add(egui::Label::new(RichText::new(&g).strong()).extend());
                        ui.horizontal(|ui| {
                            let id = |k: &str| format!("gpu.{g}.{k}");
                            chip(ui, "Temperature", l.get(&id("temp")), 100.0, chart::GPU);
                            chip(ui, "Hotspot", l.get(&id("hotspot")), 110.0, chart::GPU);
                            chip(ui, "Board power", l.get(&id("tbp")).or_else(|| l.get(&id("power"))), 0.0, chart::GPU);
                            chip(ui, "Load", l.get(&id("load")), 100.0, chart::GPU);
                            chip(ui, "Clock", l.get(&id("clock")), 0.0, chart::GPU);
                            if let Some(v) = l.v(&id("vram")) {
                                let total = self.vram_total.get(&g).copied().unwrap_or(0) as f64;
                                let frac = if total > 0.0 { v / total } else { 0.0 };
                                value_chip(ui, "VRAM", format!("{} GB", gb(v)), frac, chart::GPU);
                            }
                        });
                    });
                }
            });
        });
    }

    // -----------------------------------------------------------------------
    // Devices view

    fn device_list(&self, l: &Lookup, sensors: &[&Sensor]) -> Vec<Device> {
        let mut out = Vec::new();
        if let Some(load) = l.v("cpu.load") {
            let ghz = l.v("cpu.clock.max").map(|c| format!("  {:.2} GHz", c / 1000.0)).unwrap_or_default();
            out.push(Device {
                key: "cpu".into(),
                title: "CPU".into(),
                sub: format!("{load:.0}%{ghz}"),
                color: chart::CPU,
                spark: vec!["cpu.load".into()],
                y_max: Some(100.0),
            });
        }
        if let (Some(u), Some(t)) = (l.v("mem.used"), l.v("mem.total")) {
            out.push(Device {
                key: "mem".into(),
                title: "Memory".into(),
                sub: format!("{}/{} GB ({:.0}%)", gb(u), gb(t), u / t * 100.0),
                color: chart::MEMORY,
                spark: vec!["mem.used".into()],
                y_max: Some(t),
            });
        }
        // Disks: "disk.<instance>.active", instance "0 C:".
        let mut disks: Vec<(String, String)> = sensors
            .iter()
            .filter_map(|s| s.id.strip_prefix("disk.").and_then(|r| r.strip_suffix(".active")).map(|inst| (inst.to_string(), s.name.trim_end_matches(" active time").to_string())))
            .collect();
        disks.sort();
        for (inst, title) in disks {
            let n = inst.split(' ').next().unwrap_or_default();
            let model = l.get(&format!("disk.{n}.temp")).and_then(|s| s.name.split_once(": ").map(|(_, m)| m.to_string())).unwrap_or_default();
            let act = l.v(&format!("disk.{inst}.active")).unwrap_or(0.0);
            out.push(Device {
                key: format!("disk:{inst}"),
                title,
                sub: format!("{model}\n{act:.0}%"),
                color: chart::DISK,
                spark: vec![format!("disk.{inst}.active")],
                y_max: Some(100.0),
            });
        }
        // Network adapters that carried traffic.
        for s in sensors.iter().filter(|s| s.id.starts_with("net.") && s.id.ends_with(".rx") && s.unit == crate::sensors::Unit::BytesPerSec) {
            let inst = &s.id[4..s.id.len() - 3];
            let tx = l.v(&format!("net.{inst}.tx")).unwrap_or(0.0);
            let short: String = inst.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
            out.push(Device {
                key: format!("net:{inst}"),
                title: short,
                sub: format!("S: {}  R: {}", Unit::BytesPerSec.format(tx), Unit::BytesPerSec.format(s.value)),
                color: chart::NET,
                spark: vec![s.id.clone(), format!("net.{inst}.tx")],
                y_max: None,
            });
        }
        for (i, g) in gpu_groups(l).into_iter().enumerate() {
            let load = l.v(&format!("gpu.{g}.load")).unwrap_or(0.0);
            let temp = l.v(&format!("gpu.{g}.temp")).map(|t| format!(" ({t:.0} °C)")).unwrap_or_default();
            out.push(Device {
                key: format!("gpu:{g}"),
                title: format!("GPU {i}"),
                sub: format!("{g}\n{load:.0}%{temp}"),
                color: chart::GPU,
                spark: vec![format!("gpu.{g}.load")],
                y_max: Some(100.0),
            });
        }
        out
    }

    fn devices_view(&mut self, ui: &mut Ui, l: &Lookup, sensors: &[&Sensor], now: f64, topo: &Topology) {
        let devices = self.device_list(l, sensors);
        // Devices appear as their first samples arrive, so keep the wish until it matches.
        if let Some(want) = &self.start_page
            && let Some(d) = devices.iter().find(|d| d.key.to_lowercase().starts_with(want.as_str()))
        {
            self.device = d.key.clone();
            self.start_page = None;
        }
        if !devices.iter().any(|d| d.key == self.device)
            && let Some(d) = devices.first()
        {
            self.device = d.key.clone();
        }
        egui::Panel::left("device-list").resizable(false).exact_size(260.0).show(ui, |ui| {
            super::smooth::vertical(ui, "device-list-scroll", true, |ui| {
                for d in &devices {
                    if self.device_card(ui, d, l, now) {
                        self.device = d.key.clone();
                    }
                }
            });
        });
        super::smooth::vertical(ui, "device-page", false, |ui| {
            ui.add_space(4.0);
            let key = self.device.clone();
            match key.split_once(':') {
                None if key == "cpu" => self.cpu_page(ui, l, now, topo),
                None if key == "mem" => self.memory_page(ui, l, now),
                Some(("disk", inst)) => self.disk_page(ui, l, now, inst),
                Some(("net", inst)) => self.net_page(ui, l, now, inst),
                Some(("gpu", g)) => self.gpu_page(ui, l, sensors, now, g),
                _ => {}
            }
        });
    }

    /// One entry of the device list: sparkline, name and current values. Returns true when clicked.
    fn device_card(&self, ui: &mut Ui, d: &Device, l: &Lookup, now: f64) -> bool {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 64.0), Sense::click());
        let selected = d.key == self.device;
        if selected {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill.gamma_multiply(0.45));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let spark = Rect::from_min_size(rect.min + vec2(6.0, 8.0), vec2(78.0, 48.0));
        let series: Vec<Series> = d.spark.iter().enumerate().filter_map(|(i, id)| l.get(id).map(|s| if i == 0 { Series::fill(s, d.color) } else { Series::line(s, chart::SECOND) })).collect();
        let y_max = d.y_max.unwrap_or_else(|| chart::scale_max(&series, now, 60.0));
        ui.scope_builder(UiBuilder::new().max_rect(spark), |ui| {
            chart::plot(ui, spark.size(), &series, now, 60.0, y_max, false);
        });
        let p = ui.painter();
        let x = spark.right() + 10.0;
        p.text(pos2(x, rect.top() + 8.0), Align2::LEFT_TOP, &d.title, FontId::proportional(16.0), ui.visuals().strong_text_color());
        for (i, line) in d.sub.lines().enumerate() {
            p.text(pos2(x, rect.top() + 29.0 + i as f32 * 15.0), Align2::LEFT_TOP, line, FontId::proportional(12.5), ui.visuals().weak_text_color());
        }
        resp.clicked()
    }

    fn cpu_page(&self, ui: &mut Ui, l: &Lookup, now: f64, topo: &Topology) {
        page_header(ui, "CPU", &self.cpu_name);
        let w = ui.available_width() - 8.0;
        let win = self.window_secs;
        if let Some(s) = l.get("cpu.load") {
            chart::labelled(ui, "% Utilization", vec2(w, 190.0), &[Series::fill(s, chart::CPU)], now, win, Some(100.0));
        }
        let clocks: Vec<Series> = [("cpu.clock.max", chart::CPU, true), ("cpu.clock.avg", chart::SECOND, false)]
            .iter()
            .filter_map(|(id, c, f)| l.get(id).map(|s| Series { sensor: s, color: *c, fill: *f }))
            .collect();
        if !clocks.is_empty() {
            ui.add_space(6.0);
            chart::labelled(ui, "Effective clock", vec2(w, 110.0), &clocks, now, win, None);
        }
        let mut temps: Vec<Series> = l.get("cpu.temp").map(|s| Series { sensor: s, color: chart::CPU, fill: true }).into_iter().collect();
        temps.extend((0..8).filter_map(|n| l.get(&format!("cpu.temp.ccd{n}"))).map(|s| Series { sensor: s, color: chart::SECOND, fill: false }));
        // Intel: the hottest core next to the package.
        temps.extend(l.get("cpu.temp.cores").map(|s| Series { sensor: s, color: chart::SECOND, fill: false }));
        if !temps.is_empty() {
            ui.add_space(6.0);
            chart::labelled(ui, "Temperature", vec2(w, 110.0), &temps, now, win, Some(100.0));
        }
        if let Some(s) = l.get("cpu.power") {
            ui.add_space(6.0);
            chart::labelled(ui, "Package power", vec2(w, 110.0), &[Series::fill(s, chart::CPU)], now, win, None);
        }

        ui.add_space(10.0);
        ui.label(RichText::new("Threads").strong());
        ui.label(RichText::new("One square per thread, one column per core: load over time, load now and effective clock.").small().weak());
        let cols = topo.cores.len().max(1);
        let rows = topo.cores.iter().map(|c| c.len()).max().unwrap_or(1);
        let gap = 6.0;
        let cell_w = ((w - gap * (cols as f32 - 1.0)) / cols as f32).clamp(70.0, 220.0);
        let cell = vec2(cell_w, (cell_w * 0.62).clamp(52.0, 96.0));
        egui::Grid::new("cpu-threads").spacing([gap, gap]).show(ui, |ui| {
            for row in 0..rows {
                for (core, threads) in topo.cores.iter().enumerate() {
                    match threads.get(row) {
                        Some(&t) => thread_cell(ui, l, t, core, topo.kind(core), cell, now, win),
                        None => {
                            ui.allocate_exact_size(cell, Sense::hover());
                        }
                    }
                }
                ui.end_row();
            }
        });

        ui.add_space(10.0);
        let mut items = vec![];
        if let Some(v) = l.v("cpu.load") {
            items.push(("Utilization", format!("{v:.0}%")));
        }
        if let Some(v) = l.v("cpu.clock.avg") {
            items.push(("Effective clock (average)", format!("{:.2} GHz", v / 1000.0)));
        }
        if let Some(v) = l.v("cpu.clock.max") {
            items.push(("Fastest thread", format!("{:.2} GHz", v / 1000.0)));
        }
        if let Some(v) = l.v("cpu.temp") {
            items.push(("Temperature (Tctl)", format!("{v:.1} °C")));
        }
        if let Some(v) = l.v("cpu.power") {
            items.push(("Package power", format!("{v:.1} W")));
        }
        let threads: usize = topo.cores.iter().map(|c| c.len()).sum();
        items.push(("Cores / threads", format!("{} / {threads}", topo.cores.len())));
        stats(ui, &items);
        if l.get("cpu.temp").is_none() {
            ui.label(
                RichText::new("CPU temperature and package power need the free PawnIO driver (pawnio.eu) and PC Info running as administrator.")
                    .small()
                    .weak(),
            );
        }
    }

    fn memory_page(&self, ui: &mut Ui, l: &Lookup, now: f64) {
        let total = l.v("mem.total").unwrap_or(0.0);
        page_header(ui, "Memory", &format!("{} GB usable", gb(total)));
        let w = ui.available_width() - 8.0;
        if let Some(s) = l.get("mem.used") {
            chart::labelled(ui, "Memory usage", vec2(w, 190.0), &[Series::fill(s, chart::MEMORY)], now, self.window_secs, Some(total.max(1.0)));
        }
        if let Some(s) = l.get("mem.commit") {
            ui.add_space(6.0);
            chart::labelled(ui, "Committed (RAM + page file)", vec2(w, 110.0), &[Series::fill(s, chart::MEMORY)], now, self.window_secs, None);
        }
        ui.add_space(10.0);
        let mut items = vec![];
        if let Some(u) = l.v("mem.used") {
            items.push(("In use", format!("{} GB", gb(u))));
            items.push(("Available", format!("{} GB", gb(total - u))));
        }
        if let Some(v) = l.v("mem.load") {
            items.push(("Load", format!("{v:.0}%")));
        }
        if let Some(v) = l.v("mem.commit") {
            items.push(("Committed", format!("{} GB", gb(v))));
        }
        stats(ui, &items);
    }

    fn disk_page(&self, ui: &mut Ui, l: &Lookup, now: f64, inst: &str) {
        let n = inst.split(' ').next().unwrap_or_default();
        let temp = l.get(&format!("disk.{n}.temp"));
        let model = temp.and_then(|s| s.name.split_once(": ").map(|(_, m)| m.to_string())).unwrap_or_default();
        let title = l.get(&format!("disk.{inst}.active")).map(|s| s.name.trim_end_matches(" active time").to_string()).unwrap_or_default();
        page_header(ui, &title, &model);
        let w = ui.available_width() - 8.0;
        let win = self.window_secs;
        if let Some(s) = l.get(&format!("disk.{inst}.active")) {
            chart::labelled(ui, "Active time", vec2(w, 170.0), &[Series::fill(s, chart::DISK)], now, win, Some(100.0));
        }
        let rate: Vec<Series> = [(format!("disk.{inst}.read"), chart::DISK, true), (format!("disk.{inst}.write"), chart::SECOND, false)]
            .iter()
            .filter_map(|(id, c, f)| l.get(id).map(|s| Series { sensor: s, color: *c, fill: *f }))
            .collect();
        if !rate.is_empty() {
            ui.add_space(6.0);
            chart::labelled(ui, "Transfer rate", vec2(w, 130.0), &rate, now, win, None);
        }
        if let Some(t) = temp {
            ui.add_space(6.0);
            chart::labelled(ui, "Temperature", vec2(w, 90.0), &[Series::fill(t, chart::unit_color(Unit::Celsius))], now, win, None);
        }
        ui.add_space(10.0);
        let mut items = vec![];
        for (label, id) in [("Active time", "active"), ("Read speed", "read"), ("Write speed", "write")] {
            if let Some(s) = l.get(&format!("disk.{inst}.{id}")) {
                items.push((label, s.unit.format(s.value)));
            }
        }
        if let Some(t) = temp {
            items.push(("Temperature", t.unit.format(t.value)));
        }
        stats(ui, &items);
    }

    fn net_page(&self, ui: &mut Ui, l: &Lookup, now: f64, inst: &str) {
        page_header(ui, "Network", inst);
        let w = ui.available_width() - 8.0;
        let series: Vec<Series> = [(format!("net.{inst}.rx"), chart::NET, true), (format!("net.{inst}.tx"), chart::SECOND, false)]
            .iter()
            .filter_map(|(id, c, f)| l.get(id).map(|s| Series { sensor: s, color: *c, fill: *f }))
            .collect();
        chart::labelled(ui, "Throughput", vec2(w, 190.0), &series, now, self.window_secs, None);
        ui.add_space(10.0);
        let mut items = vec![];
        if let Some(v) = l.v(&format!("net.{inst}.rx")) {
            items.push(("Receive", Unit::BytesPerSec.format(v)));
        }
        if let Some(v) = l.v(&format!("net.{inst}.tx")) {
            items.push(("Send", Unit::BytesPerSec.format(v)));
        }
        stats(ui, &items);
    }

    fn gpu_page(&self, ui: &mut Ui, l: &Lookup, sensors: &[&Sensor], now: f64, g: &str) {
        page_header(ui, "GPU", g);
        let w = ui.available_width() - 8.0;
        let win = self.window_secs;
        let id = |k: &str| format!("gpu.{g}.{k}");

        // Engines, Task Manager order: 3D, Copy, Compute, Video.
        let prefix = format!("gpu.{g}.engine.");
        let rank = |n: &str| ["3D", "Copy", "Compute", "Video"].iter().position(|k| n.starts_with(k)).unwrap_or(9);
        let mut engines: Vec<&Sensor> = sensors.iter().copied().filter(|s| s.id.starts_with(&prefix)).collect();
        engines.sort_by_key(|s| (rank(&s.id[prefix.len()..]), s.id.clone()));
        let half = (w - 12.0) / 2.0;
        for pair in engines.chunks(2).take(2) {
            ui.horizontal(|ui| {
                for s in pair {
                    ui.vertical(|ui| {
                        let name = s.name.trim_start_matches("Engine: ");
                        chart::labelled(ui, &format!("{name}  {:.0}%", s.value), vec2(half, 100.0), &[Series::fill(s, chart::GPU)], now, win, Some(100.0));
                    });
                }
            });
            ui.add_space(4.0);
        }
        let vram_total = self.vram_total.get(g).copied().unwrap_or(0) as f64;
        if let Some(s) = l.get(&id("vram")) {
            chart::labelled(ui, "Dedicated GPU memory", vec2(w, 90.0), &[Series::fill(s, chart::GPU)], now, win, (vram_total > 0.0).then_some(vram_total));
        }
        if let Some(s) = l.get(&id("shared")) {
            ui.add_space(4.0);
            chart::labelled(ui, "Shared GPU memory", vec2(w, 70.0), &[Series::fill(s, chart::GPU)], now, win, None);
        }

        // Driver telemetry (ADLX), two charts per row.
        let groups: Vec<(&str, Vec<Series>)> = vec![
            ("Clocks", [("clock", chart::GPU, true), ("memclock", chart::SECOND, false)].iter().filter_map(|(k, c, f)| l.get(&id(k)).map(|s| Series { sensor: s, color: *c, fill: *f })).collect()),
            (
                "Temperatures",
                [("temp", chart::GPU, true), ("hotspot", chart::SECOND, false), ("memtemp", chart::THIRD, false)]
                    .iter()
                    .filter_map(|(k, c, f)| l.get(&id(k)).map(|s| Series { sensor: s, color: *c, fill: *f }))
                    .collect(),
            ),
            ("Board power", [("tbp", chart::GPU, true), ("power", chart::SECOND, false)].iter().filter_map(|(k, c, f)| l.get(&id(k)).map(|s| Series { sensor: s, color: *c, fill: *f })).collect()),
            ("Fan", [("fan", chart::GPU, true)].iter().filter_map(|(k, c, f)| l.get(&id(k)).map(|s| Series { sensor: s, color: *c, fill: *f })).collect()),
        ];
        let groups: Vec<_> = groups.into_iter().filter(|(_, s)| !s.is_empty()).collect();
        if !groups.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new("From the AMD driver").strong());
        }
        for pair in groups.chunks(2) {
            ui.horizontal(|ui| {
                for (title, series) in pair {
                    ui.vertical(|ui| chart::labelled(ui, title, vec2(half, 110.0), series, now, win, None));
                }
            });
            ui.add_space(4.0);
        }

        ui.add_space(10.0);
        let mut items = vec![];
        if let Some(v) = l.v(&id("load")) {
            items.push(("Utilization", format!("{v:.0}%")));
        }
        if let Some(v) = l.v(&id("vram")) {
            items.push(("Dedicated memory", if vram_total > 0.0 { format!("{} / {} GB", gb(v), gb(vram_total)) } else { format!("{} GB", gb(v)) }));
        }
        for (label, k) in [
            ("Temperature", "temp"),
            ("Hotspot", "hotspot"),
            ("Board power", "tbp"),
            ("Core clock", "clock"),
            ("Memory clock", "memclock"),
            ("Core voltage", "voltage"),
            ("Fan", "fan"),
        ] {
            if let Some(s) = l.get(&id(k)) {
                items.push((label, s.unit.format(s.value)));
            }
        }
        stats(ui, &items);
    }

    // -----------------------------------------------------------------------
    // Custom view

    fn custom_view(&mut self, ui: &mut Ui, sensors: &[&Sensor], now: f64, filter: &str) {
        egui::Panel::left("sensor-table").resizable(true).default_size(480.0).min_size(320.0).show(ui, |ui| {
            self.sensor_table(ui, sensors, filter);
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.combined, "Combine: one chart per unit");
            if ui.button("Clear selection").clicked() {
                self.selected.clear();
            }
        });
        let charted: Vec<&Sensor> = sensors.iter().copied().filter(|s| self.selected.contains(&s.id)).collect();
        super::smooth::vertical(ui, "tiles", false, |ui| {
            if charted.is_empty() {
                ui.label(RichText::new("Tick sensors in the table: each one gets its own chart here.").weak());
            } else if self.combined {
                self.combined_charts(ui, &charted, now);
            } else {
                let w = ui.available_width() - 4.0;
                let gap = 8.0;
                let cols = ((w + gap) / 330.0).floor().max(1.0);
                let tile_w = (w - gap * (cols - 1.0)) / cols;
                let mut remove = None;
                for row in charted.chunks(cols as usize) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for s in row {
                            ui.allocate_ui_with_layout(vec2(tile_w, 190.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                if self.tile(ui, s, now, tile_w) {
                                    remove = Some(s.id.clone());
                                }
                            });
                        }
                    });
                    ui.add_space(gap);
                }
                if let Some(id) = remove {
                    self.selected.remove(&id);
                }
            }
        });
    }

    fn sensor_table(&mut self, ui: &mut Ui, sensors: &[&Sensor], filter: &str) {
        let mut groups: BTreeMap<&str, Vec<&Sensor>> = BTreeMap::new();
        for s in sensors {
            if s.id == "mem.total" {
                continue;
            }
            if !filter.is_empty() && !s.name.to_lowercase().contains(filter) && !s.group.to_lowercase().contains(filter) {
                continue;
            }
            groups.entry(&s.group).or_default().push(s);
        }
        let mark = self.mark(ui);
        super::smooth::vertical(ui, "sensors", false, |ui| {
            for (group, mut list) in groups {
                list.sort_by(|a, b| natural_key(&a.name).cmp(&natural_key(&b.name)));
                let many = list.len() > 12;
                if mark.as_ref().is_some_and(|(id, m)| m.scroll && list.iter().any(|s| s.id == *id)) {
                    super::theme::open_section(ui, group);
                }
                super::theme::collapsing(ui, group, group, !many || !filter.is_empty(), |ui| {
                    egui::Grid::new(format!("g/{group}")).num_columns(5).striped(true).spacing([14.0, 3.0]).show(ui, |ui| {
                        ui.label("");
                        for h in ["Current", "Min", "Max", "Average"] {
                            ui.label(RichText::new(h).weak());
                        }
                        ui.end_row();
                        for s in list {
                            let mut on = self.selected.contains(&s.id);
                            let tick = ui.checkbox(&mut on, &s.name);
                            if let Some((_, m)) = mark.as_ref().filter(|(id, _)| *id == s.id) {
                                m.paint(ui, tick.rect.expand2(vec2(4.0, 2.0)));
                            }
                            if tick.changed() {
                                if on {
                                    self.selected.insert(s.id.clone());
                                } else {
                                    self.selected.remove(&s.id);
                                }
                            }
                            ui.label(RichText::new(s.unit.format(s.value)).monospace().strong());
                            ui.label(RichText::new(s.unit.format(s.min)).monospace());
                            ui.label(RichText::new(s.unit.format(s.max)).monospace());
                            ui.label(RichText::new(s.unit.format(s.avg())).monospace());
                            ui.end_row();
                        }
                    });
                });
            }
        });
    }

    /// One sensor's chart tile: coloured header with name and value, chart, min/avg/max.
    /// Returns true when its × was clicked.
    fn tile(&self, ui: &mut Ui, s: &Sensor, now: f64, w: f32) -> bool {
        let color = chart::unit_color(s.unit);
        let (head, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
        let p = ui.painter_at(head);
        p.rect_filled(head, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, color);
        let white = Color32::WHITE;
        p.text(head.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, format!("{} · {}", s.group, s.name), FontId::proportional(12.5), white);
        p.rect_filled(Rect::from_min_max(pos2(head.right() - 120.0, head.top()), head.max), CornerRadius { nw: 0, ne: 3, sw: 0, se: 0 }, color);
        p.text(head.right_center() - vec2(22.0, 0.0), Align2::RIGHT_CENTER, s.unit.format(s.value), FontId::monospace(12.5), white);
        let close = Rect::from_min_max(pos2(head.right() - 18.0, head.top()), head.max);
        p.text(close.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), white);
        let removed = resp.clicked() && resp.interact_pointer_pos().is_some_and(|q| close.contains(q));

        let series = [Series::fill(s, color)];
        let y_max = chart::scale_max(&series, now, self.window_secs);
        let r = chart::plot(ui, vec2(w, 140.0), &series, now, self.window_secs, y_max, true);
        let p = ui.painter_at(r.rect);
        let weak = ui.visuals().weak_text_color();
        p.text(r.rect.left_top() + vec2(4.0, 2.0), Align2::LEFT_TOP, chart::scale_text(s.unit, y_max), FontId::proportional(11.0), weak);
        p.text(r.rect.left_bottom() + vec2(4.0, -2.0), Align2::LEFT_BOTTOM, "0", FontId::proportional(11.0), weak);
        ui.label(
            RichText::new(format!("min {}   avg {}   max {}", s.unit.format(s.min), s.unit.format(s.avg()), s.unit.format(s.max)))
                .small()
                .weak(),
        );
        removed
    }

    /// One chart per unit, so MHz and % never share an axis.
    fn combined_charts(&self, ui: &mut Ui, charted: &[&Sensor], now: f64) {
        let mut by_unit: BTreeMap<Unit, Vec<&Sensor>> = BTreeMap::new();
        for s in charted {
            by_unit.entry(s.unit).or_default().push(s);
        }
        for (unit, list) in by_unit {
            // Headroom above the highest value, so the newest points never hide under the frame.
            let top = list.iter().flat_map(|s| s.history.iter().map(|v| v[1])).fold(0.0f64, f64::max);
            let mut plot = Plot::new(format!("plot/{unit:?}"))
                .height(200.0)
                // Newest data is on the right, so keep the legend on the left.
                .legend(Legend::default().position(Corner::LeftTop))
                .include_y(top * 1.15)
                .y_axis_label(unit.label())
                .include_x(-self.window_secs)
                .include_x(0.0)
                .include_y(0.0)
                .allow_scroll(false)
                .x_axis_formatter(|m, _| format!("{:.0} s", m.value))
                .y_axis_formatter(move |m, _| match unit {
                    Unit::Bytes | Unit::BytesPerSec => unit.format(m.value),
                    _ => format!("{:.0}", m.value),
                });
            if unit == Unit::Percent {
                plot = plot.include_y(100.0);
            }
            plot.show(ui, |p| {
                for s in list {
                    let pts: Vec<[f64; 2]> = s.history.iter().filter(|v| now - v[0] <= self.window_secs).map(|v| [v[0] - now, v[1]]).collect();
                    p.line(Line::new(format!("{} — {}", s.group, s.name), PlotPoints::from(pts)));
                }
            });
            ui.add_space(6.0);
        }
    }
}

// ---------------------------------------------------------------------------
// Small pieces

/// GPU sensor groups (adapter names), in the order they appear.
fn gpu_groups(l: &Lookup) -> Vec<String> {
    let mut out: Vec<String> = l
        .by_id
        .keys()
        .filter_map(|id| id.strip_prefix("gpu.").and_then(|r| r.strip_suffix(".load")).map(|g| g.to_string()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// One device in the summary strip. egui cannot wrap a group of widgets by itself, so each
/// group's width from the last frame decides whether it starts a new line; on the same line
/// it gets a separator.
fn summary_group(ui: &mut Ui, idx: usize, add: impl FnOnce(&mut Ui)) {
    let id = egui::Id::unique(("summary-group", idx));
    let width: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    if idx > 0 {
        // available_width() in a wrapping layout is the whole line, not what is left of it.
        if width + 16.0 > ui.max_rect().right() - ui.cursor().left() {
            ui.end_row();
        } else {
            ui.separator();
        }
    }
    // No text wrapping inside, so the measured width is the group's natural width.
    let w = ui
        .vertical(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            add(ui)
        })
        .response
        .rect
        .width();
    ui.data_mut(|d| d.insert_temp(id, w));
}

fn page_header(ui: &mut Ui, title: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(26.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(right).size(16.0));
        });
    });
    ui.add_space(4.0);
}

/// Big numbers under the charts, like Task Manager's.
fn stats(ui: &mut Ui, items: &[(&str, String)]) {
    ui.horizontal_wrapped(|ui| {
        for (k, v) in items {
            ui.vertical(|ui| {
                ui.label(RichText::new(*k).small().weak());
                ui.label(RichText::new(v).size(20.0));
            });
            ui.add_space(22.0);
        }
    });
}

/// A big value with a thin bar under it. `max` 0 = relative to the highest value seen.
fn chip(ui: &mut Ui, label: &str, s: Option<&Sensor>, max: f64, color: Color32) {
    let Some(s) = s else { return };
    let top = if max > 0.0 { max } else { s.max.max(1.0) };
    value_chip(ui, label, s.unit.format(s.value), s.value / top, color);
}

fn value_chip(ui: &mut Ui, label: &str, text: String, frac: f64, color: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(RichText::new(label).small().weak());
        ui.add(egui::Label::new(RichText::new(text).size(17.0).strong()).extend());
        chart::bar(ui, 70.0, frac, color);
    });
    ui.add_space(6.0);
}

/// Tiny per-thread load squares, one column per core (like OCCT's CPU grid).
fn heat_map(ui: &mut Ui, l: &Lookup, topo: &Topology) {
    let rows = topo.cores.iter().map(|c| c.len()).max().unwrap_or(0);
    if rows == 0 {
        return;
    }
    let resp = egui::Grid::new("cpu-heat").spacing([2.0, 2.0]).min_col_width(0.0).min_row_height(0.0).show(ui, |ui| {
        for row in 0..rows {
            for threads in &topo.cores {
                let v = threads.get(row).and_then(|t| l.v(&format!("cpu.load.{t}"))).unwrap_or(0.0);
                chart::heat_cell(ui, 10.0, v, chart::CPU);
            }
            ui.end_row();
        }
    });
    resp.response.on_hover_text("Load of each thread; one column per core.");
}

/// One thread's square on the CPU page: load chart with load and clock written on it.
/// `kind`: "P" / "E" on a hybrid CPU.
fn thread_cell(ui: &mut Ui, l: &Lookup, t: u32, core: usize, kind: Option<&str>, size: egui::Vec2, now: f64, win: f64) {
    let Some(load) = l.get(&format!("cpu.load.{t}")) else {
        ui.allocate_exact_size(size, Sense::hover());
        return;
    };
    let r = chart::plot(ui, size, &[Series::fill(load, chart::CPU)], now, win, 100.0, false);
    let rect = r.rect;
    let p = ui.painter_at(rect);
    // Brighter background the busier the thread is.
    p.rect_filled(rect.shrink(1.0), 0.0, chart::CPU.gamma_multiply((0.18 * load.value / 100.0) as f32));
    let weak = ui.visuals().weak_text_color();
    let strong = ui.visuals().strong_text_color();
    // Wide cells: name left, clock right. Narrow ones: short name, clock on the line below.
    let wide = rect.width() >= 130.0;
    let name = match (wide, kind) {
        (true, Some(k)) => format!("Core {core} ({k}) · T{t}"),
        (true, None) => format!("Core {core} · T{t}"),
        (false, Some(k)) => format!("C{core}{} T{t}", k.replace(' ', "")),
        (false, None) => format!("C{core} T{t}"),
    };
    p.text(rect.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, name, FontId::proportional(11.0), weak);
    p.text(rect.left_bottom() + vec2(5.0, -3.0), Align2::LEFT_BOTTOM, format!("{:.0}%", load.value), FontId::proportional(15.0), strong);
    if let Some(c) = l.v(&format!("cpu.clock.{t}")) {
        let (pos, align) = if wide { (rect.right_top() + vec2(-5.0, 3.0), Align2::RIGHT_TOP) } else { (rect.left_top() + vec2(5.0, 17.0), Align2::LEFT_TOP) };
        p.text(pos, align, format!("{:.2} GHz", c / 1000.0), FontId::proportional(11.5), strong);
    }
}

/// Sort "Thread 2" before "Thread 10".
fn natural_key(s: &str) -> (String, u64) {
    let digits: String = s.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
    let prefix = s[..s.len() - digits.len()].to_string();
    (prefix, digits.parse().unwrap_or(0))
}
