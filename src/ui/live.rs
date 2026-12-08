//! Live blocks inside information tabs (CPU per-core clocks, GPU telemetry),
//! drawn from the shared sensor store.

use crate::collect::cpu::Topology;
use crate::sensors::{Sensor, Shared};
use egui::{RichText, Ui};

fn sensor<'a>(list: &'a [Sensor], id: &str) -> Option<&'a Sensor> {
    list.iter().find(|s| s.id == id)
}

pub fn cpu_cores(ui: &mut Ui, store: &Shared, topo: &Topology) {
    let list = store.lock().unwrap().snapshot.clone();
    super::theme::card(ui, |ui| cores_body(ui, &list, topo));
}

fn cores_body(ui: &mut Ui, list: &[Sensor], topo: &Topology) {
    ui.visuals_mut().faint_bg_color = super::theme::STRIPE;
    ui.label(RichText::new("Per core (live)").size(19.0).color(super::theme::TEXT));
    ui.label(RichText::new("Effective clock and load of each thread, from Windows performance counters.").weak());
    egui::Grid::new("cpu-live").num_columns(4).striped(true).spacing([24.0, 3.0]).show(ui, |ui| {
        for h in ["Core", "Threads", "Effective clock", "Load"] {
            ui.label(RichText::new(h).weak());
        }
        ui.end_row();
        for (n, threads) in topo.cores.iter().enumerate() {
            ui.label(RichText::new(topo.label(n)).strong());
            ui.label(threads.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", "));
            let clocks: Vec<String> = threads
                .iter()
                .filter_map(|t| sensor(list, &format!("cpu.clock.{t}")).map(|s| format!("{:.0}", s.value)))
                .collect();
            let loads: Vec<String> = threads
                .iter()
                .filter_map(|t| sensor(list, &format!("cpu.load.{t}")).map(|s| format!("{:.0}%", s.value)))
                .collect();
            ui.label(RichText::new(if clocks.is_empty() { "—".into() } else { clocks.join(" / ") + " MHz" }).monospace());
            ui.label(RichText::new(if loads.is_empty() { "—".into() } else { loads.join(" / ") }).monospace());
            ui.end_row();
        }
    });
}

/// Live telemetry of one GPU (sensor group = adapter name).
pub fn gpu_metrics(ui: &mut Ui, store: &Shared, gpu: &str) {
    let all = store.lock().unwrap().snapshot.clone();
    let list: Vec<&Sensor> = all.iter().filter(|s| s.group == gpu).collect();
    if list.is_empty() {
        return;
    }
    let order = [
        "clock", "memclock", "temp", "hotspot", "memtemp", "intake", "tbp", "power", "apupower",
        "voltage", "fan", "fanduty", "load", "vram", "shared",
    ];
    egui::CollapsingHeader::new(RichText::new("Live").strong()).id_salt(("gpu-live", gpu)).default_open(true).show(ui, |ui| {
        egui::Grid::new(("gpu-live-grid", gpu)).num_columns(4).striped(true).spacing([24.0, 3.0]).show(ui, |ui| {
            for h in ["", "Now", "Min", "Max"] {
                ui.label(RichText::new(h).weak());
            }
            ui.end_row();
            for key in order {
                let Some(s) = list.iter().find(|s| s.id == format!("gpu.{gpu}.{key}")) else { continue };
                ui.label(RichText::new(&s.name).strong());
                ui.label(RichText::new(s.unit.format(s.value)).monospace().strong());
                ui.label(RichText::new(s.unit.format(s.min)).monospace());
                ui.label(RichText::new(s.unit.format(s.max)).monospace());
                ui.end_row();
            }
        });
    });
}

/// Live CPU temperatures, power, voltages and limits (PawnIO, administrator only).
/// Returns true when "Restart as administrator" was clicked.
pub fn cpu_sensors(ui: &mut Ui, store: &Shared, admin: bool) -> bool {
    use crate::sensors::alerts::matches;
    let all = store.lock().unwrap().snapshot.clone();
    // Order of the rows; a `*` matches one id segment (per CCD, per core...).
    const ORDER: [&str; 22] = [
        "cpu.temp", "cpu.temp.cores", "cpu.temp.l3.*", "cpu.temp.iod", "cpu.temp.limit", "cpu.vrm.temp",
        "cpu.power", "cpu.power.cores", "cpu.soc.power", "cpu.power.gt", "cpu.power.dram",
        "cpu.vcore", "cpu.vsoc", "cpu.vddg_ccd", "cpu.vddg_iod", "cpu.vddmisc", "cpu.vddp",
        "cpu.fclk", "cpu.uclk", "cpu.mclk", "cpu.soc.current", "cpu.clock.max",
    ];
    let mut rows: Vec<&Sensor> = Vec::new();
    for pat in ORDER {
        for s in all.iter().filter(|s| matches(pat, &s.id)) {
            if !rows.iter().any(|r| r.id == s.id) {
                rows.push(s);
            }
        }
    }
    let limits: Vec<(&str, &Sensor, f64)> = [("PPT (package power)", "cpu.ppt"), ("TDC (sustained current)", "cpu.tdc"), ("EDC (peak current)", "cpu.edc")]
        .into_iter()
        .filter_map(|(name, id)| {
            let v = sensor(&all, id)?;
            let lim = sensor(&all, &format!("{id}.limit")).map(|l| l.value).filter(|l| *l > 0.0)?;
            Some((name, v, lim))
        })
        .collect();
    if rows.is_empty() && limits.is_empty() {
        let mut restart = false;
        ui.horizontal(|ui| {
            if admin {
                ui.label(RichText::new("No readings yet: the PawnIO driver is not installed or this CPU is not supported.").color(super::theme::WARN));
            } else {
                ui.label(RichText::new("Needs administrator rights to read the CPU's sensors.").color(super::theme::WARN));
                restart = ui.button(format!("{} Restart as administrator", super::theme::icon::SHIELD_CHECK)).clicked();
            }
        });
        ui.add_space(4.0);
        return restart;
    }
    ui.visuals_mut().faint_bg_color = super::theme::STRIPE;
    egui::Grid::new("cpu-sensors-live").num_columns(4).striped(true).spacing([24.0, 3.0]).show(ui, |ui| {
        for h in ["", "Now", "Min", "Max"] {
            ui.label(RichText::new(h).weak());
        }
        ui.end_row();
        for s in &rows {
            ui.label(RichText::new(&s.name).color(super::theme::WEAK));
            ui.label(RichText::new(s.unit.format(s.value)).monospace().strong());
            ui.label(RichText::new(s.unit.format(s.min)).monospace());
            ui.label(RichText::new(s.unit.format(s.max)).monospace());
            ui.end_row();
        }
    });
    if !limits.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new("Against the limits").strong());
        for (name, s, lim) in limits {
            let share = (s.value / lim).clamp(0.0, 1.0) as f32;
            let col = if share >= 0.95 { super::theme::WARN } else { super::theme::ACCENT };
            ui.horizontal(|ui| {
                ui.add_sized([190.0, 18.0], egui::Label::new(RichText::new(name).color(super::theme::WEAK)));
                ui.add(egui::ProgressBar::new(share).desired_width(220.0).fill(col));
                ui.label(RichText::new(format!("{} of {} ({:.0}%)", s.unit.format(s.value), s.unit.format(lim), share * 100.0)).monospace());
            });
        }
    }
    ui.add_space(6.0);
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(1000));
    false
}
