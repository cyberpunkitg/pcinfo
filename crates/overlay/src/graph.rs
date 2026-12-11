//! The frame time graph: the game's frame times (or the frame rate) over the last 5–20 s,
//! newest on the right, scrolling left as time passes.
//!
//! The controller feeds [`FrameGraph`] with the present timestamps the ETW session
//! collected (`Frames::each_present_after`), a few times a second, and asks it for a
//! [`Plot`]: one value per pixel column, ready to draw as one polyline. Nothing here
//! allocates after [`FrameGraph::new`]: the timestamps live in a ring of fixed size, the
//! median is found in a scratch buffer made once, and a plot is two fixed arrays.
//!
//! A column holds the slowest frame that was on screen during its slice of time, so a
//! hitch never falls between columns: a 100 ms frame becomes a plateau 100 ms wide, the way
//! it felt in the game.

/// Values across the graph (it is stretched to the panel's width).
pub const COLS: usize = 256;
/// Present timestamps kept: 20 s (the longest window) at 400 fps.
const CAP: usize = 8192;
/// The right edge trails real time by this much (seconds). ETW hands events over every
/// 100 ms, so the newest frames are not known yet; a fixed delay keeps the scrolling even
/// instead of jumping with each delivery.
const LAG_S: f64 = 0.2;
/// The "now" label averages the frames of this long (seconds), to stay readable.
const NOW_S: f64 = 0.25;
/// A column with no frame known (before the first one, after the newest).
pub const NONE: f32 = -1.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    /// Frame times in ms: up is worse.
    #[default]
    Frametime,
    /// Frames per second: up is better.
    Fps,
}

/// What the panel draws. Values are in the mode's unit (ms or fps).
#[derive(Clone, PartialEq, Debug)]
pub struct Plot {
    pub mode: Mode,
    /// Graph height in pixels at 100 % scale.
    pub height: i32,
    /// One value per column, oldest left; [`NONE`] where no frame is known.
    pub cols: [f32; COLS],
    /// Columns with a stutter: a frame more than twice the window's median frame time.
    pub stutter: [bool; COLS],
    /// The top of the scale, following the values smoothly.
    pub top: f32,
    /// The line for the monitor's refresh rate (its frame time, or the rate itself).
    pub target: Option<f32>,
    /// Recent value, lowest and highest in the window; None without frames.
    pub now: Option<f32>,
    pub min: f32,
    pub max: f32,
    /// The worst value in the window is a stutter (the label is coloured).
    pub worst_stutter: bool,
}

impl Plot {
    /// A graph without frames (waiting for the game): the panel keeps its size.
    pub fn empty(mode: Mode, height: i32) -> Plot {
        Plot { mode, height, cols: [NONE; COLS], stutter: [false; COLS], top: 1.0, target: None, now: None, min: 0.0, max: 0.0, worst_stutter: false }
    }
}

/// The frame history of one process.
pub struct FrameGraph {
    pid: u32,
    /// Present timestamps (QPC ticks), a ring: `head` is where the next one goes.
    ticks: Box<[i64]>,
    head: usize,
    len: usize,
    /// The scale's top as drawn last, and for which mode.
    top: f32,
    top_mode: Mode,
    /// Frame times of the window, for the median.
    scratch: Vec<f32>,
}

impl Default for FrameGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameGraph {
    pub fn new() -> FrameGraph {
        FrameGraph { pid: 0, ticks: vec![0; CAP].into_boxed_slice(), head: 0, len: 0, top: 0.0, top_mode: Mode::Frametime, scratch: Vec::with_capacity(CAP) }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Starts over for another process.
    pub fn reset(&mut self, pid: u32) {
        self.pid = pid;
        self.head = 0;
        self.len = 0;
        self.top = 0.0;
    }

    /// The newest timestamp taken, 0 if none: ask the trace for presents after it.
    pub fn last_tick(&self) -> i64 {
        if self.len == 0 { 0 } else { self.ticks[(self.head + CAP - 1) % CAP] }
    }

    /// One present (QPC ticks); older or repeated ones are ignored.
    pub fn push(&mut self, t: i64) {
        if self.len > 0 && t <= self.last_tick() {
            return;
        }
        self.ticks[self.head] = t;
        self.head = (self.head + 1) % CAP;
        self.len = (self.len + 1).min(CAP);
    }

    /// The `i`-th newest timestamp (0 = newest).
    fn newest(&self, i: usize) -> i64 {
        self.ticks[(self.head + CAP - 1 - i) % CAP]
    }

    /// The graph of the `secs` seconds before `now` (QPC ticks, `freq` per second), minus
    /// the delivery delay. `refresh_hz` draws the target line. None with fewer than two
    /// frames in the window.
    pub fn plot(&mut self, now: i64, freq: f64, secs: f64, mode: Mode, refresh_hz: Option<f64>, height: i32) -> Option<Plot> {
        let right = now as f64 - LAG_S * freq;
        let left = right - secs.max(1.0) * freq;
        let col_w = (right - left) / COLS as f64;
        let mut cols = [NONE; COLS];
        self.scratch.clear();
        let (mut lo, mut hi) = (f32::MAX, 0.0f32);
        let (mut recent_sum, mut recent_n, mut newest_ms) = (0.0f64, 0u32, None);
        // Newest first; each frame ends at its present and began at the one before.
        for i in 0..self.len.saturating_sub(1) {
            let (end, start) = (self.newest(i) as f64, self.newest(i + 1) as f64);
            if end <= left {
                break;
            }
            if start >= right {
                continue;
            }
            let ms = ((end - start) * 1000.0 / freq) as f32;
            if end <= right {
                self.scratch.push(ms);
                lo = lo.min(ms);
                hi = hi.max(ms);
                newest_ms.get_or_insert(ms);
                if end > right - NOW_S * freq {
                    recent_sum += ms as f64;
                    recent_n += 1;
                }
            }
            let c0 = ((start.max(left) - left) / col_w) as usize;
            let c1 = (((end.min(right) - left) / col_w).ceil() as usize).clamp(1, COLS) - 1;
            for c in &mut cols[c0.min(c1)..=c1] {
                *c = c.max(ms);
            }
        }
        if self.scratch.len() < 2 {
            return None;
        }
        let mid = self.scratch.len() / 2;
        let median = *self.scratch.select_nth_unstable_by(mid, f32::total_cmp).1;
        let median = median.max(0.05);
        let limit = median * 2.0;
        let mut stutter = [false; COLS];
        for (s, &v) in stutter.iter_mut().zip(&cols) {
            *s = v > limit;
        }
        let now_ms = if recent_n > 0 { (recent_sum / recent_n as f64) as f32 } else { newest_ms.unwrap_or(median) };
        let target_ms = refresh_hz.filter(|&hz| hz > 1.0).map(|hz| (1000.0 / hz) as f32);
        let fps = |ms: f32| 1000.0 / ms.max(0.01);
        let (now_v, min_v, max_v, wanted_top, target) = match mode {
            Mode::Frametime => {
                // Hitches longer than 6× the usual frame are cut at the top: one loading
                // pause must not flatten the whole graph (the "max" label tells its size).
                let mut top = hi.min(median * 6.0).max(median * 2.2);
                if let Some(t) = target_ms {
                    top = top.max(t * 1.25);
                }
                (now_ms, lo, hi, top, target_ms)
            }
            Mode::Fps => {
                for c in cols.iter_mut().filter(|c| **c > 0.0) {
                    *c = fps(*c);
                }
                let best = cols.iter().copied().fold(0.0f32, f32::max);
                let mut top = best.min(fps(median) * 3.0).max(fps(median) * 1.25);
                if let Some(t) = target_ms {
                    top = top.max(fps(t) * 1.1);
                }
                (fps(now_ms), fps(hi), fps(lo), top, target_ms.map(fps))
            }
        };
        // Round the top to a tidy value, then glide there: up quickly (so new peaks are
        // soon in view), down slowly (so the scale does not breathe with every hitch).
        let nice = nice_ceil(wanted_top);
        if self.top <= 0.0 || self.top_mode != mode {
            self.top = nice;
            self.top_mode = mode;
        } else {
            let k = if nice > self.top { 0.5 } else { 0.12 };
            self.top += (nice - self.top) * k;
        }
        Some(Plot { mode, height, cols, stutter, top: self.top, target, now: Some(now_v), min: min_v, max: max_v, worst_stutter: hi > limit })
    }
}

/// The smallest of 1, 1.5, 2, 2.5, 3, 4, 5, 6, 8 (× a power of ten) that is at least `v`.
fn nice_ceil(v: f32) -> f32 {
    let v = v.max(0.1);
    let p = 10f32.powf(v.log10().floor());
    [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0].into_iter().map(|m| m * p).find(|&x| x >= v * 0.999).unwrap_or(10.0 * p)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const F: f64 = 10_000_000.0;

    /// `secs` of frames at `fps`, with one frame of `hitch_ms` at `hitch_at` seconds.
    pub(crate) fn sample(fps: f64, secs: f64, hitch_at: f64, hitch_ms: f64) -> (FrameGraph, i64) {
        let mut g = FrameGraph::new();
        g.reset(42);
        let mut t = 1_000_000_000i64;
        let start = t;
        let mut hitched = false;
        while (t - start) as f64 / F < secs {
            let dt = if !hitched && (t - start) as f64 / F >= hitch_at {
                hitched = true;
                hitch_ms / 1000.0
            } else {
                1.0 / fps
            };
            t += (dt * F) as i64;
            g.push(t);
        }
        (g, t)
    }

    #[test]
    fn steady_frames_with_one_stutter() {
        let (mut g, end) = sample(144.0, 12.0, 8.0, 40.0);
        let now = end + (LAG_S * F) as i64;
        let p = g.plot(now, F, 10.0, Mode::Frametime, Some(144.0), 40).unwrap();
        assert!((p.now.unwrap() - 6.94).abs() < 0.1, "{:?}", p.now);
        assert!((p.min - 6.94).abs() < 0.1);
        assert!((p.max - 40.0).abs() < 0.1);
        assert!(p.worst_stutter);
        // 40 ms is past 6× the median: cut at the top, which still leaves room above 2×.
        assert!(p.top >= 6.94 * 2.2 && p.top <= 6.94 * 6.0 * 1.3, "{}", p.top);
        assert!((p.target.unwrap() - 6.944).abs() < 0.01);
        // The hitch: about 40 ms / (10 s / 256) ≈ 1 column wide, flagged.
        let flagged = p.stutter.iter().filter(|&&s| s).count();
        assert!((1..=3).contains(&flagged), "{flagged}");
        assert!(p.cols.iter().all(|&c| c > 0.0), "every column has a frame");
        // Frame rate: the same columns in fps, the hitch as a dip to 25.
        let p = g.plot(now, F, 10.0, Mode::Fps, Some(144.0), 40).unwrap();
        assert!((p.now.unwrap() - 144.0).abs() < 2.0);
        assert!((p.min - 25.0).abs() < 0.5);
        assert!(p.cols.iter().copied().fold(f32::MAX, f32::min) < 26.0);
        assert!(p.top >= 144.0 * 1.1);
    }

    #[test]
    fn scale_glides_down_and_jumps_up() {
        let (mut g, end) = sample(60.0, 6.0, 100.0, 0.0);
        let now = end + (LAG_S * F) as i64;
        let first = g.plot(now, F, 5.0, Mode::Frametime, None, 40).unwrap().top;
        // A faster stretch: the wanted top drops, the drawn one only moves part of the way.
        let mut t = end;
        for _ in 0..1500 {
            t += (F / 300.0) as i64;
            g.push(t);
        }
        let now = t + (LAG_S * F) as i64;
        let next = g.plot(now, F, 5.0, Mode::Frametime, None, 40).unwrap().top;
        assert!(next < first && next > nice_ceil(3.33 * 2.2), "{first} -> {next}");
    }

    #[test]
    fn too_little_is_none_and_old_pushes_are_ignored() {
        let mut g = FrameGraph::new();
        assert_eq!(g.last_tick(), 0);
        g.push(100);
        g.push(50);
        assert_eq!(g.last_tick(), 100);
        assert!(g.plot(200, F, 5.0, Mode::Frametime, None, 40).is_none());
    }

    #[test]
    fn nice_values() {
        assert_eq!(nice_ceil(6.94), 8.0);
        assert_eq!(nice_ceil(15.3), 20.0);
        assert_eq!(nice_ceil(160.0), 200.0);
        assert_eq!(nice_ceil(2.0), 2.0);
    }
}
