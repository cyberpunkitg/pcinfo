//! Built-in sensor sources that work without drivers or administrator rights.

use super::pdh::{Counter, Query};
use super::{Reading, Source, Unit};
use crate::collect::disk_ioctl::Drive;
use crate::collect::wmi_util as w;
use crate::win;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn create() -> (Vec<Box<dyn Source>>, Vec<String>) {
    let mut sources: Vec<Box<dyn Source>> = vec![Box::new(MemorySource)];
    let mut notes = Vec::new();
    match CountersSource::new(false) {
        Some(c) => sources.push(Box::new(c)),
        None => notes.push("Windows performance counters are not available.".into()),
    }
    // Slow sources sample on threads of their own, so they never hold up the others:
    // under full CPU load the network counters took seconds per sample (and minutes to
    // set up), and a disk can be slow to answer while it wakes up.
    sources.push(Box::new(Background::spawn("sensors-net", || CountersSource::new(true).map(|c| Box::new(c) as Box<dyn Source>))));
    sources.push(Box::new(Background::spawn("sensors-disk", || Some(Box::new(DriveTempSource::new()) as Box<dyn Source>))));
    // Motherboard fans, voltages and temperatures from the Nuvoton Super I/O chip (PawnIO, administrator).
    sources.push(Box::new(Background::spawn("sensors-superio", || crate::sensors::superio::SuperIoSource::new().map(|s| Box::new(s) as Box<dyn Source>))));
    // DDR5 module temperatures from the SPD hubs (AMD chipset SMBus, PawnIO, administrator).
    sources.push(Box::new(Background::spawn("sensors-spd", || crate::sensors::spd::SpdSource::new().map(|s| Box::new(s) as Box<dyn Source>))));
    // Wi-Fi signal and link rates (nothing without a connected Wi-Fi adapter).
    if !crate::sensors::wifi::links().is_empty() {
        sources.push(Box::new(Background::spawn("sensors-wifi", || Some(Box::new(crate::sensors::wifi::WifiSource) as Box<dyn Source>))));
    }
    // Ping to the router (and the internet when turned on), on its own thread: a lost
    // packet waits up to a second.
    sources.push(Box::new(Background::spawn("sensors-ping", || Some(Box::new(crate::sensors::ping::PingSource::new()) as Box<dyn Source>))));
    // DPC / ISR times while the user measures them (Sensors tab).
    sources.push(Box::new(crate::latency::LatencySource));
    // Laptop batteries (none on a desktop: the thread ends at once).
    sources.push(Box::new(Background::spawn("sensors-battery", || {
        (!crate::collect::battery::all().is_empty()).then(|| Box::new(crate::collect::battery::BatterySource) as Box<dyn Source>)
    })));
    // GPU temperatures, power, clocks: each GPU's provider (AMD ADLX, NVIDIA NVML, ...).
    crate::crash::step("sensors: GPU providers");
    for p in crate::providers::gpu::all() {
        let name = p.gpu().name.trim().to_string();
        crate::crash::step(&format!("sensors: {name} ({})", p.library()));
        match p.telemetry() {
            Ok(s) => sources.push(s),
            Err(e) => notes.push(format!("{name}: {e}.")),
        }
        if let Some(n) = p.telemetry_note() {
            notes.push(format!("{name}: {n}"));
        }
    }
    // CPU temperatures, power, voltages: the CPU's provider (AMD through PawnIO, ...).
    let cpu = crate::providers::cpu::get();
    crate::crash::step(&format!("sensors: CPU ({})", cpu.library()));
    let (cpu_sources, cpu_notes) = cpu.sensors();
    sources.extend(cpu_sources);
    notes.extend(cpu_notes);
    crate::crash::step("sensors: ready");
    (sources, notes)
}

fn r(id: impl Into<String>, group: &str, name: impl Into<String>, unit: Unit, value: f64) -> Reading {
    Reading { id: id.into(), group: group.into(), name: name.into(), unit, value }
}

// ---------------------------------------------------------------------------

struct MemorySource;

impl Source for MemorySource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut st = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut st) }.is_err() {
            return;
        }
        let used = (st.ullTotalPhys - st.ullAvailPhys) as f64;
        out.push(r("mem.used", "Memory", "RAM used", Unit::Bytes, used));
        out.push(r("mem.load", "Memory", "RAM load", Unit::Percent, used / st.ullTotalPhys as f64 * 100.0));
        out.push(r("mem.total", "Memory", "RAM installed (usable)", Unit::Bytes, st.ullTotalPhys as f64));
        out.push(r(
            "mem.commit",
            "Memory",
            "Committed (RAM + page file)",
            Unit::Bytes,
            (st.ullTotalPageFile - st.ullAvailPageFile) as f64,
        ));
    }
}

// ---------------------------------------------------------------------------

struct CountersSource {
    q: Query,
    cpu_util: Option<Counter>,
    cpu_perf: Option<Counter>,
    cpu_freq: Option<Counter>,
    gpu_engine: Option<Counter>,
    gpu_dedicated: Option<Counter>,
    gpu_shared: Option<Counter>,
    disk_read: Option<Counter>,
    disk_write: Option<Counter>,
    disk_idle: Option<Counter>,
    net_rx: Option<Counter>,
    net_tx: Option<Counter>,
    thermal: Option<Counter>,
    /// PDH luid string → adapter name
    adapters: HashMap<String, String>,
    net_active: HashSet<String>,
}

impl CountersSource {
    /// `net`: only the network counters (they get a query and a thread of their own),
    /// otherwise everything else.
    fn new(net: bool) -> Option<Self> {
        let mut q = Query::new()?;
        let mut add = |main: bool, path: &str| if main != net { q.add(path) } else { None };
        let c = CountersSource {
            cpu_util: add(true, r"\Processor Information(*)\% Processor Utility"),
            cpu_perf: add(true, r"\Processor Information(*)\% Processor Performance"),
            cpu_freq: add(true, r"\Processor Information(*)\Processor Frequency"),
            gpu_engine: add(true, r"\GPU Engine(*)\Utilization Percentage"),
            gpu_dedicated: add(true, r"\GPU Adapter Memory(*)\Dedicated Usage"),
            gpu_shared: add(true, r"\GPU Adapter Memory(*)\Shared Usage"),
            disk_read: add(true, r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
            disk_write: add(true, r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
            disk_idle: add(true, r"\PhysicalDisk(*)\% Idle Time"),
            net_rx: add(false, r"\Network Interface(*)\Bytes Received/sec"),
            net_tx: add(false, r"\Network Interface(*)\Bytes Sent/sec"),
            thermal: add(true, r"\Thermal Zone Information(*)\High Precision Temperature"),
            q,
            adapters: win::adapters()
                .into_iter()
                .filter(|a| !a.software)
                .map(|a| (a.pdh_luid().to_ascii_lowercase(), a.name))
                .collect(),
            net_active: HashSet::new(),
        };
        // Rate counters need two samples; prime the first one now.
        c.q.collect();
        Some(c)
    }

    fn vals(&self, c: Option<Counter>) -> Vec<(String, f64)> {
        c.map(|c| self.q.values(c)).unwrap_or_default()
    }

    fn adapter_for(&self, instance: &str) -> Option<&String> {
        let lower = instance.to_ascii_lowercase();
        self.adapters.iter().find(|(luid, _)| lower.contains(luid.as_str())).map(|(_, n)| n)
    }

    fn cpu(&self, out: &mut Vec<Reading>) {
        // Instances: "_Total", "0,_Total", "0,0" … "0,15" (group, logical processor).
        let util: HashMap<String, f64> = self.vals(self.cpu_util).into_iter().collect();
        let perf: HashMap<String, f64> = self.vals(self.cpu_perf).into_iter().collect();
        let freq: HashMap<String, f64> = self.vals(self.cpu_freq).into_iter().collect();
        let mut threads: Vec<(u32, u32, String)> = util
            .keys()
            .filter(|k| !k.contains("_Total"))
            .filter_map(|k| {
                let (g, n) = k.split_once(',')?;
                Some((g.parse().ok()?, n.parse().ok()?, k.clone()))
            })
            .collect();
        threads.sort();
        if let Some(&t) = util.get("_Total") {
            out.push(r("cpu.load", "CPU", "Total load", Unit::Percent, t.min(100.0)));
        }
        let mut max_clock = 0.0f64;
        let mut sum_clock = 0.0f64;
        let mut n_clock = 0;
        for (g, n, key) in &threads {
            let idx = g * 64 + n;
            if let Some(&u) = util.get(key) {
                out.push(r(format!("cpu.load.{idx}"), "CPU threads: load", format!("Thread {idx}"), Unit::Percent, u.min(100.0)));
            }
            if let (Some(&p), Some(&f)) = (perf.get(key), freq.get(key)) {
                let mhz = f * p / 100.0;
                max_clock = max_clock.max(mhz);
                sum_clock += mhz;
                n_clock += 1;
                out.push(r(format!("cpu.clock.{idx}"), "CPU threads: effective clock", format!("Thread {idx}"), Unit::MHz, mhz));
            }
        }
        if n_clock > 0 {
            out.push(r("cpu.clock.avg", "CPU", "Effective clock (average)", Unit::MHz, sum_clock / n_clock as f64));
            out.push(r("cpu.clock.max", "CPU", "Effective clock (fastest thread)", Unit::MHz, max_clock));
        }
    }

    fn gpu(&self, out: &mut Vec<Reading>) {
        // Instance: pid_1234_luid_0x00000000_0x0000D1E2_phys_0_eng_3_engtype_3D
        // Task Manager's method: sum each engine over processes, then take the busiest engine.
        let mut engines: HashMap<(String, String, String), f64> = HashMap::new();
        for (inst, v) in self.vals(self.gpu_engine) {
            let Some(adapter) = self.adapter_for(&inst) else { continue };
            let eng = inst.split("_eng_").nth(1).and_then(|s| s.split('_').next()).unwrap_or("?").to_string();
            let kind = inst.split("_engtype_").nth(1).unwrap_or("Other").to_string();
            *engines.entry((adapter.clone(), eng, kind)).or_default() += v;
        }
        let mut by_kind: HashMap<(String, String), f64> = HashMap::new();
        for ((adapter, _, kind), v) in engines {
            let e = by_kind.entry((adapter, kind)).or_default();
            *e = e.max(v);
        }
        let mut total: HashMap<String, f64> = HashMap::new();
        for ((adapter, kind), v) in &by_kind {
            let v = v.min(100.0);
            let t = total.entry(adapter.clone()).or_default();
            *t = t.max(v);
            // Security / timer engines are housekeeping, not load.
            if kind.is_empty() || kind.starts_with("Security") || kind.starts_with("Timer") {
                continue;
            }
            out.push(r(format!("gpu.{adapter}.engine.{kind}"), adapter, format!("Engine: {kind}"), Unit::Percent, v));
        }
        for (adapter, v) in total {
            out.push(r(format!("gpu.{adapter}.load"), &adapter, "GPU load (busiest engine)", Unit::Percent, v));
        }
        for (inst, v) in self.vals(self.gpu_dedicated) {
            if let Some(a) = self.adapter_for(&inst) {
                out.push(r(format!("gpu.{a}.vram"), a, "Dedicated memory used", Unit::Bytes, v));
            }
        }
        for (inst, v) in self.vals(self.gpu_shared) {
            if let Some(a) = self.adapter_for(&inst) {
                out.push(r(format!("gpu.{a}.shared"), a, "Shared memory used", Unit::Bytes, v));
            }
        }
    }

    fn disks(&self, out: &mut Vec<Reading>) {
        // Instance "0 C:" or "1 D: E:" → "Disk 0 (C:)"
        let name = |inst: &str| match inst.split_once(' ') {
            Some((n, letters)) => format!("Disk {n} ({letters})"),
            None => format!("Disk {inst}"),
        };
        for (inst, v) in self.vals(self.disk_read) {
            if inst != "_Total" {
                out.push(r(format!("disk.{inst}.read"), "Storage: throughput", format!("{} read", name(&inst)), Unit::BytesPerSec, v));
            }
        }
        for (inst, v) in self.vals(self.disk_write) {
            if inst != "_Total" {
                out.push(r(format!("disk.{inst}.write"), "Storage: throughput", format!("{} write", name(&inst)), Unit::BytesPerSec, v));
            }
        }
        for (inst, v) in self.vals(self.disk_idle) {
            if inst != "_Total" {
                out.push(r(format!("disk.{inst}.active"), "Storage: activity", format!("{} active time", name(&inst)), Unit::Percent, (100.0 - v).clamp(0.0, 100.0)));
            }
        }
    }

    fn network(&mut self, out: &mut Vec<Reading>) {
        let skip = |n: &str| {
            let l = n.to_ascii_lowercase();
            l.contains("isatap") || l.contains("teredo") || l.contains("loopback") || l.contains("pseudo")
        };
        let (rx, tx) = (self.vals(self.net_rx), self.vals(self.net_tx));
        // Hide virtual / unused adapters until they carry traffic.
        for (inst, v) in rx.iter().chain(tx.iter()) {
            if *v > 0.0 {
                self.net_active.insert(inst.clone());
            }
        }
        let skip = |n: &str| skip(n) || !self.net_active.contains(n);
        for (inst, v) in rx {
            if !skip(&inst) {
                out.push(r(format!("net.{inst}.rx"), "Network", format!("{inst}: download"), Unit::BytesPerSec, v));
            }
        }
        for (inst, v) in tx {
            if !skip(&inst) {
                out.push(r(format!("net.{inst}.tx"), "Network", format!("{inst}: upload"), Unit::BytesPerSec, v));
            }
        }
    }

    fn thermal(&self, out: &mut Vec<Reading>) {
        // Tenths of a kelvin. ACPI zones are motherboard sensors, not the CPU die.
        for (inst, v) in self.vals(self.thermal) {
            if v > 0.0 {
                out.push(r(format!("acpi.{inst}"), "Motherboard (ACPI)", format!("Thermal zone {inst}"), Unit::Celsius, v / 10.0 - 273.15));
            }
        }
    }
}

impl Source for CountersSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        if !self.q.collect() {
            return;
        }
        self.cpu(out);
        self.gpu(out);
        self.disks(out);
        self.network(out);
        self.thermal(out);
    }
}

// ---------------------------------------------------------------------------

/// Runs a source on its own thread, about once a second; `sample` hands over the latest
/// readings (dropped when they are more than 10 s old, if the thread got stuck).
struct Background {
    latest: Arc<Mutex<(Instant, Vec<Reading>)>>,
}

/// A source that samples on a thread of its own (see [`Background`]).
pub fn background(name: &str, make: impl FnOnce() -> Option<Box<dyn Source>> + Send + 'static) -> Box<dyn Source> {
    Box::new(Background::spawn(name, make))
}

impl Background {
    fn spawn(name: &str, make: impl FnOnce() -> Option<Box<dyn Source>> + Send + 'static) -> Background {
        let latest = Arc::new(Mutex::new((Instant::now(), Vec::new())));
        let l = latest.clone();
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            let Some(mut src) = make() else { return };
            loop {
                let t = Instant::now();
                let mut v = Vec::new();
                src.sample(&mut v);
                *l.lock().unwrap() = (Instant::now(), v);
                std::thread::sleep(Duration::from_secs(1).saturating_sub(t.elapsed()));
            }
        });
        Background { latest }
    }
}

impl Source for Background {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        let l = self.latest.lock().unwrap();
        if l.0.elapsed() < Duration::from_secs(10) {
            out.extend(l.1.iter().cloned());
        }
    }
}

struct DriveTempSource {
    drives: Vec<(u32, String, Drive)>,
}

impl DriveTempSource {
    fn new() -> Self {
        let mut names: HashMap<u32, String> = HashMap::new();
        if let Some(con) = w::connect("ROOT\\Microsoft\\Windows\\Storage") {
            for d in w::query(&con, "SELECT DeviceId, FriendlyName FROM MSFT_PhysicalDisk") {
                if let (Some(id), Some(n)) = (w::u64v(&d, "DeviceId"), w::s(&d, "FriendlyName")) {
                    names.insert(id as u32, n);
                }
            }
        }
        let mut drives = Vec::new();
        for n in 0..32u32 {
            if let Ok(d) = Drive::open(n, false)
                && d.temperatures().is_some_and(|t| !t.sensors.is_empty())
            {
                let name = names.get(&n).cloned().unwrap_or_else(|| format!("Disk {n}"));
                drives.push((n, name, d));
            }
        }
        DriveTempSource { drives }
    }
}

impl Source for DriveTempSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        for (n, name, d) in &self.drives {
            if let Some(&t) = d.temperatures().and_then(|t| t.sensors.first().copied()).as_ref() {
                if t > 0 && t < 150 {
                    out.push(r(format!("disk.{n}.temp"), "Storage: temperature", format!("Disk {n}: {name}"), Unit::Celsius, t as f64));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------

/// One AMD GPU's telemetry through ADLX: temperatures, power, clocks, fan, voltage (made by
/// the AMD provider).
pub struct AdlxSource {
    idx: usize,
    /// Sensor group: the Windows adapter name, as the other GPU sensors use.
    name: String,
    /// Built into the processor: the driver's "GPU power" is then the whole processor's.
    integrated: bool,
}

impl AdlxSource {
    pub fn new(idx: usize, name: String, integrated: bool) -> Self {
        AdlxSource { idx, name, integrated }
    }
}

impl Source for AdlxSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        {
            let Some(m) = crate::adlx::metrics(self.idx) else { return };
            let g = self.name.as_str();
            let mut put = |key: &str, label: &str, unit: Unit, v: f64| {
                if v.is_finite() {
                    out.push(r(format!("gpu.{g}.{key}"), g, label, unit, v));
                }
            };
            put("temp", "Temperature (edge)", Unit::Celsius, m.temp_c);
            put("hotspot", "Hotspot (junction)", Unit::Celsius, m.hotspot_c);
            put("memtemp", "Memory temperature", Unit::Celsius, m.mem_temp_c);
            put("intake", "Intake temperature", Unit::Celsius, m.intake_c);
            // Processor graphics share one power reading with the CPU cores: a Radeon 660M
            // at 400 MHz and no load read 11-15 W, the whole processor's power, not the
            // GPU's. A key of its own keeps it out of "GPU power" in charts, limits and reports.
            if self.integrated {
                put("apupower", "Processor power (CPU + GPU)", Unit::Watt, m.power_w);
            } else {
                put("power", "GPU power (chip)", Unit::Watt, m.power_w);
            }
            put("tbp", "Board power (total)", Unit::Watt, m.board_power_w);
            put("clock", "Core clock", Unit::MHz, m.clock_mhz);
            put("memclock", "Memory clock", Unit::MHz, m.vram_clock_mhz);
            put("voltage", "Core voltage", Unit::Millivolt, m.voltage_mv);
            put("fan", "Fan speed", Unit::Rpm, m.fan_rpm);
            put("fanduty", "Fan duty", Unit::Percent, m.fan_duty);
            put("usage", "GPU usage (driver)", Unit::Percent, m.usage);
        }
    }
}

// ---------------------------------------------------------------------------
// AMD CPU temperatures and package power through PawnIO (needs administrator)

/// Thermal registers in the SMN space (family 17h-1Ah).
const THM_TCON_CUR_TMP: u32 = 0x59800;
/// Per-CCD temperatures of Zen 4 / Zen 5 desktop CPUs (Raphael, Granite Ridge).
const CCD_TEMP_BASE: u32 = 0x59800 + 0x308;
const MSR_PWR_UNIT: u32 = 0xC001_0299;
const MSR_PKG_ENERGY_STAT: u32 = 0xC001_029B;

/// Tctl from THM_TCON_CUR_TMP: 0.125 °C steps in [31:21], -49 °C when bit 19 selects the
/// extended range.
pub fn tctl(v: u32) -> f64 {
    let t = (v >> 21) as f64 * 0.125;
    if v & (1 << 19) != 0 { t - 49.0 } else { t }
}

/// A CCD temperature register: valid bit 11, 0.125 °C steps in [10:0], -49 °C.
pub fn ccd_temp(v: u32) -> Option<f64> {
    (v & 0x800 != 0).then(|| (v & 0x7FF) as f64 * 0.125 - 49.0)
}

pub struct AmdCpuSource {
    energy_unit: f64,
    ccds: Vec<u32>,
    last: Option<(u32, std::time::Instant)>,
}

impl AmdCpuSource {
    pub fn new() -> Result<Self, String> {
        crate::pawnio::with_amd(|a| {
            let unit = a.msr(MSR_PWR_UNIT)?;
            let energy_unit = 1.0 / (1u64 << ((unit >> 8) & 0x1F)) as f64;
            let ccds = (0..8).filter(|&i| a.smn(CCD_TEMP_BASE + i * 4).ok().and_then(ccd_temp).is_some()).collect();
            Ok(AmdCpuSource { energy_unit, ccds, last: None })
        })?
    }
}

impl Source for AmdCpuSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        let _ = crate::pawnio::with_amd(|a| {
            if let Ok(v) = a.smn(THM_TCON_CUR_TMP) {
                out.push(r("cpu.temp", "CPU", "CPU temperature (Tctl)", Unit::Celsius, tctl(v)));
            }
            for (n, &i) in self.ccds.iter().enumerate() {
                if let Some(t) = a.smn(CCD_TEMP_BASE + i * 4).ok().and_then(ccd_temp) {
                    out.push(r(format!("cpu.temp.ccd{n}"), "CPU", format!("CCD {} temperature", n + 1), Unit::Celsius, t));
                }
            }
            // Package power from the 32-bit energy counter (it wraps).
            if let Ok(e) = a.msr(MSR_PKG_ENERGY_STAT) {
                let e = e as u32;
                let now = std::time::Instant::now();
                if let Some((prev, t)) = self.last {
                    let dt = now.duration_since(t).as_secs_f64();
                    if dt > 0.05 {
                        let joules = e.wrapping_sub(prev) as f64 * self.energy_unit;
                        out.push(r("cpu.power", "CPU", "CPU package power", Unit::Watt, joules / dt));
                    }
                }
                self.last = Some((e, now));
            }
        });
    }
}

#[cfg(test)]
mod cpu_tests {
    #[test]
    fn thermal_decoding() {
        // Values read on a Ryzen 7 9850X3D.
        assert!((super::tctl(0x63fb0000) - 50.875).abs() < 0.01);
        assert!((super::ccd_temp(0xb63).unwrap() - 59.375).abs() < 0.01);
        assert_eq!(super::ccd_temp(0), None);
    }
}
