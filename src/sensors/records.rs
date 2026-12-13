//! The highest temperatures and power of the day, for Home. They outlive a restart of PC Info:
//! `%LOCALAPPDATA%\pcinfo\day_records.json`, only the current day.

use super::Sensor;
use super::alerts::matches;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FILE: &str = "day_records.json";
/// Key, the sensors it is the highest of, and the highest value taken for real (a sensor that
/// answers nonsense once must not own the day).
const WATCHED: [(&str, &str, f64); 6] =
    [("cpu.temp", "cpu.temp", 125.0), ("cpu.power", "cpu.power", 600.0), ("cpu.power", "cpu.ppt", 600.0), ("gpu.temp", "gpu.*.temp", 125.0), ("gpu.power", "gpu.*.tbp", 1200.0), ("gpu.power", "gpu.*.power", 1200.0)];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Peak {
    pub value: f64,
    /// "HH:MM".
    pub at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Day {
    date: String,
    peaks: BTreeMap<String, Peak>,
}

impl Day {
    /// Takes in one sample; returns whether a record was broken.
    fn add(&mut self, snap: &[Sensor], now: DateTime<Local>) -> bool {
        let date = now.format("%Y-%m-%d").to_string();
        if self.date != date {
            *self = Day { date, ..Default::default() };
        }
        let mut broken = false;
        for (key, pattern, limit) in WATCHED {
            for s in snap.iter().filter(|s| matches(pattern, &s.id) && s.value > 0.0 && s.value <= limit) {
                if self.peaks.get(key).is_none_or(|p| s.value > p.value) {
                    self.peaks.insert(key.into(), Peak { value: s.value, at: now.format("%H:%M").to_string() });
                    broken = true;
                }
            }
        }
        broken
    }

    pub fn get(&self, key: &str) -> Option<&Peak> {
        self.peaks.get(key)
    }
}

#[derive(Default)]
struct State {
    day: Option<Day>,
    unsaved: bool,
    saved: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State { day: None, unsaved: false, saved: None });

/// Called by the sensor thread after each sample. Writes at most once a minute.
pub fn sample(snap: &[Sensor]) {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let broken = st.day.get_or_insert_with(|| crate::tuning::store::read_json(FILE).unwrap_or_default()).add(snap, Local::now());
    st.unsaved |= broken;
    if st.unsaved && st.saved.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
        st.unsaved = false;
        st.saved = Some(Instant::now());
        if let Some(d) = &st.day {
            let _ = crate::tuning::store::write_json(FILE, d);
        }
    }
}

pub fn today() -> Day {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).day.clone().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;
    use chrono::TimeZone;

    #[test]
    fn keeps_the_highest_of_the_day() {
        let t = |d, h| Local.with_ymd_and_hms(2026, 12, d, h, 5, 0).unwrap();
        let s = |id: &str, v| Sensor::one(id, Unit::Celsius, v);
        let mut d = Day::default();
        assert!(d.add(&[s("cpu.temp", 60.0), s("gpu.A.temp", 50.0), s("gpu.B.temp", 55.0)], t(13, 10)));
        assert!(!d.add(&[s("cpu.temp", 59.0), s("gpu.A.temp", 999.0)], t(13, 11)));
        assert!(d.add(&[s("cpu.temp", 71.0)], t(13, 12)));
        assert_eq!(d.get("cpu.temp"), Some(&Peak { value: 71.0, at: "12:05".into() }));
        assert_eq!(d.get("gpu.temp").unwrap().value, 55.0);
        // A new day starts from nothing.
        d.add(&[s("cpu.temp", 40.0)], t(14, 0));
        assert_eq!(d.get("cpu.temp").unwrap().value, 40.0);
        assert!(d.get("gpu.temp").is_none());
    }
}
