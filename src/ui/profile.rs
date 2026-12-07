//! `PCINFO_PROFILE=<file>`: repaint continuously and append frame-time statistics to the
//! file every 3 seconds. For finding what makes the UI slow; off unless the variable is set.

use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

pub struct Profile {
    path: PathBuf,
    /// `PCINFO_PROFILE_PASSIVE`: do not force repaints, to see the real frame cadence.
    passive: bool,
    last: Option<Instant>,
    /// Time between frames, ms.
    gaps: Vec<f32>,
    /// (time spent in our UI code, eframe's whole-frame CPU time) in ms.
    frames: Vec<(f32, f32)>,
    since: Instant,
}

impl Profile {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("PCINFO_PROFILE")?);
        let passive = std::env::var_os("PCINFO_PROFILE_PASSIVE").is_some();
        Some(Profile { path, passive, last: None, gaps: Vec::new(), frames: Vec::new(), since: Instant::now() })
    }

    /// `sample_gap`: the longest time between two sensor samples in the last seconds.
    pub fn frame(&mut self, ctx: &egui::Context, ui_ms: f32, cpu: Option<f32>, label: &str, sample_gap: f64) {
        if !self.passive {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        let now = Instant::now();
        if let Some(l) = self.last {
            self.gaps.push((now - l).as_secs_f32() * 1000.0);
        }
        self.last = Some(now);
        self.frames.push((ui_ms, cpu.unwrap_or(0.0) * 1000.0));
        if self.since.elapsed().as_secs_f32() < 3.0 {
            return;
        }
        let n = self.frames.len();
        let stat = |f: fn(&(f32, f32)) -> f32| {
            let mut v: Vec<f32> = self.frames.iter().map(f).collect();
            v.sort_by(f32::total_cmp);
            (v.iter().sum::<f32>() / n as f32, v[n * 95 / 100], v[n - 1])
        };
        let (ua, up, um) = stat(|f| f.0);
        let (ca, cp, cm) = stat(|f| f.1);
        let fps = n as f32 / self.since.elapsed().as_secs_f32();
        self.gaps.sort_by(f32::total_cmp);
        let g = &self.gaps;
        let (gp, gm) = if g.is_empty() { (0.0, 0.0) } else { (g[g.len() * 95 / 100], g[g.len() - 1]) };
        let gaps = format!("  between frames p95 {gp:6.1} max {gm:6.1} ms  sample gap {:.2} s", sample_gap);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(
                f,
                "{label:<22} fps {fps:5.0}  ui avg {ua:5.2} p95 {up:5.2} max {um:6.2} ms  frame avg {ca:5.2} p95 {cp:5.2} max {cm:6.2} ms{gaps}"
            );
        }
        self.frames.clear();
        self.gaps.clear();
        self.since = Instant::now();
    }
}
