//! NVIDIA GPU telemetry through NVML ([`crate::nvml`]), with the same sensor names as the
//! AMD source (`gpu.<name>.temp`, `.tbp`, `.clock`...), so limits, reports, the tray and
//! the Sensors tab work unchanged.
//!
//! A laptop's NVIDIA GPU sleeps while nothing uses it, and any NVML question wakes it. So
//! on a laptop NVML is asked only while
//! - Windows says the GPU is awake (its PCI power state, read without touching the GPU), and
//! - Windows' own GPU load counters (the ones Task Manager shows, also read without
//!   touching the GPU) saw it busy within the last 15 seconds.
//!
//! The second rule lets the GPU fall asleep again after a game: asking every second would
//! keep it awake. While NVML is not asked the sensors stop updating and the Sensors tab
//! hides them after a few seconds. Desktop cards do not sleep, so there NVML is always asked.

use super::pdh::{Counter, Query};
use super::{Reading, Source, Unit};
use crate::nvml;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long after the last sign of work a laptop GPU is still asked.
const BUSY_HOLD: Duration = Duration::from_secs(15);
/// Engine load (%) that counts as work.
const BUSY_PCT: f64 = 1.0;

#[derive(Clone)]
pub struct Node {
    devinst: u32,
    /// PCI bus and device numbers, to match NVML's GPUs.
    addr: Option<(u32, u32)>,
}

pub const NO_GPU: &str = "no NVIDIA GPU";

/// Checks for an NVIDIA GPU and its driver's NVML; the result goes to the sampling thread,
/// which builds the source with [`NvidiaSource::new`].
pub fn check() -> Result<Vec<Node>, String> {
    // The adapter list is quick; going through every PCI device is not.
    if !crate::win::adapters().iter().any(|a| a.vendor_id == 0x10DE) {
        return Err(NO_GPU.into());
    }
    let nodes: Vec<Node> = crate::collect::pci::enumerate()
        .into_iter()
        .filter(|d| d.vendor == 0x10DE && d.base_class == 0x03)
        .map(|d| Node { devinst: d.devinst, addr: d.addr.map(|(b, dev, _)| (b, dev)) })
        .collect();
    if nodes.is_empty() {
        return Err(NO_GPU.into());
    }
    if !nvml::installed() {
        return Err("the NVIDIA driver's nvml.dll was not found (is the NVIDIA driver installed?)".into());
    }
    Ok(nodes)
}

struct Entry {
    gpu: nvml::Gpu,
    /// Sensor group: the Windows adapter name, as the other GPU sensors use.
    name: String,
    node: Option<u32>,
    /// The adapter's id in the GPU load counters (`luid_0x..._0x...`).
    luid: Option<String>,
}

/// Windows' GPU load counters for the NVIDIA adapters.
struct Gate {
    query: Query,
    engine: Counter,
    luids: Vec<String>,
    last_busy: HashMap<String, Instant>,
}

impl Gate {
    fn new() -> Option<Gate> {
        let mut query = Query::new()?;
        let engine = query.add(r"\GPU Engine(*)\Utilization Percentage")?;
        let luids = crate::win::adapters().iter().filter(|a| a.vendor_id == 0x10DE).map(|a| a.pdh_luid().to_ascii_lowercase()).collect();
        Some(Gate { query, engine, luids, last_busy: HashMap::new() })
    }

    fn update(&mut self) {
        if !self.query.collect() {
            return;
        }
        // Instance: pid_1234_luid_0x00000000_0x0000D1E2_phys_0_eng_3_engtype_3D. Sum each
        // engine over processes, then take the busiest engine (as Task Manager does).
        let mut engines: HashMap<(usize, String), f64> = HashMap::new();
        for (inst, v) in self.query.values(self.engine) {
            let inst = inst.to_ascii_lowercase();
            let Some(i) = self.luids.iter().position(|l| inst.contains(l.as_str())) else { continue };
            let eng = inst.split("_eng_").nth(1).and_then(|s| s.split('_').next()).unwrap_or("").to_string();
            *engines.entry((i, eng)).or_default() += v;
        }
        let now = Instant::now();
        for ((i, _), v) in engines {
            if v >= BUSY_PCT {
                self.last_busy.insert(self.luids[i].clone(), now);
            }
        }
    }

    /// Busy lately: this adapter's, or any NVIDIA adapter's when it is not known.
    fn busy(&self, luid: Option<&str>) -> bool {
        self.last_busy.iter().any(|(l, t)| luid.is_none_or(|x| x == l) && t.elapsed() < BUSY_HOLD)
    }
}

pub struct NvidiaSource {
    nodes: Vec<Node>,
    gpus: Option<Vec<Entry>>,
    failed: bool,
    /// Laptops only (see the module notes).
    gate: Option<Gate>,
}

impl NvidiaSource {
    pub fn new(nodes: Vec<Node>) -> Self {
        let gate = if crate::collect::is_laptop() { Gate::new() } else { None };
        NvidiaSource { nodes, gpus: None, failed: false, gate }
    }

    fn may_ask(&self, node: Option<u32>, luid: Option<&str>) -> bool {
        let awake = match node {
            Some(d) => crate::hw::awake(d),
            None => self.nodes.iter().any(|n| crate::hw::awake(n.devinst)),
        };
        awake && self.gate.as_ref().is_none_or(|g| g.busy(luid))
    }

    /// Starts NVML once it may be asked; false while that has not happened (or NVML failed).
    fn start(&mut self) -> bool {
        if self.gpus.is_some() {
            return true;
        }
        if self.failed || !self.may_ask(None, None) {
            return false;
        }
        crate::crash::step("sensors: starting NVML");
        let n = match nvml::get() {
            Ok(n) => n,
            Err(_) => {
                self.failed = true;
                return false;
            }
        };
        let adapters = crate::win::adapters();
        let list = n
            .gpus()
            .into_iter()
            .map(|g| {
                let adapter = adapters.iter().find(|a| a.vendor_id == g.vendor_id && a.device_id == g.device_id);
                Entry {
                    name: adapter.map_or_else(|| g.name.clone(), |a| a.name.clone()),
                    luid: adapter.map(|a| a.pdh_luid().to_ascii_lowercase()),
                    node: self.nodes.iter().find(|n| n.addr == Some((g.bus.1, g.bus.2))).map(|n| n.devinst),
                    gpu: g,
                }
            })
            .collect();
        self.gpus = Some(list);
        true
    }
}

impl Source for NvidiaSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        if let Some(g) = &mut self.gate {
            g.update();
        }
        if !self.start() {
            return;
        }
        let (Ok(n), Some(gpus)) = (nvml::get(), &self.gpus) else { return };
        for e in gpus {
            if !self.may_ask(e.node, e.luid.as_deref()) {
                continue;
            }
            let m = n.metrics(&e.gpu);
            let mut put = |key: &str, label: &str, unit: Unit, v: Option<f64>| {
                if let Some(v) = v.filter(|v| v.is_finite()) {
                    out.push(Reading { id: format!("gpu.{}.{key}", e.name), group: e.name.clone(), name: label.into(), unit, value: v });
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
}
