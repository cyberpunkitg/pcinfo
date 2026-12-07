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
    ui.add_space(6.0);
    ui.heading("Per core (live)");
    ui.label(RichText::new("Effective clock and load of each thread, from Windows performance counters.").weak());
    egui::Grid::new("cpu-live").num_columns(4).striped(true).spacing([24.0, 3.0]).show(ui, |ui| {
        for h in ["Core", "Threads", "Effective clock", "Load"] {
            ui.label(RichText::new(h).weak());
        }
        ui.end_row();
        for (n, threads) in topo.cores.iter().enumerate() {
            ui.label(RichText::new(format!("Core {n}")).strong());
            ui.label(threads.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", "));
            let clocks: Vec<String> = threads
                .iter()
                .filter_map(|t| sensor(&list, &format!("cpu.clock.{t}")).map(|s| format!("{:.0}", s.value)))
                .collect();
            let loads: Vec<String> = threads
                .iter()
                .filter_map(|t| sensor(&list, &format!("cpu.load.{t}")).map(|s| format!("{:.0}%", s.value)))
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
        "adlx.clock", "adlx.memclock", "adlx.temp", "adlx.hotspot", "adlx.memtemp", "adlx.intake", "adlx.tbp", "adlx.power",
        "adlx.voltage", "adlx.fan", "adlx.fanduty", "load", "vram", "shared",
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
