//! NVIDIA GPU telemetry through NVML ([`crate::nvml`]) for one GPU, with the same sensor
//! names as the AMD source (`gpu.<name>.temp`, `.tbp`, `.clock`...), so limits, reports,
//! the tray and the Sensors tab work unchanged. Made by the NVIDIA provider
//! ([`crate::providers::gpu`]).
//!
//! A laptop's NVIDIA GPU sleeps while nothing uses it, and any NVML question wakes it. So
//! for a GPU that can sleep NVML is asked only while
//! - Windows says the GPU is awake (its PCI power state, read without touching the GPU), and
//! - Windows' own GPU load counters (the ones Task Manager shows, also read without
//!   touching the GPU) saw it busy within the last 15 seconds.
//!
//! The second rule lets the GPU fall asleep again after a game: asking every second would
//! keep it awake. While NVML is not asked the sensors stop updating and the Sensors tab
//! hides them after a few seconds. Desktop cards do not sleep, so there NVML is always asked.

use super::pdh::{Counter, Query};
use super::{Reading, Source, Unit};
use crate::{hw, nvml};
use std::time::{Duration, Instant};

/// How long after the last sign of work a sleeping-capable GPU is still asked.
const BUSY_HOLD: Duration = Duration::from_secs(15);
/// Engine load (%) that counts as work.
const BUSY_PCT: f64 = 1.0;

/// Windows' GPU load counters for one adapter.
struct Gate {
    query: Query,
    engine: Counter,
    luid: String,
    last_busy: Option<Instant>,
}

impl Gate {
    fn new(luid: String) -> Option<Gate> {
        let mut query = Query::new()?;
        let engine = query.add(r"\GPU Engine(*)\Utilization Percentage")?;
        Some(Gate { query, engine, luid, last_busy: None })
    }

    fn update(&mut self) {
        if !self.query.collect() {
            return;
        }
        // Instance: pid_1234_luid_0x00000000_0x0000D1E2_phys_0_eng_3_engtype_3D. Sum each
        // engine over processes, then take the busiest engine (as Task Manager does).
        let mut engines: std::collections::HashMap<String, f64> = Default::default();
        for (inst, v) in self.query.values(self.engine) {
            let inst = inst.to_ascii_lowercase();
            if !inst.contains(self.luid.as_str()) {
                continue;
            }
            let eng = inst.split("_eng_").nth(1).and_then(|s| s.split('_').next()).unwrap_or("").to_string();
            *engines.entry(eng).or_default() += v;
        }
        if engines.values().any(|&v| v >= BUSY_PCT) {
            self.last_busy = Some(Instant::now());
        }
    }

    fn busy(&self) -> bool {
        self.last_busy.is_some_and(|t| t.elapsed() < BUSY_HOLD)
    }
}

pub struct NvidiaSource {
    gpu: hw::Gpu,
    /// The GPU in NVML, once started.
    nv: Option<nvml::Gpu>,
    failed: bool,
    /// Only for a GPU that can sleep (see the module notes).
    gate: Option<Gate>,
}

impl NvidiaSource {
    /// Built on the sampling thread (the load counters stay on the thread that opened them).
    pub fn new(gpu: hw::Gpu) -> Self {
        let gate = if gpu.can_sleep || crate::collect::is_laptop() { Gate::new(gpu.pdh_luid().to_ascii_lowercase()) } else { None };
        NvidiaSource { gpu, nv: None, failed: false, gate }
    }

    fn may_ask(&self) -> bool {
        self.gpu.devinst.is_none_or(hw::awake) && self.gate.as_ref().is_none_or(Gate::busy)
    }

    /// Starts NVML once it may be asked and finds this GPU in it; false until then (or if
    /// that failed).
    fn start(&mut self) -> bool {
        if self.nv.is_some() {
            return true;
        }
        if self.failed || !self.may_ask() {
            return false;
        }
        crate::crash::step("sensors: starting NVML");
        let Ok(n) = nvml::get() else {
            self.failed = true;
            return false;
        };
        let gpus = n.gpus();
        let addr = self.gpu.pci_addr;
        self.nv = gpus
            .iter()
            .find(|g| addr.is_some_and(|(b, d, _)| g.bus.1 == b && g.bus.2 == d))
            .or_else(|| gpus.iter().find(|g| g.vendor_id == self.gpu.vendor_id && g.device_id == self.gpu.device_id))
            .cloned();
        self.failed = self.nv.is_none();
        self.nv.is_some()
    }
}

impl Source for NvidiaSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        if let Some(g) = &mut self.gate {
            g.update();
        }
        if !self.start() || !self.may_ask() {
            return;
        }
        let (Ok(n), Some(g)) = (nvml::get(), &self.nv) else { return };
        let m = n.metrics(g);
        let name = &self.gpu.name;
        let mut put = |key: &str, label: &str, unit: Unit, v: Option<f64>| {
            if let Some(v) = v.filter(|v| v.is_finite()) {
                out.push(Reading { id: format!("gpu.{name}.{key}"), group: name.clone(), name: label.into(), unit, value: v });
            }
        };
        put("temp", "Temperature", Unit::Celsius, m.temp_c);
        put("tbp", "Board power", Unit::Watt, m.power_w);
        put("powerlimit", "Power limit", Unit::Watt, m.power_limit_w);
        put("clock", "Core clock", Unit::MHz, m.clock_mhz);
        put("memclock", "Memory clock", Unit::MHz, m.mem_clock_mhz);
        put("usage", "GPU usage (driver)", Unit::Percent, m.usage_pct);
        put("memload", "Memory controller load", Unit::Percent, m.mem_usage_pct);
        put("fanduty", "Fan speed", Unit::Percent, m.fan_pct);
    }
}
