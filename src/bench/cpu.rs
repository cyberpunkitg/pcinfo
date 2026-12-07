//! CPU benchmark: six kinds of work, each timed on one thread and then on every logical
//! processor at once. A kernel's score is its speed against a fixed reference rate (about
//! 1000 points for one thread of a Ryzen 7 9850X3D); the overall score is the geometric
//! mean of the six.

use super::{Measured, Metric, Progress};
use std::hint::black_box;
use std::sync::Barrier;
use std::time::{Duration, Instant};

/// Seconds each kernel is timed (after a short warm-up).
const SECS: f64 = 1.5;

struct Kernel {
    name: &'static str,
    /// Work units per second that score 1000 points.
    reference: f64,
}

const KERNELS: [Kernel; 6] = [
    Kernel { name: "Integer: sorting", reference: 500.0 },
    Kernel { name: "Integer: hashing", reference: 125_000.0 },
    Kernel { name: "Integer: compression", reference: 585.0 },
    Kernel { name: "Floating point: physics", reference: 1_700.0 },
    Kernel { name: "Floating point: matrices (SIMD)", reference: 4_500.0 },
    Kernel { name: "Floating point: fractal", reference: 530.0 },
];

/// One thread's data for the kernels (each thread has its own).
struct Data {
    rng: u64,
    sort: Vec<u32>,
    sort_src: Vec<u32>,
    hash: Vec<u64>,
    text: Vec<u8>,
    table: Vec<u32>,
    bodies: Bodies,
    a: faer::Mat<f64>,
    b: faer::Mat<f64>,
    c: faer::Mat<f64>,
}

fn next(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

impl Data {
    fn new(seed: u64) -> Data {
        let mut x = seed | 1;
        let sort_src: Vec<u32> = (0..256 * 1024).map(|_| next(&mut x) as u32).collect();
        let hash: Vec<u64> = (0..32 * 1024).map(|_| next(&mut x)).collect();
        // Text-like data made of words from a small vocabulary: compresses about 3:1.
        const WORDS: [&str; 24] = [
            "the ", "of ", "memory ", "core ", "clock ", "voltage ", "and ", "to ", "test ", "power ", "a ", "in ", "cache ", "thread ", "is ", "for ", "data ", "with ", "fan ", "speed ", "on ", "temperature ", "error ",
            "board ",
        ];
        let mut text = Vec::with_capacity(1 << 20);
        while text.len() < 1 << 20 {
            let r = next(&mut x);
            text.extend_from_slice(WORDS[(r % 24) as usize].as_bytes());
            if r >> 60 == 0 {
                text.extend_from_slice(format!("{} ", r >> 40 & 0xffff).as_bytes());
            }
        }
        text.truncate(1 << 20);
        let m = |i: usize, j: usize| ((i * 31 + j * 17) % 97) as f64 / 97.0 - 0.5;
        Data {
            rng: x,
            sort: sort_src.clone(),
            sort_src,
            hash,
            text,
            table: vec![0; 1 << 15],
            bodies: Bodies::new(512, seed),
            a: faer::Mat::from_fn(256, 256, m),
            b: faer::Mat::from_fn(256, 256, |i, j| m(j, i)),
            c: faer::Mat::zeros(256, 256),
        }
    }

    /// One unit of kernel `k`; returns something that depends on the work done.
    fn unit(&mut self, k: usize) -> u64 {
        match k {
            0 => {
                self.sort.copy_from_slice(&self.sort_src);
                // A different start each time, so the sort really works.
                let r = next(&mut self.rng) as u32;
                self.sort[0] ^= r;
                self.sort.sort_unstable();
                self.sort[self.sort.len() / 2] as u64
            }
            1 => hash(&self.hash),
            2 => lz(&self.text, &mut self.table),
            3 => {
                self.bodies.step();
                self.bodies.x[0].to_bits()
            }
            4 => {
                faer::linalg::matmul::matmul(self.c.as_mut(), faer::Accum::Replace, self.a.as_ref(), self.b.as_ref(), 1.0, faer::Par::Seq);
                self.c[(7, 9)].to_bits()
            }
            _ => mandel(160, 120, 256),
        }
    }
}

fn hash(data: &[u64]) -> u64 {
    let mut h = [0x9E37_79B9_7F4A_7C15u64, 0xC2B2_AE3D_27D4_EB4F, 0x1656_67B1_9E37_79F9, 0x27D4_EB2F_1656_67C5];
    for c in data.chunks_exact(4) {
        for k in 0..4 {
            h[k] = (h[k] ^ c[k]).wrapping_mul(0xFF51_AFD7_ED55_8CCD).rotate_left(31);
        }
    }
    h[0] ^ h[1].rotate_left(7) ^ h[2].rotate_left(13) ^ h[3].rotate_left(29)
}

/// Greedy LZ77 match finding (what a fast compressor does), counting the tokens.
fn lz(data: &[u8], table: &mut [u32]) -> u64 {
    table.fill(u32::MAX);
    let bits = table.len().trailing_zeros();
    let mut i = 0usize;
    let mut tokens = 0u64;
    while i + 4 <= data.len() {
        let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        let h = (v.wrapping_mul(2_654_435_761) >> (32 - bits)) as usize;
        let cand = table[h] as usize;
        table[h] = i as u32;
        if cand < i && i - cand < 65_536 && data[cand..cand + 4] == data[i..i + 4] {
            let mut l = 4;
            while i + l < data.len() && l < 258 && data[cand + l] == data[i + l] {
                l += 1;
            }
            i += l;
        } else {
            i += 1;
        }
        tokens += 1;
    }
    tokens
}

struct Bodies {
    x: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
    vx: Vec<f64>,
    vy: Vec<f64>,
    vz: Vec<f64>,
    m: Vec<f64>,
}

impl Bodies {
    fn new(n: usize, seed: u64) -> Bodies {
        let mut s = seed | 1;
        let mut r = || (next(&mut s) >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
        let mut v = |k: f64| (0..n).map(|_| r() * k).collect::<Vec<f64>>();
        Bodies { x: v(10.0), y: v(10.0), z: v(10.0), vx: v(0.1), vy: v(0.1), vz: v(0.1), m: v(1.0).iter().map(|m| m.abs() + 0.1).collect() }
    }

    /// One time step: every pair of bodies attracts.
    fn step(&mut self) {
        let n = self.x.len();
        let dt = 0.001;
        for i in 0..n {
            let (xi, yi, zi) = (self.x[i], self.y[i], self.z[i]);
            let (mut ax, mut ay, mut az) = (0.0, 0.0, 0.0);
            for j in 0..n {
                let (dx, dy, dz) = (self.x[j] - xi, self.y[j] - yi, self.z[j] - zi);
                let d2 = dx * dx + dy * dy + dz * dz + 0.01;
                let f = self.m[j] / (d2 * d2.sqrt());
                ax += dx * f;
                ay += dy * f;
                az += dz * f;
            }
            self.vx[i] += ax * dt;
            self.vy[i] += ay * dt;
            self.vz[i] += az * dt;
        }
        for i in 0..n {
            self.x[i] += self.vx[i] * dt;
            self.y[i] += self.vy[i] * dt;
            self.z[i] += self.vz[i] * dt;
        }
    }
}

fn mandel(w: usize, h: usize, max: u32) -> u64 {
    let mut total = 0u64;
    for py in 0..h {
        let cy = -1.2 + 2.4 * py as f64 / h as f64;
        for px in 0..w {
            let cx = -2.1 + 2.8 * px as f64 / w as f64;
            let (mut x, mut y, mut i) = (0.0f64, 0.0f64, 0u32);
            while i < max && x * x + y * y <= 4.0 {
                let t = x * x - y * y + cx;
                y = 2.0 * x * y + cy;
                x = t;
                i += 1;
            }
            total += i as u64;
        }
    }
    total
}

/// Runs kernel `k` on `threads` threads for SECS; returns units per second (all threads).
/// One thread runs on the performance cores of a hybrid CPU (Intel 12th generation and
/// newer): left to Windows it could land on an efficient core and score far lower.
fn rate(data: &mut [Data], k: usize, p: &Progress) -> f64 {
    let barrier = Barrier::new(data.len());
    let p_cores = if data.len() == 1 {
        let topo = crate::collect::cpu::topology();
        if topo.hybrid() { topo.performance_threads() } else { Vec::new() }
    } else {
        Vec::new()
    };
    let start = std::sync::OnceLock::new();
    let counts: Vec<(u64, f64)> = std::thread::scope(|sc| {
        let handles: Vec<_> = data
            .iter_mut()
            .map(|d| {
                let (barrier, start, p_cores) = (&barrier, &start, &p_cores);
                sc.spawn(move || {
                    crate::stress::keep_on(p_cores);
                    // Warm-up: clocks rise, caches fill.
                    let t = Instant::now();
                    while t.elapsed() < Duration::from_millis(250) {
                        black_box(d.unit(k));
                    }
                    barrier.wait();
                    let t0 = *start.get_or_init(Instant::now);
                    let mut n = 0u64;
                    while t0.elapsed().as_secs_f64() < SECS && !p.stopped() {
                        black_box(d.unit(k));
                        n += 1;
                    }
                    (n, t0.elapsed().as_secs_f64())
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or((0, 1.0))).collect()
    });
    // Each thread's own rate, summed (they end at slightly different times).
    counts.iter().map(|&(n, t)| n as f64 / t.max(1e-9)).sum()
}

fn geomean(v: &[f64]) -> f64 {
    (v.iter().map(|x| x.max(1e-9).ln()).sum::<f64>() / v.len() as f64).exp()
}

pub fn run(p: &Progress) -> Measured {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    p.set("CPU: preparing data", 0.0);
    let mut data: Vec<Data> = (0..threads).map(|i| Data::new(0x5EED_0000 + i as u64 * 7919)).collect();
    let n = KERNELS.len();
    let mut single = Vec::new();
    let mut multi = Vec::new();
    for (k, kern) in KERNELS.iter().enumerate() {
        p.set(format!("CPU, one thread: {}", kern.name), k as f32 / (2 * n) as f32);
        single.push(rate(&mut data[..1], k, p) / kern.reference * 1000.0);
        if p.stopped() {
            return Err("stopped".into());
        }
    }
    for (k, kern) in KERNELS.iter().enumerate() {
        p.set(format!("CPU, {threads} threads: {}", kern.name), (n + k) as f32 / (2 * n) as f32);
        multi.push(rate(&mut data, k, p) / kern.reference * 1000.0);
        if p.stopped() {
            return Err("stopped".into());
        }
    }
    let (s, m) = (geomean(&single), geomean(&multi));
    let mut metrics = vec![Metric::new("Single-thread score", s, "points", true), Metric::new(format!("Multi-thread score ({threads} threads)"), m, "points", true), Metric::new("Multi-thread / single-thread", m / s, "×", true)];
    for (k, kern) in KERNELS.iter().enumerate() {
        metrics.push(Metric::new(format!("{}, one thread", kern.name), single[k], "points", true));
    }
    for (k, kern) in KERNELS.iter().enumerate() {
        metrics.push(Metric::new(format!("{}, all threads", kern.name), multi[k], "points", true));
    }
    let isa = crate::stress::cpu::Isa::Auto.resolve().label();
    Ok((super::cpu_name(), format!("{threads} threads, widest instructions {isa}"), metrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernels_do_work() {
        let mut d = Data::new(1);
        for k in 0..KERNELS.len() {
            let a = d.unit(k);
            assert!(a != 0 || k == 0, "kernel {k}");
        }
        // The compressor finds matches in the text-like data.
        let tokens = lz(&d.text, &mut d.table);
        assert!(tokens < d.text.len() as u64 / 2, "{tokens}");
    }
}
