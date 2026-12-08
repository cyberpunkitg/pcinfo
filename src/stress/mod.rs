//! Stress tests. Each test lives in its own module and runs as a [`Run`]: worker threads
//! do the work and check their own results, and a controller thread watches the clock,
//! the sensor limits and the error count, and stops everything when one of them says so.
//!
//! A test finds an error by computing something whose correct result is known and
//! comparing. For the CPU the "known" result is decided by vote: the same calculation
//! runs on several threads, two equal answers from different threads become the
//! reference, and any thread that answers differently has made a mistake (an unstable
//! core under Curve Optimizer / PBO typically does).

pub mod cooling;
pub mod combo;
pub mod cpu;
pub mod gpu;
pub mod gpu3d;
pub mod linpack;
pub mod memory;
pub mod report;
pub mod storage;
pub mod vram;

use crate::sensors::{Sensor, Shared};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Logical processor value for "not tied to a CPU thread" (memory blocks, the GPU...).
pub const NO_CPU: u32 = u32::MAX;

#[derive(Clone, Debug)]
pub struct ErrorEvent {
    /// Seconds since the test started.
    pub secs: f64,
    pub source: String,
    pub detail: String,
}

/// One worker of a running test: a CPU thread, a memory block, the GPU...
pub struct Worker {
    /// Name shown in the UI; empty hides the slot (tests that know their worker count only
    /// once they are running make spare slots and name the ones they use).
    label: Mutex<String>,
    /// Logical processor it is pinned to, or [`NO_CPU`].
    pub cpu: u32,
    /// Physical core of that processor (index into the topology), or usize::MAX.
    pub core: usize,
    /// Checked passes so far.
    pub passes: AtomicU64,
    pub errors: AtomicU64,
    /// Working right now (core cycling parks the cores that are not being tested).
    pub active: AtomicBool,
}

impl Worker {
    pub fn new(label: impl Into<String>, cpu: u32, core: usize) -> Worker {
        Worker { label: Mutex::new(label.into()), cpu, core, passes: AtomicU64::new(0), errors: AtomicU64::new(0), active: AtomicBool::new(false) }
    }

    pub fn label(&self) -> String {
        self.label.lock().unwrap().clone()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Running,
    /// The time limit was reached without errors.
    Passed,
    /// Stopped by the user without errors.
    Stopped,
    /// Errors were found.
    Failed,
    /// A sensor went over its limit.
    Limit,
}

/// Sensor limits and stop conditions. 0 switches a limit off.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Limits {
    pub stop_on_error: bool,
    pub cpu_temp: f64,
    pub gpu_temp: f64,
    pub gpu_hotspot: f64,
    /// Watts.
    pub cpu_power: f64,
    /// Volts (core voltage).
    pub cpu_voltage: f64,
    pub gpu_memtemp: f64,
    /// Watts (board power when the driver reports it).
    pub gpu_power: f64,
    /// Millivolts.
    pub gpu_voltage: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { stop_on_error: true, cpu_temp: 90.0, gpu_temp: 90.0, gpu_hotspot: 105.0, cpu_power: 0.0, cpu_voltage: 0.0, gpu_memtemp: 0.0, gpu_power: 0.0, gpu_voltage: 0.0 }
    }
}

/// One sensor limit: how it is shown and set, and the sensor it watches.
pub struct LimitKind {
    pub name: &'static str,
    pub unit: &'static str,
    pub max: f64,
    pub step: f64,
    pub value: fn(&mut Limits) -> &mut f64,
    /// The watched value now (of the GPU the tests run on, with several GPUs).
    pub sensor: fn(&[Sensor]) -> Option<f64>,
    /// Shown when the sensor is missing.
    pub missing: &'static str,
}

/// A sensor of the GPU the tests run on (see [`gpu::sensor_max`]).
fn gpu_max(snap: &[Sensor], suffix: &str) -> Option<f64> {
    gpu::sensor_max(snap, suffix)
}

const NEEDS_PAWNIO: &str = "not available: needs PawnIO and running as administrator";

pub const LIMITS: [LimitKind; 8] = [
    LimitKind { name: "CPU temperature", unit: "°C", max: 120.0, step: 0.5, value: |l| &mut l.cpu_temp, sensor: cpu_temp, missing: NEEDS_PAWNIO },
    LimitKind { name: "CPU power", unit: "W", max: 1000.0, step: 1.0, value: |l| &mut l.cpu_power, sensor: |s| find(s, |id| id == "cpu.power").map(|s| s.value), missing: NEEDS_PAWNIO },
    LimitKind { name: "CPU voltage", unit: "V", max: 2.0, step: 0.005, value: |l| &mut l.cpu_voltage, sensor: |s| find(s, |id| id == "cpu.vcore").map(|s| s.value), missing: NEEDS_PAWNIO },
    LimitKind { name: "GPU temperature", unit: "°C", max: 120.0, step: 0.5, value: |l| &mut l.gpu_temp, sensor: |s| gpu_max(s, ".temp"), missing: "no GPU sensor" },
    LimitKind { name: "GPU hotspot", unit: "°C", max: 130.0, step: 0.5, value: |l| &mut l.gpu_hotspot, sensor: |s| gpu_max(s, ".hotspot"), missing: "no GPU sensor" },
    LimitKind { name: "VRAM temperature", unit: "°C", max: 130.0, step: 0.5, value: |l| &mut l.gpu_memtemp, sensor: |s| gpu_max(s, ".memtemp"), missing: "no sensor for it" },
    LimitKind { name: "GPU power", unit: "W", max: 1000.0, step: 1.0, value: |l| &mut l.gpu_power, sensor: |s| gpu_max(s, ".tbp").or_else(|| gpu_max(s, ".power")), missing: "no GPU sensor" },
    LimitKind { name: "GPU voltage", unit: "mV", max: 1500.0, step: 5.0, value: |l| &mut l.gpu_voltage, sensor: |s| gpu_max(s, ".voltage"), missing: "no sensor for it" },
];

pub struct Run {
    pub name: String,
    pub started: Instant,
    pub duration: Option<Duration>,
    pub limits: Limits,
    pub workers: Vec<Worker>,
    stop: AtomicBool,
    errors: Mutex<Vec<ErrorEvent>>,
    log: Mutex<Vec<(f64, String)>>,
    /// What the test is doing right now: a line per part (and per drive...).
    statuses: Mutex<std::collections::BTreeMap<(usize, usize), String>>,
    outcome: Mutex<(Outcome, String, f64)>,
    /// Core being tested by core cycling (index into the topology).
    pub focus: AtomicUsize,
    /// Current cycle (tests that work in cycles).
    pub cycle: AtomicU64,
    /// Errors not tied to a worker slot.
    loose_errors: AtomicU64,
    /// Small picture of what a 3D test renders, for the UI.
    pub preview: Mutex<Option<Preview>>,
    /// The tests in this run and their worker slots.
    pub parts: Mutex<Vec<(String, std::ops::Range<usize>)>>,
    /// Everything has finished (the workers too) and the outcome is final.
    pub done: AtomicBool,
}

/// An RGBA8 picture; `n` grows with every new one.
#[derive(Clone)]
pub struct Preview {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
    pub n: u64,
}

const MAX_ERRORS_KEPT: usize = 2000;

impl Run {
    pub fn secs(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Ends the run (first caller wins) and tells the workers to stop.
    pub fn finish(&self, outcome: Outcome, why: impl Into<String>) {
        let mut o = self.outcome.lock().unwrap();
        if o.0 == Outcome::Running {
            *o = (outcome, why.into(), self.secs());
        }
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Stop button.
    pub fn request_stop(&self) {
        self.finish(Outcome::Stopped, "Stopped by the user");
    }

    /// Outcome, reason and when it ended (seconds since start).
    pub fn outcome(&self) -> (Outcome, String, f64) {
        self.outcome.lock().unwrap().clone()
    }

    pub fn error_count(&self) -> u64 {
        self.workers.iter().map(|w| w.errors.load(Ordering::Relaxed)).sum::<u64>() + self.loose_errors.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> Vec<ErrorEvent> {
        self.errors.lock().unwrap().clone()
    }

    pub fn log(&self) -> Vec<(f64, String)> {
        self.log.lock().unwrap().clone()
    }

    pub fn note(&self, text: impl Into<String>) {
        let t = self.secs();
        self.log.lock().unwrap().push((t, text.into()));
    }

    /// Names the worker slots from `first` on (the rest keep their names).
    pub fn set_labels(&self, first: usize, labels: &[String]) {
        for (w, l) in self.workers.iter().skip(first).zip(labels) {
            *w.label.lock().unwrap() = l.clone();
        }
    }

    /// Sets the status line of the part running on this thread.
    pub fn set_status(&self, text: impl Into<String>) {
        self.statuses.lock().unwrap().insert(PART.with(|p| p.get()), text.into());
    }

    /// What the test is doing, one line per part.
    pub fn status(&self) -> Vec<String> {
        self.statuses.lock().unwrap().values().filter(|s| !s.is_empty()).cloned().collect()
    }

    /// Records an error found by worker `w`.
    pub fn error(&self, w: usize, detail: impl Into<String>) {
        let worker = &self.workers[w];
        worker.errors.fetch_add(1, Ordering::Relaxed);
        self.push_error(worker.label(), detail.into());
    }

    /// Records an error that belongs to no worker slot.
    pub fn error_from(&self, source: impl Into<String>, detail: impl Into<String>) {
        self.loose_errors.fetch_add(1, Ordering::Relaxed);
        self.push_error(source.into(), detail.into());
    }

    fn push_error(&self, source: String, detail: String) {
        let secs = self.secs();
        {
            let mut e = self.errors.lock().unwrap();
            if e.len() < MAX_ERRORS_KEPT {
                e.push(ErrorEvent { secs, source: source.clone(), detail });
            }
        }
        if self.limits.stop_on_error {
            self.finish(Outcome::Failed, format!("Error found on {source}"));
        }
    }
}

/// One test inside a run: its worker slots and the code that drives them. A run is one
/// part (most tests) or several at once (Power, Combined); each part's body gets the range
/// of the run's worker slots that are its own.
pub struct Part {
    pub name: String,
    pub workers: Vec<Worker>,
    pub body: Box<dyn FnOnce(&Run, std::ops::Range<usize>) + Send>,
}

thread_local! {
    /// The status line this thread writes: (part, line within the part).
    static PART: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// For a thread a part starts: write status line `line` of the part the calling thread
/// belongs to. Returns a closure the new thread calls first.
pub fn status_line(line: usize) -> impl FnOnce() + Send {
    let part = PART.with(|p| p.get().0);
    move || PART.with(|p| p.set((part, line)))
}

/// Starts a run made of parts, each on its own thread. A part that crashes ends the run
/// as failed (the others would otherwise go on until the time limit).
pub fn launch_parts(name: &str, duration: Option<Duration>, limits: Limits, sensors: Shared, parts: Vec<Part>) -> Arc<Run> {
    let mut workers = Vec::new();
    let mut jobs = Vec::new();
    for p in parts {
        let r = workers.len()..workers.len() + p.workers.len();
        workers.extend(p.workers);
        jobs.push((p.name, r, p.body));
    }
    let layout: Vec<(String, std::ops::Range<usize>)> = jobs.iter().map(|(n, r, _)| (n.clone(), r.clone())).collect();
    let run = launch(name, duration, limits, sensors, workers, move |run| {
        std::thread::scope(|sc| {
            for (i, (pname, r, body)) in jobs.into_iter().enumerate() {
                let run = &run;
                std::thread::Builder::new()
                    .name(format!("stress-part-{i}"))
                    .spawn_scoped(sc, move || {
                        PART.with(|p| p.set((i, 0)));
                        if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(run, r))) {
                            let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                            let first = msg.lines().find(|l| !l.trim().is_empty()).unwrap_or("no message").trim().to_string();
                            run.note(format!("{pname} crashed: {msg}"));
                            run.error_from(pname.clone(), format!("the test stopped unexpectedly: {first}"));
                            run.finish(Outcome::Failed, format!("{pname} crashed"));
                        }
                    })
                    .expect("spawn stress part");
            }
        });
    });
    *run.parts.lock().unwrap() = layout;
    run
}

/// Starts a test. `workers` describes the worker slots; `body` runs the test on its own
/// thread and must return soon after `run.stopped()` turns true.
pub fn launch(name: &str, duration: Option<Duration>, limits: Limits, sensors: Shared, workers: Vec<Worker>, body: impl FnOnce(Arc<Run>) + Send + 'static) -> Arc<Run> {
    let run = new_run(name, duration, limits, workers);
    let r = run.clone();
    std::thread::Builder::new()
        .name("stress-control".into())
        .spawn(move || control(r, sensors, body))
        .expect("spawn stress controller");
    run
}

/// A run without a controller (the tests drive it directly).
pub fn new_run(name: &str, duration: Option<Duration>, limits: Limits, workers: Vec<Worker>) -> Arc<Run> {
    let run = Arc::new(Run {
        name: name.to_string(),
        started: Instant::now(),
        duration,
        limits,
        workers,
        stop: AtomicBool::new(false),
        errors: Mutex::new(Vec::new()),
        log: Mutex::new(Vec::new()),
        statuses: Mutex::new(Default::default()),
        outcome: Mutex::new((Outcome::Running, String::new(), 0.0)),
        focus: AtomicUsize::new(0),
        cycle: AtomicU64::new(0),
        loose_errors: AtomicU64::new(0),
        preview: Mutex::new(None),
        parts: Mutex::new(Vec::new()),
        done: AtomicBool::new(false),
    });
    run.note(format!("{name} started"));
    run
}

fn control(run: Arc<Run>, sensors: Shared, body: impl FnOnce(Arc<Run>) + Send + 'static) {
    let r = run.clone();
    let worker = std::thread::Builder::new().name("stress-body".into()).spawn(move || body(r)).expect("spawn stress body");
    // Say up front which limits cannot be watched on this PC.
    {
        let snap = sensors.lock().unwrap().snapshot.clone();
        if run.limits.cpu_temp > 0.0 && cpu_temp(&snap).is_none() {
            run.note("CPU temperature is not available, so its limit is not watched (needs PawnIO and administrator rights)");
        }
    }
    while !worker.is_finished() {
        std::thread::sleep(Duration::from_millis(200));
        if run.stopped() {
            continue;
        }
        if let Some(d) = run.duration
            && run.started.elapsed() >= d
        {
            run.finish(Outcome::Passed, "Time limit reached");
            continue;
        }
        let snap = sensors.lock().unwrap().snapshot.clone();
        if let Some(why) = over_limit(&run.limits, &snap) {
            run.note(why.clone());
            run.finish(Outcome::Limit, why);
        }
    }
    if let Err(e) = worker.join() {
        // A panic in the test itself (a bug, or a driver error wgpu turns into a panic)
        // must not read as a pass.
        let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        let first = msg.lines().find(|l| !l.trim().is_empty()).unwrap_or("no message").trim().to_string();
        run.error_from("Test", format!("the test stopped unexpectedly: {first}"));
        run.note(format!("Test crashed: {msg}"));
        run.finish(Outcome::Failed, "The test crashed");
    }
    // The body ended by itself (a test with a fixed amount of work).
    run.finish(Outcome::Passed, "Finished");
    let mut o = run.outcome.lock().unwrap();
    if run.error_count() > 0 && matches!(o.0, Outcome::Passed | Outcome::Stopped) {
        o.0 = Outcome::Failed;
    }
    let msg = format!("{} ended: {}", run.name, o.1);
    drop(o);
    run.note(msg);
    run.done.store(true, Ordering::Relaxed);
}

fn find<'a>(snap: &'a [Sensor], pred: impl Fn(&str) -> bool) -> Option<&'a Sensor> {
    snap.iter().find(|s| pred(&s.id))
}

pub fn cpu_temp(snap: &[Sensor]) -> Option<f64> {
    find(snap, |id| id == "cpu.temp").map(|s| s.value)
}

fn over_limit(l: &Limits, snap: &[Sensor]) -> Option<String> {
    let mut l = l.clone();
    for k in &LIMITS {
        let lim = *(k.value)(&mut l);
        if lim > 0.0
            && let Some(v) = (k.sensor)(snap)
            && v >= lim
        {
            let digits = if k.step < 0.1 { 3 } else { 0 };
            return Some(format!("{} {v:.digits$} {} reached the {lim:.digits$} {} limit", k.name, k.unit, k.unit));
        }
    }
    None
}

/// Reference results decided by vote (see the module notes).
pub struct Votes {
    map: Mutex<HashMap<u64, Vote>>,
    /// Two equal answers must come from different CPUs (false when only one CPU works).
    distinct: bool,
}

#[derive(Default)]
struct Vote {
    reference: Option<u64>,
    seen: Vec<(u64, u32, usize)>,
}

pub enum Verdict {
    Ok,
    /// No reference yet.
    Pending,
    Wrong { expected: u64 },
}

/// A result that turned out wrong once the reference was decided: (worker, got, expected).
pub type Late = Vec<(usize, u64, u64)>;

impl Votes {
    pub fn new(distinct: bool) -> Votes {
        Votes { map: Mutex::new(HashMap::new()), distinct }
    }

    /// Checks `value` computed by worker `w` on logical processor `cpu` for calculation `key`.
    pub fn check(&self, key: u64, value: u64, cpu: u32, w: usize) -> (Verdict, Late) {
        let mut map = self.map.lock().unwrap();
        let v = map.entry(key).or_default();
        if let Some(r) = v.reference {
            return (if r == value { Verdict::Ok } else { Verdict::Wrong { expected: r } }, Vec::new());
        }
        let agree = v.seen.iter().any(|&(val, c, _)| val == value && (!self.distinct || c != cpu));
        v.seen.push((value, cpu, w));
        if !agree {
            return (Verdict::Pending, Vec::new());
        }
        v.reference = Some(value);
        let late = v.seen.iter().filter(|&&(val, _, _)| val != value).map(|&(val, _, w)| (w, val, value)).collect();
        v.seen.clear();
        (Verdict::Ok, late)
    }
}

/// Pins the calling thread to one logical processor.
pub fn pin_to(cpu: u32) {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    let ga = GROUP_AFFINITY { Mask: 1usize << (cpu % 64), Group: (cpu / 64) as u16, Reserved: [0; 3] };
    unsafe {
        let _ = SetThreadGroupAffinity(GetCurrentThread(), &ga, None);
    }
}

/// Keeps the calling thread on the given logical processors (those of the first processor
/// group among them): Windows still picks which one. Empty: nothing changes.
pub fn keep_on(cpus: &[u32]) {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    let Some(&first) = cpus.first() else { return };
    let group = first / 64;
    let mask = cpus.iter().filter(|&&c| c / 64 == group).fold(0usize, |m, &c| m | 1usize << (c % 64));
    let ga = GROUP_AFFINITY { Mask: mask, Group: group as u16, Reserved: [0; 3] };
    unsafe {
        let _ = SetThreadGroupAffinity(GetCurrentThread(), &ga, None);
    }
}

/// Lowers the calling thread's priority a step, so the window and the sensors stay smooth
/// while every CPU thread is busy.
pub fn below_normal() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// SplitMix64: a fast, good-quality way to turn a counter into pseudo-random bits.
pub fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A pseudo-random number in [-1, 1) from a seed and an index.
pub fn unit(seed: u64, i: u64) -> f64 {
    (splitmix(seed ^ i.wrapping_mul(0xD1B5_4A32_D192_ED03)) >> 11) as f64 * (2.0 / (1u64 << 53) as f64) - 1.0
}

/// Mixes several numbers into one key.
pub fn key(parts: &[u64]) -> u64 {
    parts.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &p| splitmix(h ^ p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vote_decides_and_flags_late_errors() {
        let v = Votes::new(true);
        // Thread 0 answers wrong first, threads 1 and 2 agree: 0 is flagged.
        assert!(matches!(v.check(7, 111, 0, 0).0, Verdict::Pending));
        assert!(matches!(v.check(7, 222, 1, 1).0, Verdict::Pending));
        let (verdict, late) = v.check(7, 222, 2, 2);
        assert!(matches!(verdict, Verdict::Ok));
        assert_eq!(late, vec![(0, 111, 222)]);
        assert!(matches!(v.check(7, 333, 3, 3).0, Verdict::Wrong { expected: 222 }));
        // The same CPU twice does not make a reference when CPUs must differ.
        assert!(matches!(v.check(8, 5, 0, 0).0, Verdict::Pending));
        assert!(matches!(v.check(8, 5, 0, 0).0, Verdict::Pending));
        assert!(matches!(Votes::new(false).check(9, 5, 0, 0).0, Verdict::Pending));
    }

    #[test]
    fn unit_range() {
        for i in 0..10_000 {
            let u = unit(42, i);
            assert!((-1.0..1.0).contains(&u));
        }
    }
}

/// `pcinfo --stress <cpu|cpuram> <seconds> [isa=avx512] [mode=extreme] [load=variable]
/// [threads=N|cycle] [data=medium|large] [gpu=<part of a GPU's name>]`: runs a test without
/// a window and prints what happened. Exit code 0 = passed, 1 = errors or a limit, 2 = bad arguments.
pub fn cli(args: &[String]) -> i32 {
    use cpu::{CpuSettings, DataSet, Isa, Load, Mode, Threads};
    let test = args.first().map(|s| s.to_lowercase()).unwrap_or_default();
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let duration = Some(Duration::from_secs(secs));
    let topo = crate::collect::cpu::topology();
    // Limits for every test: lim_<field>=value (cpu_temp, gpu_power, gpu_voltage...).
    let mut limits = Limits::default();
    let args: Vec<String> = args
        .iter()
        .filter(|kv| {
            if *kv == "save" {
                CLI_SAVE.store(true, Ordering::Relaxed);
                return false;
            }
            if let Some(g) = kv.strip_prefix("gpu=") {
                gpu::choose_for_now(g);
                return false;
            }
            let Some((k, v)) = kv.strip_prefix("lim_").and_then(|r| r.split_once('=')) else { return true };
            let mut j = serde_json::to_value(&limits).unwrap_or_default();
            let parsed = if k == "stop_on_error" { serde_json::Value::Bool(v == "1" || v == "true") } else { serde_json::json!(v.parse::<f64>().unwrap_or(0.0)) };
            if let Some(slot) = j.get_mut(k) {
                *slot = parsed;
                limits = serde_json::from_value(j).unwrap_or(limits.clone());
            } else {
                println!("unknown limit: {k}");
            }
            false
        })
        .cloned()
        .collect();
    let args = &args[..];
    if test == "linpack" {
        let mut l = linpack::LinpackSettings::default();
        for kv in args.iter().skip(2) {
            let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), ""));
            match (k, v) {
                ("mb", n) if n.parse::<u64>().is_ok() => l.megabytes = n.parse().unwrap(),
                ("version", "classic") => l.version = linpack::Version::Classic,
                ("threads", "physical") => l.physical_only = true,
                _ => println!("ignored: {kv}"),
            }
        }
        let sensors = crate::sensors::start(|| {});
        let run = linpack::start(&l, duration, limits.clone(), sensors.clone(), &topo);
        return report(&run, &sensors);
    }
    if test == "vram" {
        let mut v = vram::VramSettings::default();
        for kv in args.iter().skip(2) {
            let (k, val) = kv.split_once('=').unwrap_or((kv.as_str(), ""));
            match (k, val.parse::<u64>().ok()) {
                ("mb", Some(n)) => {
                    v.by_percent = false;
                    v.megabytes = n;
                }
                ("pct", Some(n)) => v.percent = n as u32,
                _ => println!("ignored: {kv}"),
            }
        }
        let sensors = crate::sensors::start(|| {});
        let run = vram::start(&v, duration, limits.clone(), sensors.clone());
        return report(&run, &sensors);
    }
    if test == "3d" {
        let mut g = gpu3d::Gpu3dSettings::default();
        for kv in args.iter().skip(2) {
            let (k, val) = kv.split_once('=').unwrap_or((kv.as_str(), ""));
            match (k, val) {
                ("load", v) if gpu3d::GpuLoad::ALL.iter().any(|l| l.label().replace(' ', "").eq_ignore_ascii_case(v)) => {
                    g.load = *gpu3d::GpuLoad::ALL.iter().find(|l| l.label().replace(' ', "").eq_ignore_ascii_case(v)).unwrap()
                }
                ("level", v) if gpu3d::Complexity::ALL.iter().any(|l| l.label().eq_ignore_ascii_case(v)) => {
                    g.complexity = *gpu3d::Complexity::ALL.iter().find(|l| l.label().eq_ignore_ascii_case(v)).unwrap()
                }
                ("res", v) if v.parse::<usize>().is_ok_and(|i| i < gpu3d::RESOLUTIONS.len()) => g.resolution = v.parse().unwrap(),
                ("switch", v) if v.parse::<u32>().is_ok() => g.switch_ms = v.parse().unwrap(),
                _ => println!("ignored: {kv}"),
            }
        }
        let sensors = crate::sensors::start(|| {});
        let run = gpu3d::start(&g, duration, limits.clone(), sensors.clone());
        return report(&run, &sensors);
    }
    if matches!(test.as_str(), "power" | "monitor" | "storage" | "combined") {
        let sensors = crate::sensors::start(|| {});
        let opts: Vec<(&str, &str)> = args.iter().skip(2).map(|kv| kv.split_once('=').unwrap_or((kv.as_str(), ""))).collect();
        let drives: Vec<String> = opts.iter().filter(|(k, _)| *k == "drive").map(|(_, v)| format!("{}:\\", v.trim_end_matches([':', '\\']))).collect();
        let mb = opts.iter().find(|(k, _)| *k == "mb").and_then(|(_, v)| v.parse().ok()).unwrap_or(1024);
        let storage = storage::StorageSettings { drives, megabytes: mb, passes: opts.iter().find(|(k, _)| *k == "passes").and_then(|(_, v)| v.parse().ok()).unwrap_or(2) };
        let parts = match test.as_str() {
            "power" => combo::power_parts(&combo::PowerSettings { cpu: if opts.iter().any(|o| o.0 == "linpack") { combo::PowerCpu::Linpack } else { combo::PowerCpu::Burn }, ..Default::default() }, &topo),
            "monitor" => vec![combo::monitor_part()],
            "storage" => vec![storage::part(&storage)],
            _ => {
                let has = |k: &str| opts.iter().any(|o| o.0 == k);
                let c = combo::CombinedSettings {
                    cpu: if has("cpu") { combo::CpuChoice::Cpu } else if has("linpack") { combo::CpuChoice::Linpack } else { combo::CpuChoice::None },
                    memory: has("memory"),
                    gpu3d: has("3d"),
                    vram: has("vram"),
                    storage: !storage.drives.is_empty(),
                    priority: combo::Priority::Normal,
                };
                let (cpu, cpu_ram, lin, mem, g3d, vr) = (cpu::CpuSettings::cpu(), cpu::CpuSettings::cpu_ram(), linpack::LinpackSettings::default(), memory::MemSettings { percent: 30, ..Default::default() }, gpu3d::Gpu3dSettings::default(), vram::VramSettings { percent: 40, ..Default::default() });
                combo::combined_parts(&c, &combo::Pages { cpu: &cpu, cpu_ram: &cpu_ram, linpack: &lin, memory: &mem, gpu3d: &g3d, vram: &vr, storage: &storage }, &topo)
            }
        };
        let name = match test.as_str() {
            "power" => "Power",
            "monitor" => "Monitoring",
            "storage" => "Storage",
            _ => "Combined",
        };
        let run = launch_parts(name, duration, limits.clone(), sensors.clone(), parts);
        return report(&run, &sensors);
    }
    if test == "memory" {
        let mut m = memory::MemSettings::default();
        for kv in args.iter().skip(2) {
            let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), ""));
            match (k, v.parse::<u64>().ok()) {
                ("mb", Some(n)) => {
                    m.by_percent = false;
                    m.megabytes = n;
                }
                ("pct", Some(n)) => m.percent = n as u32,
                ("threads", Some(n)) => {
                    m.auto_threads = false;
                    m.threads = n as usize;
                }
                ("preset", _) => {
                    if let Some(p) = memory::Preset::ALL.into_iter().find(|p| p.label().eq_ignore_ascii_case(v)) {
                        m.preset = p;
                    }
                }
                _ => println!("ignored: {kv}"),
            }
        }
        let sensors = crate::sensors::start(|| {});
        let run = memory::start(&m, duration, limits.clone(), sensors.clone(), &topo);
        return report(&run, &sensors);
    }
    let mut s = match test.as_str() {
        "cpu" => CpuSettings::cpu(),
        "cpuram" => CpuSettings::cpu_ram(),
        _ => {
            println!("usage: pcinfo --stress <cpu|cpuram> <seconds> [isa=sse|avx|avx2|avx512] [mode=normal|extreme] [load=steady|variable] [threads=N|cycle] [data=medium|large]");
            println!("       pcinfo --stress memory <seconds> [mb=N | pct=N] [preset=standard|heat|thorough|quick] [threads=N]");
            println!("       pcinfo --stress linpack <seconds> [mb=N] [version=classic] [threads=physical]");
            println!("       pcinfo --stress vram <seconds> [mb=N | pct=N]");
            println!("       pcinfo --stress power <seconds> [linpack]");
            println!("       pcinfo --stress monitor <seconds>");
            println!("       pcinfo --stress storage <seconds> drive=D [drive=E] [mb=N] [passes=N]");
            println!("       pcinfo --stress combined <seconds> [cpu|linpack] [memory] [3d] [vram] [drive=D]");
            println!("       pcinfo --stress 3d <seconds> [load=steady|variable|switch|coilwhine] [level=light|heavy|extreme] [res=0..3] [switch=ms]");
            return 2;
        }
    };
    for kv in args.iter().skip(2) {
        let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), ""));
        match (k, v) {
            ("isa", "sse") => s.isa = Isa::Sse,
            ("isa", "avx") => s.isa = Isa::Avx,
            ("isa", "avx2") => s.isa = Isa::Avx2,
            ("isa", "avx512") => s.isa = Isa::Avx512,
            ("mode", "extreme") => s.mode = Mode::Extreme,
            ("load", "variable") => s.load = Load::Variable,
            ("data", "medium") => s.data = DataSet::Medium,
            ("data", "large") => s.data = DataSet::Large,
            ("threads", "cycle") => {
                s.threads = Threads::CoreCycling;
                s.cycle_secs = 5;
            }
            ("threads", n) if n.parse::<usize>().is_ok() => {
                s.threads = Threads::Fixed;
                s.fixed = n.parse().unwrap();
            }
            _ => println!("ignored: {kv}"),
        }
    }
    if !s.isa.supported() {
        println!("{} is not supported by this CPU", s.isa.label());
        return 2;
    }
    let sensors = crate::sensors::start(|| {});
    let run = cpu::start(&test, &s, duration, limits.clone(), sensors.clone(), &topo);
    report(&run, &sensors)
}

/// `save` among the CLI arguments: write the HTML report and the history entry too.
static CLI_SAVE: AtomicBool = AtomicBool::new(false);

/// Waits for the run to end and prints what happened.
fn report(run: &Run, sensors: &Shared) -> i32 {
    if !CLI_SAVE.load(Ordering::Relaxed) {
        return print_report(run, sensors);
    }
    std::thread::scope(|sc| {
        let meta = report::Meta { test: run.name.clone(), plan: None, gpu_test: false, auto_confirm: false, save: true };
        let rec = sc.spawn(move || report::record(run, sensors, &meta));
        let code = print_report(run, sensors);
        if let Ok(rec) = rec.join() {
            println!("report: {}", rec.report.as_deref().unwrap_or("not written"));
        }
        code
    })
}

fn print_report(run: &Run, sensors: &Shared) -> i32 {
    let mut seen = 0usize;
    while run.outcome().0 == Outcome::Running || !run.log().last().is_some_and(|l| l.1.contains("ended")) {
        std::thread::sleep(Duration::from_millis(200));
        let n = sensors.lock().unwrap().snapshot.len();
        if n != seen {
            println!("[{:6.1} s] sensors: {n}", run.secs());
            seen = n;
        }
    }
    for (t, line) in run.log() {
        println!("[{t:6.1} s] {line}");
    }
    let passes: u64 = run.workers.iter().map(|w| w.passes.load(Ordering::Relaxed)).sum();
    {
        let st = sensors.lock().unwrap();
        if let Some(l) = st.snapshot.iter().find(|x| x.id == "cpu.load") {
            let h: Vec<f64> = l.history.iter().map(|p| p[0]).collect();
            let gaps = h.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
            println!("sensor samples: {} over {:.1} s, longest gap {gaps:.1} s", h.len(), h.last().unwrap_or(&0.0) - h.first().unwrap_or(&0.0));
        }
    }
    let snap = sensors.lock().unwrap().snapshot.clone();
    let max = |id: &str| snap.iter().find(|x| x.id == id).map(|x| x.max);
    println!("checked passes: {passes}, errors: {}", run.error_count());
    for w in run.workers.iter().filter(|w| !w.label().is_empty()) {
        println!("  {:<22} passes {:>5}  errors {}", w.label(), w.passes.load(Ordering::Relaxed), w.errors.load(Ordering::Relaxed));
    }
    if let Some(t) = max("cpu.temp") {
        println!("CPU temperature max: {t:.1} °C");
    }
    if let Some(p) = max("cpu.power") {
        println!("CPU power max: {p:.0} W");
    }
    if let Some(g) = gpu::test_gpu().filter(|_| gpu::gpus().len() > 1) {
        println!("GPU sensors and GPU tests: {}", g.name);
    }
    for suffix in [".temp", ".hotspot", ".power", ".tbp", ".vram"] {
        for x in gpu::test_sensors(&snap, suffix) {
            println!("{} max: {}", x.name, x.unit.format(x.max));
        }
    }
    for e in run.errors().iter().take(20) {
        println!("ERROR {:.1} s {}: {}", e.secs, e.source, e.detail);
    }
    let (o, why, _) = run.outcome();
    println!("outcome: {o:?} ({why})");
    if o == Outcome::Passed { 0 } else { 1 }
}
