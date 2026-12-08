//! GPU tuning (stage 5): what the driver lets us change, presets, and applying them safely.
//!
//! Safety rules from the spec, and where each one lives:
//! - never outside the driver's ranges: values are clamped to the ranges read right before
//!   applying ([`Settings::clamp`]), and the ADLX shim checks again and refuses the whole set;
//! - a confirmation listing every change before applying (UI, built from [`changes`]);
//! - "Reset to stock" always visible (UI);
//! - an applied preset stays "unconfirmed" until the user says it is stable; a restart, a blue
//!   screen or a GPU driver timeout before that resets the GPU to stock ([`guard`]);
//! - only presets marked stable may be applied at Windows startup ([`guard::run_startup`]);
//! - warnings about other tuning tools ([`guard::conflicts`]).
//!
//! CPU tuning is not here on purpose: Curve Optimizer and PBO belong in the BIOS.

pub mod guard;
pub mod store;

use crate::adlx::{self, Kv, TuneSet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Knob {
    MaxClock,
    MinClock,
    Voltage,
    PowerLimit,
    Tdc,
    VramClock,
    /// NVIDIA: offset of the whole clock/voltage curve.
    CoreOffset,
    /// NVIDIA: memory clock offset.
    VramOffset,
}

impl Knob {
    pub const ALL: [Knob; 8] = [Knob::Voltage, Knob::CoreOffset, Knob::MaxClock, Knob::MinClock, Knob::PowerLimit, Knob::Tdc, Knob::VramClock, Knob::VramOffset];

    pub fn label(self) -> &'static str {
        match self {
            Knob::MaxClock => "Max core clock",
            Knob::MinClock => "Min core clock",
            Knob::Voltage => "Core voltage",
            Knob::PowerLimit => "Power limit",
            Knob::Tdc => "Current limit (TDC)",
            Knob::VramClock => "Max VRAM clock",
            Knob::CoreOffset => "Core clock offset",
            Knob::VramOffset => "Memory clock offset",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Knob::MaxClock | Knob::MinClock | Knob::VramClock | Knob::CoreOffset | Knob::VramOffset => "MHz",
            Knob::Voltage => "mV",
            Knob::PowerLimit | Knob::Tdc => "%",
        }
    }

    /// The hint for this GPU: on NVIDIA the max clock is a cap that makes an undervolt.
    pub fn hint_for(self, nvidia: bool) -> String {
        let mut h = self.hint().to_string();
        if nvidia && self == Knob::MaxClock {
            h += " On NVIDIA it is a cap: with a core clock offset it makes an undervolt (the capped clock is reached at a lower voltage).";
        }
        h
    }

    pub fn hint(self) -> &'static str {
        match self {
            Knob::MaxClock => "The highest clock the GPU may boost to. Higher is faster only if the chip stays stable; combined with an undervolt it is the usual cause of crashes.",
            Knob::MinClock => "The lowest clock the GPU drops to under load.",
            Knob::Voltage => "Offset from the GPU's stock voltage. Negative = undervolt: less heat and power, often higher clocks within the power limit. Too low crashes games or resets the driver.",
            Knob::PowerLimit => "How much power the card may draw, relative to stock. Higher lets it hold higher clocks under load (more heat and fan noise); lower saves power.",
            Knob::Tdc => "Current limit of the GPU's power stage, relative to stock.",
            Knob::VramClock => "Highest memory clock. Too high gives artifacts or crashes; GDDR memory may also just get slower because it retries transfers with errors.",
            Knob::CoreOffset => "Shifts the GPU's whole clock/voltage curve: +100 MHz runs every voltage step 100 MHz faster. With a lower power limit this works like an undervolt (the same clocks at a lower voltage, less heat). Too high crashes games or resets the driver.",
            Knob::VramOffset => "Added to the memory clock as NVML counts it. Too high gives artifacts or crashes; GDDR memory may also just get slower because it retries transfers with errors.",
        }
    }

    /// (section, value key, range key, default key) in the shim's tuning caps.
    fn keys(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Knob::MaxClock => ("gfx", "max_freq", "max_freq_range", "max_freq_default"),
            Knob::MinClock => ("gfx", "min_freq", "min_freq_range", "min_freq_default"),
            Knob::Voltage => ("gfx", "voltage", "voltage_range", "voltage_default"),
            Knob::PowerLimit => ("power", "power_limit", "power_limit_range", "power_limit_default"),
            Knob::Tdc => ("power", "tdc_limit", "tdc_limit_range", "tdc_limit_default"),
            Knob::VramClock => ("vram", "max_freq", "max_freq_range", "max_freq_default"),
            // Not ADLX values: these keys never appear in its output.
            Knob::CoreOffset => ("nvml", "core", "", ""),
            Knob::VramOffset => ("nvml", "mem", "", ""),
        }
    }
}

/// One tunable value with the driver's range.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub knob: Knob,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub current: i32,
    pub default: Option<i32>,
    /// The value is an offset from stock (the range goes below zero): shown with a sign.
    pub offset: bool,
}

impl Param {
    /// Into the driver's range, on its step.
    pub fn clamp(&self, v: i32) -> i32 {
        let v = v.clamp(self.min, self.max);
        if self.step <= 1 {
            return v;
        }
        let k = ((v - self.min) as f64 / self.step as f64).round() as i32;
        let r = self.min + k * self.step;
        if r > self.max { r - self.step } else { r }
    }

    /// The stock value, if known (offsets are 0 at stock).
    pub fn stock(&self) -> Option<i32> {
        self.default.or(self.offset.then_some(0))
    }

    pub fn fmt(&self, v: i32) -> String {
        let unit = self.knob.unit();
        let sep = if unit == "%" { "" } else { " " };
        if self.offset && v != 0 { format!("{v:+}{sep}{unit}") } else { format!("{v}{sep}{unit}") }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FanCaps {
    /// (min, max, step) of fan speed in % and of temperature in °C.
    pub speed: (i32, i32, i32),
    pub temp: (i32, i32, i32),
    /// Current curve: (°C, %) points.
    pub curve: Vec<(i32, i32)>,
    /// None when zero RPM is not supported.
    pub zero_rpm: Option<bool>,
    /// The curve is run by PC Info (the driver takes only a fixed speed): it works while
    /// PC Info runs, and the fans go back to automatic when it exits.
    pub software: bool,
}

/// What the driver lets PC Info change on one GPU, with current values.
#[derive(Clone, Debug, PartialEq)]
pub struct Caps {
    pub gpu: String,
    pub at_factory: Option<bool>,
    pub params: Vec<Param>,
    /// Current VRAM timing level and the levels on offer.
    pub timing: Option<(i32, Vec<i32>)>,
    pub fan: Option<FanCaps>,
    /// The driver's current state in a few words ("Stock", "Custom: -50 mV, ...").
    pub state: Option<(String, bool)>,
    /// Core clock/voltage tuning exists but through the older interface PC Info does not write.
    pub old_gfx_interface: bool,
    /// Why some knobs are missing, in the driver's words.
    pub note: Option<String>,
    /// Tuned through NVIDIA's driver (some knobs mean something else there).
    pub nvidia: bool,
}

pub fn timing_name(v: i32) -> &'static str {
    match v {
        0 => "Default",
        1 => "Fast timing",
        2 => "Fast timing level 2",
        3 => "Automatic",
        4 => "Level 1",
        5 => "Level 2",
        _ => "Unknown",
    }
}

impl Caps {
    pub fn parse(gpu: &str, kv: &Kv) -> Result<Caps, String> {
        if let Some(e) = adlx::get(kv, "", "error") {
            return Err(e.to_string());
        }
        let g = |sec: &str, key: &str| adlx::get(kv, sec, key);
        let num = |sec: &str, key: &str| g(sec, key).and_then(|v| v.parse::<i32>().ok());
        let on = |sec: &str, key: &str| g(sec, key) == Some("1");
        let mut params = Vec::new();
        let gfx_new = g("gfx", "interface") == Some("IADLXManualGraphicsTuning2");
        let vram_new = g("vram", "interface") == Some("IADLXManualVRAMTuning2");
        for knob in Knob::ALL {
            let (sec, key, range, def) = knob.keys();
            let writable = match sec {
                "gfx" => on("gfx", "supported") && gfx_new,
                "power" => on("power", "supported") && (knob != Knob::Tdc || on("power", "tdc_supported")),
                "vram" => on("vram", "supported") && vram_new,
                _ => false,
            };
            if !writable {
                continue;
            }
            let (Some((min, max, step)), Some(current)) = (g(sec, range).and_then(adlx::parse_range), num(sec, key)) else { continue };
            // A range of one value means "not adjustable" (min clock on RDNA 4 reports none at all).
            if max <= min {
                continue;
            }
            params.push(Param {
                knob,
                min: min as i32,
                max: max as i32,
                step: step.max(1) as i32,
                current,
                default: num(sec, def),
                offset: min < 0,
            });
        }
        let timing = (vram_new && on("vram", "timing_supported"))
            .then(|| {
                let opts: Vec<i32> = g("vram", "timing_options")?.split(',').filter_map(|v| v.parse().ok()).collect();
                (opts.len() > 1).then_some((num("vram", "timing")?, opts))
            })
            .flatten();
        let fan = on("fan", "supported")
            .then(|| {
                let r = |k: &str| g("fan", k).and_then(adlx::parse_range).map(|(a, b, c)| (a as i32, b as i32, c.max(1) as i32));
                let curve: Vec<(i32, i32)> = g("fan", "curve")?
                    .split(',')
                    .filter_map(|p| {
                        let (t, s) = p.split_once(':')?;
                        Some((t.parse().ok()?, s.parse().ok()?))
                    })
                    .collect();
                (!curve.is_empty() && curve.len() <= 8).then_some(FanCaps {
                    speed: r("curve_speed_range")?,
                    temp: r("curve_temp_range")?,
                    curve,
                    zero_rpm: on("fan", "zero_rpm_supported").then(|| on("fan", "zero_rpm")),
                    software: false,
                })
            })
            .flatten();
        Ok(Caps {
            gpu: gpu.to_string(),
            at_factory: g("", "at_factory").map(|v| v == "1"),
            params,
            timing,
            fan,
            state: crate::tuning_log::describe(kv),
            old_gfx_interface: on("gfx", "supported") && !gfx_new,
            note: None,
            nvidia: false,
        })
    }

    pub fn param(&self, k: Knob) -> Option<&Param> {
        self.params.iter().find(|p| p.knob == k)
    }

    /// The driver's current values as preset settings (only what differs from stock).
    /// The fan curve is left out: the driver does not say whether it is the default one.
    pub fn current_settings(&self) -> Settings {
        let mut s = Settings::default();
        for p in &self.params {
            if p.stock() != Some(p.current) {
                s.values.insert(p.knob, p.current);
            }
        }
        if let Some((t, _)) = &self.timing
            && *t != 0
        {
            s.vram_timing = Some(*t);
        }
        s
    }
}

/// A preset's values. Anything not set here is stock: applying resets the GPU to factory
/// settings first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub values: BTreeMap<Knob, i32>,
    #[serde(default)]
    pub vram_timing: Option<i32>,
    #[serde(default)]
    pub fan_curve: Option<Vec<(i32, i32)>>,
    #[serde(default)]
    pub zero_rpm: Option<bool>,
}

fn clamp3(v: i32, (min, max, step): (i32, i32, i32)) -> i32 {
    let v = v.clamp(min, max);
    if step <= 1 {
        return v;
    }
    let r = min + ((v - min) as f64 / step as f64).round() as i32 * step;
    if r > max { r - step } else { r }
}

pub fn curve_text(c: &[(i32, i32)]) -> String {
    c.iter().map(|(t, s)| format!("{t}°C {s}%")).collect::<Vec<_>>().join(", ")
}

impl Settings {
    pub fn is_stock(&self) -> bool {
        self.values.is_empty() && self.vram_timing.is_none() && self.fan_curve.is_none() && self.zero_rpm.is_none()
    }

    /// The same settings brought into what the driver allows now, with a note for each
    /// value that had to change or be dropped.
    pub fn clamp(&self, caps: &Caps) -> (Settings, Vec<String>) {
        let mut out = Settings::default();
        let mut notes = Vec::new();
        for (&k, &v) in &self.values {
            let Some(p) = caps.param(k) else {
                notes.push(format!("{}: not adjustable on this GPU or driver, left at stock.", k.label()));
                continue;
            };
            let c = p.clamp(v);
            if c != v {
                notes.push(format!("{}: {} is outside the driver's range {}…{}, using {}.", k.label(), p.fmt(v), p.fmt(p.min), p.fmt(p.max), p.fmt(c)));
            }
            if p.stock() != Some(c) {
                out.values.insert(k, c);
            }
        }
        if let Some(t) = self.vram_timing {
            match &caps.timing {
                Some((_, opts)) if opts.contains(&t) => {
                    if t != 0 {
                        out.vram_timing = Some(t);
                    }
                }
                _ => notes.push(format!("VRAM timing \"{}\" is not offered by the driver, left at stock.", timing_name(t))),
            }
        }
        if let Some(curve) = &self.fan_curve {
            match &caps.fan {
                Some(f) if f.curve.len() == curve.len() => {
                    let mut c: Vec<(i32, i32)> = curve.iter().map(|&(t, s)| (clamp3(t, f.temp), clamp3(s, f.speed))).collect();
                    c.sort_by_key(|p| p.0);
                    // Temperatures strictly rising, speeds never falling as it gets hotter.
                    let mut ok = true;
                    for i in 1..c.len() {
                        if c[i].0 <= c[i - 1].0 {
                            c[i].0 = c[i - 1].0 + f.temp.2;
                            ok &= c[i].0 <= f.temp.1;
                        }
                        c[i].1 = c[i].1.max(c[i - 1].1);
                    }
                    if !ok {
                        notes.push("Fan curve: the points do not fit the driver's temperature range, left at stock.".into());
                    } else {
                        if &c != curve {
                            notes.push(format!("Fan curve adjusted to the driver's ranges and to rise with temperature: {}.", curve_text(&c)));
                        }
                        out.fan_curve = Some(c);
                    }
                }
                Some(f) => notes.push(format!("Fan curve: the driver uses {} points, the preset {}; left at stock.", f.curve.len(), curve.len())),
                None => notes.push("Fan curve: not adjustable on this GPU, left at stock.".into()),
            }
        }
        if let Some(z) = self.zero_rpm {
            match caps.fan.as_ref().and_then(|f| f.zero_rpm) {
                Some(_) => out.zero_rpm = Some(z),
                None => notes.push("Zero RPM: not supported on this GPU, left at stock.".into()),
            }
        }
        (out, notes)
    }

    pub fn tune_set(&self) -> TuneSet {
        let mut t = TuneSet::default();
        let put = |k: Knob, has: &mut i32, v: &mut i32| {
            if let Some(&x) = self.values.get(&k) {
                *has = 1;
                *v = x;
            }
        };
        put(Knob::MaxClock, &mut t.has_max_freq, &mut t.max_freq);
        put(Knob::MinClock, &mut t.has_min_freq, &mut t.min_freq);
        put(Knob::Voltage, &mut t.has_voltage, &mut t.voltage);
        put(Knob::PowerLimit, &mut t.has_power, &mut t.power);
        put(Knob::Tdc, &mut t.has_tdc, &mut t.tdc);
        put(Knob::VramClock, &mut t.has_vram_freq, &mut t.vram_freq);
        if let Some(v) = self.vram_timing {
            t.has_vram_timing = 1;
            t.vram_timing = v;
        }
        if let Some(c) = &self.fan_curve {
            t.fan_points = c.len().min(8) as i32;
            for (i, &(temp, speed)) in c.iter().take(8).enumerate() {
                t.fan_temp[i] = temp;
                t.fan_speed[i] = speed;
            }
        }
        if let Some(z) = self.zero_rpm {
            t.has_zero_rpm = 1;
            t.zero_rpm = z as i32;
        }
        t
    }

    /// "-80 mV, power limit +10%, custom fan curve" or "Stock".
    pub fn describe(&self, caps: Option<&Caps>) -> String {
        let mut parts = Vec::new();
        for (&k, &v) in &self.values {
            let text = match caps.and_then(|c| c.param(k)) {
                Some(p) => p.fmt(v),
                None => format!("{v} {}", k.unit()),
            };
            parts.push(match k {
                Knob::Voltage => text,
                Knob::MaxClock => format!("max clock {text}"),
                Knob::MinClock => format!("min clock {text}"),
                Knob::PowerLimit => format!("power limit {text}"),
                Knob::Tdc => format!("TDC {text}"),
                Knob::VramClock => format!("VRAM {text}"),
                Knob::CoreOffset => format!("core {text}"),
                Knob::VramOffset => format!("memory {text}"),
            });
        }
        if let Some(t) = self.vram_timing {
            parts.push(format!("VRAM timing: {}", timing_name(t).to_lowercase()));
        }
        if self.fan_curve.is_some() {
            parts.push("custom fan curve".into());
        }
        if let Some(z) = self.zero_rpm {
            parts.push(format!("zero RPM {}", if z { "on" } else { "off" }));
        }
        if parts.is_empty() { "Stock".into() } else { parts.join(", ") }
    }

    /// Where the driver's current values differ from these settings (empty = it has them).
    pub fn mismatches(&self, caps: &Caps) -> Vec<String> {
        let mut out = Vec::new();
        for p in &caps.params {
            let Some(want) = self.values.get(&p.knob).copied().or(p.stock()) else { continue };
            if p.current != want {
                out.push(format!("{}: {} instead of {}", p.knob.label(), p.fmt(p.current), p.fmt(want)));
            }
        }
        if let Some((cur, _)) = &caps.timing {
            let want = self.vram_timing.unwrap_or(0);
            if *cur != want {
                out.push(format!("VRAM timing: {} instead of {}", timing_name(*cur), timing_name(want)));
            }
        }
        if let (Some(want), Some(f)) = (&self.fan_curve, &caps.fan)
            && &f.curve != want
        {
            out.push(format!("Fan curve: {} instead of {}", curve_text(&f.curve), curve_text(want)));
        }
        if let (Some(want), Some(Some(cur))) = (self.zero_rpm, caps.fan.as_ref().map(|f| f.zero_rpm))
            && cur != want
        {
            out.push(format!("Zero RPM: {} instead of {}", on_off(cur), on_off(want)));
        }
        if self.is_stock() && caps.at_factory == Some(false) && out.is_empty() {
            out.push("The driver reports manual tuning (probably the fan curve)".into());
        }
        out
    }

    pub fn matches(&self, caps: &Caps) -> bool {
        self.mismatches(caps).is_empty()
    }
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// One line of the confirmation: what changes from what to what.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub what: String,
    pub from: String,
    pub to: String,
}

/// What applying `s` changes compared with the driver now. Applying starts from factory
/// settings, so values the preset leaves out go back to stock and show up here too.
pub fn changes(caps: &Caps, s: &Settings) -> Vec<Change> {
    let mut out = Vec::new();
    for p in &caps.params {
        let want = s.values.get(&p.knob).copied().or(p.stock());
        match want {
            Some(w) if w != p.current => out.push(Change {
                what: p.knob.label().into(),
                from: p.fmt(p.current),
                to: if s.values.contains_key(&p.knob) { p.fmt(w) } else { format!("{} (stock)", p.fmt(w)) },
            }),
            _ => {}
        }
    }
    if let Some((cur, _)) = &caps.timing {
        let want = s.vram_timing.unwrap_or(0);
        if *cur != want {
            out.push(Change { what: "VRAM timing".into(), from: timing_name(*cur).into(), to: timing_name(want).into() });
        }
    }
    if let Some(f) = &caps.fan {
        match &s.fan_curve {
            Some(c) if c != &f.curve => out.push(Change { what: "Fan curve".into(), from: curve_text(&f.curve), to: curve_text(c) }),
            Some(_) => {}
            // Only worth a line when the driver is not at stock already.
            None if caps.at_factory == Some(false) => {
                out.push(Change { what: "Fan curve".into(), from: curve_text(&f.curve), to: "driver default".into() })
            }
            None => {}
        }
        match (s.zero_rpm, f.zero_rpm) {
            (Some(w), Some(cur)) if w != cur => out.push(Change { what: "Zero RPM".into(), from: on_off(cur).into(), to: on_off(w).into() }),
            (None, Some(cur)) if caps.at_factory == Some(false) => {
                out.push(Change { what: "Zero RPM".into(), from: on_off(cur).into(), to: "driver default".into() })
            }
            _ => {}
        }
    }
    out
}

/// Things worth a second look before applying (all within the driver's ranges).
pub fn warnings(s: &Settings) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(c) = &s.fan_curve
        && let Some(&(t, sp)) = c.iter().find(|&&(t, sp)| t >= 80 && sp < 40)
    {
        out.push(format!("At {t} °C the fans would run at only {sp} %. The GPU protects itself by slowing down, but it will run hot."));
    }
    if s.zero_rpm == Some(true) && s.fan_curve.as_ref().is_some_and(|c| c.first().is_some_and(|p| p.1 > 30)) {
        out.push("Zero RPM is on: the fans stay off at low temperature whatever the curve says for that range.".into());
    }
    out
}

/// A GPU that can be tuned (IGpuTuner in the spec). AMD through ADLX now; NVIDIA (NVAPI)
/// would be another implementation.
pub trait GpuTuner: Send + Sync {
    /// The name the driver gives the GPU: presets and the crash guard find their GPU by it.
    fn name(&self) -> &str;
    /// The Windows adapter name, which the GPU's sensors are grouped by (usually the same).
    fn adapter(&self) -> &str {
        self.name()
    }
    /// Built into the processor.
    fn integrated(&self) -> bool {
        false
    }
    /// Whether the driver keeps applied settings over a restart (AMD does; NVIDIA starts at
    /// stock every time, so a preset gone after a restart says nothing about stability).
    fn keeps_after_restart(&self) -> bool {
        true
    }
    /// Current values and the driver's ranges, read fresh each time.
    fn caps(&self) -> Result<Caps, String>;
    /// Called now and then by the running GUI with the applied preset (None: nothing
    /// applied): restarts what only lives in a process, like a software fan curve.
    fn resume(&self, _s: Option<&Settings>) {}
    /// Applies `s` starting from factory settings. `s` must already be clamped to [`Self::caps`];
    /// if the driver's ranges changed meanwhile, nothing is written.
    fn apply(&self, s: &Settings) -> Result<(), String>;
    fn reset(&self) -> Result<(), String>;
}

/// Runs for the life of the GUI: every 30 s hands each tuner the applied preset, so what
/// lives only in a process (NVIDIA's software fan curve) starts after `--startup` applied
/// the preset at logon, and stops when the preset is reset elsewhere.
pub fn resume_loop() {
    let Ok(list) = tuners() else { return };
    loop {
        let state = store::state();
        for t in &list {
            t.resume(state.as_ref().filter(|s| s.gpu == t.name()).map(|s| &s.settings));
        }
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
}

/// Tunable GPUs in this PC, from each GPU's provider, discrete ones first (the one worth
/// tuning, the Tuning tab's default); Err says why there is none.
pub fn tuners() -> Result<Vec<Arc<dyn GpuTuner>>, String> {
    let mut list = Vec::new();
    let mut why = Vec::new();
    let mut providers = crate::providers::gpu::all();
    providers.sort_by_key(|p| p.gpu().integrated);
    for p in providers {
        match p.tuner() {
            Ok(t) => list.push(t),
            Err(e) => why.push(format!("{}: {e}", p.gpu().name.trim())),
        }
    }
    if !list.is_empty() {
        Ok(list)
    } else if why.is_empty() {
        Err("no graphics card found".into())
    } else {
        Err(why.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the driver reported for the RX 9070 XT on this PC (2026-12-06).
    fn caps() -> Caps {
        let lines = "|at_factory|0
gfx|supported|1
gfx|interface|IADLXManualGraphicsTuning2
gfx|max_freq_range|-500|1000|1
gfx|max_freq|0
gfx|voltage_range|-200|0|1
gfx|voltage|-50
gfx|max_freq_default|0
gfx|voltage_default|0
power|supported|1
power|power_limit_range|-30|10|1
power|power_limit|10
power|tdc_supported|0
power|power_limit_default|0
vram|supported|1
vram|interface|IADLXManualVRAMTuning2
vram|max_freq_range|2518|3000|2
vram|max_freq|2518
vram|max_freq_default|2518
vram|timing_supported|1
vram|timing|0
vram|timing_options|0,1
fan|supported|1
fan|curve_speed_range|20|100|1
fan|curve_temp_range|25|100|1
fan|curve|30:20,50:32,63:44,76:56,85:83
fan|zero_rpm_supported|1
fan|zero_rpm|1";
        let kv: Kv = lines
            .lines()
            .map(|l| {
                let mut it = l.splitn(3, '|');
                (it.next().unwrap().to_string(), it.next().unwrap().to_string(), it.next().unwrap().to_string())
            })
            .collect();
        Caps::parse("AMD Radeon RX 9070 XT", &kv).unwrap()
    }

    #[test]
    fn parse_9070xt() {
        let c = caps();
        let knobs: Vec<Knob> = c.params.iter().map(|p| p.knob).collect();
        assert_eq!(knobs, [Knob::Voltage, Knob::MaxClock, Knob::PowerLimit, Knob::VramClock]);
        assert!(c.param(Knob::Voltage).unwrap().offset);
        assert!(!c.param(Knob::VramClock).unwrap().offset);
        assert_eq!(c.timing, Some((0, vec![0, 1])));
        // The NVIDIA sentence is only for NVIDIA.
        assert!(!c.nvidia);
        assert!(!Knob::MaxClock.hint_for(c.nvidia).contains("NVIDIA"));
        assert!(Knob::MaxClock.hint_for(true).contains("On NVIDIA"));
        assert_eq!(c.fan.as_ref().unwrap().curve.len(), 5);
        let cur = c.current_settings();
        assert_eq!(cur.values.get(&Knob::Voltage), Some(&-50));
        assert_eq!(cur.values.get(&Knob::PowerLimit), Some(&10));
        assert_eq!(cur.values.len(), 2);
        assert!(cur.matches(&c));
    }

    #[test]
    fn clamp_to_driver_ranges() {
        let c = caps();
        let mut s = Settings::default();
        s.values.insert(Knob::Voltage, -350);
        s.values.insert(Knob::PowerLimit, 25);
        s.values.insert(Knob::VramClock, 2701);
        s.values.insert(Knob::Tdc, 5);
        s.vram_timing = Some(2);
        s.fan_curve = Some(vec![(50, 30), (30, 20), (63, 10), (76, 56), (120, 150)]);
        let (out, notes) = s.clamp(&c);
        assert_eq!(out.values.get(&Knob::Voltage), Some(&-200));
        assert_eq!(out.values.get(&Knob::PowerLimit), Some(&10));
        // 2518 + 2k: 2701 rounds to 2702 (or 2700), never off-step.
        assert_eq!((out.values[&Knob::VramClock] - 2518) % 2, 0);
        assert!(!out.values.contains_key(&Knob::Tdc));
        assert_eq!(out.vram_timing, None);
        assert_eq!(out.fan_curve, Some(vec![(30, 20), (50, 30), (63, 30), (76, 56), (100, 100)]));
        assert!(notes.len() >= 6, "{notes:?}");
        // Clamping is idempotent: a clamped preset passes the check in the AMD tuner's apply.
        assert_eq!(out.clamp(&c).0, out);
        // Values equal to stock are dropped, so "stock" stays stock.
        let mut z = Settings::default();
        z.values.insert(Knob::Voltage, 0);
        assert!(z.clamp(&c).0.is_stock());
    }

    #[test]
    fn changes_list_everything_that_moves() {
        let c = caps();
        let mut s = Settings::default();
        s.values.insert(Knob::Voltage, -80);
        let ch = changes(&c, &s);
        let what: Vec<&str> = ch.iter().map(|c| c.what.as_str()).collect();
        // Voltage changes, power limit goes back to stock, fan returns to default (not at factory now).
        assert_eq!(what, ["Core voltage", "Power limit", "Fan curve", "Zero RPM"]);
        assert_eq!(ch[0].from, "-50 mV");
        assert_eq!(ch[0].to, "-80 mV");
        assert_eq!(ch[1].to, "0% (stock)");
        let t = s.tune_set();
        assert_eq!((t.has_voltage, t.voltage, t.has_power, t.fan_points), (1, -80, 0, 0));
    }

    #[test]
    fn settings_round_trip_json() {
        let mut s = Settings::default();
        s.values.insert(Knob::MaxClock, 100);
        s.fan_curve = Some(vec![(30, 25)]);
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&j).unwrap(), s);
    }
}
