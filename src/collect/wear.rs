//! SSD wear over time: once a day (whenever the Storage tab is collected) each NVMe drive's
//! "percentage used", data written and power-on hours are kept, so the tab can say how
//! much is written per day and roughly when the drive reaches its rated endurance at that
//! pace. File: `%LOCALAPPDATA%\pcinfo\ssd_wear.json`, the last 400 days per drive.

use crate::model::{Level, Section};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const FILE: &str = "ssd_wear.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// "YYYY-mm-dd".
    pub day: String,
    pub used: u8,
    /// NVMe data units (1000 × 512 bytes).
    pub written: u64,
    pub poh: u64,
}

const UNIT: f64 = 512_000.0;
const TB: f64 = 1e12;

/// Adds today's point for `drive` (replacing an earlier one from today) and returns the history.
pub fn record(drive: &str, p: Point) -> Vec<Point> {
    let mut all: HashMap<String, Vec<Point>> = crate::tuning::store::read_json(FILE).unwrap_or_default();
    let list = all.entry(drive.to_string()).or_default();
    if list.last().is_some_and(|l| l.day == p.day) {
        list.pop();
    }
    list.push(p);
    if list.len() > 400 {
        let n = list.len() - 400;
        list.drain(..n);
    }
    let out = list.clone();
    let _ = crate::tuning::store::write_json(FILE, &all);
    out
}

fn days_between(a: &str, b: &str) -> Option<f64> {
    let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    Some((d(b)? - d(a)?).num_days() as f64)
}

/// The pace (TB written per calendar day) and how it was measured.
pub fn pace(hist: &[Point]) -> Option<(f64, String)> {
    let (first, last) = (hist.first()?, hist.last()?);
    let days = days_between(&first.day, &last.day)?;
    if days >= 7.0 {
        let tb = last.written.saturating_sub(first.written) as f64 * UNIT / TB;
        return Some((tb / days, format!("over the last {days:.0} days")));
    }
    // Not enough history yet: the drive's own lifetime average per day switched on.
    (last.poh >= 24).then(|| (last.written as f64 * UNIT / TB / (last.poh as f64 / 24.0), "lifetime average per day switched on".to_string()))
}

/// Years left until "percentage used" reaches 100 % at `pace_tb` per day.
pub fn years_left(p: &Point, pace_tb: f64) -> Option<f64> {
    if p.used == 0 || p.used >= 100 || pace_tb <= 0.0 {
        return None;
    }
    let tb_per_pct = p.written as f64 * UNIT / TB / p.used as f64;
    Some((100 - p.used) as f64 * tb_per_pct / pace_tb / 365.0)
}

/// Rows for the drive's health section.
pub fn rows(s: &mut Section, hist: &[Point]) {
    let Some(last) = hist.last() else { return };
    let Some((tb_day, how)) = pace(hist) else { return };
    let gb_day = tb_day * 1000.0;
    s.kv_level(
        "Written per day",
        format!("{gb_day:.1} GB ({how})"),
        Level::Normal,
        Some("Home PCs typically write 10-50 GB a day; games and video editing more.".into()),
    );
    if let Some(first) = hist.first()
        && let Some(d) = days_between(&first.day, &last.day)
        && d >= 7.0
    {
        s.kv("Wear change", format!("{}% → {}% in {d:.0} days", first.used, last.used));
    }
    match years_left(last, tb_day) {
        Some(y) => {
            s.kv_level(
            "Rated endurance reached in",
            if y >= 50.0 { "more than 50 years at this pace".to_string() } else { format!("≈ {y:.1} years at this pace{}", if last.used < 5 { " (rough: wear is reported in whole %)" } else { "" }) },
            if y < 2.0 { Level::Warn } else { Level::Normal },
            Some("From the drive's own wear estimate per terabyte written. The rated endurance is a warranty figure: most drives keep working well past it, but back up long before.".into()),
            );
        }
        None if last.used == 0 => {
            s.kv("Rated endurance reached in", "under 1% used: too early to estimate");
        }
        None => {}
    }
    s.kv("Wear history", format!("{} day{} recorded since {}", hist.len(), if hist.len() == 1 { "" } else { "s" }, hist[0].day));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pace_and_forecast() {
        // 10 TB written for 5 % → 2 TB per %, 95 % left = 190 TB; 0.05 TB/day → ≈ 10.4 years.
        let tb = |t: f64| (t * TB / UNIT) as u64;
        let a = Point { day: "2026-01-01".into(), used: 5, written: tb(9.0), poh: 5000 };
        let b = Point { day: "2026-01-21".into(), used: 5, written: tb(10.0), poh: 5200 };
        let (p, how) = pace(&[a.clone(), b.clone()]).unwrap();
        assert!((p - 0.05).abs() < 1e-6, "{p}");
        assert!(how.contains("20 days"));
        let y = years_left(&b, p).unwrap();
        assert!((y - 190.0 / 0.05 / 365.0).abs() < 0.01);
        // A single point: lifetime average per day switched on.
        let (p1, _) = pace(&[b.clone()]).unwrap();
        assert!((p1 - 10.0 / (5200.0 / 24.0)).abs() < 1e-6);
        assert_eq!(years_left(&Point { used: 0, ..b }, 1.0), None);
    }
}
