//! AMD graphics through ADLX ([`crate::adlx`], AMD's driver library): sensors, the GPU
//! tab's details, the real PCIe link, Smart Access Memory and the driver's tuning ranges.

use super::gpu::{GpuInfo, GpuProvider, VendorBar};
use crate::adlx::{self, Kv};
use crate::hw;
use crate::model::{Level, Section};
use crate::sensors::Source;

pub struct AmdGpu {
    gpu: hw::Gpu,
    /// The GPU's index in ADLX and what ADLX says about it, or why ADLX cannot be used.
    adlx: Result<(usize, Kv), String>,
}

impl AmdGpu {
    pub fn new(gpu: hw::Gpu) -> AmdGpu {
        let adlx = adlx::init().and_then(|_| {
            let luid = gpu.pdh_luid();
            (0..adlx::gpu_count())
                .map(|i| (i, adlx::gpu_info(i)))
                .find(|(_, info)| adlx::get(info, "", "luid").is_some_and(|l| l.eq_ignore_ascii_case(&luid)))
                .ok_or_else(|| "the AMD driver does not list this GPU".to_string())
        });
        AmdGpu { gpu, adlx }
    }
}

impl GpuProvider for AmdGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "AMD ADLX"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        let (idx, _) = self.adlx.as_ref().map_err(String::clone)?;
        Ok(Box::new(crate::sensors::AdlxSource::new(*idx, self.gpu.name.clone())))
    }

    fn info(&self) -> GpuInfo {
        let (idx, kv) = match &self.adlx {
            Ok((i, kv)) => (*i, kv),
            Err(e) => {
                let mut t = Section::new("Tuning support");
                t.note(format!("AMD ADLX is not available: {e}"));
                return GpuInfo { sections: vec![t], ..Default::default() };
            }
        };
        let get = |k: &str| adlx::get(kv, "", k).map(str::to_string);
        let mut driver = Vec::new();
        if let Some(v) = get("amd_software_version") {
            driver.push(("AMD Software", format!("{v} ({})", adlx::get(kv, "", "amd_software_edition").unwrap_or("Adrenalin"))));
        }
        if let Some(v) = get("driver_version") {
            driver.push(("Driver build", v));
        }
        driver.push(("ADLX in the driver", adlx::version().unwrap_or_else(|| "version not reported (only basic data is read)".into())));
        GpuInfo {
            board: get("product_name"),
            architecture: get("micro_architecture"),
            revision: get("revision_id"),
            kind: get("type"),
            vram_type: get("vram_type"),
            // ADLX gives MB/s.
            vram_bandwidth: get("vram_bandwidth_max").and_then(|v| v.parse::<f64>().ok()).filter(|&v| v > 0.0).map(|v| v / 1000.0),
            vbios: [("Version", "bios_version"), ("Part number", "bios_part"), ("Date", "bios_date")]
                .into_iter()
                .filter_map(|(label, key)| Some((label, get(key)?)))
                .collect(),
            driver,
            driver_date: get("amd_software_date"),
            sections: vec![tuning_section(&adlx::tuning_caps(idx))],
        }
    }

    fn pcie_link(&self) -> Option<(u32, u32)> {
        adlx::pcie_link(&self.adlx.as_ref().ok()?.1)
    }

    fn resizable_bar(&self) -> Option<VendorBar> {
        let caps = adlx::tuning_caps(self.adlx.as_ref().ok()?.0);
        let supported = adlx::get(&caps, "sam", "supported")? == "1";
        Some(VendorBar { name: "AMD SAM", supported, enabled: supported && adlx::get(&caps, "sam", "enabled") == Some("1") })
    }
}

/// What the driver lets you tune, its limits and the current values. Read-only.
fn tuning_section(caps: &Kv) -> Section {
    let mut t = Section::new("Tuning support (read from the driver)");
    let g = |sec: &str, key: &str| adlx::get(caps, sec, key);
    let yes = |v: Option<&str>| v == Some("1");
    if let Some(e) = g("", "error") {
        t.note(e);
        return t;
    }
    match g("", "at_factory") {
        Some("0") => {
            t.kv_level(
                "Current state",
                "Custom settings active",
                Level::Warn,
                Some("The GPU does not run at stock settings: AMD Adrenalin (or another tool) has applied a tuning profile.".into()),
            );
        }
        Some(_) => {
            t.kv("Current state", "Stock (factory) settings");
        }
        None => {}
    }
    t.kv("Driver presets / auto tuning", format!(
        "{} / {}",
        if yes(g("", "preset_tuning")) { "supported" } else { "no" },
        if yes(g("", "auto_tuning")) { "supported" } else { "no" }
    ));

    let range = |key_sec: &str, key: &str, unit: &str| -> Option<String> {
        let (lo, hi, step) = adlx::parse_range(g(key_sec, key)?)?;
        Some(format!("{lo:+} … {hi:+} {unit} (step {step})"))
    };
    let abs_range = |key_sec: &str, key: &str, unit: &str| -> Option<String> {
        let (lo, hi, step) = adlx::parse_range(g(key_sec, key)?)?;
        Some(format!("{lo} … {hi} {unit} (step {step})"))
    };
    let cur = |sec: &str, key: &str, def: &str, unit: &str, signed: bool| -> Option<(String, bool)> {
        let v: i64 = g(sec, key)?.parse().ok()?;
        let d: Option<i64> = g(sec, def).and_then(|x| x.parse().ok());
        let txt = if signed { format!("{v:+} {unit}") } else { format!("{v} {unit}") };
        let changed = d.is_some_and(|d| d != v);
        Some((match d {
            Some(d) if signed => format!("{txt} (stock {d:+})"),
            Some(d) => format!("{txt} (stock {d})"),
            None => txt,
        }, changed))
    };
    let add_cur = |s: &mut Section, label: &str, v: Option<(String, bool)>| {
        if let Some((txt, changed)) = v {
            s.kv_level(label, txt, if changed { Level::Warn } else { Level::Normal }, changed.then(|| "Differs from stock.".to_string()));
        }
    };
    let timing_name = |v: &str| v.parse().map_or("Unknown", crate::tuning::timing_name);

    let mut gfx = Section::new("Core clock and voltage");
    if yes(g("gfx", "supported")) {
        gfx.kv_opt("Interface", g("gfx", "interface"));
        // RDNA4 drivers give the max clock as an offset from stock (the range is negative..positive).
        let offset = g("gfx", "max_freq_range").and_then(adlx::parse_range).is_some_and(|(lo, _, _)| lo < 0);
        if offset {
            gfx.kv_opt("Max clock offset range", range("gfx", "max_freq_range", "MHz"));
            add_cur(&mut gfx, "Max clock offset now", cur("gfx", "max_freq", "max_freq_default", "MHz", true));
        } else {
            gfx.kv_opt("Max clock range", abs_range("gfx", "max_freq_range", "MHz"));
            add_cur(&mut gfx, "Max clock now", cur("gfx", "max_freq", "max_freq_default", "MHz", false));
        }
        if g("gfx", "min_freq_range").is_some() {
            gfx.kv_opt("Min clock range", abs_range("gfx", "min_freq_range", "MHz"));
            add_cur(&mut gfx, "Min clock now", cur("gfx", "min_freq", "min_freq_default", "MHz", false));
        } else {
            gfx.kv("Min clock", "Not adjustable on this GPU");
        }
        gfx.kv_opt("Voltage offset range", range("gfx", "voltage_range", "mV"));
        add_cur(&mut gfx, "Voltage offset now", cur("gfx", "voltage", "voltage_default", "mV", true));
    } else {
        gfx.kv("Supported", "No");
    }
    t.child(gfx);

    let mut pw = Section::new("Power");
    if yes(g("power", "supported")) {
        pw.kv_opt("Power limit range", range("power", "power_limit_range", "%"));
        add_cur(&mut pw, "Power limit now", cur("power", "power_limit", "power_limit_default", "%", true));
        if yes(g("power", "tdc_supported")) {
            pw.kv_opt("TDC limit range", range("power", "tdc_limit_range", "%"));
            add_cur(&mut pw, "TDC limit now", cur("power", "tdc_limit", "tdc_limit_default", "%", true));
        } else {
            pw.kv("TDC limit", "Not adjustable on this GPU");
        }
    } else {
        pw.kv("Supported", "No");
    }
    t.child(pw);

    let mut vr = Section::new("Video memory");
    if yes(g("vram", "supported")) {
        vr.kv_opt("Max VRAM clock range", abs_range("vram", "max_freq_range", "MHz"));
        add_cur(&mut vr, "Max VRAM clock now", cur("vram", "max_freq", "max_freq_default", "MHz", false));
        if yes(g("vram", "timing_supported")) {
            vr.kv_opt("Memory timing now", g("vram", "timing").map(timing_name));
            vr.kv_opt(
                "Memory timing options",
                g("vram", "timing_options").map(|o| o.split(',').map(timing_name).collect::<Vec<_>>().join(", ")),
            );
        }
    } else {
        vr.kv("Supported", "No");
    }
    t.child(vr);

    let mut fan = Section::new("Fan");
    if yes(g("fan", "supported")) {
        fan.kv_opt("Curve speed range", abs_range("fan", "curve_speed_range", "%"));
        fan.kv_opt("Curve temperature range", abs_range("fan", "curve_temp_range", "°C"));
        fan.kv_opt(
            "Curve now",
            g("fan", "curve").map(|c| c.split(',').map(|p| p.replace(':', " °C → ") + "%").collect::<Vec<_>>().join(",  ")),
        );
        if yes(g("fan", "zero_rpm_supported")) {
            fan.kv("Zero RPM", if yes(g("fan", "zero_rpm")) { "On (fans stop at low temperature)" } else { "Off" });
        }
        fan.kv_opt("Min acoustic limit range", abs_range("fan", "min_acoustic_range", "MHz"));
        fan.kv_opt("Target fan speed range", abs_range("fan", "target_speed_range", "RPM"));
    } else {
        fan.kv("Supported", "No");
    }
    t.child(fan);
    t.note("What the driver exposes. Change these on the GPU Tuning tab: presets, confirmation before applying and crash protection.");
    t
}
