//! NVIDIA graphics through NVML ([`crate::nvml`], part of the NVIDIA driver).
//!
//! A laptop's NVIDIA GPU sleeps while nothing uses it and any NVML question wakes it, so
//! NVML is asked only while Windows says the GPU is awake (the sensors add more rules, see
//! [`crate::sensors::NvidiaSource`]). G-SYNC comes from NVAPI ([`crate::nvapi`]), asked
//! only about displays this GPU drives.

use super::gpu::{DriverDisplay, GpuInfo, GpuProvider, Vrr};
use crate::model::Section;
use crate::sensors::Source;
use crate::fan_curve::{self, FanDevice};
use crate::tuning::{Caps, FanCaps, GpuTuner, Knob, Param, Settings};
use crate::{hw, nvapi, nvml};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub struct NvidiaGpu {
    gpu: hw::Gpu,
}

impl NvidiaGpu {
    pub fn new(gpu: hw::Gpu) -> NvidiaGpu {
        NvidiaGpu { gpu }
    }

    fn find(&self, n: &nvml::Nvml) -> Option<nvml::Gpu> {
        find(&self.gpu, n)
    }

    /// The details section. Read only while the GPU is awake.
    fn details(&self) -> Section {
        let mut s = Section::new("NVIDIA details (NVML)");
        if self.gpu.asleep() {
            s.note(
                "The GPU is asleep to save power (a laptop's NVIDIA GPU sleeps while nothing uses it). \
                 PC Info does not wake it for these details: start a game or a 3D app, then press Refresh.",
            );
            return s;
        }
        let n = match nvml::get() {
            Ok(n) => n,
            Err(e) => {
                s.note(format!("{e}."));
                return s;
            }
        };
        let Some(g) = self.find(n) else {
            s.note("NVML does not list this GPU.");
            return s;
        };
        // The driver number is in the Driver section already (from Windows, so it shows
        // while the GPU sleeps too).
        for (k, v) in n.details(&g).into_iter().filter(|(k, _)| k != "NVIDIA driver") {
            s.kv(k, v);
        }
        let m = n.metrics(&g);
        if let Some(p) = m.pstate {
            s.kv("Performance state now", format!("P{p}{}", if p == 0 { " (highest)" } else { "" }));
        }
        if let Some(r) = m.reasons {
            s.kv("Clocks held back by", nvml::reasons_text(r));
        }
        let t = n.tune_caps(&g);
        s.kv("Tuning (NVML)", tune_text(&t));
        s
    }
}

/// This GPU in NVML: by PCI bus and device, else by its IDs.
fn find(gpu: &hw::Gpu, n: &nvml::Nvml) -> Option<nvml::Gpu> {
    let gpus = n.gpus();
    let addr = gpu.pci_addr;
    gpus.iter()
        .find(|g| addr.is_some_and(|(b, d, _)| g.bus.1 == b && g.bus.2 == d))
        .or_else(|| gpus.iter().find(|g| g.vendor_id == gpu.vendor_id && g.device_id == gpu.device_id))
        .cloned()
}

/// One line: what NVML lets you change and the ranges (for the details and the hwtest).
pub fn tune_text(t: &nvml::TuneCaps) -> String {
    let mut parts = Vec::new();
    if let Some((lo, hi, def, cur)) = t.power {
        parts.push(format!("power limit {}–{} W (default {}, now {})", lo / 1000, hi / 1000, def / 1000, cur / 1000));
    }
    if let Some((lo, hi, cur)) = t.core {
        parts.push(format!("core offset {lo:+}…{hi:+} MHz (now {cur:+})"));
    }
    if let Some((lo, hi, cur)) = t.mem {
        parts.push(format!("memory offset {lo:+}…{hi:+} MHz (now {cur:+})"));
    }
    if let Some((lo, hi)) = t.clock_range {
        parts.push(format!("max core clock cap {lo}–{hi} MHz"));
    }
    if let Some((n, lo, hi)) = t.fans {
        parts.push(format!("{n} fan(s) {lo}–{hi} % ({})", if t.fans_manual { "manual now" } else { "automatic now" }));
    }
    let mut s = if parts.is_empty() { "nothing adjustable (common on laptops)".to_string() } else { parts.join("; ") };
    if t.core_new_api || t.mem_new_api {
        s += " (offsets through nvmlDeviceSetClockOffsets)";
    }
    if !t.why.is_empty() {
        s += &format!(" [driver: {}]", t.why.join("; "));
    }
    s
}

/// Power limit in % of the default from mW.
fn pct(mw: u32, def: u32) -> f64 {
    (mw as f64 / def as f64 - 1.0) * 100.0
}

/// mW for a power limit of `p` % over the default, inside the driver's range.
fn power_mw(p: i32, (lo, hi, def): (u32, u32, u32)) -> u32 {
    ((def as f64 * (100 + p) as f64 / 100.0).round() as u32).clamp(lo, hi)
}

/// The tuning tab's view of [`nvml::TuneCaps`]: core offset, power limit in % of the
/// default (like AMD's), memory offset.
#[cfg(test)]
pub fn caps_from(gpu: &str, t: &nvml::TuneCaps) -> Caps {
    caps_with(gpu, t, None, None)
}

/// A starting fan curve inside the driver's speed range (the driver's own curve cannot be read).
pub fn default_curve((lo, hi): (i32, i32)) -> Vec<(i32, i32)> {
    [(30, lo), (50, 40), (65, 55), (75, 70), (85, 100)].iter().map(|&(t, s)| (t, s.clamp(lo, hi))).collect()
}

/// [`caps_from`] with PC Info's own state: the core clock limit it set (the driver cannot
/// report it) and the fan curve it runs.
pub fn caps_with(gpu: &str, t: &nvml::TuneCaps, lock: Option<i32>, curve: Option<Vec<(i32, i32)>>) -> Caps {
    let mut params = Vec::new();
    if let Some((lo, hi, cur)) = t.core {
        params.push(Param { knob: Knob::CoreOffset, min: lo, max: hi, step: 1, current: cur, default: Some(0), offset: true });
    }
    // After the offset: the two together make an undervolt.
    if let Some((lo, hi)) = t.clock_range
        && hi > lo
    {
        let current = lock.map_or(hi, |l| l.clamp(lo, hi));
        params.push(Param { knob: Knob::MaxClock, min: lo, max: hi, step: 15, current, default: Some(hi), offset: false });
    }
    if let Some((lo, hi, def, cur)) = t.power {
        // Whole percent inside the range, in integers (1.2 × 100 − 100 is 19.99… in floats).
        let (lo64, hi64, def64) = (lo as i64, hi as i64, def as i64);
        let (min, max) = (((lo64 * 100 + def64 - 1) / def64 - 100) as i32, (hi64 * 100 / def64 - 100) as i32);
        if max > min {
            let current = (pct(cur, def).round() as i32).clamp(min, max);
            params.push(Param { knob: Knob::PowerLimit, min, max, step: 1, current, default: Some(0), offset: min < 0 });
        }
    }
    if let Some((lo, hi, cur)) = t.mem {
        params.push(Param { knob: Knob::VramOffset, min: lo, max: hi, step: 1, current: cur, default: Some(0), offset: true });
    }
    let fan = t.fans.map(|(_, lo, hi)| FanCaps {
        speed: (lo, hi, 1),
        temp: (20, 100, 1),
        curve: curve.clone().unwrap_or_else(|| default_curve((lo, hi))),
        zero_rpm: None,
        software: true,
    });
    let at_factory = Some(
        t.core.is_none_or(|c| c.2 == 0)
            && t.mem.is_none_or(|m| m.2 == 0)
            && t.power.is_none_or(|p| p.3 == p.2)
            && lock.is_none()
            && curve.is_none()
            && !t.fans_manual,
    );
    let note = (!t.why.is_empty() && (t.core.is_none() || t.mem.is_none() || t.power.is_some_and(|p| p.1 <= p.2)))
        .then(|| format!("What the NVIDIA driver allows on this GPU: {}.", t.why.join("; ")));
    Caps { gpu: gpu.to_string(), at_factory, params, timing: None, fan, state: None, old_gfx_interface: false, note, nvidia: true }
}

/// Tuning through NVML: power limit and the core and memory clock offsets. None of it
/// survives a restart (the driver starts at stock), so a crash resets it by itself; the
/// startup entry applies a stable preset again at logon.
struct NvmlTuner {
    gpu: hw::Gpu,
    name: String,
}

impl NvmlTuner {
    /// NVML and this GPU, unless the GPU sleeps (asking would wake it).
    fn open(&self) -> Result<(&'static nvml::Nvml, nvml::Gpu), String> {
        if self.gpu.asleep() {
            return Err("The GPU is asleep to save power: start a game or a 3D app, then look again (PC Info does not wake it).".into());
        }
        let n = nvml::get()?;
        let g = find(&self.gpu, n).ok_or("NVML does not list this GPU")?;
        Ok((n, g))
    }
}

impl GpuTuner for NvmlTuner {
    fn name(&self) -> &str {
        &self.name
    }

    fn adapter(&self) -> &str {
        &self.gpu.name
    }

    fn keeps_after_restart(&self) -> bool {
        false
    }

    /// The fan curve lives in a process: the GUI starts it again for the applied preset
    /// (after `--startup` applied it at logon and exited), and stops it when the preset is gone.
    fn resume(&self, s: Option<&Settings>) {
        let want = s.and_then(|s| s.fan_curve.clone());
        let running = fan_curve::running(&self.name);
        match want {
            Some(c) if running.as_ref() != Some(&c) && fan_curve::error(&self.name).is_none() => {
                let Ok((n, g)) = self.open() else { return };
                if let Some((count, lo, hi)) = n.tune_caps(&g).fans {
                    fan_curve::start(&self.name, Box::new(NvFan { hw: self.gpu.clone(), nv: g, count }), c, (lo, hi));
                }
            }
            None if running.is_some() => {
                fan_curve::stop(&self.name);
            }
            _ => {}
        }
    }

    fn caps(&self) -> Result<Caps, String> {
        let (n, g) = self.open()?;
        let mut caps = caps_with(&self.name, &n.tune_caps(&g), lock_get(&self.name), fan_curve::running(&self.name));
        if let Some(e) = fan_curve::error(&self.name) {
            caps.note = Some(format!("{}Fan curve stopped: {e}.", caps.note.map(|n| n + " ").unwrap_or_default()));
        }
        if caps.params.is_empty() {
            return Err("The NVIDIA driver allows no tuning on this GPU (no power limit range and no clock offsets: common on laptops).".into());
        }
        Ok(caps)
    }

    fn apply(&self, s: &Settings) -> Result<(), String> {
        let (n, g) = self.open()?;
        let t = n.tune_caps(&g);
        let caps = caps_with(&self.name, &t, lock_get(&self.name), fan_curve::running(&self.name));
        let (clamped, _) = s.clamp(&caps);
        if &clamped != s {
            return Err("The driver's ranges changed since the confirmation. Nothing was changed; review the preset and apply again.".into());
        }
        let v = |k: Knob| clamped.values.get(&k).copied().unwrap_or(0);
        // From factory settings: what the preset leaves out goes back to stock.
        let mut result = Ok(());
        if let Some((lo, hi, def, _)) = t.power {
            result = result.and_then(|_| n.set_power_limit(&g, power_mw(v(Knob::PowerLimit), (lo, hi, def))));
        }
        if t.core.is_some() {
            result = result.and_then(|_| n.set_core_offset(&g, v(Knob::CoreOffset), t.core_new_api));
        }
        if t.mem.is_some() {
            result = result.and_then(|_| n.set_mem_offset(&g, v(Knob::VramOffset), t.mem_new_api));
        }
        if let Some((lo, hi)) = t.clock_range {
            let want = clamped.values.get(&Knob::MaxClock).copied().filter(|&c| c < hi);
            result = result.and_then(|_| {
                n.set_max_clock(&g, want.map(|c| (lo as u32, c as u32)))?;
                lock_set(&self.name, want);
                Ok(())
            });
        }
        if let Some((count, lo, hi)) = t.fans {
            match &clamped.fan_curve {
                Some(c) => {
                    let dev = NvFan { hw: self.gpu.clone(), nv: g.clone(), count };
                    // One speed now, so a refusal shows here and not later in the background.
                    let first = fan_curve::next_speed(None, fan_curve::speed_at(c, n.temp(&g).unwrap_or(60) as f64), (lo, hi));
                    result = result.and_then(|_| n.set_fans(&g, count, Some(first)));
                    if result.is_ok() {
                        fan_curve::start(&self.name, Box::new(dev), c.clone(), (lo, hi));
                    }
                }
                None => {
                    if fan_curve::stop(&self.name) || t.fans_manual {
                        result = result.and_then(|_| n.set_fans(&g, count, None));
                    }
                }
            }
        }
        if let Err(e) = result {
            // Half a preset is worse than none.
            let _ = self.reset();
            return Err(format!("{e}. The GPU was put back to stock."));
        }
        Ok(())
    }

    fn reset(&self) -> Result<(), String> {
        let (n, g) = self.open()?;
        let t = n.tune_caps(&g);
        let mut errors = Vec::new();
        if t.core.is_some_and(|c| c.2 != 0)
            && let Err(e) = n.set_core_offset(&g, 0, t.core_new_api)
        {
            errors.push(e);
        }
        if t.mem.is_some_and(|m| m.2 != 0)
            && let Err(e) = n.set_mem_offset(&g, 0, t.mem_new_api)
        {
            errors.push(e);
        }
        if let Some((_, _, def, cur)) = t.power
            && cur != def
            && let Err(e) = n.set_power_limit(&g, def)
        {
            errors.push(e);
        }
        if t.clock_range.is_some() {
            // The driver cannot say whether a limit is set: take it away every time.
            match n.set_max_clock(&g, None) {
                Ok(()) => lock_set(&self.name, None),
                Err(e) if lock_get(&self.name).is_some() => errors.push(e),
                Err(_) => {}
            }
        }
        let was_running = fan_curve::stop(&self.name);
        if let Some((count, _, _)) = t.fans
            && (was_running || t.fans_manual)
            && let Err(e) = n.set_fans(&g, count, None)
        {
            errors.push(e);
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }
}

/// The fan end of a software curve: one NVIDIA GPU's fans through NVML.
struct NvFan {
    hw: hw::Gpu,
    nv: nvml::Gpu,
    count: u32,
}

impl FanDevice for NvFan {
    fn temp(&self) -> Option<u32> {
        nvml::get().ok()?.temp(&self.nv)
    }
    fn set(&self, pct: Option<u32>) -> Result<(), String> {
        nvml::get()?.set_fans(&self.nv, self.count, pct)
    }
    fn asleep(&self) -> bool {
        self.hw.asleep()
    }
}

/// The core clock limit PC Info set, kept in a file with the boot time: the driver cannot
/// report it, and drops it at every restart.
#[derive(Serialize, Deserialize, Default)]
struct Locks(Vec<(String, String, i32)>);

const LOCKS: &str = "nvidia_clock_limits.json";

fn lock_get(gpu: &str) -> Option<i32> {
    let boot = crate::win::boot_time();
    let Locks(list) = crate::tuning::store::read_json(LOCKS)?;
    list.into_iter().find(|(g, b, _)| {
        g == gpu && chrono::DateTime::parse_from_rfc3339(b).is_ok_and(|b| (b.with_timezone(&chrono::Utc) - boot).num_seconds().abs() < 120)
    }).map(|(_, _, mhz)| mhz)
}

fn lock_set(gpu: &str, mhz: Option<i32>) {
    let Locks(mut list) = crate::tuning::store::read_json(LOCKS).unwrap_or_default();
    list.retain(|(g, _, _)| g != gpu);
    if let Some(m) = mhz {
        list.push((gpu.to_string(), crate::win::boot_time().to_rfc3339(), m));
    }
    let _ = crate::tuning::store::write_json(LOCKS, &Locks(list));
}

impl GpuProvider for NvidiaGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "NVIDIA NVML"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        if !nvml::installed() {
            return Err("the NVIDIA driver's nvml.dll was not found (is the NVIDIA driver installed?)".into());
        }
        // NVML answers on a thread of its own: its first call can take a while, and a
        // laptop GPU that is waking up answers slowly.
        let gpu = self.gpu.clone();
        Ok(crate::sensors::background("sensors-nvidia", move || Some(Box::new(crate::sensors::NvidiaSource::new(gpu)) as Box<dyn Source>)))
    }

    fn telemetry_note(&self) -> Option<String> {
        // The same GPUs the sensor reads only while they are busy (NvidiaSource::new).
        (self.gpu.can_sleep || crate::collect::is_laptop()).then(|| {
            "temperature, power and clocks show only while the GPU is in use (a game or a 3D app). \
             It sleeps to save battery the rest of the time, and PC Info does not wake it just to read it. \
             Load and memory use come from Windows and always show."
                .to_string()
        })
    }

    fn info(&self) -> GpuInfo {
        GpuInfo { sections: vec![self.details()], ..Default::default() }
    }

    fn tuner(&self) -> Result<Arc<dyn GpuTuner>, String> {
        if !nvml::installed() {
            return Err("the NVIDIA driver's nvml.dll was not found".into());
        }
        Ok(Arc::new(NvmlTuner { gpu: self.gpu.clone(), name: self.gpu.name.trim().to_string() }))
    }

    /// G-SYNC for each display this GPU drives. A laptop's NVIDIA GPU usually drives none
    /// (the built-in screen hangs on the integrated GPU) and may be asleep: then NVAPI is
    /// not started at all. A GPU that drives a display is awake anyway.
    fn displays(&self) -> Vec<DriverDisplay> {
        let luid = self.gpu.luid;
        let mine: Vec<_> = crate::collect::displays_win::displays()
            .into_iter()
            .filter(|d| d.adapter.LowPart == luid.LowPart && d.adapter.HighPart == luid.HighPart)
            .collect();
        if mine.is_empty() || self.gpu.asleep() {
            return Vec::new();
        }
        let Ok(n) = nvapi::get() else { return Vec::new() };
        mine.into_iter()
            .filter_map(|d| {
                let v = n.display_id(&d.gdi).and_then(|id| n.vrr(id)).ok()?;
                Some(DriverDisplay {
                    name: d.name,
                    vendor: "NVIDIA",
                    // Which flag means "turned on in the control panel" is not certain yet
                    // (see docs §17): either counts as on.
                    vrr: Some(Vrr {
                        name: "G-SYNC",
                        supported: v.possible,
                        enabled: v.possible && (v.enabled || v.in_vrr_mode),
                        how_to_enable: "NVIDIA Control Panel → Display → Set up G-SYNC → Enable G-SYNC, G-SYNC Compatible.",
                    }),
                    ..Default::default()
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ranges like a desktop RTX card's (power 150–300 W around 250 W).
    fn desktop() -> nvml::TuneCaps {
        nvml::TuneCaps { power: Some((150_000, 300_000, 250_000, 250_000)), core: Some((-1000, 1000, 0)), mem: Some((-1000, 3000, 0)), ..Default::default() }
    }

    #[test]
    fn caps_and_power_percent() {
        let c = caps_from("NVIDIA GeForce RTX 5070", &desktop());
        let knobs: Vec<Knob> = c.params.iter().map(|p| p.knob).collect();
        assert_eq!(knobs, [Knob::CoreOffset, Knob::PowerLimit, Knob::VramOffset]);
        let p = c.param(Knob::PowerLimit).unwrap();
        assert_eq!((p.min, p.max, p.current), (-40, 20, 0));
        assert_eq!(c.at_factory, Some(true));
        assert_eq!(power_mw(-10, (150_000, 300_000, 250_000)), 225_000);
        assert_eq!(power_mw(50, (150_000, 300_000, 250_000)), 300_000);
        // A limit set to -10 % reads back as -10 %, and the settings match.
        let tuned = nvml::TuneCaps { power: Some((150_000, 300_000, 250_000, 225_000)), core: Some((-1000, 1000, 150)), ..desktop() };
        let c = caps_from("x", &tuned);
        assert_eq!(c.at_factory, Some(false));
        let mut s = Settings::default();
        s.values.insert(Knob::PowerLimit, -10);
        s.values.insert(Knob::CoreOffset, 150);
        assert!(s.matches(&c));
    }

    #[test]
    fn locked_laptop_has_nothing() {
        let c = caps_from("x", &nvml::TuneCaps { power: Some((60_000, 60_000, 60_000, 60_000)), core: None, mem: None, ..Default::default() });
        assert!(c.params.is_empty());
    }

    /// An RTX 3070 whose power limit only goes down and whose driver gives no offset
    /// range: the power knob stays, and the tab says why the clocks are missing.
    #[test]
    fn says_why_offsets_are_missing() {
        let t = nvml::TuneCaps {
            power: Some((83_000, 220_000, 220_000, 220_000)),
            why: vec!["core offset range: not supported (3) (0..0)".into()],
            ..Default::default()
        };
        let c = caps_from("x", &t);
        assert_eq!(c.params.len(), 1);
        assert_eq!((c.params[0].min, c.params[0].max), (-62, 0));
        assert!(c.note.as_deref().is_some_and(|n| n.contains("not supported (3)")));
        assert!(tune_text(&t).contains("[driver: core offset range"));
    }

    /// A desktop card with every NVML control: clock cap, fans run by PC Info, and the
    /// usual preset checks working on them.
    #[test]
    fn clock_cap_and_software_fans() {
        let t = nvml::TuneCaps { clock_range: Some((210, 2100)), fans: Some((2, 30, 100)), ..desktop() };
        let c = caps_with("x", &t, None, None);
        let cap = c.param(Knob::MaxClock).unwrap();
        assert_eq!((cap.min, cap.max, cap.current, cap.stock()), (210, 2100, 2100, Some(2100)));
        let f = c.fan.as_ref().unwrap();
        assert!(f.software && f.zero_rpm.is_none());
        assert_eq!(f.curve, default_curve((30, 100)));
        assert_eq!(c.at_factory, Some(true));

        // An undervolt preset: offset + cap + custom curve, clamped to the 15 MHz step.
        let mut s = Settings::default();
        s.values.insert(Knob::CoreOffset, 150);
        s.values.insert(Knob::MaxClock, 1907);
        s.fan_curve = Some(vec![(30, 10), (50, 45), (65, 55), (75, 70), (85, 100)]);
        let (out, notes) = s.clamp(&c);
        assert_eq!((out.values[&Knob::MaxClock] - 210) % 15, 0);
        assert_eq!(out.fan_curve.as_ref().unwrap()[0], (30, 30));
        assert!(!notes.is_empty());
        let what: Vec<String> = crate::tuning::changes(&c, &out).into_iter().map(|c| c.what).collect();
        assert_eq!(what, ["Core clock offset", "Max core clock", "Fan curve"]);

        // What PC Info set shows as current, and then the preset matches.
        let now = caps_with("x", &t, out.values.get(&Knob::MaxClock).copied(), out.fan_curve.clone());
        let mut applied = now.clone();
        applied.params.iter_mut().find(|p| p.knob == Knob::CoreOffset).unwrap().current = 150;
        assert!(out.matches(&applied));
        assert_eq!(now.at_factory, Some(false));
    }
}
