//! Game sessions: while the overlay runs (or session recording is on), every game that
//! draws frames for a while gets one entry: when, how long, average FPS, 1 % low, the
//! slowest frames and the highest CPU / GPU temperatures meanwhile. Pauses longer than a
//! second (loading screens, alt-tab) are not counted. Kept in
//! `%LOCALAPPDATA%\pcinfo\fps_sessions.json`, newest last, the last 300.

use crate::sensors::Sensor;
use pcinfo_overlay::frames::Frames;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const FILE: &str = "fps_sessions.json";
const KEEP: usize = 300;
/// Shorter sessions (a launcher, a menu) are not saved.
const MIN_SECS: f64 = 60.0;
/// A game that has not drawn for this long has ended its session.
const IDLE_SECS: u64 = 20;
/// Frame-time histogram: 0.1 ms buckets up to 250 ms; slower frames go in the last one.
const BUCKET_MS: f64 = 0.1;
const BUCKETS: usize = 2500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub game: String,
    /// Local start time, "YYYY-mm-dd HH:MM".
    pub start: String,
    /// Time spent drawing (pauses left out), seconds.
    pub secs: f64,
    pub avg_fps: f64,
    pub low1_fps: f64,
    /// 0.1 % low.
    pub low01_fps: f64,
    /// Frames slower than 50 ms (a visible hitch).
    pub hitches: u32,
    pub max_cpu_temp: Option<f64>,
    pub max_gpu_temp: Option<f64>,
    /// The GPU tuning at the start: the PC Info preset if one is applied, and what the
    /// driver reports ("Stock", "Custom: -50 mV, power limit +10%").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuning: Option<String>,
    /// What held performance back most of the time (see `sensors::limiter`), with its share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited_by: Option<(String, f64)>,
    /// The AMD settings PC Info had switched on for this game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radeon: Option<String>,
}

/// The GPU tuning right now in a few words (asks the driver: call off the UI thread).
pub fn tuning_now() -> Option<String> {
    let driver = crate::tuning::tuners().ok().and_then(|l| l.first()?.caps().ok()?.state).map(|s| s.0);
    let preset = crate::tuning::store::state().filter(|s| s.confirmed).map(|s| s.preset);
    match (preset, driver) {
        (Some(p), Some(d)) => Some(format!("{p} ({d})")),
        (p, d) => p.or(d),
    }
}

static RECORD: AtomicBool = AtomicBool::new(false);
static SESSIONS: Mutex<Option<Vec<Session>>> = Mutex::new(None);

/// Whether sessions are recorded while the overlay is hidden (the frame trace then keeps
/// running in the background: a few events per frame, no window).
pub fn recording() -> bool {
    RECORD.load(Ordering::Relaxed)
}

pub fn set_recording(on: bool) {
    RECORD.store(on, Ordering::Relaxed);
}

pub fn sessions() -> Vec<Session> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| crate::tuning::store::read_json(FILE).unwrap_or_default()).clone()
}

/// The session with the best average of a day ("YYYY-mm-dd").
pub fn best_of(day: &str) -> Option<Session> {
    let mut g = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    let list = g.get_or_insert_with(|| crate::tuning::store::read_json(FILE).unwrap_or_default());
    list.iter().filter(|s| s.start.starts_with(day)).max_by(|a, b| a.avg_fps.total_cmp(&b.avg_fps)).cloned()
}

fn save(s: Session) {
    let mut g = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    let list = g.get_or_insert_with(|| crate::tuning::store::read_json(FILE).unwrap_or_default());
    list.push(s);
    if list.len() > KEEP {
        let n = list.len() - KEEP;
        list.drain(..n);
    }
    let _ = crate::tuning::store::write_json(FILE, &*list);
}

pub fn clear() {
    let mut g = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    *g = Some(Vec::new());
    let _ = crate::tuning::store::write_json(FILE, &Vec::<Session>::new());
}

/// Frame statistics of one session, built up frame by frame.
pub struct Tally {
    hist: Vec<u32>,
    frames: u64,
    secs: f64,
    hitches: u32,
}

impl Default for Tally {
    fn default() -> Self {
        Tally { hist: vec![0; BUCKETS], frames: 0, secs: 0.0, hitches: 0 }
    }
}

impl Tally {
    /// One frame time in seconds; gaps of a second or more are pauses, not frames.
    pub fn frame(&mut self, dt: f64) {
        if !(0.0..1.0).contains(&dt) {
            return;
        }
        let ms = dt * 1000.0;
        self.hist[((ms / BUCKET_MS) as usize).min(BUCKETS - 1)] += 1;
        self.frames += 1;
        self.secs += dt;
        if ms > 50.0 {
            self.hitches += 1;
        }
    }

    pub fn avg_fps(&self) -> f64 {
        if self.secs > 0.0 { self.frames as f64 / self.secs } else { 0.0 }
    }

    /// FPS of the slowest `share` of frames (0.01 = "1 % low"): the mean of their times.
    pub fn low_fps(&self, share: f64) -> f64 {
        let want = ((self.frames as f64 * share).ceil() as u64).max(1);
        let (mut n, mut sum) = (0u64, 0.0);
        for (i, &c) in self.hist.iter().enumerate().rev() {
            if c == 0 {
                continue;
            }
            let take = (c as u64).min(want - n);
            sum += take as f64 * (i as f64 + 0.5) * BUCKET_MS;
            n += take;
            if n >= want {
                break;
            }
        }
        if n == 0 { 0.0 } else { 1000.0 / (sum / n as f64) }
    }
}

struct Live {
    pid: u32,
    game: String,
    start: String,
    last_tick: i64,
    prev: Option<i64>,
    last_draw: Instant,
    tally: Tally,
    cpu: Option<f64>,
    gpu: Option<f64>,
    tuning: std::sync::Arc<Mutex<Option<String>>>,
    /// Samples per limiter verdict text kind ("" = none), while the game drew.
    limits: std::collections::HashMap<&'static str, u32>,
    radeon: Option<String>,
}

impl Live {
    fn finish(self) {
        if self.tally.secs >= MIN_SECS {
            save(Session {
                game: self.game,
                start: self.start,
                secs: self.tally.secs,
                avg_fps: self.tally.avg_fps(),
                low1_fps: self.tally.low_fps(0.01),
                low01_fps: self.tally.low_fps(0.001),
                hitches: self.tally.hitches,
                max_cpu_temp: self.cpu,
                max_gpu_temp: self.gpu,
                radeon: self.radeon,
                tuning: self.tuning.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                limited_by: {
                    let total: u32 = self.limits.values().sum();
                    self.limits.iter().max_by_key(|(_, n)| **n).filter(|(k, _)| !k.is_empty()).map(|(k, n)| (limit_label(k).to_string(), *n as f64 / total.max(1) as f64 * 100.0))
                },
            });
        }
    }
}

fn limit_label(kind: &str) -> &str {
    match kind {
        "gpu-bound" => "GPU (normal)",
        "cpu-bound" => "CPU",
        "cpu-ppt" => "CPU power limit",
        "cpu-tdc" => "CPU current limit (TDC)",
        "cpu-edc" => "CPU current limit (EDC)",
        "cpu-temp" => "CPU temperature",
        "gpu-power" => "GPU power limit",
        "gpu-temp" => "GPU temperature",
        k => k,
    }
}

fn max_of(snap: &[Sensor], pattern: &str) -> Option<f64> {
    snap.iter().filter(|s| crate::sensors::alerts::matches(pattern, &s.id)).map(|s| s.value).reduce(f64::max)
}

fn keep_max(slot: &mut Option<f64>, v: Option<f64>) {
    if let Some(v) = v {
        *slot = Some(slot.map_or(v, |m| m.max(v)));
    }
}

/// The recorder the overlay thread feeds; stopped on exit so the last session is saved.
pub fn recorder() -> &'static Mutex<Recorder> {
    static R: Mutex<Recorder> = Mutex::new(Recorder { cur: None });
    &R
}

/// Follows the game the overlay follows.
#[derive(Default)]
pub struct Recorder {
    cur: Option<Live>,
}

impl Recorder {
    /// `game`: the process the overlay treats as the game (pid, exe name), if any.
    pub fn update(&mut self, game: Option<(u32, &str)>, frames: &Frames, snap: &[Sensor]) {
        if self.cur.as_ref().is_some_and(|c| Some(c.pid) != game.map(|g| g.0)) {
            self.stop();
        }
        if self.cur.is_none()
            && let Some((pid, name)) = game
        {
            // Start after the presents already buffered: they belong to before the session.
            let (old, _) = frames.presents_after(pid, 0);
            // The driver query may take a moment: not on the overlay thread.
            let tuning = std::sync::Arc::new(Mutex::new(None));
            let t = tuning.clone();
            let _ = std::thread::Builder::new().name("session-tuning".into()).spawn(move || *t.lock().unwrap_or_else(|e| e.into_inner()) = tuning_now());
            self.cur = Some(Live {
                pid,
                game: name.to_string(),
                start: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                last_tick: old.last().copied().unwrap_or(0),
                prev: old.last().copied(),
                last_draw: Instant::now(),
                tally: Tally::default(),
                cpu: None,
                gpu: None,
                tuning,
                limits: Default::default(),
                radeon: None,
            });
        }
        let Some(c) = self.cur.as_mut() else { return };
        let (new, freq) = frames.presents_after(c.pid, c.last_tick);
        if let Some(&last) = new.last() {
            for t in new {
                if let Some(p) = c.prev {
                    c.tally.frame((t - p) as f64 / freq);
                }
                c.prev = Some(t);
            }
            c.last_tick = last;
            c.last_draw = Instant::now();
            c.radeon = crate::radeon::summary(&c.game).or(c.radeon.take());
            keep_max(&mut c.cpu, max_of(snap, "cpu.temp"));
            keep_max(&mut c.gpu, max_of(snap, "gpu.*.temp"));
            *c.limits.entry(crate::sensors::limiter::verdict(snap).map_or("", |v| v.kind)).or_default() += 1;
        } else if c.last_draw.elapsed().as_secs() >= IDLE_SECS {
            self.stop();
        }
    }

    /// Ends the current session (overlay off, app exit).
    pub fn stop(&mut self) {
        if let Some(c) = self.cur.take() {
            c.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a session would record as the GPU tuning on this PC.
    #[test]
    #[ignore]
    fn hw_tuning_now() {
        println!("tuning: {:?}", tuning_now());
    }

    #[test]
    fn tally_lows_and_pauses() {
        let mut t = Tally::default();
        // 990 frames at 10 ms, 10 at 40 ms, and a 5 s pause that is not counted.
        for _ in 0..990 {
            t.frame(0.010);
        }
        for _ in 0..10 {
            t.frame(0.040);
        }
        t.frame(5.0);
        assert_eq!(t.frames, 1000);
        assert!((t.secs - 10.3).abs() < 1e-6);
        assert!((t.avg_fps() - 1000.0 / 10.3).abs() < 0.01);
        // The slowest 1 % are exactly the ten 40 ms frames: 25 FPS (bucket middle: 40.05 ms).
        assert!((t.low_fps(0.01) - 1000.0 / 40.05).abs() < 0.01);
        assert!((t.low_fps(0.001) - 1000.0 / 40.05).abs() < 0.01);
        assert_eq!(t.hitches, 0);
        t.frame(0.060);
        assert_eq!(t.hitches, 1);
    }
}
