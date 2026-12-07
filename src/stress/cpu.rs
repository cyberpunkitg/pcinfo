//! CPU stress test, also used as "CPU + RAM" with a bigger data set.
//!
//! Every worker thread is pinned to one logical processor and repeats short calculations
//! (about 50 to 300 ms each) whose answers are checked by vote across threads
//! ([`super::Votes`]). Three kinds of calculation:
//! - **burn**: five points rotated again and again by angles kept in the L1 cache (two
//!   multiplies and two multiply-adds per rotation). Pure floating-point work in the
//!   widest registers: the most heat per core. A rotation keeps the length of a vector,
//!   so the values neither die out nor blow up, and a wrong bit at any step changes the
//!   final answer (a shrinking calculation would let an early error fade away).
//! - **integer**: multiply / xor / shift mixing on 64-bit integers (integer units).
//! - **stream**: read-modify-write passes over a buffer of the chosen size (L2, L3 or RAM),
//!   so the caches and the memory controller are part of the test.
//!
//! The instruction set decides the register width: SSE2 = 128 bits (2 doubles), AVX and
//! AVX2 = 256 bits (4), AVX-512 = 512 bits (8). SSE2 and AVX have no fused multiply-add,
//! so they multiply and add separately; AVX2 and AVX-512 use FMA.
//!
//! The same code is compiled once per instruction set (the `isa_kernels!` macro) with
//! `#[target_feature]`, and the matching copy is picked at run time, after checking that
//! the CPU supports it.

use super::{Limits, Run, Verdict, Worker, key, splitmix};
use crate::collect::cpu::Topology;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Isa {
    Auto,
    Sse,
    Avx,
    Avx2,
    Avx512,
}

impl Isa {
    pub const ALL: [Isa; 5] = [Isa::Auto, Isa::Sse, Isa::Avx, Isa::Avx2, Isa::Avx512];

    pub fn label(self) -> &'static str {
        match self {
            Isa::Auto => "Auto",
            Isa::Sse => "SSE2",
            Isa::Avx => "AVX",
            Isa::Avx2 => "AVX2 + FMA",
            Isa::Avx512 => "AVX-512",
        }
    }

    pub fn supported(self) -> bool {
        match self {
            Isa::Auto | Isa::Sse => true,
            Isa::Avx => is_x86_feature_detected!("avx"),
            Isa::Avx2 => is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"),
            Isa::Avx512 => is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512dq"),
        }
    }

    /// Auto becomes the widest set this CPU has.
    pub fn resolve(self) -> Isa {
        if self == Isa::Auto { [Isa::Avx512, Isa::Avx2, Isa::Avx, Isa::Sse].into_iter().find(|i| i.supported()).unwrap_or(Isa::Sse) } else { self }
    }

    fn lanes(self) -> usize {
        match self.resolve() {
            Isa::Avx512 => 8,
            Isa::Avx | Isa::Avx2 => 4,
            _ => 2,
        }
    }
}

/// How much memory each thread works through.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum DataSet {
    /// 256 KiB: stays in the core's own L2 cache.
    Small,
    /// The thread's share of the L3 cache.
    Medium,
    /// Main memory (up to 256 MiB per thread).
    Large,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    /// A mix of calculations: best at finding errors.
    Normal,
    /// The calculation that heats the CPU most, nothing else.
    Extreme,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Load {
    /// The same work all the time.
    Steady,
    /// Different work and data size every cycle, so power and clocks keep changing.
    Variable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Threads {
    /// One per logical processor.
    Auto,
    /// A chosen number, spread over the physical cores first.
    Fixed,
    /// One core at a time, in turn (finds the single core that fails, e.g. with Curve Optimizer).
    CoreCycling,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CpuSettings {
    pub isa: Isa,
    pub data: DataSet,
    pub mode: Mode,
    pub load: Load,
    pub threads: Threads,
    /// Thread count for [`Threads::Fixed`].
    pub fixed: usize,
    /// Seconds per core for [`Threads::CoreCycling`].
    pub cycle_secs: u32,
    /// Core cycling loads both SMT threads of the core instead of one.
    pub both_smt: bool,
    /// First cycle number: repeats the exact work of a cycle where an error was found.
    pub start_cycle: u64,
}

impl Default for CpuSettings {
    fn default() -> Self {
        Self::cpu()
    }
}

impl CpuSettings {
    pub fn cpu() -> Self {
        CpuSettings { isa: Isa::Auto, data: DataSet::Small, mode: Mode::Normal, load: Load::Steady, threads: Threads::Auto, fixed: 1, cycle_secs: 20, both_smt: false, start_cycle: 0 }
    }

    pub fn cpu_ram() -> Self {
        CpuSettings { data: DataSet::Large, ..Self::cpu() }
    }
}

/// Length of a cycle: the unit "start from cycle" and error reports count in.
pub const CYCLE_SECS: f64 = 10.0;

const BURN_LEN: usize = 2016; // 16 KB of (cos, sin, -sin) vectors: a multiple of 3 × 8 lanes
const INT_LEN: usize = 4096; // 32 KB
const SMALL_BYTES: usize = 256 << 10;
const BURN_VOPS: f64 = 1e9; // vector operations per burn call (about 100 ms on a modern core)
const INT_OPS: f64 = 4e8;
const STREAM_ELEMS: usize = 96 << 20;

macro_rules! isa_kernels {
    ($m:ident, $feat:literal, $V:ty, $N:literal, $set1:ident, $load:ident, $store:ident, $mul:ident, $xor:ident, |$a:ident, $b:ident, $c:ident| $madd:expr) => {
        #[allow(unused_unsafe)]
        mod $m {
            use std::arch::x86_64::*;
            const N: usize = $N;
            const PTS: usize = 5;

            #[inline]
            #[target_feature(enable = $feat)]
            unsafe fn madd($a: $V, $b: $V, $c: $V) -> $V {
                unsafe { $madd }
            }

            #[inline]
            #[target_feature(enable = $feat)]
            unsafe fn fold(v: &[$V]) -> u64 {
                let mut h = 0u64;
                for x in v {
                    let mut a = [0f64; N];
                    unsafe { $store(a.as_mut_ptr(), *x) };
                    for f in a {
                        h = crate::stress::splitmix(h ^ f.to_bits());
                    }
                }
                h
            }

            /// `rounds` passes over the rotations in `x` (vectors of cos, sin, -sin in
            /// turn); five points (re, im) per lane are rotated by each of them:
            /// re' = re·cos − im·sin, im' = re·sin + im·cos.
            #[target_feature(enable = $feat)]
            pub unsafe fn burn(x: &[f64], rounds: usize, seed: u64) -> u64 {
                unsafe {
                    let mut re = [$set1(0.0); PTS];
                    let mut im = [$set1(0.0); PTS];
                    for k in 0..PTS {
                        let a = crate::stress::unit(seed, k as u64) * std::f64::consts::PI;
                        re[k] = $set1(a.cos());
                        im[k] = $set1(a.sin());
                    }
                    let p = x.as_ptr();
                    let step = 3 * N;
                    let end = x.len() / step * step;
                    for _ in 0..rounds {
                        let mut i = 0;
                        while i < end {
                            let c = $load(p.add(i));
                            let sn = $load(p.add(i + N));
                            let ns = $load(p.add(i + 2 * N));
                            for k in 0..PTS {
                                let r = re[k];
                                re[k] = madd(r, c, $mul(im[k], ns));
                                im[k] = madd(r, sn, $mul(im[k], c));
                            }
                            i += step;
                        }
                    }
                    let mut all = re.to_vec();
                    all.extend_from_slice(&im);
                    fold(&all)
                }
            }

            /// Read-modify-write passes over `buf`; `extra` adds multiply-adds per
            /// element (more heat per byte). Every value written is folded into eight
            /// checksums (bitwise xor), so a wrong bit anywhere shows in the result.
            #[target_feature(enable = $feat)]
            pub unsafe fn stream(buf: &mut [f64], passes: usize, extra: usize) -> u64 {
                unsafe {
                    const J: usize = 8;
                    let m = $set1(-0.5);
                    let mut s = [$set1(0.0); J];
                    let p = buf.as_mut_ptr();
                    let step = J * N;
                    let end = buf.len() / step * step;
                    for pass in 0..passes {
                        let c = $set1(0.05 + 0.01 * (pass % 8) as f64);
                        let mut i = 0;
                        while i < end {
                            for j in 0..J {
                                let q = p.add(i + j * N);
                                let mut r = madd($load(q), m, c);
                                for _ in 0..extra {
                                    r = madd(r, m, c);
                                }
                                $store(q, r);
                                s[j] = $xor(s[j], r);
                            }
                            i += step;
                        }
                    }
                    fold(&s)
                }
            }

            /// Integer mixing (plain Rust: the compiler vectorizes it for this
            /// instruction set because of `target_feature`).
            #[target_feature(enable = $feat)]
            pub unsafe fn int_mix(data: &[u64], rounds: usize, seed: u64) -> u64 {
                let mut h = [0u64; 16];
                for (l, v) in h.iter_mut().enumerate() {
                    *v = crate::stress::splitmix(seed ^ l as u64);
                }
                for _ in 0..rounds {
                    for c in data.chunks_exact(16) {
                        for l in 0..16 {
                            let x = (h[l] ^ c[l]).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                            h[l] = x ^ (x >> 29) ^ (x << 11);
                        }
                    }
                }
                h.iter().fold(0, |a, &v| crate::stress::splitmix(a ^ v))
            }
        }
    };
}

isa_kernels!(sse, "sse2", __m128d, 2, _mm_set1_pd, _mm_loadu_pd, _mm_storeu_pd, _mm_mul_pd, _mm_xor_pd, |a, b, c| _mm_add_pd(_mm_mul_pd(a, b), c));
isa_kernels!(avx, "avx", __m256d, 4, _mm256_set1_pd, _mm256_loadu_pd, _mm256_storeu_pd, _mm256_mul_pd, _mm256_xor_pd, |a, b, c| _mm256_add_pd(_mm256_mul_pd(a, b), c));
isa_kernels!(avx2, "avx2,fma", __m256d, 4, _mm256_set1_pd, _mm256_loadu_pd, _mm256_storeu_pd, _mm256_mul_pd, _mm256_xor_pd, |a, b, c| _mm256_fmadd_pd(a, b, c));
isa_kernels!(avx512, "avx512f,avx512dq", __m512d, 8, _mm512_set1_pd, _mm512_loadu_pd, _mm512_storeu_pd, _mm512_mul_pd, _mm512_xor_pd, |a, b, c| _mm512_fmadd_pd(a, b, c));

// The callers check `Isa::supported` before a run starts.
fn burn(isa: Isa, x: &[f64], rounds: usize, seed: u64) -> u64 {
    unsafe {
        match isa {
            Isa::Avx512 => avx512::burn(x, rounds, seed),
            Isa::Avx2 => avx2::burn(x, rounds, seed),
            Isa::Avx => avx::burn(x, rounds, seed),
            _ => sse::burn(x, rounds, seed),
        }
    }
}

fn stream(isa: Isa, buf: &mut [f64], passes: usize, extra: usize) -> u64 {
    unsafe {
        match isa {
            Isa::Avx512 => avx512::stream(buf, passes, extra),
            Isa::Avx2 => avx2::stream(buf, passes, extra),
            Isa::Avx => avx::stream(buf, passes, extra),
            _ => sse::stream(buf, passes, extra),
        }
    }
}

fn int_mix(isa: Isa, data: &[u64], rounds: usize, seed: u64) -> u64 {
    unsafe {
        match isa {
            Isa::Avx512 => avx512::int_mix(data, rounds, seed),
            Isa::Avx2 => avx2::int_mix(data, rounds, seed),
            Isa::Avx => avx::int_mix(data, rounds, seed),
            _ => sse::int_mix(data, rounds, seed),
        }
    }
}

/// Rotations for `burn`: per step one vector each of cos, sin and -sin (`lanes` wide).
fn fill_rotations(x: &mut [f64], seed: u64, lanes: usize) {
    let step = 3 * lanes;
    for (j, chunk) in x.chunks_exact_mut(step).enumerate() {
        for l in 0..lanes {
            let a = super::unit(seed, (j * lanes + l) as u64) * std::f64::consts::PI;
            chunk[l] = a.cos();
            chunk[lanes + l] = a.sin();
            chunk[2 * lanes + l] = -a.sin();
        }
    }
}

fn fill(buf: &mut [f64], seed: u64, scale: f64) {
    for (i, v) in buf.iter_mut().enumerate() {
        *v = super::unit(seed, i as u64) * scale;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kernel {
    Burn,
    Int,
    Stream { extra: usize },
}

impl Kernel {
    fn id(self) -> u64 {
        match self {
            Kernel::Burn => 1,
            Kernel::Int => 2,
            Kernel::Stream { extra } => 100 + extra as u64,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kernel::Burn => "FMA burn",
            Kernel::Int => "integer",
            Kernel::Stream { extra: 0 } => "stream",
            Kernel::Stream { .. } => "heavy stream",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Step {
    kernel: Kernel,
    /// Elements (stream) or 0.
    len: usize,
    rounds: usize,
    seed: u64,
}

struct Plan {
    isa: Isa,
    mode: Mode,
    load: Load,
    /// Doubles per thread for the stream kernel.
    data_len: usize,
    cycling: bool,
    votes: super::Votes,
}

impl Plan {
    fn steps(&self, cycle: u64, pass: u64) -> Vec<Step> {
        let lanes = self.isa.lanes();
        let seed = key(&[if self.load == Load::Variable { cycle } else { 0 }, pass % 16]);
        // A burn step is 5 rotations of 2 multiplies + 2 multiply-adds.
        let burn = |scale: f64| Step { kernel: Kernel::Burn, len: 0, rounds: (BURN_VOPS * scale / (BURN_LEN / (3 * lanes) * 20) as f64).max(1.0) as usize, seed };
        let int = |scale: f64| Step { kernel: Kernel::Int, len: 0, rounds: (INT_OPS * scale / INT_LEN as f64).max(1.0) as usize, seed };
        let stream = |len: usize, extra: usize| Step { kernel: Kernel::Stream { extra }, len, rounds: (STREAM_ELEMS / len.max(1)).clamp(2, 8192), seed };
        let small = SMALL_BYTES / 8;
        match (self.load, self.mode) {
            (Load::Steady, Mode::Extreme) if self.data_len <= small => vec![burn(1.0)],
            (Load::Steady, Mode::Extreme) => vec![stream(self.data_len, 6)],
            (Load::Steady, Mode::Normal) => vec![burn(0.3), int(0.3), stream(self.data_len, 0)],
            (Load::Variable, mode) => {
                let h = splitmix(cycle ^ 0x5EED);
                let sizes: Vec<usize> = [2 << 10, 8 << 10, 32 << 10, 128 << 10, 512 << 10, 2 << 20].into_iter().filter(|&n| n < self.data_len).chain([self.data_len]).collect();
                let len = sizes[(h % sizes.len() as u64) as usize];
                let extra = if mode == Mode::Extreme { 6 } else { 0 };
                match (h >> 16) % 3 {
                    0 => vec![burn(if mode == Mode::Extreme { 1.0 } else { 0.5 })],
                    1 if mode == Mode::Normal => vec![int(0.5), burn(0.3)],
                    1 => vec![burn(1.0)],
                    _ => vec![stream(len, extra)],
                }
            }
        }
    }

    fn describe(&self, step: &Step, cycle: u64) -> String {
        let size = if step.len > 0 { format!(" over {}", bytes(step.len * 8)) } else { String::new() };
        format!("cycle {cycle}, {} {}{size}", self.isa.label(), step.kernel.name())
    }
}

pub fn bytes(n: usize) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
    } else if n >= 1 << 20 {
        format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64)
    } else {
        format!("{} KiB", n >> 10)
    }
}

/// Bytes each thread streams through for a data set.
pub fn data_bytes(data: DataSet, topo: &Topology, threads: usize) -> usize {
    match data {
        DataSet::Small => SMALL_BYTES,
        DataSet::Medium => {
            let l3 = topo.caches.iter().filter(|c| c.level == 3 && c.kind == 0).max_by_key(|c| c.size);
            let share = l3.map(|c| c.size as usize / c.threads.len().max(1)).unwrap_or(4 << 20);
            (share * 3 / 4).clamp(1 << 20, 32 << 20)
        }
        DataSet::Large => {
            let avail = crate::win::available_memory().unwrap_or(8 << 30) as usize;
            (avail * 2 / 5 / threads.max(1)).clamp(32 << 20, 256 << 20)
        }
    }
}

/// (logical processor, core index) for each worker.
fn layout(topo: &Topology, s: &CpuSettings) -> Vec<(u32, usize)> {
    let all: Vec<(u32, usize)> = topo.cores.iter().enumerate().flat_map(|(c, ts)| ts.iter().map(move |&t| (t, c))).collect();
    match s.threads {
        Threads::Auto => all,
        Threads::Fixed => {
            let most = topo.cores.iter().map(|c| c.len()).max().unwrap_or(1);
            let spread: Vec<(u32, usize)> = (0..most).flat_map(|k| topo.cores.iter().enumerate().filter_map(move |(c, ts)| ts.get(k).map(|&t| (t, c)))).collect();
            spread.into_iter().take(s.fixed.max(1)).collect()
        }
        Threads::CoreCycling => topo.cores.iter().enumerate().flat_map(|(c, ts)| ts.iter().take(if s.both_smt { ts.len() } else { 1 }).map(move |&t| (t, c))).collect(),
    }
}

pub fn start(name: &str, s: &CpuSettings, duration: Option<Duration>, limits: Limits, sensors: crate::sensors::Shared, topo: &Topology) -> Arc<Run> {
    super::launch_parts(name, duration, limits, sensors, vec![part(name, s, topo)])
}

pub fn part(name: &str, s: &CpuSettings, topo: &Topology) -> super::Part {
    let slots = layout(topo, s);
    let workers: Vec<Worker> = slots.iter().map(|&(t, c)| Worker::new(format!("Thread {t} (core {c})"), t, c)).collect();
    let cpus: std::collections::HashSet<u32> = slots.iter().map(|s| s.0).collect();
    let data_len = data_bytes(s.data, topo, slots.len()) / 8 / 64 * 64;
    let plan = Plan { isa: s.isa.resolve(), mode: s.mode, load: s.load, data_len, cycling: s.threads == Threads::CoreCycling, votes: super::Votes::new(cpus.len() > 1) };
    let s = s.clone();
    super::Part { name: name.to_string(), workers, body: Box::new(move |run, r| body(run, r, plan, s)) }
}

fn body(run: &Run, r: std::ops::Range<usize>, plan: Plan, s: CpuSettings) {
    let threads = match s.threads {
        Threads::Auto => format!("{} threads", r.len()),
        Threads::Fixed => format!("{} fixed threads", r.len()),
        Threads::CoreCycling => format!("core cycling, {} s per core{}", s.cycle_secs, if s.both_smt { ", both SMT threads" } else { "" }),
    };
    run.note(format!(
        "{} · {:?} · {:?} · {threads} · {} per thread",
        plan.isa.label(),
        plan.mode,
        plan.load,
        bytes(plan.data_len * 8)
    ));
    let mut cores: Vec<usize> = run.workers[r.clone()].iter().map(|w| w.core).collect();
    cores.dedup();
    std::thread::scope(|sc| {
        for w in r.clone() {
            let plan = &plan;
            std::thread::Builder::new().name(format!("stress-cpu-{w}")).spawn_scoped(sc, move || worker(run, w, plan)).expect("spawn CPU worker");
        }
        let mut focus = 0usize;
        let mut rounds = 0u64;
        let mut since = Instant::now();
        if plan.cycling {
            run.focus.store(cores[0], Ordering::Relaxed);
            run.note(format!("Testing core {}", cores[0]));
        }
        while !run.stopped() {
            // With core cycling every core must do the same work for the vote to compare
            // them, so the cycle moves on after each full round over the cores.
            let cycle = s.start_cycle + if plan.cycling { rounds } else { (run.secs() / CYCLE_SECS) as u64 };
            run.cycle.store(cycle, Ordering::Relaxed);
            if plan.cycling && since.elapsed().as_secs() >= s.cycle_secs as u64 {
                focus = (focus + 1) % cores.len();
                if focus == 0 {
                    rounds += 1;
                }
                since = Instant::now();
                run.focus.store(cores[focus], Ordering::Relaxed);
                run.note(format!("Testing core {}", cores[focus]));
            }
            let what = plan.steps(cycle, 0).iter().map(|st| st.kernel.name()).collect::<Vec<_>>().join(" + ");
            let core = if plan.cycling { format!(" · core {}", cores[focus]) } else { String::new() };
            run.set_status(format!("Cycle {cycle} · {} · {what}{core}", plan.isa.label()));
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

fn worker(run: &Run, w: usize, plan: &Plan) {
    let me = &run.workers[w];
    super::pin_to(me.cpu);
    super::below_normal();
    let mut x = vec![0f64; BURN_LEN];
    let mut ints = vec![0u64; INT_LEN];
    let mut big: Vec<f64> = Vec::new();
    let mut pass = 0u64;
    let focused = || !plan.cycling || run.focus.load(Ordering::Relaxed) == me.core;
    // Test hook: PCINFO_STRESS_FAULT=<logical processor> makes that thread report a wrong
    // bit now and then, to check that errors are caught and shown.
    let fault = std::env::var("PCINFO_STRESS_FAULT").ok().and_then(|v| v.parse::<u32>().ok()) == Some(me.cpu);
    while !run.stopped() {
        if !focused() {
            me.active.store(false, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        me.active.store(true, Ordering::Relaxed);
        let cycle = run.cycle.load(Ordering::Relaxed);
        for step in plan.steps(cycle, pass) {
            if run.stopped() || !focused() {
                break;
            }
            let got = match step.kernel {
                Kernel::Burn => {
                    fill_rotations(&mut x, step.seed, plan.isa.lanes());
                    burn(plan.isa, &x, step.rounds, step.seed)
                }
                Kernel::Int => {
                    for (i, v) in ints.iter_mut().enumerate() {
                        *v = splitmix(step.seed ^ i as u64);
                    }
                    int_mix(plan.isa, &ints, step.rounds, step.seed)
                }
                Kernel::Stream { extra } => {
                    if big.len() < step.len {
                        big = vec![0.0; step.len];
                    }
                    let b = &mut big[..step.len];
                    fill(b, step.seed, 1.0);
                    stream(plan.isa, b, step.rounds, extra)
                }
            };
            let got = if fault && pass % 5 == 3 { got ^ (1 << 17) } else { got };
            let k = key(&[step.kernel.id(), plan.isa as u64, step.len as u64, step.rounds as u64, step.seed]);
            let (verdict, late) = plan.votes.check(k, got, me.cpu, w);
            for (lw, g, e) in late {
                run.error(lw, format!("{}: result {g:016x}, the other threads got {e:016x}", plan.describe(&step, cycle)));
            }
            if let Verdict::Wrong { expected } = verdict {
                run.error(w, format!("{}: result {got:016x}, the other threads got {expected:016x}", plan.describe(&step, cycle)));
            }
            me.passes.fetch_add(1, Ordering::Relaxed);
        }
        pass += 1;
    }
    me.active.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every instruction set this CPU has gives the same answer twice, and the kernels
    /// finish (small sizes).
    #[test]
    fn kernels_repeatable() {
        let ints: Vec<u64> = (0..INT_LEN as u64).map(splitmix).collect();
        for isa in [Isa::Sse, Isa::Avx, Isa::Avx2, Isa::Avx512] {
            if !isa.supported() {
                continue;
            }
            let mut x = vec![0f64; BURN_LEN];
            fill_rotations(&mut x, 1, isa.lanes());
            assert_eq!(burn(isa, &x, 50, 1), burn(isa, &x, 50, 1), "{isa:?} burn");
            assert_ne!(burn(isa, &x, 50, 1), burn(isa, &x, 50, 2), "{isa:?} seed matters");
            let mut a = vec![0f64; 4096];
            let mut b = vec![0f64; 4096];
            fill(&mut a, 3, 1.0);
            fill(&mut b, 3, 1.0);
            assert_eq!(stream(isa, &mut a, 4, 6), stream(isa, &mut b, 4, 6), "{isa:?} stream");
            assert_eq!(int_mix(isa, &ints, 3, 9), int_mix(isa, &ints, 3, 9), "{isa:?} int");
        }
        // FMA rounds once, separate multiply + add twice: AVX and AVX2 differ, which is
        // why the instruction set is part of the vote key.
        if Isa::Avx2.supported() {
            let mut x = vec![0f64; BURN_LEN];
            fill_rotations(&mut x, 1, 4);
            assert_ne!(burn(Isa::Avx, &x, 50, 1), burn(Isa::Avx2, &x, 50, 1));
        }
    }

    /// The points keep their length (rotation), so nothing fades out or overflows, and
    /// a change of the first point's start value still shows after many rounds.
    #[test]
    fn burn_keeps_errors() {
        let isa = Isa::Sse;
        let mut x = vec![0f64; BURN_LEN];
        fill_rotations(&mut x, 7, 2);
        let a = burn(isa, &x, 20_000, 7);
        let b = burn(isa, &x, 20_000, 8);
        assert_ne!(a, b);
    }

    #[test]
    fn values_stay_bounded() {
        // A stuck or growing value would make the work trivial (or overflow to infinity).
        let mut b = vec![0f64; 4096];
        fill(&mut b, 5, 1.0);
        stream(Isa::Sse, &mut b, 200, 6);
        assert!(b.iter().all(|v| v.is_finite() && v.abs() < 4.0));
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test --release timing -- --ignored --nocapture`: how long one call of each
    /// kernel takes, to keep calls around 50–300 ms.
    #[test]
    #[ignore]
    fn timing() {
        let plan = |isa, mode, data_len| Plan { isa, mode, load: Load::Steady, data_len, cycling: false, votes: crate::stress::Votes::new(false) };
        for isa in [Isa::Sse, Isa::Avx, Isa::Avx2, Isa::Avx512] {
            if !isa.supported() {
                continue;
            }
            for (mode, len) in [(Mode::Normal, SMALL_BYTES / 8), (Mode::Extreme, SMALL_BYTES / 8), (Mode::Extreme, 4 << 20 >> 3), (Mode::Normal, 128 << 20 >> 3)] {
                let p = plan(isa, mode, len);
                let mut x = vec![0f64; BURN_LEN];
                let ints: Vec<u64> = (0..INT_LEN as u64).map(splitmix).collect();
                let mut big = vec![0f64; len];
                for st in p.steps(0, 0) {
                    let t = Instant::now();
                    match st.kernel {
                        Kernel::Burn => {
                            fill_rotations(&mut x, 1, isa.lanes());
                            burn(isa, &x, st.rounds, 1);
                        }
                        Kernel::Int => {
                            int_mix(isa, &ints, st.rounds, 1);
                        }
                        Kernel::Stream { extra } => {
                            fill(&mut big, 1, 1.0);
                            stream(isa, &mut big, st.rounds, extra);
                        }
                    }
                    println!("{:>10} {:?} {:>9} {:<12} {:>6.1} ms", isa.label(), mode, bytes(len * 8), st.kernel.name(), t.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
    }
}
