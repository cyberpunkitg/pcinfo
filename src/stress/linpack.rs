//! Linpack-like test: solve a dense system of linear equations A·x = b again and again.
//!
//! Solving needs an LU factorization (A = P·L·U, Gaussian elimination with row swaps),
//! about ⅔·n³ multiply-adds: for n = 16 000 that is 2.7 trillion. Done blockwise it turns
//! into matrix multiplication, the densest floating-point work there is, which is why
//! Linpack heats a CPU more than almost anything else.
//!
//! Two checks each run:
//! - the **residual** ‖A·x − b‖, scaled the way HPL (the Top500 benchmark) does it: a
//!   correct solution gives a small number (well under 16); a calculation error gives a
//!   huge one;
//! - the **bits** of x: the same input on the same threads gives exactly the same answer
//!   every run, so a different answer means the CPU made a mistake somewhere, even if
//!   the residual still looks fine.
//!
//! Versions:
//! - **Blocked**: one large system on all chosen threads, using the faer library's
//!   blocked LU (cache-friendly, vectorized, parallel; MIT licence).
//! - **Classic**: the 1979 LINPACK algorithm (column by column, `daxpy` loops) written
//!   here, one smaller system per thread; the threads' answers are compared with each
//!   other like in the CPU test, so an error names the thread.

use super::{Limits, Run, Verdict, Worker, key, splitmix, unit};
use crate::collect::cpu::Topology;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Version {
    Blocked,
    Classic,
}

impl Version {
    pub fn label(self) -> &'static str {
        match self {
            Version::Blocked => "Blocked (faer), all threads on one system",
            Version::Classic => "Classic LINPACK (1979), one system per thread",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LinpackSettings {
    pub version: Version,
    /// Only one thread per physical core (SMT siblings idle).
    pub physical_only: bool,
    /// Memory for the matrices.
    pub megabytes: u64,
    /// Instruction set for the classic version.
    pub isa: super::cpu::Isa,
}

impl Default for LinpackSettings {
    fn default() -> Self {
        LinpackSettings { version: Version::Blocked, physical_only: false, megabytes: 2048, isa: super::cpu::Isa::Auto }
    }
}

impl LinpackSettings {
    pub fn threads(&self, topo: &Topology) -> Vec<(u32, usize)> {
        topo.cores.iter().enumerate().flat_map(|(c, ts)| ts.iter().take(if self.physical_only { 1 } else { ts.len() }).map(move |&t| (t, c))).collect()
    }

    /// Matrix size: the whole budget (blocked) or a share per thread (classic). Never more
    /// than 80 % of free RAM, since running out of memory would end the program.
    pub fn n(&self, threads: usize) -> usize {
        let avail = crate::win::available_memory().unwrap_or(4 << 30) * 4 / 5;
        let budget = (self.megabytes << 20).min(avail) as f64;
        match self.version {
            Version::Blocked => (((budget / 8.0).sqrt() as usize) / 64 * 64).max(256),
            // The classic algorithm walks the whole rest of the matrix for every column,
            // so it slows down sharply once the matrices no longer fit in the caches.
            Version::Classic => (((budget / threads.max(1) as f64 / 8.0).sqrt() as usize) / 16 * 16).clamp(256, 1536),
        }
    }
}

fn flops(n: usize) -> f64 {
    let n = n as f64;
    2.0 / 3.0 * n * n * n + 2.0 * n * n
}

/// Matrix entry (row i, column j) for a seed: the same numbers can be made again for the
/// residual instead of keeping a copy of A.
#[inline]
fn a_entry(seed: u64, n: usize, i: usize, j: usize) -> f64 {
    unit(seed, (j * n + i) as u64)
}

#[inline]
fn b_entry(seed: u64, i: usize) -> f64 {
    unit(seed ^ 0xB0B, i as u64)
}

/// HPL's scaled residual ‖Ax − b‖∞ / ((‖A‖∞·‖x‖∞ + ‖b‖∞) · n · ε), with A made again
/// row by row from the seed. `par` splits the rows over the current rayon pool.
fn residual(seed: u64, n: usize, x: &[f64], par: bool) -> f64 {
    let row = |i: usize| -> (f64, f64) {
        let (mut ax, mut norm) = (0.0f64, 0.0f64);
        for (j, &xj) in x.iter().enumerate() {
            let a = a_entry(seed, n, i, j);
            ax += a * xj;
            norm += a.abs();
        }
        ((ax - b_entry(seed, i)).abs(), norm)
    };
    let (r, a_norm) = if par {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(row).reduce(|| (0.0f64, 0.0f64), |p, q| (p.0.max(q.0), p.1.max(q.1)))
    } else {
        (0..n).map(row).fold((0.0f64, 0.0f64), |p, q| (p.0.max(q.0), p.1.max(q.1)))
    };
    let x_norm = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let b_norm = (0..n).fold(0.0f64, |m, i| m.max(b_entry(seed, i).abs()));
    r / ((a_norm * x_norm + b_norm) * n as f64 * f64::EPSILON)
}

/// HPL's pass mark.
const RESIDUAL_LIMIT: f64 = 16.0;

fn checksum(x: &[f64]) -> u64 {
    x.iter().fold(0, |h, v| splitmix(h ^ v.to_bits()))
}

pub fn start(s: &LinpackSettings, duration: Option<Duration>, limits: Limits, sensors: crate::sensors::Shared, topo: &Topology) -> Arc<Run> {
    super::launch_parts("Linpack", duration, limits, sensors, vec![part(s, topo)])
}

pub fn part(s: &LinpackSettings, topo: &Topology) -> super::Part {
    let slots = s.threads(topo);
    let n = s.n(slots.len());
    let workers: Vec<Worker> = slots.iter().map(|&(t, c)| Worker::new(format!("Thread {t} (core {c})"), t, c)).collect();
    let s = s.clone();
    super::Part {
        name: "Linpack".into(),
        workers,
        body: Box::new(move |run, r| match s.version {
            Version::Blocked => blocked(run, r, n),
            Version::Classic => classic(run, r, n, s.isa.resolve()),
        }),
    }
}

fn blocked(run: &Run, slots: std::ops::Range<usize>, n: usize) {
    use faer::linalg::lu::partial_pivoting::{factor, solve};
    use faer::{Mat, Par};
    let cpus: Vec<u32> = run.workers[slots.clone()].iter().map(|w| w.cpu).collect();
    let threads = cpus.len();
    run.note(format!("Blocked LU, n = {n} ({} for the matrix), {threads} threads", super::cpu::bytes(n * n * 8)));
    // A thread pool of our own, one thread pinned to each chosen logical processor.
    let pool = match rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("stress-linpack-{i}"))
        .start_handler(move |i| {
            super::pin_to(cpus[i]);
            super::below_normal();
        })
        .build()
    {
        Ok(p) => p,
        Err(e) => {
            run.error_from("Linpack", format!("cannot start the threads: {e}"));
            return;
        }
    };
    for w in &run.workers[slots.clone()] {
        w.active.store(true, Ordering::Relaxed);
    }
    let par = Par::rayon(threads);
    let seed = 0x11AC_u64;
    let mut a = Mat::<f64>::zeros(n, n);
    let mut perm = vec![0usize; n];
    let mut perm_inv = vec![0usize; n];
    let mut scratch = faer::dyn_stack::MemBuffer::new(factor::lu_in_place_scratch::<usize, f64>(n, n, par, Default::default()).or(solve::solve_in_place_scratch::<usize, f64>(n, 1, par)));
    let mut reference: Option<u64> = None;
    let mut runs = 0u64;
    let mut best = 0.0f64;
    while !run.stopped() {
        pool.install(|| {
            use rayon::prelude::*;
            // Fill A column by column, in parallel.
            let stride = a.col_stride() as usize;
            let base = a.as_ptr_mut() as usize;
            (0..n).into_par_iter().for_each(|j| {
                let col = unsafe { std::slice::from_raw_parts_mut((base as *mut f64).add(j * stride), n) };
                for (i, v) in col.iter_mut().enumerate() {
                    *v = a_entry(seed, n, i, j);
                }
            });
        });
        if run.stopped() {
            break;
        }
        run.set_status(format!("Run {}: factorizing {n} × {n}", runs + 1));
        let t = Instant::now();
        let mut x = Mat::<f64>::from_fn(n, 1, |i, _| b_entry(seed, i));
        pool.install(|| {
            let stack = faer::dyn_stack::MemStack::new(&mut scratch);
            let (_, p) = factor::lu_in_place(a.as_mut(), &mut perm, &mut perm_inv, par, stack, Default::default());
            let stack = faer::dyn_stack::MemStack::new(&mut scratch);
            solve::solve_in_place(a.as_ref(), a.as_ref(), p, x.as_mut(), par, stack);
        });
        let secs = t.elapsed().as_secs_f64();
        let gflops = flops(n) / secs / 1e9;
        best = best.max(gflops);
        let xs: Vec<f64> = (0..n).map(|i| x[(i, 0)]).collect();
        run.set_status(format!("Run {}: checking the answer", runs + 1));
        let r = pool.install(|| residual(seed, n, &xs, true));
        let sum = checksum(&xs);
        runs += 1;
        let mut ok = true;
        if !(r < RESIDUAL_LIMIT) {
            ok = false;
            run.error_from("Linpack", format!("run {runs}: residual {r:.3e} is over {RESIDUAL_LIMIT} (the answer is wrong)"));
        }
        match reference {
            None => reference = Some(sum),
            Some(want) if want != sum => {
                ok = false;
                run.error_from("Linpack", format!("run {runs}: the answer's bits differ from run 1 for the same input (checksum {sum:016x}, run 1 had {want:016x})"));
            }
            _ => {}
        }
        for w in &run.workers[slots.clone()] {
            w.passes.fetch_add(1, Ordering::Relaxed);
        }
        run.note(format!("Run {runs}: {gflops:.0} GFLOPS in {secs:.1} s, residual {r:.4}{}", if ok { "" } else { " — ERROR" }));
        run.set_status(format!("{runs} runs, last {gflops:.0} GFLOPS, best {best:.0} GFLOPS"));
    }
    for w in &run.workers[slots.clone()] {
        w.active.store(false, Ordering::Relaxed);
    }
}

macro_rules! dgefa_isa {
    ($name:ident, $feat:literal, $fma:literal) => {
        /// LINPACK DGEFA + DGESL for one column-major n×n matrix; returns x in `b`.
        #[target_feature(enable = $feat)]
        unsafe fn $name(a: &mut [f64], n: usize, b: &mut [f64], stop: &dyn Fn() -> bool) -> Option<bool> {
            gefa_sl::<$fma>(a, n, b, stop)
        }
    };
}

dgefa_isa!(gefa_avx512, "avx512f,fma", true);
dgefa_isa!(gefa_avx2, "avx2,fma", true);
dgefa_isa!(gefa_avx, "avx", false);
dgefa_isa!(gefa_sse, "sse2", false);

/// The classic algorithm: for each column k, find the largest entry (pivot), swap rows,
/// scale the column, and subtract a multiple of it from every later column (`daxpy`).
/// Returns Some(false) for a singular matrix, None when stopped.
#[inline(always)]
fn gefa_sl<const FMA: bool>(a: &mut [f64], n: usize, b: &mut [f64], stop: &dyn Fn() -> bool) -> Option<bool> {
    let axpy = |t: f64, x: &[f64], y: &mut [f64]| {
        for (yi, &xi) in y.iter_mut().zip(x) {
            *yi = if FMA { t.mul_add(xi, *yi) } else { *yi + t * xi };
        }
    };
    let mut piv = vec![0usize; n];
    for k in 0..n.saturating_sub(1) {
        if k % 32 == 0 && stop() {
            return None;
        }
        let col_k = k * n;
        let l = (k..n).max_by(|&i, &j| a[col_k + i].abs().total_cmp(&a[col_k + j].abs())).unwrap_or(k);
        piv[k] = l;
        if a[col_k + l] == 0.0 {
            return Some(false);
        }
        a.swap(col_k + l, col_k + k);
        let t = -1.0 / a[col_k + k];
        for v in &mut a[col_k + k + 1..col_k + n] {
            *v *= t;
        }
        for j in k + 1..n {
            let col_j = j * n;
            let t = a[col_j + l];
            a.swap(col_j + l, col_j + k);
            let (left, right) = a.split_at_mut(col_j);
            axpy(t, &left[col_k + k + 1..col_k + n], &mut right[k + 1..n]);
        }
    }
    piv[n - 1] = n - 1;
    // Solve L·y = P·b, then U·x = y.
    for k in 0..n.saturating_sub(1) {
        let l = piv[k];
        let t = b[l];
        b.swap(l, k);
        let (bk, rest) = b.split_at_mut(k + 1);
        let _ = bk;
        axpy(t, &a[k * n + k + 1..k * n + n], rest);
    }
    for k in (0..n).rev() {
        b[k] /= a[k * n + k];
        let t = -b[k];
        let (head, _) = b.split_at_mut(k);
        axpy(t, &a[k * n..k * n + k], head);
    }
    Some(true)
}

fn gefa(isa: super::cpu::Isa, a: &mut [f64], n: usize, b: &mut [f64], stop: &dyn Fn() -> bool) -> Option<bool> {
    use super::cpu::Isa;
    unsafe {
        match isa {
            Isa::Avx512 => gefa_avx512(a, n, b, stop),
            Isa::Avx2 => gefa_avx2(a, n, b, stop),
            Isa::Avx => gefa_avx(a, n, b, stop),
            _ => gefa_sse(a, n, b, stop),
        }
    }
}

fn classic(run: &Run, r: std::ops::Range<usize>, n: usize, isa: super::cpu::Isa) {
    let threads = r.len();
    run.note(format!("Classic LINPACK, n = {n} per thread ({} each), {threads} threads, {}", super::cpu::bytes(n * n * 8), isa.label()));
    let votes = super::Votes::new(threads > 1);
    std::thread::scope(|sc| {
        for w in r.clone() {
            let votes = &votes;
            std::thread::Builder::new()
                .name(format!("stress-linpack-{w}"))
                .spawn_scoped(sc, move || {
                    let me = &run.workers[w];
                    super::pin_to(me.cpu);
                    super::below_normal();
                    me.active.store(true, Ordering::Relaxed);
                    let mut a = vec![0f64; n * n];
                    let mut b = vec![0f64; n];
                    let mut k = 0u64;
                    while !run.stopped() {
                        let seed = 0xC1A5 + k % 4;
                        for j in 0..n {
                            for i in 0..n {
                                a[j * n + i] = a_entry(seed, n, i, j);
                            }
                        }
                        for (i, v) in b.iter_mut().enumerate() {
                            *v = b_entry(seed, i);
                        }
                        let solved = gefa(isa, &mut a, n, &mut b, &|| run.stopped());
                        if solved.is_none() {
                            break;
                        } else if solved == Some(false) {
                            run.error(w, "the matrix came out singular (a zero pivot)");
                        } else {
                            let r = residual(seed, n, &b, false);
                            if !(r < RESIDUAL_LIMIT) {
                                run.error(w, format!("residual {r:.3e} is over {RESIDUAL_LIMIT} (the answer is wrong)"));
                            }
                            let (verdict, late) = votes.check(key(&[seed, n as u64, isa as u64]), checksum(&b), me.cpu, w);
                            for (lw, _, _) in late {
                                run.error(lw, "the answer differs from the other threads' (same system)");
                            }
                            if let Verdict::Wrong { .. } = verdict {
                                run.error(w, "the answer differs from the other threads' (same system)");
                            }
                            me.passes.fetch_add(1, Ordering::Relaxed);
                        }
                        k += 1;
                    }
                    me.active.store(false, Ordering::Relaxed);
                })
                .expect("spawn linpack worker");
        }
        while !run.stopped() {
            let done: u64 = run.workers[r.clone()].iter().map(|w| w.passes.load(Ordering::Relaxed)).sum();
            run.set_status(format!("{done} systems solved and checked"));
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_solves() {
        let n = 200;
        let seed = 5;
        let mut a: Vec<f64> = (0..n * n).map(|k| a_entry(seed, n, k % n, k / n)).collect();
        let mut b: Vec<f64> = (0..n).map(|i| b_entry(seed, i)).collect();
        assert_eq!(gefa(super::super::cpu::Isa::Sse, &mut a, n, &mut b, &|| false), Some(true));
        let r = residual(seed, n, &b, false);
        assert!(r < 1.0, "residual {r}");
    }

    /// faer gives bit-identical answers for the same input and thread count, which the
    /// blocked version relies on.
    #[test]
    fn blocked_is_repeatable() {
        use faer::linalg::lu::partial_pivoting::{factor, solve};
        use faer::{Mat, Par};
        let n = 700;
        let seed = 9;
        let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
        let par = Par::rayon(8);
        let once = || {
            let mut a = Mat::<f64>::from_fn(n, n, |i, j| a_entry(seed, n, i, j));
            let mut x = Mat::<f64>::from_fn(n, 1, |i, _| b_entry(seed, i));
            let mut perm = vec![0usize; n];
            let mut inv = vec![0usize; n];
            let mut mem = faer::dyn_stack::MemBuffer::new(factor::lu_in_place_scratch::<usize, f64>(n, n, par, Default::default()).or(solve::solve_in_place_scratch::<usize, f64>(n, 1, par)));
            pool.install(|| {
                let (_, p) = factor::lu_in_place(a.as_mut(), &mut perm, &mut inv, par, faer::dyn_stack::MemStack::new(&mut mem), Default::default());
                solve::solve_in_place(a.as_ref(), a.as_ref(), p, x.as_mut(), par, faer::dyn_stack::MemStack::new(&mut mem));
            });
            (0..n).map(|i| x[(i, 0)]).collect::<Vec<f64>>()
        };
        let x1 = once();
        let r = residual(seed, n, &x1, false);
        assert!(r < 1.0, "residual {r}");
        for _ in 0..3 {
            assert_eq!(checksum(&x1), checksum(&once()));
        }
    }
}
