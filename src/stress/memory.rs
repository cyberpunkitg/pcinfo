//! Memory test: most of the free RAM is split into one block per worker thread, each block
//! is filled with a pattern and read back, pattern after pattern.
//!
//! The blocks are locked in RAM (`VirtualLock`) when Windows allows it, so the test checks
//! the memory chips and not the page file. Addresses in error reports are virtual
//! addresses of this process: the physical address (which chip) needs a kernel driver.
//! What helps instead is the bit that flipped: the same bit failing again and again
//! points at one chip or one data line, random bits rather at timings, voltage or heat.

use super::{Limits, Run, Worker, splitmix};
use crate::collect::cpu::Topology;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    Random,
    Address,
    MovingInversions,
    Checkerboard,
    WalkingOnes,
    WalkingZeros,
    Heat,
    Solid,
}

impl Pattern {
    pub const ALL: [Pattern; 8] = [Pattern::Random, Pattern::Address, Pattern::MovingInversions, Pattern::Checkerboard, Pattern::WalkingOnes, Pattern::WalkingZeros, Pattern::Heat, Pattern::Solid];

    pub fn label(self) -> &'static str {
        match self {
            Pattern::Random => "Random",
            Pattern::Address => "Own address",
            Pattern::MovingInversions => "Moving inversions",
            Pattern::Checkerboard => "Checkerboard",
            Pattern::WalkingOnes => "Walking ones",
            Pattern::WalkingZeros => "Walking zeros",
            Pattern::Heat => "Heat (streaming)",
            Pattern::Solid => "Solid 00 / FF / 55 / AA",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Pattern::Random => "Pseudo-random values, different every pass: finds most errors.",
            Pattern::Address => "Each word holds its own address: finds address and decoding faults (one location answering for another).",
            Pattern::MovingInversions => "Writes a pattern, then checks and inverts it going up, then checks and inverts back going down: finds cells disturbed by their neighbours.",
            Pattern::Checkerboard => "Alternating 1010… and 0101… words, swapped every pass: neighbouring bits pull against each other.",
            Pattern::WalkingOnes => "A single 1 bit that moves through every position: finds stuck-at-0 bits and shorted data lines.",
            Pattern::WalkingZeros => "A single 0 bit that moves through every position: finds stuck-at-1 bits.",
            Pattern::Heat => "Random data written with streaming stores that skip the caches, as fast as the memory bus goes: heats the modules and the memory controller most (DDR5).",
            Pattern::Solid => "The classic fills 00, FF, 55 and AA.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Preset {
    Standard,
    Heat,
    Thorough,
    Quick,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::Standard, Preset::Heat, Preset::Thorough, Preset::Quick];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Standard => "Standard",
            Preset::Heat => "Heat",
            Preset::Thorough => "Thorough",
            Preset::Quick => "Quick",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Preset::Standard => "Random, own address, moving inversions and checkerboard: a good all-round check after changing memory settings.",
            Preset::Heat => "Mostly streaming writes at full speed plus random values: balances heating the modules with finding errors. For DDR5, whose errors often appear only when warm.",
            Preset::Thorough => "Every pattern, walking bits included. Slow; for a final check or a long run.",
            Preset::Quick => "Random values and own address only: a fast first look.",
        }
    }

    pub fn patterns(self) -> Vec<Pattern> {
        use Pattern::*;
        match self {
            Preset::Standard => vec![Random, Address, MovingInversions, Checkerboard],
            Preset::Heat => vec![Heat, Heat, Random, Heat, Heat, Address],
            Preset::Thorough => vec![Random, Address, MovingInversions, Checkerboard, WalkingOnes, WalkingZeros, Heat, Solid],
            Preset::Quick => vec![Random, Address],
        }
    }
}

/// Where the pattern list comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Preset,
    Custom,
    /// Solid fills only, like early memory testers.
    Legacy,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MemSettings {
    pub source: Source,
    pub preset: Preset,
    pub custom: Vec<Pattern>,
    /// Amount as a share of free RAM (true) or in MiB (false).
    pub by_percent: bool,
    pub percent: u32,
    pub megabytes: u64,
    /// One worker thread per logical processor.
    pub auto_threads: bool,
    /// Worker threads when not automatic.
    pub threads: usize,
}

impl Default for MemSettings {
    fn default() -> Self {
        MemSettings { source: Source::Preset, preset: Preset::Standard, custom: Preset::Standard.patterns(), by_percent: true, percent: 80, megabytes: 4096, auto_threads: true, threads: 8 }
    }
}

impl MemSettings {
    pub fn patterns(&self) -> Vec<Pattern> {
        match self.source {
            Source::Preset => self.preset.patterns(),
            Source::Custom if !self.custom.is_empty() => self.custom.clone(),
            Source::Custom => vec![Pattern::Random],
            Source::Legacy => vec![Pattern::Solid],
        }
    }

    /// Bytes to test: never more than free RAM minus 512 MiB for Windows.
    pub fn bytes(&self) -> u64 {
        let avail = crate::win::available_memory().unwrap_or(4 << 30);
        let room = avail.saturating_sub(512 << 20);
        let want = if self.by_percent { avail / 100 * self.percent.clamp(1, 95) as u64 } else { self.megabytes << 20 };
        want.min(room).max(64 << 20)
    }

    pub fn thread_count(&self, topo: &Topology) -> usize {
        let logical = topo.cores.iter().map(|c| c.len()).sum::<usize>().max(1);
        if self.auto_threads { logical } else { self.threads.clamp(1, logical * 4) }
    }
}

/// One locked (if possible) block of memory, freed on drop.
struct Block {
    ptr: *mut u64,
    words: usize,
    locked: bool,
}

unsafe impl Send for Block {}

impl Block {
    fn alloc(bytes: usize) -> Option<Block> {
        use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualLock};
        let p = unsafe { VirtualAlloc(None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if p.is_null() {
            return None;
        }
        let locked = unsafe { VirtualLock(p, bytes) }.is_ok();
        Some(Block { ptr: p as *mut u64, words: bytes / 8, locked })
    }

    fn slice(&mut self) -> &mut [u64] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.words) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        use windows::Win32::System::Memory::{MEM_RELEASE, VirtualFree, VirtualUnlock};
        unsafe {
            if self.locked {
                let _ = VirtualUnlock(self.ptr as _, self.words * 8);
            }
            let _ = VirtualFree(self.ptr as _, 0, MEM_RELEASE);
        }
    }
}

/// Lets this process keep `bytes` locked in RAM (the default limit is a few MiB).
fn allow_locking(bytes: u64) -> bool {
    use windows::Win32::System::Memory::{SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), (bytes + (256 << 20)) as usize, (bytes + (1 << 30)) as usize, SETPROCESSWORKINGSETSIZEEX_FLAGS(0)) }.is_ok()
}

const CHUNK: usize = 1 << 20; // words between stop checks (8 MiB)
const REPORT_PER_PASS: usize = 16;

struct Ctx<'a> {
    run: &'a Run,
    w: usize,
    /// Byte offset of this block within all the test memory.
    offset: u64,
    reported: usize,
    pattern: Pattern,
    pass: u64,
}

impl Ctx<'_> {
    fn stopped(&self) -> bool {
        self.run.stopped()
    }

    fn mismatch(&mut self, mem: &[u64], i: usize, expected: u64) {
        let got = mem[i];
        // Read again: a second wrong value means the cell holds it, a right one that the
        // read itself went wrong (timing or signal trouble rather than a bad cell).
        let again = unsafe { std::ptr::read_volatile(&mem[i]) };
        let kind = if again == expected { "read error (the second read was right)" } else { "stored value wrong" };
        let diff = got ^ expected;
        let bits: Vec<String> = (0..64).filter(|b| diff >> b & 1 == 1).map(|b| b.to_string()).collect();
        if self.reported < REPORT_PER_PASS {
            self.reported += 1;
            let addr = mem.as_ptr() as u64 + i as u64 * 8;
            let at = self.offset + i as u64 * 8;
            self.run.error(
                self.w,
                format!(
                    "{}, pass {}: address {addr:#x} ({:.3} GiB into the test memory), expected {expected:016x}, read {got:016x}, bit{} {}: {kind}",
                    self.pattern.label(),
                    self.pass,
                    at as f64 / (1u64 << 30) as f64,
                    if bits.len() == 1 { "" } else { "s" },
                    bits.join(", ")
                ),
            );
        } else {
            self.run.workers[self.w].errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Writes `want(i)` to every word, then checks every word. Returns false if stopped.
    fn fill_check(&mut self, mem: &mut [u64], want: impl Fn(usize) -> u64) -> bool {
        for (c, chunk) in mem.chunks_mut(CHUNK).enumerate() {
            if self.stopped() {
                return false;
            }
            let base = c * CHUNK;
            for (k, v) in chunk.iter_mut().enumerate() {
                *v = want(base + k);
            }
        }
        self.check(mem, &want)
    }

    fn check(&mut self, mem: &mut [u64], want: &impl Fn(usize) -> u64) -> bool {
        // The compiler must not assume it still knows what the memory holds.
        std::hint::black_box(&mut *mem);
        for c in 0..mem.len().div_ceil(CHUNK) {
            if self.stopped() {
                return false;
            }
            let (a, b) = (c * CHUNK, ((c + 1) * CHUNK).min(mem.len()));
            // Fast scan first; look closer only when something differs.
            if !mem[a..b].iter().enumerate().all(|(k, &v)| v == want(a + k)) {
                for i in a..b {
                    let e = want(i);
                    if mem[i] != e {
                        self.mismatch(mem, i, e);
                    }
                }
            }
        }
        true
    }
}

fn run_pattern(cx: &mut Ctx, mem: &mut [u64]) -> bool {
    let pass = cx.pass;
    let seed = splitmix(pass ^ cx.w as u64 * 0x1234_5678);
    match cx.pattern {
        Pattern::Random => cx.fill_check(mem, |i| splitmix(seed ^ i as u64)),
        Pattern::Address => {
            let base = mem.as_ptr() as u64;
            let flip = if pass % 2 == 1 { u64::MAX } else { 0 };
            cx.fill_check(mem, move |i| (base + i as u64 * 8) ^ flip)
        }
        Pattern::Checkerboard => cx.fill_check(mem, move |i| if (i as u64 ^ pass) & 1 == 0 { 0xAAAA_AAAA_AAAA_AAAA } else { 0x5555_5555_5555_5555 }),
        Pattern::WalkingOnes => cx.fill_check(mem, move |i| 1u64.rotate_left(((i as u64 + pass) % 64) as u32)),
        Pattern::WalkingZeros => cx.fill_check(mem, move |i| !1u64.rotate_left(((i as u64 + pass) % 64) as u32)),
        Pattern::Solid => {
            for v in [0u64, u64::MAX, 0x5555_5555_5555_5555, 0xAAAA_AAAA_AAAA_AAAA] {
                if !cx.fill_check(mem, move |_| v) {
                    return false;
                }
            }
            true
        }
        Pattern::MovingInversions => {
            let p = move |i: usize| splitmix(seed ^ i as u64);
            for (c, chunk) in mem.chunks_mut(CHUNK).enumerate() {
                if cx.stopped() {
                    return false;
                }
                for (k, v) in chunk.iter_mut().enumerate() {
                    *v = p(c * CHUNK + k);
                }
            }
            std::hint::black_box(&mut *mem);
            // Up: check p, write !p.
            for i in 0..mem.len() {
                if i % CHUNK == 0 && cx.stopped() {
                    return false;
                }
                let e = p(i);
                if mem[i] != e {
                    cx.mismatch(mem, i, e);
                }
                mem[i] = !e;
            }
            std::hint::black_box(&mut *mem);
            // Down: check !p, write p.
            for i in (0..mem.len()).rev() {
                if i % CHUNK == 0 && cx.stopped() {
                    return false;
                }
                let e = !p(i);
                if mem[i] != e {
                    cx.mismatch(mem, i, e);
                }
                mem[i] = !e;
            }
            cx.check(mem, &p)
        }
        Pattern::Heat => {
            // Streaming (non-temporal) stores go straight to memory without filling the
            // caches, so the bus runs at full speed.
            let want = move |i: usize| splitmix(seed ^ i as u64);
            for (c, chunk) in mem.chunks_mut(CHUNK).enumerate() {
                if cx.stopped() {
                    return false;
                }
                let base = c * CHUNK;
                for (k, v) in chunk.iter_mut().enumerate() {
                    unsafe { std::arch::x86_64::_mm_stream_si64(v as *mut u64 as *mut i64, want(base + k) as i64) };
                }
            }
            unsafe { std::arch::x86_64::_mm_sfence() };
            cx.check(mem, &want)
        }
    }
}

pub fn start(s: &MemSettings, duration: Option<Duration>, limits: Limits, sensors: crate::sensors::Shared, topo: &Topology) -> Arc<Run> {
    super::launch_parts("Memory", duration, limits, sensors, vec![part(s, topo)])
}

pub fn part(s: &MemSettings, topo: &Topology) -> super::Part {
    let n = s.thread_count(topo);
    let total = s.bytes();
    let per = (total / n as u64) & !0xFFFF; // whole 64 KiB units
    // Spread over the cores first, like the CPU test.
    let most = topo.cores.iter().map(|c| c.len()).max().unwrap_or(1);
    let cpus: Vec<(u32, usize)> = (0..most).flat_map(|k| topo.cores.iter().enumerate().filter_map(move |(c, ts)| ts.get(k).map(|&t| (t, c)))).collect();
    let workers: Vec<Worker> = (0..n)
        .map(|i| {
            let (cpu, core) = if cpus.is_empty() { (super::NO_CPU, usize::MAX) } else { cpus[i % cpus.len()] };
            Worker::new(format!("Block {i} ({})", super::cpu::bytes(per as usize)), cpu, core)
        })
        .collect();
    let patterns = s.patterns();
    super::Part { name: "Memory".into(), workers, body: Box::new(move |run, r| body(run, r, per, patterns)) }
}

fn body(run: &Run, r: std::ops::Range<usize>, per: u64, patterns: Vec<Pattern>) {
    let n = r.len();
    let base = r.start;
    let total = per * n as u64;
    let can_lock = allow_locking(total);
    run.note(format!(
        "{} in {n} blocks of {}; patterns: {}",
        super::cpu::bytes(total as usize),
        super::cpu::bytes(per as usize),
        patterns.iter().map(|p| p.label()).collect::<Vec<_>>().join(", ")
    ));
    let locked = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for w in r.clone() {
            let (patterns, locked, failed) = (&patterns, &locked, &failed);
            std::thread::Builder::new()
                .name(format!("stress-mem-{w}"))
                .spawn_scoped(sc, move || {
                    let me = &run.workers[w];
                    if me.cpu != super::NO_CPU {
                        super::pin_to(me.cpu);
                    }
                    super::below_normal();
                    let Some(mut block) = Block::alloc(per as usize) else {
                        failed.fetch_add(1, Ordering::Relaxed);
                        return;
                    };
                    if block.locked {
                        locked.fetch_add(1, Ordering::Relaxed);
                    }
                    me.active.store(true, Ordering::Relaxed);
                    let mut cx = Ctx { run, w, offset: per * (w - base) as u64, reported: 0, pattern: Pattern::Random, pass: 0 };
                    let mem = block.slice();
                    'outer: loop {
                        for &p in patterns {
                            cx.pattern = p;
                            cx.reported = 0;
                            if !run_pattern(&mut cx, mem) {
                                break 'outer;
                            }
                            me.passes.fetch_add(1, Ordering::Relaxed);
                            cx.pass += 1;
                        }
                    }
                    me.active.store(false, Ordering::Relaxed);
                })
                .expect("spawn memory worker");
        }
        // Report how the allocation went once the blocks are in place.
        let mut said = false;
        while !run.stopped() {
            std::thread::sleep(Duration::from_millis(200));
            let ready = run.workers[r.clone()].iter().filter(|w| w.active.load(Ordering::Relaxed)).count() + failed.load(Ordering::Relaxed);
            if !said && ready >= n {
                said = true;
                let (l, f) = (locked.load(Ordering::Relaxed), failed.load(Ordering::Relaxed));
                if f > 0 {
                    run.note(format!("{f} of {n} blocks could not be allocated (not enough free memory); the rest are tested"));
                }
                if l < n - f || !can_lock {
                    run.note(format!("{l} of {} blocks are locked in RAM; the others may be partly in the page file", n - f));
                } else {
                    run.note("All blocks are locked in RAM");
                }
            }
            let done: u64 = run.workers[r.clone()].iter().map(|w| w.passes.load(Ordering::Relaxed)).sum();
            run.set_status(format!("{} pattern passes done over all blocks", done));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pattern passes on good memory, and a flipped bit is reported with its bit.
    #[test]
    fn patterns_pass_and_detect() {
        let run = super::super::new_run("t", None, Limits { stop_on_error: false, ..Limits::default() }, vec![Worker::new("b", super::super::NO_CPU, 0)]);
        let mut mem = vec![0u64; 3 * CHUNK + 123];
        for p in Pattern::ALL {
            let mut cx = Ctx { run: &run, w: 0, offset: 0, reported: 0, pattern: p, pass: 3 };
            assert!(run_pattern(&mut cx, &mut mem));
        }
        assert_eq!(run.error_count(), 0);
        // A cell that changes behind the test's back.
        let mut cx = Ctx { run: &run, w: 0, offset: 0, reported: 0, pattern: Pattern::Random, pass: 1 };
        let seed = splitmix(1);
        let want = |i: usize| splitmix(seed ^ i as u64);
        for (i, v) in mem.iter_mut().enumerate() {
            *v = want(i);
        }
        mem[777] ^= 1 << 5;
        cx.check(&mut mem, &want);
        let errs = run.errors();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].detail.contains("bit 5"), "{}", errs[0].detail);
    }
}
