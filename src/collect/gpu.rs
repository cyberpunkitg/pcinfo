//! GPU tab: GPU-Z style identity, VBIOS, bus, driver, DirectX 12 support,
//! read-only tuning capabilities (ADLX) and displays with FreeSync / HDR.

use super::wmi_util as w;
use super::{d3d, displays_win, pci};
use crate::adlx::{self, Kv};
use crate::model::{Level, Section, fmt_bytes};
use crate::nvml;
use crate::win;

pub fn board_partner(subsys_vendor: u32) -> Option<&'static str> {
    Some(match subsys_vendor {
        0x1002 => "AMD (reference)",
        0x10DE => "NVIDIA (Founders Edition)",
        0x8086 => "Intel",
        0x1043 => "ASUS",
        0x1458 => "Gigabyte",
        0x1462 => "MSI",
        0x148C => "PowerColor",
        0x1DA2 => "Sapphire",
        0x174B => "Sapphire / PC Partner",
        0x1682 => "XFX",
        0x1849 => "ASRock",
        0x19DA => "Zotac",
        0x1569 => "Palit",
        0x10B0 => "Gainward",
        0x3842 => "EVGA",
        0x7377 => "Colorful",
        0x1B4C => "Galax / KFA2",
        0x196D => "Club 3D",
        0x1787 => "HIS",
        0x1ACC => "Point of View",
        0x17AA => "Lenovo",
        0x1028 => "Dell",
        0x103C => "HP",
        0x1025 => "Acer",
        _ => return None,
    })
}

pub fn collect() -> Vec<Section> {
    let devs = pci::enumerate();
    let adapters = win::adapters();
    let wins = displays_win::displays();
    let con = w::connect("ROOT\\CIMV2");
    let vcs = con
        .as_ref()
        .map(|c| w::query(c, "SELECT Name, DriverVersion, DriverDate, PNPDeviceID FROM Win32_VideoController"))
        .unwrap_or_default();

    let mut out = Vec::new();
    let adlx_err = adlx::init().err();
    let amd: Vec<(Kv, Kv)> = (0..adlx::gpu_count()).map(|i| (adlx::gpu_info(i), adlx::tuning_caps(i))).collect();

    for a in adapters.iter().filter(|a| !a.software) {
        let luid = a.pdh_luid();
        let amd_gpu = amd.iter().find(|(info, _)| adlx::get(info, "", "luid").is_some_and(|l| l.eq_ignore_ascii_case(&luid)));
        let vc = vcs.iter().find(|v| w::s(v, "Name").is_some_and(|n| n.trim() == a.name.trim()));
        let pnp = vc.and_then(|v| w::s(v, "PNPDeviceID")).unwrap_or_default();
        let dev_idx = devs.iter().position(|d| d.instance_id.eq_ignore_ascii_case(&pnp));

        let mut g = Section::new(a.name.clone());
        // NVIDIA details first: the DirectX check below wakes a sleeping laptop GPU, and
        // these are only read while it is already awake.
        let nv = (a.vendor_id == 0x10DE).then(|| nvidia_section(&devs, dev_idx, a));
        // Identity
        let mut id = Section::new("Graphics card");
        if let Some((info, _)) = amd_gpu {
            id.kv_opt("Board", adlx::get(info, "", "product_name"));
            id.kv_opt("Architecture", adlx::get(info, "", "micro_architecture"));
        }
        id.kv("Vendor", win::vendor_name(a.vendor_id));
        if let Some(i) = dev_idx {
            let d = &devs[i];
            if let Some(p) = board_partner(d.subsys & 0xFFFF) {
                id.kv("Board partner", p);
            }
            id.kv("PCI IDs", format!("{:04X}:{:04X}, subsystem {:04X}:{:04X}", d.vendor, d.device, d.subsys & 0xFFFF, d.subsys >> 16));
        } else {
            id.kv("PCI IDs", format!("{:04X}:{:04X}", a.vendor_id, a.device_id));
        }
        if let Some((info, _)) = amd_gpu {
            id.kv_opt("Revision", adlx::get(info, "", "revision_id"));
            id.kv_opt("Type", adlx::get(info, "", "type"));
        }
        g.child(id);

        // Memory
        let mut mem = Section::new("Memory");
        mem.kv("Dedicated (Windows)", fmt_bytes(a.dedicated_vram));
        if let Some((info, _)) = amd_gpu {
            mem.kv_opt("Type", adlx::get(info, "", "vram_type"));
            if let Some(bw) = adlx::get(info, "", "vram_bandwidth_max").and_then(|v| v.parse::<f64>().ok()).filter(|&v| v > 0.0) {
                mem.kv("Peak bandwidth", format!("{:.1} GB/s", bw / 1000.0));
            }
        }
        g.child(mem);

        // VBIOS
        if let Some((info, _)) = amd_gpu {
            let mut b = Section::new("Video BIOS");
            b.kv_opt("Version", adlx::get(info, "", "bios_version"));
            b.kv_opt("Part number", adlx::get(info, "", "bios_part"));
            b.kv_opt("Date", adlx::get(info, "", "bios_date"));
            g.child(b);
        }

        // Bus
        if let Some(i) = dev_idx {
            let vendor = amd_gpu.and_then(|(info, _)| adlx::pcie_link(info));
            g.child(super::pcie::gpu_bus_section(&devs, i, vendor, "Bus interface"));
        }

        // Driver
        let mut drv = Section::new("Driver");
        if let Some((info, _)) = amd_gpu {
            drv.kv_opt("AMD Software", adlx::get(info, "", "amd_software_version").map(|v| {
                format!("{v} ({})", adlx::get(info, "", "amd_software_edition").unwrap_or("Adrenalin"))
            }));
            if let Some(date) = adlx::get(info, "", "amd_software_date") {
                driver_age(&mut drv, "Release date", date);
            }
            drv.kv_opt("Driver build", adlx::get(info, "", "driver_version"));
            drv.kv("ADLX in the driver", adlx::version().unwrap_or_else(|| "version not reported (only basic data is read)".into()));
        }
        if let Some(v) = vc {
            if a.vendor_id == 0x10DE {
                drv.kv_opt("NVIDIA driver", w::s(v, "DriverVersion").and_then(|d| nvidia_driver(&d)));
            }
            drv.kv_opt("Windows driver version", w::s(v, "DriverVersion"));
            if amd_gpu.is_none()
                && let Some(d) = w::date(v, "DriverDate")
            {
                driver_age(&mut drv, "Driver date", &d);
            }
        }
        g.child(drv);

        // DirectX
        if let Some(c) = d3d::caps_for_luid(a.luid.LowPart, a.luid.HighPart) {
            let mut dx = Section::new("DirectX 12");
            dx.kv("Feature level", c.feature_level.clone());
            dx.kv("Shader model", c.shader_model.clone());
            dx.kv("Ray tracing", c.raytracing_tier.clone());
            dx.kv("Mesh shaders", c.mesh_shader_tier.clone());
            dx.kv("Variable rate shading", c.vrs_tier.clone());
            dx.kv("Sampler feedback", c.sampler_feedback_tier.clone());
            if let Some(r) = c.resizable_bar {
                dx.kv_level(
                    "Resizable BAR (GPU upload heaps)",
                    if r { "Active" } else { "Not active" },
                    if r { Level::Good } else { Level::Warn },
                    None,
                );
            }
            g.child(dx);
        }

        if let Some(s) = nv {
            g.child(s);
        }

        // Tuning capabilities
        if let Some((_, caps)) = amd_gpu {
            g.child(tuning_section(caps));
        } else if a.vendor_id == 0x1002
            && let Some(e) = &adlx_err
        {
            let mut t = Section::new("Tuning support");
            t.note(format!("AMD ADLX is not available: {e}"));
            g.child(t);
        }

        // Displays
        let mut ds = Section::new("Displays");
        let adlx_disp = adlx::displays();
        for wd in wins.iter().filter(|d| d.adapter.LowPart == a.luid.LowPart && d.adapter.HighPart == a.luid.HighPart) {
            let mut d = Section::new(if wd.name.is_empty() { "Display".to_string() } else { wd.name.clone() });
            d.kv("Connection", wd.connection);
            d.kv("Refresh rate", format!("{:.2} Hz", wd.refresh_hz));
            d.kv(
                "HDR",
                match (wd.hdr_supported, wd.hdr_enabled) {
                    (_, true) => "On",
                    (true, false) => "Supported, off",
                    _ => "Not supported",
                },
            );
            if wd.bits_per_channel > 0 {
                d.kv("Color depth", format!("{} bits per channel", wd.bits_per_channel));
            }
            // FreeSync from ADLX, matched by monitor name.
            let sec = adlx_disp.iter().find(|(_, k, v)| k == "name" && v == &wd.name).map(|(s, _, _)| s.clone());
            if let Some(sec) = sec {
                let fs_sup = adlx::get(&adlx_disp, &sec, "freesync_supported");
                let fs_on = adlx::get(&adlx_disp, &sec, "freesync_enabled");
                d.kv(
                    "FreeSync",
                    match (fs_sup, fs_on) {
                        (Some("1"), Some("1")) => "On",
                        (Some("1"), _) => "Supported, off",
                        (Some(_), _) => "Not supported",
                        _ => "Unknown",
                    },
                );
                d.kv_opt("Native resolution", adlx::get(&adlx_disp, &sec, "native").map(|r| r.replace('x', " × ")));
            }
            ds.child(d);
        }
        if !ds.children.is_empty() {
            g.child(ds);
        }
        out.push(g);
    }
    if out.is_empty() {
        let mut s = Section::new("Graphics");
        s.note("No hardware graphics adapter found.");
        out.push(s);
    }
    out
}

/// NVIDIA details from NVML. Read only while the GPU is awake: a laptop's NVIDIA GPU sleeps
/// while nothing uses it, and asking NVML would wake it.
fn nvidia_section(devs: &[pci::PciDevice], dev_idx: Option<usize>, a: &win::Adapter) -> Section {
    let mut s = Section::new("NVIDIA details (NVML)");
    if let Some(i) = dev_idx
        && !crate::hw::awake(devs[i].devinst)
    {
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
    let gpus = n.gpus();
    let addr = dev_idx.and_then(|i| devs[i].addr);
    let Some(g) = gpus
        .iter()
        .find(|g| addr.is_some_and(|(b, d, _)| g.bus.1 == b && g.bus.2 == d))
        .or_else(|| gpus.iter().find(|g| g.vendor_id == a.vendor_id && g.device_id == a.device_id))
    else {
        s.note("NVML does not list this GPU.");
        return s;
    };
    // The driver number is in the Driver section already.
    for (k, v) in n.details(g).into_iter().filter(|(k, _)| k != "NVIDIA driver") {
        s.kv(k, v);
    }
    let m = n.metrics(g);
    if let Some(p) = m.pstate {
        s.kv("Performance state now", format!("P{p}{}", if p == 0 { " (highest)" } else { "" }));
    }
    if let Some(r) = m.reasons {
        s.kv("Clocks held back by", nvml::reasons_text(r));
    }
    s
}

/// NVIDIA's own driver number from the Windows one: the last five digits, so
/// 32.0.15.6614 is 566.14.
fn nvidia_driver(windows: &str) -> Option<String> {
    let p: Vec<&str> = windows.trim().split('.').collect();
    let [_, _, a, b] = p[..] else { return None };
    let digits = format!("{a}{b:0>4}");
    if digits.len() < 5 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let d = &digits[digits.len() - 5..];
    Some(format!("{}.{}", &d[..3], &d[3..]))
}

fn driver_age(s: &mut Section, key: &str, date: &str) {
    let parsed = chrono::NaiveDate::parse_from_str(&date.replace('/', "-")[..date.len().min(10)], "%Y-%m-%d").ok();
    let days = parsed.map(|d| (chrono::Local::now().date_naive() - d).num_days());
    match days {
        Some(n) if n > 180 => s.kv_level(
            key,
            format!("{date} ({n} days ago)"),
            Level::Warn,
            Some("The graphics driver is more than half a year old; newer drivers fix crashes and add game optimisations.".into()),
        ),
        Some(n) => s.kv(key, format!("{date} ({n} days ago)")),
        None => s.kv(key, date),
    };
}

fn timing_name(v: &str) -> &'static str {
    match v {
        "0" => "Default",
        "1" => "Fast timing",
        "2" => "Fast timing level 2",
        "3" => "Automatic",
        "4" => "Level 1",
        "5" => "Level 2",
        _ => "Unknown",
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

#[cfg(test)]
mod tests {
    #[test]
    fn nvidia_driver_number() {
        assert_eq!(super::nvidia_driver("32.0.15.6614").as_deref(), Some("566.14"));
        assert_eq!(super::nvidia_driver("31.0.15.5222").as_deref(), Some("552.22"));
        assert_eq!(super::nvidia_driver("27.21.14.5671").as_deref(), Some("456.71"));
        assert_eq!(super::nvidia_driver("26.21.14.90").as_deref(), Some("400.90"));
        assert_eq!(super::nvidia_driver("unknown"), None);
    }
}
