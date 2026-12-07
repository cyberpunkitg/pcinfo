//! Memory benchmark: read, write and copy speed with every thread over a buffer much
//! larger than the caches (writes use non-temporal stores, as memory benchmarks do), and
//! the delay of a dependent random read in buffers sized for each cache level and the RAM.

use super::{Measured, Metric, Progress};
use std::hint::black_box;
use std::sync::{Barrier, Mutex};
use std::time::Instant;

/// Best of this many timed passes.
const PASSES: usize = 6;

/// Memory available to the benchmark: at most 1 GiB, at most a quarter of the free RAM.
fn buffer_bytes() -> usize {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let free = if unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok() { st.ullAvailPhys as usize } else { 1 << 30 };
    ((free / 4).min(1 << 30) >> 20 << 20).max(64 << 20)
}

#[derive(Clone, Copy)]
enum Op {
    Read,
    Write,
    Copy,
}

fn read(chunk: &[u64]) -> u64 {
    let mut acc = [0u64; 8];
    for c in chunk.chunks_exact(8) {
        for k in 0..8 {
            acc[k] = acc[k].wrapping_add(c[k]);
        }
    }
    acc.iter().fold(0, |a, &b| a ^ b)
}

/// Fills with non-temporal stores (they skip the caches, like memset of a large block).
/// Every 16 bytes differ: Windows merges identical pages in the background (page
/// combining), and reads from merged pages come from the cache, not the RAM.
fn write(chunk: &mut [u64], v: u64) {
    use std::arch::x86_64::{__m128i, _mm_add_epi64, _mm_set_epi64x, _mm_set1_epi64x, _mm_sfence, _mm_stream_si128};
    unsafe {
        let mut x = _mm_set_epi64x(v as i64, chunk.as_ptr() as i64);
        let step = _mm_set1_epi64x(1);
        let p = chunk.as_mut_ptr() as *mut __m128i;
        let n = chunk.len() / 2;
        let mut i = 0;
        while i + 4 <= n {
            _mm_stream_si128(p.add(i), x);
            x = _mm_add_epi64(x, step);
            _mm_stream_si128(p.add(i + 1), x);
            x = _mm_add_epi64(x, step);
            _mm_stream_si128(p.add(i + 2), x);
            x = _mm_add_epi64(x, step);
            _mm_stream_si128(p.add(i + 3), x);
            x = _mm_add_epi64(x, step);
            i += 4;
        }
        _mm_sfence();
    }
}

fn copy(dst: &mut [u64], src: &[u64]) {
    use std::arch::x86_64::{__m128i, _mm_load_si128, _mm_sfence, _mm_stream_si128};
    unsafe {
        let d = dst.as_mut_ptr() as *mut __m128i;
        let s = src.as_ptr() as *const __m128i;
        let n = dst.len().min(src.len()) / 2;
        let mut i = 0;
        while i + 4 <= n {
            _mm_stream_si128(d.add(i), _mm_load_si128(s.add(i)));
            _mm_stream_si128(d.add(i + 1), _mm_load_si128(s.add(i + 1)));
            _mm_stream_si128(d.add(i + 2), _mm_load_si128(s.add(i + 2)));
            _mm_stream_si128(d.add(i + 3), _mm_load_si128(s.add(i + 3)));
            i += 4;
        }
        _mm_sfence();
    }
}

/// Bytes per second of `op` with `threads` threads over `buf` (best pass).
fn bandwidth(buf: &mut [u64], threads: usize, op: Op) -> f64 {
    // Copy: the first half to the second half.
    let half = buf.len() / 2 / threads / 8 * 8 * threads;
    let (a, b) = buf.split_at_mut(half);
    let per = half / threads;
    let barrier = Barrier::new(threads + 1);
    // Each thread notes when its share of a pass started and ended; the pass took from the
    // first start to the last end. (Timing it from the coordinating thread was wrong now
    // and then: with every logical processor busy, that thread could get the CPU late.)
    let times = Mutex::new(Vec::with_capacity(threads));
    let mut best = 0.0f64;
    std::thread::scope(|sc| {
        let mut a_chunks = a.chunks_mut(per);
        let mut b_chunks = b.chunks_mut(per);
        for _ in 0..threads {
            let (ca, cb) = (a_chunks.next().unwrap(), b_chunks.next().unwrap());
            let (barrier, times) = (&barrier, &times);
            sc.spawn(move || {
                for pass in 0..PASSES {
                    barrier.wait();
                    let start = Instant::now();
                    match op {
                        // black_box on the slices too: the data does not change between
                        // passes, and the compiler could read it only once.
                        Op::Read => {
                            black_box(read(black_box(&*ca)));
                            black_box(read(black_box(&*cb)));
                        }
                        Op::Write => {
                            write(ca, pass as u64);
                            write(cb, pass as u64);
                        }
                        Op::Copy => copy(cb, ca),
                    }
                    times.lock().unwrap().push((start, Instant::now()));
                    barrier.wait();
                }
            });
        }
        let bytes = match op {
            Op::Copy => half * 8,
            _ => half * 2 * 8,
        };
        for _ in 0..PASSES {
            barrier.wait();
            barrier.wait();
            let mut t = times.lock().unwrap();
            let first = t.iter().map(|x| x.0).min();
            let last = t.iter().map(|x| x.1).max();
            t.clear();
            if let (Some(first), Some(last)) = (first, last) {
                best = best.max(bytes as f64 / (last - first).as_secs_f64().max(1e-9));
            }
        }
    });
    best
}

/// Nanoseconds per dependent random read in the first `bytes` of `buf`.
///
/// The reads follow a random cycle through every 64-byte line, visiting the lines of one
/// 2 MiB window in random order before moving on to the next window (windows also in
/// random order), so few reads also miss the TLB: like a program with large pages.
fn latency(buf: &mut [u64], bytes: usize) -> f64 {
    let lines = (bytes / 64).min(buf.len() / 8);
    let window = (2 << 20) / 64;
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let mut order: Vec<u32> = Vec::with_capacity(lines);
    let mut windows: Vec<usize> = (0..lines.div_ceil(window)).collect();
    for i in (1..windows.len()).rev() {
        windows.swap(i, rnd(i + 1));
    }
    for w in windows {
        let start = order.len();
        order.extend((w * window..((w + 1) * window).min(lines)).map(|l| l as u32));
        let part = &mut order[start..];
        for i in (1..part.len()).rev() {
            part.swap(i, rnd(i + 1));
        }
    }
    for i in 0..lines {
        let (from, to) = (order[i] as usize, order[(i + 1) % lines] as usize);
        buf[from * 8] = (to * 8) as u64;
    }
    drop(order);
    let chase = |steps: usize| {
        let mut i = 0usize;
        for _ in 0..steps {
            i = buf[i] as usize;
        }
        black_box(i)
    };
    // Warm up (fills the caches and the TLB), then time enough reads for ~0.25 s.
    chase(lines.min(4_000_000));
    let mut steps = 1_000_000usize;
    loop {
        let t = Instant::now();
        chase(steps);
        let s = t.elapsed().as_secs_f64();
        if s > 0.25 || steps > 400_000_000 {
            return s * 1e9 / steps as f64;
        }
        steps *= 4;
    }
}

pub fn run(p: &Progress) -> Measured {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let bytes = buffer_bytes();
    p.set(format!("Memory: allocating {} MiB", bytes >> 20), 0.02);
    // Random contents: no two pages alike, so Windows cannot merge them (see `write`).
    let mut buf: Vec<u64> = vec![0u64; bytes / 8];
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for w in buf.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *w = x;
    }
    let mut metrics = Vec::new();
    for (i, (op, name)) in [(Op::Read, "Read"), (Op::Write, "Write"), (Op::Copy, "Copy")].into_iter().enumerate() {
        p.set(format!("Memory: {} speed, {threads} threads", name.to_lowercase()), 0.05 + i as f32 * 0.1);
        let bw = bandwidth(&mut buf, threads, op);
        metrics.push(Metric::new(name, bw / 1e9, "GB/s", true));
        if p.stopped() {
            return Err("stopped".into());
        }
    }
    // Sizes for each level: well inside it, and the RAM well outside the largest cache.
    let topo = crate::collect::cpu::topology();
    let cache = |level: u8| topo.caches.iter().filter(|c| c.level == level && c.kind != 1).map(|c| c.size as usize).max();
    let l3 = cache(3).unwrap_or(32 << 20);
    let sizes = [
        ("Delay: L1 cache", cache(1).unwrap_or(32 << 10) / 2),
        ("Delay: L2 cache", cache(2).unwrap_or(1 << 20) / 2),
        ("Delay: L3 cache", l3 / 3),
        ("Delay: RAM", (l3 * 8).max(256 << 20).min(bytes)),
    ];
    for (i, (name, size)) in sizes.iter().enumerate() {
        p.set(format!("Memory: {}", name.to_lowercase()), 0.4 + i as f32 * 0.15);
        let ns = latency(&mut buf, *size);
        metrics.push(Metric::new(*name, ns, "ns", false));
        if p.stopped() {
            return Err("stopped".into());
        }
    }
    let ram = crate::collect::memory::summary_line().unwrap_or_default();
    let device = if ram.is_empty() { "RAM".to_string() } else { ram };
    Ok((device, format!("{} MiB buffer, {threads} threads", bytes >> 20), metrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chase_visits_every_line() {
        let mut buf = vec![0u64; 3 << 20 >> 3];
        let _ = latency(&mut buf, 3 << 20);
        let lines = (3 << 20) / 64;
        let mut seen = vec![false; lines];
        let mut i = 0usize;
        for _ in 0..lines {
            seen[i / 8] = true;
            i = buf[i] as usize;
        }
        assert!(seen.iter().all(|&s| s));
        assert_eq!(i, 0);
    }
}

