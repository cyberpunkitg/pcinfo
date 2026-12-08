//! CPU test of the 3D score: a flock of 131 072 birds, the kind of work a game's physics
//! and AI do every frame. Each bird looks at the birds near it (keeps its distance, flies
//! the way they fly, stays with the group). Finding neighbours uses a grid of cells: the
//! birds are sorted by cell every step, so each bird only checks the 27 cells around it.
//! The sorting is one thread; the birds are then moved on every thread at once.
//!
//! Every round starts from the same flock and runs [`STEPS`] steps, so every round is the
//! same work, and the result must come out bit for bit the same each time. A different
//! result means the CPU miscalculated (an unstable overclock or undervolt).
//!
//! Two sizes ([`Size`]):
//! - small: 131 072 birds (about 7 MB with the sorted copy), on every thread: how much work
//!   the whole CPU gets through (the work score);
//! - big: 1 048 576 birds (about 55 MB), on at most [`GAME_THREADS`] threads: like a game's
//!   world, which a few threads walk through every frame and which no longer fits in the
//!   usual 16–32 MB of L3 cache, so the cache size and the memory delay count, as they do
//!   for frame rates in CPU-limited games (the gaming score).

use super::Progress;
use rayon::prelude::*;
use std::time::Instant;

pub const SECS: f64 = 12.0;
/// A cell is as wide as a bird sees; the world is G cells per side with 4 birds per cell
/// on average (the same density at both sizes).
const CELL: f32 = 4.0;
const SEE2: f32 = CELL * CELL;
const STEPS: usize = 40;
/// Threads of the gaming CPU test: games keep about this many busy.
pub const GAME_THREADS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    /// 32 cells per side, 131 072 birds.
    Small,
    /// 64 cells per side, 1 048 576 birds.
    Big,
}

const fn birds(g: usize) -> usize {
    g * g * g * 4
}

#[derive(Clone, Copy, Default)]
struct Bird {
    p: [f32; 3],
    v: [f32; 3],
}

fn flock<const G: usize>() -> Vec<Bird> {
    let bx = G as f32 * CELL;
    let mut s = 0xB1_4D5u64;
    let mut r = || {
        s = crate::stress::splitmix(s);
        (s >> 40) as f32 / (1u64 << 24) as f32
    };
    (0..birds(G)).map(|_| Bird { p: [r() * bx, r() * bx, r() * bx], v: [r() - 0.5, r() - 0.5, r() - 0.5] }).collect()
}

fn coord<const G: usize>(x: f32) -> usize {
    ((x / CELL) as usize).min(G - 1)
}

fn cell_of<const G: usize>(p: [f32; 3]) -> usize {
    (coord::<G>(p[2]) * G + coord::<G>(p[1])) * G + coord::<G>(p[0])
}

/// The shortest way across the box's edges (the world wraps around).
fn across<const G: usize>(d: f32) -> f32 {
    let bx = G as f32 * CELL;
    if d > bx * 0.5 {
        d - bx
    } else if d < -bx * 0.5 {
        d + bx
    } else {
        d
    }
}

struct World<const G: usize> {
    birds: Vec<Bird>,
    sorted: Vec<Bird>,
    cells: Vec<u32>,
    /// First bird of each cell in `sorted` (one more entry at the end).
    start: Vec<u32>,
}

impl<const G: usize> World<G> {
    fn new() -> World<G> {
        World { birds: flock::<G>(), sorted: vec![Bird::default(); birds(G)], cells: vec![0; birds(G)], start: vec![0; G * G * G + 1] }
    }

    fn step(&mut self) {
        // Sort by cell (counting sort).
        self.cells.par_iter_mut().zip(self.birds.par_iter()).for_each(|(c, b)| *c = cell_of::<G>(b.p) as u32);
        self.start.fill(0);
        for &c in &self.cells {
            self.start[c as usize + 1] += 1;
        }
        for i in 1..self.start.len() {
            self.start[i] += self.start[i - 1];
        }
        let mut next = self.start.clone();
        for (b, &c) in self.birds.iter().zip(&self.cells) {
            let n = &mut next[c as usize];
            self.sorted[*n as usize] = *b;
            *n += 1;
        }
        // Move every bird, on every thread.
        let (sorted, start) = (&self.sorted, &self.start);
        self.birds.par_chunks_mut(1024).enumerate().for_each(|(ci, chunk)| {
            for (k, out) in chunk.iter_mut().enumerate() {
                *out = fly::<G>(sorted, start, ci * 1024 + k);
            }
        });
    }

    fn checksum(&self) -> u64 {
        self.birds.iter().fold(0u64, |h, b| {
            let x = (b.p[0].to_bits() as u64) | (b.p[1].to_bits() as u64) << 32;
            crate::stress::splitmix(h ^ x ^ (b.p[2].to_bits() as u64).rotate_left(17))
        })
    }
}

fn fly<const G: usize>(sorted: &[Bird], start: &[u32], i: usize) -> Bird {
    let b = sorted[i];
    let bx = G as f32 * CELL;
    let (cx, cy, cz) = (coord::<G>(b.p[0]) as isize, coord::<G>(b.p[1]) as isize, coord::<G>(b.p[2]) as isize);
    let mut away = [0.0f32; 3];
    let mut along = [0.0f32; 3];
    let mut toward = [0.0f32; 3];
    let mut seen = 0u32;
    let g = G as isize;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let c = (((cz + dz).rem_euclid(g) * g + (cy + dy).rem_euclid(g)) * g + (cx + dx).rem_euclid(g)) as usize;
                for j in start[c] as usize..start[c + 1] as usize {
                    if j == i {
                        continue;
                    }
                    let o = &sorted[j];
                    let d = [across::<G>(o.p[0] - b.p[0]), across::<G>(o.p[1] - b.p[1]), across::<G>(o.p[2] - b.p[2])];
                    let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                    if d2 < SEE2 {
                        seen += 1;
                        let push = 1.0 / (d2 + 0.05);
                        for k in 0..3 {
                            away[k] -= d[k] * push;
                            along[k] += o.v[k];
                            toward[k] += d[k];
                        }
                    }
                }
            }
        }
    }
    let mut v = b.v;
    if seen > 0 {
        let inv = 1.0 / seen as f32;
        for k in 0..3 {
            v[k] += away[k] * 0.03 + (along[k] * inv - v[k]) * 0.05 + toward[k] * inv * 0.01;
        }
    }
    // Keep a bird's speed between a glide and a dash.
    let speed = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    let limited = speed.clamp(0.3, 1.5);
    let v = v.map(|x| x * limited / speed);
    let p = [0, 1, 2].map(|k| {
        // rem_euclid can round up to the box size itself for a tiny negative value.
        let x = (b.p[k] + v[k] * 0.5).rem_euclid(bx);
        if x >= bx { 0.0 } else { x }
    });
    Bird { p, v }
}

fn round<const G: usize>() -> u64 {
    let mut w = World::<G>::new();
    for _ in 0..STEPS {
        w.step();
    }
    w.checksum()
}

/// Runs rounds for `secs` seconds after one warm-up round; returns (steps per second of
/// the median round, birds, threads). The median, not the average: a program waking up in
/// the background slows a few rounds, and those should not move the result.
/// `span` is this test's share of the progress bar. Small runs on every thread, big on at
/// most [`GAME_THREADS`].
pub fn run(p: &Progress, span: (f32, f32), secs: f64, size: Size) -> Result<(f64, usize, usize), String> {
    match size {
        Size::Small => run_on(p, span, secs, round::<32>, birds(32), rayon::current_num_threads(), "CPU test (flock simulation)"),
        Size::Big => {
            let threads = GAME_THREADS.min(rayon::current_num_threads());
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| e.to_string())?;
            pool.install(|| run_on(p, span, secs, round::<64>, birds(64), threads, "Gaming CPU test (big flock)"))
        }
    }
}

fn run_on(p: &Progress, span: (f32, f32), secs: f64, round: fn() -> u64, birds: usize, threads: usize, label: &str) -> Result<(f64, usize, usize), String> {
    let expected = round();
    let t0 = Instant::now();
    let mut rounds = 0u64;
    let mut times: Vec<f64> = Vec::new();
    while t0.elapsed().as_secs_f64() < secs || rounds == 0 {
        let tr = Instant::now();
        if p.stopped() {
            return Err("stopped".into());
        }
        let got = round();
        times.push(tr.elapsed().as_secs_f64());
        rounds += 1;
        if got != expected {
            return Err(format!(
                "round {rounds} of the flock simulation came out different from the first ({got:016x}, expected {expected:016x}): the CPU miscalculated, typical of an unstable overclock or undervolt"
            ));
        }
        let el = t0.elapsed().as_secs_f64();
        p.set(format!("{label}: {:.0} steps/s", (rounds * STEPS as u64) as f64 / el), span.0 + span.1 * (el / secs).min(1.0) as f32);
    }
    Ok((STEPS as f64 / median(&mut times), birds, threads))
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_sorted() {
        let mut a = World::<32>::new();
        let mut b = World::<32>::new();
        for _ in 0..3 {
            a.step();
            b.step();
        }
        assert_eq!(a.checksum(), b.checksum());
        // Every bird stays inside the box.
        assert!(a.birds.iter().all(|x| x.p.iter().all(|&c| (0.0..128.0).contains(&c))));
        assert_eq!(a.start[32 * 32 * 32], 131_072);
        let mut big = World::<64>::new();
        big.step();
        assert!(big.birds.iter().all(|x| x.p.iter().all(|&c| (0.0..256.0).contains(&c))));
        assert_eq!(big.start[64 * 64 * 64], 1_048_576);
    }
}
