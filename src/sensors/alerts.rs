//! Alerts: when a sensor stays past a limit for some seconds, a Windows notification from
//! the tray icon (also while PC Info is hidden in the tray). Checked by the sampler after
//! every sample; each rule fires at most once per 10 minutes per sensor.
//! Settings live in `%LOCALAPPDATA%\pcinfo\alerts.json`.

use super::Sensor;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// A built-in rule: which sensors (`*` = any part of the id, e.g. the GPU name), the
/// direction and the defaults.
pub struct Rule {
    pub key: &'static str,
    pub label: &'static str,
    pattern: &'static str,
    /// Fires above the limit (else below).
    pub above: bool,
    pub unit: &'static str,
    pub default: f64,
    pub default_secs: u32,
    pub default_on: bool,
}

pub const RULES: [Rule; 7] = [
    Rule { key: "cpu_temp", label: "CPU temperature", pattern: "cpu.temp", above: true, unit: "°C", default: 90.0, default_secs: 10, default_on: true },
    Rule { key: "gpu_temp", label: "GPU temperature", pattern: "gpu.*.temp", above: true, unit: "°C", default: 88.0, default_secs: 10, default_on: true },
    Rule { key: "gpu_hotspot", label: "GPU hotspot", pattern: "gpu.*.hotspot", above: true, unit: "°C", default: 105.0, default_secs: 10, default_on: true },
    Rule { key: "disk_temp", label: "Drive temperature", pattern: "disk.*.temp", above: true, unit: "°C", default: 70.0, default_secs: 30, default_on: true },
    Rule { key: "ram_load", label: "RAM load", pattern: "mem.load", above: true, unit: "%", default: 95.0, default_secs: 30, default_on: false },
    Rule { key: "battery", label: "Battery charge", pattern: "battery.*.charge", above: false, unit: "%", default: 15.0, default_secs: 5, default_on: true },
    Rule { key: "cpu_vrm", label: "CPU VRM temperature", pattern: "cpu.vrm.temp", above: true, unit: "°C", default: 100.0, default_secs: 10, default_on: true },
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub on: bool,
    pub limit: f64,
    pub secs: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings(pub HashMap<String, Setting>);

impl Settings {
    pub fn get(&self, r: &Rule) -> Setting {
        self.0.get(r.key).copied().unwrap_or(Setting { on: r.default_on, limit: r.default, secs: r.default_secs })
    }
}

const FILE: &str = "alerts.json";
const COOLDOWN_S: f64 = 600.0;

struct State {
    settings: Settings,
    /// (rule, sensor id) → since when the condition holds.
    since: HashMap<(usize, String), f64>,
    /// (rule, sensor id) → when it last fired.
    fired: HashMap<(usize, String), f64>,
    /// Latest alerts, newest last: (local time, text).
    recent: Vec<(String, String)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(|| State {
        settings: crate::tuning::store::read_json(FILE).unwrap_or_default(),
        since: HashMap::new(),
        fired: HashMap::new(),
        recent: Vec::new(),
    });
    f(st)
}

pub fn settings() -> Settings {
    with(|s| s.settings.clone())
}

pub fn set_settings(n: Settings) {
    let _ = crate::tuning::store::write_json(FILE, &n);
    with(|s| s.settings = n);
}

pub fn recent() -> Vec<(String, String)> {
    with(|s| s.recent.clone())
}

pub(crate) fn matches(pattern: &str, id: &str) -> bool {
    match pattern.split_once('*') {
        Some((pre, suf)) => id.len() >= pre.len() + suf.len() && id.starts_with(pre) && id.ends_with(suf) && !id[pre.len()..id.len() - suf.len()].contains('.'),
        None => id == pattern,
    }
}

/// Alerts due now: (title, text). `t` is the sampler's clock in seconds.
fn due(st: &mut State, sensors: &[Sensor], t: f64) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, r) in RULES.iter().enumerate() {
        let set = st.settings.get(r);
        for s in sensors.iter().filter(|s| matches(r.pattern, &s.id)) {
            let key = (i, s.id.clone());
            let past = if r.above { s.value > set.limit } else { s.value < set.limit };
            if !set.on || !past {
                st.since.remove(&key);
                continue;
            }
            let since = *st.since.entry(key.clone()).or_insert(t);
            let recent = st.fired.get(&key).is_some_and(|&f| t - f < COOLDOWN_S);
            if t - since >= set.secs as f64 && !recent {
                st.fired.insert(key, t);
                let dir = if r.above { "above" } else { "below" };
                let value = if r.unit == "%" { format!("{:.0} %", s.value) } else { format!("{:.0} {}", s.value, r.unit) };
                let title = format!("{}: {value}", r.label);
                let text = format!("{} — {dir} {:.0} {} for {} s.", s.group, set.limit, r.unit, set.secs);
                out.push((title, text));
            }
        }
    }
    out
}

/// Called by the sampler after each sample.
pub fn check(sensors: &[Sensor], t: f64) {
    let list = with(|st| {
        let list = due(st, sensors, t);
        for (title, text) in &list {
            st.recent.push((chrono::Local::now().format("%H:%M:%S").to_string(), format!("{title}. {text}")));
        }
        let n = st.recent.len();
        if n > 20 {
            st.recent.drain(..n - 20);
        }
        list
    });
    for (title, text) in list {
        crate::tray::notify(&title, &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;

    fn st() -> State {
        State { settings: Settings::default(), since: HashMap::new(), fired: HashMap::new(), recent: Vec::new() }
    }

    #[test]
    fn patterns() {
        assert!(matches("gpu.*.temp", "gpu.AMD Radeon RX 9070 XT.temp"));
        assert!(!matches("gpu.*.temp", "gpu.AMD Radeon RX 9070 XT.engine.temp"));
        assert!(!matches("gpu.*.temp", "gpu.x.temp.limit"));
        assert!(matches("cpu.temp", "cpu.temp"));
        assert!(!matches("cpu.temp", "cpu.temp.cores"));
    }

    #[test]
    fn fires_after_the_delay_once_per_cooldown() {
        let mut s = st();
        let mut hot = Sensor::one("cpu.temp", Unit::Celsius, 95.0);
        hot.group = "CPU".into();
        assert!(due(&mut s, &[hot.clone()], 0.0).is_empty());
        assert!(due(&mut s, &[hot.clone()], 5.0).is_empty());
        let a = due(&mut s, &[hot.clone()], 10.0);
        assert_eq!(a.len(), 1);
        assert!(a[0].0.contains("95 °C") && a[0].1.contains("above 90"));
        // Not again within 10 minutes, even after cooling down and heating up.
        let cool = Sensor::one("cpu.temp", Unit::Celsius, 60.0);
        assert!(due(&mut s, &[cool], 20.0).is_empty());
        assert!(due(&mut s, &[hot.clone()], 30.0).is_empty());
        assert!(due(&mut s, &[hot.clone()], 45.0).is_empty());
        // Low battery fires below the limit; a rule turned off never fires.
        let low = Sensor::one("battery.0.charge", Unit::Percent, 9.0);
        assert!(due(&mut s, &[low.clone()], 100.0).is_empty());
        assert_eq!(due(&mut s, &[low.clone()], 106.0).len(), 1);
        s.settings.0.insert("disk_temp".into(), Setting { on: false, limit: 50.0, secs: 0 });
        let disk = Sensor::one("disk.1.temp", Unit::Celsius, 80.0);
        assert!(due(&mut s, &[disk.clone()], 200.0).is_empty());
        assert!(due(&mut s, &[disk], 300.0).is_empty());
    }
}
