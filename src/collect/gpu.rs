//! GPU tab: GPU-Z style identity, VBIOS, bus, driver, DirectX 12 support, the vendor's
//! own details (each GPU's provider: AMD ADLX, NVIDIA NVML) and displays with FreeSync / HDR.

use super::wmi_util as w;
use super::{d3d, displays_win, pci};
use crate::model::{Level, Section, fmt_bytes};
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
    let wins = displays_win::displays();
    let con = w::connect("ROOT\\CIMV2");
    let vcs = con
        .as_ref()
        .map(|c| w::query(c, "SELECT Name, DriverVersion, DriverDate, PNPDeviceID FROM Win32_VideoController"))
        .unwrap_or_default();

    let mut out = Vec::new();
    for p in crate::providers::gpu::all() {
        let a = p.gpu();
        let vc = vcs.iter().find(|v| w::s(v, "Name").is_some_and(|n| n.trim() == a.name.trim()));
        let pnp = vc.and_then(|v| w::s(v, "PNPDeviceID")).unwrap_or_default();
        let dev_idx = devs
            .iter()
            .position(|d| a.devinst == Some(d.devinst))
            .or_else(|| devs.iter().position(|d| d.instance_id.eq_ignore_ascii_case(&pnp)));

        let mut g = Section::new(a.name.clone());
        // The vendor's details first: the DirectX check below wakes a sleeping laptop GPU,
        // and NVIDIA's are only read while it is already awake.
        let info = p.info();
        // Identity
        let mut id = Section::new("Graphics card");
        id.kv_opt("Board", info.board.clone());
        id.kv_opt("Architecture", info.architecture.clone());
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
        id.kv_opt("Revision", info.revision.clone());
        id.kv_opt("Type", info.kind.clone());
        g.child(id);

        // Memory
        let mut mem = Section::new("Memory");
        mem.kv("Dedicated (Windows)", fmt_bytes(a.dedicated_vram));
        mem.kv_opt("Type", info.vram_type.clone());
        if let Some(bw) = info.vram_bandwidth {
            mem.kv("Peak bandwidth", format!("{bw:.1} GB/s"));
        }
        // The CPU's window into VRAM (Resizable BAR), from the PCI resources Windows assigned.
        let windows = a.devinst.map(super::bar::windows).unwrap_or_default();
        if !a.integrated
            && let Some(v) = super::bar::verdict(&windows, a.dedicated_vram)
        {
            let (text, level) = v.text(a.dedicated_vram);
            mem.kv_level("CPU access (BAR)", text, level, None);
        }
        g.child(mem);
        if !windows.is_empty() {
            let mut bs = Section::new("PCI memory windows (BARs)");
            for (i, t) in super::bar::list_text(&windows).into_iter().enumerate() {
                bs.kv(format!("Window {}", i + 1), t);
            }
            bs.note("Address ranges Windows assigned to the card. The largest is the CPU's view of video memory.");
            g.child(bs);
        }

        // VBIOS
        if !info.vbios.is_empty() {
            let mut b = Section::new("Video BIOS");
            for (k, v) in &info.vbios {
                b.kv(*k, v.clone());
            }
            g.child(b);
        }

        // Bus
        if let Some(i) = dev_idx {
            g.child(super::pcie::gpu_bus_section(&devs, i, p.pcie_link(), "Bus interface"));
        }

        // Driver
        let mut drv = Section::new("Driver");
        for (k, v) in &info.driver {
            drv.kv(*k, v.clone());
        }
        if let Some(date) = &info.driver_date {
            driver_age(&mut drv, "Release date", date);
        }
        if let Some(v) = vc {
            if a.vendor == crate::hw::Vendor::Nvidia {
                drv.kv_opt("NVIDIA driver", w::s(v, "DriverVersion").and_then(|d| nvidia_driver(&d)));
            }
            drv.kv_opt("Windows driver version", w::s(v, "DriverVersion"));
            if info.driver_date.is_none()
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

        // The vendor's own sections (NVIDIA details, tuning ranges).
        for s in info.sections {
            g.child(s);
        }

        // Displays
        let mut ds = Section::new("Displays");
        let drivers = p.displays();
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
            // Variable refresh and native resolution from the vendor's driver, matched by name.
            if let Some(x) = drivers.iter().find(|x| x.name == wd.name) {
                if let Some(v) = &x.vrr {
                    d.kv(
                        v.name,
                        match (v.supported, v.enabled) {
                            (true, true) => "On",
                            (true, false) => "Supported, off",
                            _ => "Not supported",
                        },
                    );
                }
                d.kv_opt("Native resolution", x.native.map(|(w, h)| format!("{w} × {h}")));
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

/// NVIDIA's own driver number from the Windows one: the last five digits, so
/// 32.0.15.6614 is 566.14.
/// Windows' NVIDIA driver version ("32.0.15.6614") as NVIDIA numbers it ("566.14").
pub(crate) fn nvidia_driver(windows: &str) -> Option<String> {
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
