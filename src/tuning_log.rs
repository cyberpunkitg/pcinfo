//! History of the GPU tuning state, so crash history can say what was active when
//! something went wrong. Each start of the app records what it sees in the driver
//! ("observed"); the Tuning tab adds what PC Info changes ("applied": presets, resets,
//! confirmations).
//!
//! File: `%LOCALAPPDATA%\pcinfo\tuning_log.jsonl`, one JSON object per line.

use crate::adlx::{self, Kv};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// RFC 3339 local time.
    pub time: String,
    /// "observed" (read from the driver) or "applied" (a PC Info preset).
    pub source: String,
    pub gpu: String,
    /// "Stock" or "Custom: -50 mV, power limit +10%".
    pub state: String,
    pub stock: bool,
}

impl Entry {
    pub fn when(&self) -> Option<DateTime<Local>> {
        DateTime::parse_from_rfc3339(&self.time).ok().map(|t| t.with_timezone(&Local))
    }
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("tuning_log.jsonl"))
}

/// All entries, oldest first.
pub fn read() -> Vec<Entry> {
    let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn append(e: &Entry) -> std::io::Result<()> {
    let p = path().ok_or(std::io::ErrorKind::NotFound)?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p)?;
    writeln!(f, "{}", serde_json::to_string(e).unwrap_or_default())
}

/// The tuning state in a few words, from the driver's tuning capabilities.
pub fn describe(caps: &Kv) -> Option<(String, bool)> {
    let g = |sec: &str, key: &str| adlx::get(caps, sec, key);
    let num = |sec: &str, key: &str| g(sec, key).and_then(|v| v.parse::<i64>().ok());
    match g("", "at_factory")? {
        "1" => return Some(("Stock".into(), true)),
        "0" => {}
        _ => return None,
    }
    let offset = |sec: &str, range: &str| g(sec, range).and_then(adlx::parse_range).is_some_and(|(lo, _, _)| lo < 0);
    let mut parts = Vec::new();
    let changed = |sec: &str, key: &str, def: &str| match (num(sec, key), num(sec, def)) {
        (Some(v), Some(d)) if v != d => Some(v),
        _ => None,
    };
    if let Some(v) = changed("gfx", "voltage", "voltage_default") {
        parts.push(if offset("gfx", "voltage_range") { format!("{v:+} mV") } else { format!("{v} mV") });
    }
    if let Some(v) = changed("gfx", "max_freq", "max_freq_default") {
        parts.push(if offset("gfx", "max_freq_range") { format!("max clock {v:+} MHz") } else { format!("max clock {v} MHz") });
    }
    if let Some(v) = changed("gfx", "min_freq", "min_freq_default") {
        parts.push(format!("min clock {v} MHz"));
    }
    if let Some(v) = changed("power", "power_limit", "power_limit_default") {
        parts.push(format!("power limit {v:+}%"));
    }
    if let Some(v) = changed("power", "tdc_limit", "tdc_limit_default") {
        parts.push(format!("TDC {v:+}%"));
    }
    if let Some(v) = changed("vram", "max_freq", "max_freq_default") {
        parts.push(format!("VRAM {v} MHz"));
    }
    if num("vram", "timing").is_some_and(|t| t > 0) {
        parts.push("fast VRAM timing".into());
    }
    Some((
        if parts.is_empty() { "Custom (fan curve or other settings)".into() } else { format!("Custom: {}", parts.join(", ")) },
        false,
    ))
}

/// Records the current state of every AMD GPU when it differs from the last entry.
/// Read-only towards the driver; writes only the log file.
pub fn record_observed() {
    if adlx::init().is_err() {
        return;
    }
    let log = read();
    for i in 0..adlx::gpu_count() {
        let info = adlx::gpu_info(i);
        let gpu = adlx::get(&info, "", "name").unwrap_or("AMD GPU").to_string();
        let Some((state, stock)) = describe(&adlx::tuning_caps(i)) else { continue };
        // One line per start keeps "last seen" times close to the truth; skip only repeats
        // within the hour (several restarts of the app in a row).
        let recent = log.iter().rev().find(|e| e.gpu == gpu).is_some_and(|e| {
            e.state == state && e.when().is_some_and(|w| Local::now() - w < chrono::Duration::hours(1))
        });
        if recent {
            continue;
        }
        let e = Entry { time: Local::now().to_rfc3339(), source: "observed".into(), gpu, state, stock };
        if let Err(err) = append(&e) {
            eprintln!("tuning log: {err}");
        }
    }
}

/// Adds an entry for a change PC Info made ("applied"): a preset, a reset, a confirmation.
pub fn record(source: &str, gpu: &str, state: String, stock: bool) {
    let e = Entry { time: Local::now().to_rfc3339(), source: source.into(), gpu: gpu.into(), state, stock };
    if let Err(err) = append(&e) {
        eprintln!("tuning log: {err}");
    }
}

/// What the log says was active at `t`: the last entry at or before it.
pub fn at(log: &[Entry], t: DateTime<Local>) -> Option<&Entry> {
    log.iter().filter(|e| e.when().is_some_and(|w| w <= t)).max_by_key(|e| e.when())
}
