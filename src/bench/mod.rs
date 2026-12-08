//! Benchmarks: short, repeatable speed measurements of the CPU, the memory, the GPU and a
//! drive. Each result is kept with the GPU tuning preset applied at the time, so runs can
//! be compared: stock against a tuned preset, before and after a BIOS change.
//!
//! The measurements are PC Info's own (no third-party benchmark code). Scores are only
//! comparable between runs of the same PC Info version.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod mem;
pub mod raster;
pub mod score;
pub mod sim;

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Cpu,
    Memory,
    Gpu,
    Disk,
    /// Graphics tests and a CPU test turned into points.
    Score,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Score, Kind::Cpu, Kind::Memory, Kind::Gpu, Kind::Disk];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Cpu => "CPU",
            Kind::Memory => "Memory",
            Kind::Gpu => "GPU",
            Kind::Disk => "Drive",
            Kind::Score => "3D score",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Kind::Cpu => "Six kinds of work (sorting, hashing, compression, physics, matrix maths, fractals) on one thread, then on all of them. About 20 s.",
            Kind::Memory => "Read, write and copy speed of the RAM with every thread, and the delay of a random read from each cache level and the RAM. About 15 s.",
            Kind::Gpu => "Floating-point speed (FP32 multiply-add) and video memory speed, measured with compute shaders. About 10 s.",
            Kind::Disk => "Sequential and random (4 KB) reads and writes on a 1 GB test file that is deleted afterwards, past Windows' cache. About 30 s.",
            Kind::Score => "Two scores: gaming (graphics tests at 2560×1440 and a game-like CPU test on 8 threads) and work (GPU compute and every CPU thread). About 75 s.",
        }
    }

    /// The figure the history shows for a result.
    fn main_metric(self) -> usize {
        match self {
            Kind::Cpu => 1,
            Kind::Memory => 0,
            Kind::Gpu => 0,
            Kind::Disk => 0,
            Kind::Score => 0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metric {
    pub name: String,
    pub value: f64,
    pub unit: String,
    /// Bigger is better (speeds, scores); false for delays.
    pub higher: bool,
}

impl Metric {
    pub fn new(name: impl Into<String>, value: f64, unit: &str, higher: bool) -> Metric {
        Metric { name: name.into(), value, unit: unit.into(), higher }
    }

    pub fn text(&self) -> String {
        if self.unit == "points" {
            return format!("{} points", group(self.value));
        }
        let digits = if self.value >= 1000.0 {
            0
        } else if self.value >= 100.0 {
            1
        } else {
            2
        };
        format!("{:.digits$} {}", self.value, self.unit)
    }
}

/// A whole number with its thousands apart: 12 345.
pub fn group(v: f64) -> String {
    let s = format!("{:.0}", v.abs());
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if v < -0.5 { format!("-{out}") } else { out }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BenchResult {
    /// Local time, "YYYY-MM-DD HH:MM".
    pub when: String,
    pub kind: Kind,
    /// What was measured: the CPU, the GPU, the drive.
    pub device: String,
    /// How (threads, sizes, API...).
    pub detail: String,
    pub metrics: Vec<Metric>,
    /// The GPU tuning preset applied at the time.
    pub gpu_preset: Option<String>,
    pub version: String,
    pub secs: f64,
}

impl BenchResult {
    pub fn main(&self) -> Option<&Metric> {
        self.metrics.get(self.kind.main_metric())
    }

    /// One line for lists: when, GPU preset.
    pub fn label(&self) -> String {
        match &self.gpu_preset {
            Some(p) => format!("{} · GPU preset \"{p}\"", self.when),
            None => self.when.clone(),
        }
    }
}

/// What a benchmark returns: (device, detail, metrics).
pub type Measured = Result<(String, String, Vec<Metric>), String>;

/// A benchmark run in progress (on a thread of its own).
pub struct Progress {
    /// (what it is doing, fraction done 0..1)
    state: Mutex<(String, f32)>,
    stop: AtomicBool,
    pub done: AtomicBool,
    pub results: Mutex<Vec<BenchResult>>,
    pub errors: Mutex<Vec<String>>,
    /// Which benchmark of how many is running.
    step: Mutex<(usize, usize)>,
    /// A small picture of what a graphics test is drawing.
    pub preview: Mutex<Option<crate::stress::Preview>>,
}

impl Progress {
    pub fn set(&self, text: impl Into<String>, frac: f32) {
        *self.state.lock().unwrap() = (text.into(), frac.clamp(0.0, 1.0));
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// What it is doing, and the fraction of the whole run done.
    pub fn state(&self) -> (String, f32) {
        let (t, f) = self.state.lock().unwrap().clone();
        let (i, n) = *self.step.lock().unwrap();
        (t, (i as f32 + f) / n.max(1) as f32)
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// A benchmark is running (stress tests wait for it, it would spoil both).
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Runs the chosen benchmarks one after another; `drive` is the root ("D:\") for Drive.
pub fn start(kinds: Vec<Kind>, drive: String) -> Arc<Progress> {
    let p = Arc::new(Progress {
        state: Mutex::new(("Starting".into(), 0.0)),
        stop: AtomicBool::new(false),
        done: AtomicBool::new(false),
        results: Mutex::new(Vec::new()),
        errors: Mutex::new(Vec::new()),
        step: Mutex::new((0, kinds.len())),
        preview: Mutex::new(None),
    });
    let q = p.clone();
    RUNNING.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("bench".into()).spawn(move || {
        for (i, k) in kinds.iter().enumerate() {
            if q.stopped() {
                break;
            }
            *q.step.lock().unwrap() = (i, kinds.len());
            q.set(format!("{}: starting", k.label()), 0.0);
            let t = Instant::now();
            let preset = crate::tuning::store::state().map(|s| format!("{}{}", s.preset, if s.confirmed { "" } else { " (not confirmed)" }));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match k {
                Kind::Cpu => cpu::run(&q),
                Kind::Memory => mem::run(&q),
                Kind::Gpu => gpu::run(&q),
                Kind::Disk => disk::run(&q, &drive),
                Kind::Score => score::run(&q),
            }))
            .unwrap_or_else(|_| Err("the benchmark crashed".into()));
            match r {
                Ok(_) if q.stopped() => break,
                Ok((device, detail, metrics)) => {
                    let res = BenchResult {
                        when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                        kind: *k,
                        device,
                        detail,
                        metrics,
                        gpu_preset: preset,
                        version: env!("CARGO_PKG_VERSION").into(),
                        secs: t.elapsed().as_secs_f64(),
                    };
                    // Quick check runs (PCINFO_BENCH_QUICK) are not real results.
                    if std::env::var_os("PCINFO_BENCH_QUICK").is_none() {
                        add_to_history(&res);
                    }
                    q.results.lock().unwrap().push(res);
                }
                Err(e) => q.errors.lock().unwrap().push(format!("{}: {e}", k.label())),
            }
        }
        *q.step.lock().unwrap() = (1, 1);
        q.set(if q.stopped() { "Stopped" } else { "Done" }, 0.0);
        RUNNING.store(false, Ordering::Relaxed);
        q.done.store(true, Ordering::Relaxed);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::Relaxed);
        p.errors.lock().unwrap().push("could not start the benchmark thread".into());
        p.done.store(true, Ordering::Relaxed);
    }
    p
}

fn history_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("bench-history.json"))
}

pub fn history() -> Vec<BenchResult> {
    history_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

static HISTORY_LOCK: Mutex<()> = Mutex::new(());

fn write_history(h: &[BenchResult]) {
    let Some(p) = history_path() else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string_pretty(h).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

fn add_to_history(r: &BenchResult) {
    let _g = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = history();
    h.push(r.clone());
    let n = h.len();
    if n > 500 {
        h.drain(..n - 500);
    }
    write_history(&h);
}

/// Removes the result at `index` (as `history()` lists them).
pub fn remove_from_history(index: usize) {
    let _g = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = history();
    if index < h.len() {
        h.remove(index);
        write_history(&h);
    }
}

pub fn clear_history() {
    let _g = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = history_path() {
        let _ = std::fs::remove_file(p);
    }
}

/// The CPU's name, from the registry.
pub fn cpu_name() -> String {
    crate::win::reg_string(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").map(|s| s.trim().to_string()).unwrap_or_else(|| "CPU".into())
}

/// `pcinfo --bench cpu|memory|gpu|disk=D|gpu=<name part> ...`: runs benchmarks without a window and prints
/// the results (they go into the history too).
pub fn cli(args: &[String]) -> i32 {
    let mut kinds = Vec::new();
    let mut drive = String::new();
    for a in args {
        match a.to_lowercase().as_str() {
            "cpu" => kinds.push(Kind::Cpu),
            "mem" | "memory" => kinds.push(Kind::Memory),
            "gpu" => kinds.push(Kind::Gpu),
            "score" | "3d" => kinds.push(Kind::Score),
            g if g.starts_with("gpu=") => crate::stress::gpu::choose_for_now(&a[4..]),
            d if d.starts_with("disk=") => {
                kinds.push(Kind::Disk);
                drive = format!("{}:\\", d[5..].trim_end_matches([':', '\\']).to_uppercase());
            }
            _ => println!("ignored: {a}"),
        }
    }
    if kinds.is_empty() {
        println!("usage: pcinfo --bench [score] [cpu] [memory] [gpu] [disk=D] [gpu=<part of a GPU's name>]");
        return 2;
    }
    let p = start(kinds, drive);
    let mut last = String::new();
    while !p.done.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (t, f) = p.state();
        if t != last {
            println!("[{:3.0}%] {t}", f * 100.0);
            last = t;
        }
    }
    for r in p.results.lock().unwrap().iter() {
        println!("== {} · {} · {} ({:.1} s)", r.kind.label(), r.device, r.detail, r.secs);
        for m in &r.metrics {
            println!("  {:<40} {}", m.name, m.text());
        }
    }
    let errors = p.errors.lock().unwrap();
    for e in errors.iter() {
        println!("ERROR {e}");
    }
    if errors.is_empty() { 0 } else { 1 }
}
