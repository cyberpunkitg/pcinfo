//! Memory tab: the modules (from SMBIOS through WMI), how they run, and how Windows uses RAM.
//!
//! The timings the memory controller runs (tCL, tRCD... ) are read from the AMD memory
//! controller's registers through PawnIO when it is installed and PC Info runs as
//! administrator. The rated speed and CAS latency are also decoded from the part number.

use super::overview::memory_type;
use super::wmi_util::{self as w, Obj};
use crate::model::{Level, Section, Table, fmt_bytes};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX};

pub fn collect() -> Vec<Section> {
    let Some(con) = w::connect("ROOT\\CIMV2") else {
        let mut s = Section::new("Memory");
        s.note("Could not connect to WMI (ROOT\\CIMV2).");
        return vec![s];
    };
    let mods = w::query(
        &con,
        "SELECT Capacity, Speed, ConfiguredClockSpeed, ConfiguredVoltage, MinVoltage, MaxVoltage, SMBIOSMemoryType, \
         Manufacturer, PartNumber, SerialNumber, BankLabel, DeviceLocator, DataWidth, TotalWidth, FormFactor, Attributes \
         FROM Win32_PhysicalMemory",
    );
    let arrays = w::query(&con, "SELECT MaxCapacityEx, MemoryDevices, MemoryErrorCorrection FROM Win32_PhysicalMemoryArray");
    let pagefiles = w::query(&con, "SELECT Name, AllocatedBaseSize, CurrentUsage, PeakUsage FROM Win32_PageFileUsage");
    vec![summary(&mods, &arrays), modules(&mods), timings(), windows_usage(&pagefiles)]
}

/// "32 GB DDR5 at 6000 MT/s": one line about the RAM, for benchmark results.
pub fn summary_line() -> Option<String> {
    let con = w::connect("ROOT\\CIMV2")?;
    let mods = w::query(&con, "SELECT Capacity, ConfiguredClockSpeed, SMBIOSMemoryType FROM Win32_PhysicalMemory");
    let total: u64 = mods.iter().filter_map(|m| w::u64v(m, "Capacity")).sum();
    if total == 0 {
        return None;
    }
    let kind = mods.iter().filter_map(|m| w::u64v(m, "SMBIOSMemoryType")).map(memory_type).find(|t| !t.is_empty()).unwrap_or("RAM");
    let speed = mods.iter().filter_map(|m| w::u64v(m, "ConfiguredClockSpeed")).filter(|&s| s > 0).min();
    Some(match speed {
        Some(s) => format!("{} GB {kind} at {s} MT/s", total >> 30),
        None => format!("{} GB {kind}", total >> 30),
    })
}

/// Rated speed (MT/s) and CAS latency decoded from a retail part number.
#[derive(Debug, PartialEq)]
pub struct Rated {
    pub speed: u32,
    pub cl: Option<u32>,
}

/// Number right after `prefix` (digits only).
fn num_after(s: &str, prefix: &str) -> Option<(u32, usize)> {
    let i = s.find(prefix)? + prefix.len();
    let digits: String = s[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    Some((digits.parse().ok()?, i + digits.len()))
}

/// Known patterns: G.Skill `F5-6000J3038F16G`, Corsair `CMK32GX5M2B6000C30`,
/// Kingston FURY `KF560C30BBEK2-32`, Kingston `KVR56U46BS8-16`, TeamGroup `FF3D532G6000HC38A`,
/// Crucial `CP16G60C36U5B`. Returns None when the pattern is not recognised.
pub fn decode_part(part: &str) -> Option<Rated> {
    let p = part.trim().to_uppercase();
    // G.Skill: F5-6000J3038F16G (DDR5) or F4-3600C16D-32GTZN (DDR4).
    if p.starts_with("F5-") || p.starts_with("F4-") {
        let (speed, end) = num_after(&p, "-")?;
        let rest = &p[end..];
        let cl = rest.get(1..3).and_then(|d| d.parse().ok());
        return (speed >= 1600).then_some(Rated { speed, cl });
    }
    // Corsair: CMK32GX5M2B6000C30, CMH32GX5M2E6000C36.
    if p.starts_with("CM") {
        let m = p.find("X5M").or_else(|| p.find("X4M"))?;
        let rest = &p[m + 3..];
        let start = rest.find(|c: char| c.is_ascii_alphabetic())? + 1;
        let digits: String = rest[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
        let speed = digits.parse().ok()?;
        let cl = num_after(&rest[start + digits.len()..], "C").map(|x| x.0);
        return Some(Rated { speed, cl });
    }
    // Kingston FURY: KF560C30BBEK2-32 (DDR5-6000), KF432C16BB/16 (DDR4-3200): generation digit, then speed / 100.
    if p.starts_with("KF") {
        let (s, _) = num_after(&p, "KF")?;
        let cl = num_after(&p, "C").map(|x| x.0);
        return (s >= 100).then_some(Rated { speed: (s % 100) * 100, cl });
    }
    // Kingston ValueRAM: KVR56U46BS8-16 (5600, CL46).
    if p.starts_with("KVR") {
        let (s, end) = num_after(&p, "KVR")?;
        let cl = p.get(end + 1..end + 3).and_then(|d| d.parse().ok());
        return Some(Rated { speed: s * 100, cl });
    }
    // Crucial: CP16G60C36U5B, CT16G56C46U5.
    if p.starts_with("CP") || p.starts_with("CT") {
        let g = p.find('G')?;
        let (s, end) = num_after(&p[g..], "G")?;
        let cl = num_after(&p[g + end..], "C").map(|x| x.0);
        return Some(Rated { speed: s * 100, cl });
    }
    // TeamGroup: FF3D532G6000HC38A.
    if let Some(i) = p.find("HC")
        && i >= 4
    {
        let speed: u32 = p[i - 4..i].parse().ok()?;
        let cl = num_after(&p[i..], "HC").map(|x| x.0);
        return (speed >= 1600).then_some(Rated { speed, cl });
    }
    None
}

/// The channel a module sits on, from labels like "P0 CHANNEL A" / "DIMM_A2" / "ChannelB-DIMM1".
fn channel(m: &Obj) -> Option<String> {
    [w::s(m, "BankLabel"), w::s(m, "DeviceLocator")].into_iter().flatten().find_map(|l| channel_of(&l))
}

/// Intel laptops (and some desktops) name each memory controller: "Controller0-ChannelA-DIMM0" and
/// "Controller1-ChannelA-DIMM0" are two channels, both called A inside their controller. The
/// result is then "0A", "1A".
fn channel_of(label: &str) -> Option<String> {
    let u = label.to_uppercase();
    let letter_after = |key: &str| {
        let i = u.find(key)?;
        u[i + key.len()..].trim_start_matches([' ', '_', '-']).chars().next().filter(|c| c.is_ascii_alphabetic())
    };
    let ch = letter_after("CHANNEL").or_else(|| letter_after("DIMM"))?;
    let controller = u.find("CONTROLLER").and_then(|i| u[i + 10..].chars().next()).filter(|c| c.is_ascii_digit());
    Some(match controller {
        Some(c) => format!("{c}{ch}"),
        None => ch.to_string(),
    })
}

fn volts(mv: Option<u64>) -> Option<String> {
    mv.filter(|&v| v > 0).map(|v| format!("{:.3} V", v as f64 / 1000.0))
}

fn summary(mods: &[Obj], arrays: &[Obj]) -> Section {
    let mut s = Section::new("Summary");
    let total: u64 = mods.iter().filter_map(|m| w::u64v(m, "Capacity")).sum();
    if total == 0 {
        s.note("Windows did not report the memory modules (SMBIOS tables missing).");
        return s;
    }
    let kind = mods.first().and_then(|m| w::u64v(m, "SMBIOSMemoryType")).map(memory_type).unwrap_or("");
    let sizes: Vec<u64> = mods.iter().filter_map(|m| w::u64v(m, "Capacity")).collect();
    let layout = if sizes.iter().all(|&x| x == sizes[0]) {
        format!("{} × {}", sizes.len(), fmt_bytes(sizes[0]))
    } else {
        sizes.iter().map(|&x| fmt_bytes(x)).collect::<Vec<_>>().join(" + ")
    };
    s.kv("Installed", format!("{} {kind} ({layout})", fmt_bytes(total)));

    // Channels.
    let mut chans: Vec<String> = mods.iter().filter_map(channel).collect();
    chans.sort();
    chans.dedup();
    if !chans.is_empty() {
        let mode = match chans.len() {
            1 => "Single channel",
            2 => "Dual channel",
            3 => "Triple channel",
            4 => "Quad channel",
            _ => "Multi-channel",
        };
        let list = chans
            .iter()
            .map(|c| match c.as_bytes() {
                [ctl, ch] => format!("{} (controller {})", *ch as char, *ctl as char),
                _ => c.clone(),
            })
            .collect::<Vec<_>>()
            .join(" + ");
        let (level, hint) = if chans.len() == 1 && mods.len() >= 1 {
            (
                Level::Warn,
                Some("Only one memory channel is used: memory bandwidth is halved. On most boards the modules belong in slots A2 and B2 (the 2nd and 4th from the CPU); check the manual.".into()),
            )
        } else {
            (Level::Normal, None)
        };
        let ddr5 = if kind == "DDR5" { " (each DDR5 module has two 32-bit subchannels)" } else { "" };
        s.kv_level("Channels", format!("{mode}: {list}{ddr5}"), level, hint);
    }

    // Speed against the rating.
    let configured = mods.iter().filter_map(|m| w::u64v(m, "ConfiguredClockSpeed")).min();
    let jedec = mods.iter().filter_map(|m| w::u64v(m, "Speed")).max();
    let rated = mods.iter().filter_map(|m| w::s(m, "PartNumber")).find_map(|p| decode_part(&p));
    if let Some(c) = configured {
        let (level, hint) = match &rated {
            Some(r) if (c as u32) + 100 < r.speed => (
                Level::Warn,
                Some(format!(
                    "The kit is rated {} MT/s but runs at {c} MT/s. Turn on EXPO (AMD) or XMP (Intel) in BIOS to get the rated speed.",
                    r.speed
                )),
            ),
            None if jedec == Some(c) => (
                Level::Normal,
                Some("Memory runs at its JEDEC default speed. If the kit is rated higher, the EXPO/XMP profile is probably off in BIOS.".into()),
            ),
            _ => (Level::Normal, None),
        };
        let mclk = if kind.starts_with("DDR") || kind.starts_with("LPDDR") { format!(" (memory clock {} MHz)", c / 2) } else { String::new() };
        s.kv_level("Running at", format!("{c} MT/s{mclk}"), level, hint);
    }
    if let Some(r) = &rated {
        let cl = r.cl.map(|c| format!(", CL{c}")).unwrap_or_default();
        let ns = r.cl.map(|c| format!(" (first-word latency {:.1} ns)", c as f64 * 2000.0 / r.speed as f64)).unwrap_or_default();
        s.kv_level(
            "Rated (from part number)",
            format!("{} MT/s{cl}{ns}", r.speed),
            Level::Normal,
            Some("Decoded from the module's part number, not read from its SPD chip.".into()),
        );
    }
    s.kv_opt("JEDEC base speed", jedec.map(|j| format!("{j} MT/s")));
    let v = mods.first().and_then(|m| w::u64v(m, "ConfiguredVoltage"));
    s.kv_opt("Voltage", volts(v));

    // ECC.
    let ecc_width = mods.iter().any(|m| matches!((w::u64v(m, "TotalWidth"), w::u64v(m, "DataWidth")), (Some(t), Some(d)) if t > d));
    let ecc_array = arrays.iter().filter_map(|a| w::u64v(a, "MemoryErrorCorrection")).find(|&e| e >= 4);
    let ecc = match (ecc_width, ecc_array) {
        (_, Some(5)) => "Single-bit ECC",
        (_, Some(6)) => "Multi-bit ECC",
        (_, Some(7)) => "CRC",
        (true, _) => "ECC (wider data path)",
        _ => "None (non-ECC)",
    };
    s.kv("Error correction", ecc);

    // Slots and board maximum.
    let slots: u64 = arrays.iter().filter_map(|a| w::u64v(a, "MemoryDevices")).sum();
    if slots > 0 {
        s.kv("Slots used", format!("{} of {slots}", mods.len()));
    }
    let max_kb: u64 = arrays.iter().filter_map(|a| w::u64v(a, "MaxCapacityEx")).sum();
    if max_kb > 0 {
        s.kv("Board maximum", fmt_bytes(max_kb * 1024));
    }
    s
}

fn form_factor(code: u64) -> &'static str {
    match code {
        8 => "DIMM",
        12 => "SODIMM",
        13 => "SRIMM",
        _ => "",
    }
}

fn modules(mods: &[Obj]) -> Section {
    let mut s = Section::new("Modules");
    let mut t = Table::new(&["Slot", "Module", "Size", "Speed", "Rated", "Ranks", "Voltage", "Serial"]);
    for m in mods {
        let slot = [w::s(m, "BankLabel"), w::s(m, "DeviceLocator")].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        let kind = w::u64v(m, "SMBIOSMemoryType").map(memory_type).unwrap_or("");
        let ff = w::u64v(m, "FormFactor").map(form_factor).unwrap_or("");
        let part = w::s(m, "PartNumber").unwrap_or_default();
        let maker = w::s(m, "Manufacturer").unwrap_or_default();
        let module = [maker.as_str(), part.as_str(), kind, ff].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join(" ");
        let speed = match (w::u64v(m, "ConfiguredClockSpeed"), w::u64v(m, "Speed")) {
            (Some(c), Some(j)) if c != j => format!("{c} MT/s (JEDEC {j})"),
            (Some(c), _) => format!("{c} MT/s"),
            (None, Some(j)) => format!("{j} MT/s"),
            _ => String::new(),
        };
        let rated = decode_part(&part).map(|r| format!("{}{}", r.speed, r.cl.map(|c| format!(" CL{c}")).unwrap_or_default())).unwrap_or_default();
        let ranks = w::u64v(m, "Attributes").filter(|&a| a > 0).map(|a| a.to_string()).unwrap_or_default();
        let volt = match (volts(w::u64v(m, "ConfiguredVoltage")), volts(w::u64v(m, "MaxVoltage"))) {
            (Some(c), Some(mx)) if c != mx => format!("{c} (max {mx})"),
            (Some(c), _) => c,
            _ => String::new(),
        };
        t.row(
            Level::Normal,
            vec![slot, module, w::u64v(m, "Capacity").map(fmt_bytes).unwrap_or_default(), speed, rated, ranks, volt, w::s(m, "SerialNumber").unwrap_or_default()],
        );
    }
    s.table = Some(t);
    s
}

fn windows_usage(pagefiles: &[Obj]) -> Section {
    let mut s = Section::new("How Windows uses it");
    let mut st = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok();
    let mut installed_kb = 0u64;
    let installed = unsafe { GetPhysicallyInstalledSystemMemory(&mut installed_kb) }.is_ok();
    if ok {
        s.kv("Usable by Windows", fmt_bytes(st.ullTotalPhys));
        if installed && installed_kb * 1024 > st.ullTotalPhys {
            s.kv_level(
                "Reserved for hardware",
                fmt_bytes(installed_kb * 1024 - st.ullTotalPhys),
                Level::Normal,
                Some("Taken by the firmware and the integrated GPU (if it is enabled) before Windows starts.".into()),
            );
        }
        s.kv("In use", format!("{} ({}%)", fmt_bytes(st.ullTotalPhys - st.ullAvailPhys), st.dwMemoryLoad));
        s.kv("Available", fmt_bytes(st.ullAvailPhys));
    }
    let mut pi = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
    if unsafe { GetPerformanceInfo(&mut pi, pi.cb) }.is_ok() {
        let page = pi.PageSize as u64;
        let commit = pi.CommitTotal as u64 * page;
        let limit = pi.CommitLimit as u64 * page;
        let level = if limit > 0 && commit * 100 / limit >= 90 { Level::Warn } else { Level::Normal };
        let hint = (level == Level::Warn).then(|| "Committed memory is close to the limit: programs may fail to allocate memory. Close programs or let Windows manage the page file size.".to_string());
        s.kv_level("Committed", format!("{} of {} limit (RAM + page file)", fmt_bytes(commit), fmt_bytes(limit)), level, hint);
        s.kv("Peak committed", fmt_bytes(pi.CommitPeak as u64 * page));
        s.kv("File cache", fmt_bytes(pi.SystemCache as u64 * page));
        s.kv("Kernel paged pool", fmt_bytes(pi.KernelPaged as u64 * page));
        s.kv("Kernel non-paged pool", fmt_bytes(pi.KernelNonpaged as u64 * page));
        s.kv("Processes / threads / handles", format!("{} / {} / {}", pi.ProcessCount, pi.ThreadCount, pi.HandleCount));
    }
    if pagefiles.is_empty() {
        s.kv_level(
            "Page file",
            "None",
            Level::Warn,
            Some("Without a page file the commit limit equals the RAM size, and some games and programs crash when they run out. A system-managed page file is the safe choice.".into()),
        );
    }
    for p in pagefiles {
        let name = w::s(p, "Name").unwrap_or_else(|| "Page file".into());
        let mb = |k| w::u64v(p, k).map(|v| fmt_bytes(v * 1024 * 1024)).unwrap_or_default();
        s.kv(format!("Page file {name}"), format!("{} allocated, {} in use, peak {}", mb("AllocatedBaseSize"), mb("CurrentUsage"), mb("PeakUsage")));
    }
    let managed = crate::win::reg_dword(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", "ClearPageFileAtShutdown");
    if managed == Some(1) {
        s.kv_level("Clear page file at shutdown", "On", Level::Normal, Some("Makes shutdown slower.".into()));
    }
    s
}

/// One bit field of a memory controller register.
fn bits(v: u32, hi: u32, lo: u32) -> u32 {
    (v >> lo) & ((1u64 << (hi - lo + 1)) - 1) as u32
}

/// Timings read from an AMD Zen 4 / Zen 5 (DDR5) memory controller.
#[derive(Debug, Default)]
pub struct Ddr5Timings {
    pub mt_s: f64,
    pub gear_down: bool,
    pub cmd2t: bool,
    pub values: Vec<(&'static str, &'static str, u32)>,
}

/// Reads the timing registers of the first memory channel that is in use.
/// Register layout of the DDR5 UMC (family 19h/1Ah), as documented by the open-source
/// ZenStates project.
pub fn read_ddr5(read: &dyn Fn(u32) -> Option<u32>) -> Option<Ddr5Timings> {
    // Up to 4 UMCs, 1 MiB apart in the SMN space; the timings are the same on all of them.
    let umc = (0..4u32).map(|n| 0x50000 + n * 0x100000).find(|&b| read(b + 0x200).is_some_and(|v| v & 0xFFFF != 0))?;
    // The timing block (0x200..0x2DF) is repeated per memory P-state, 0x100 apart.
    let ps = read(umc + 0xD6C).map(|v| v & 7).unwrap_or(0);
    let base = if ps != 0 && read(umc + 0x200 + ps * 0x100).is_some_and(|v| v & 0xFFFF != 0) { umc + ps * 0x100 } else { umc };
    let r = |off: u32| read(base + off).unwrap_or(0);
    let cfg = r(0x200);
    // [15:0] is the MEMCLK ratio x 100, in steps of 100 MHz: 2800 = 28 x 100 MHz = DDR5-5600.
    let ratio = (cfg & 0xFFFF) as f64 / 100.0;
    let mut t = Ddr5Timings { mt_s: ratio * 200.0, gear_down: bits(cfg, 18, 18) == 1, cmd2t: bits(cfg, 17, 17) == 1, values: Vec::new() };
    let (t204, t208, t20c, t210, t214, t218) = (r(0x204), r(0x208), r(0x20C), r(0x210), r(0x214), r(0x218));
    let (t220, t224, t228, t230) = (r(0x220), r(0x224), r(0x228), r(0x230));
    // tRFC: one register per chip select; the first one in use.
    let rfc = (0..4).map(|cs| r(0x260 + cs * 4)).find(|&v| v & 0xFFFF != 0).unwrap_or(0);
    let rfcsb = (0..4).map(|cs| r(0x2C0 + cs * 4)).find(|&v| v & 0x7FF != 0).unwrap_or(0);
    let p = "Primary";
    let s = "Secondary";
    let tt = "Turnaround";
    t.values = vec![
        (p, "tCL", bits(t204, 5, 0)),
        (p, "tRCD (read)", bits(t204, 21, 16)),
        (p, "tRCD (write)", bits(t204, 29, 24)),
        (p, "tRP", bits(t208, 21, 16)),
        (p, "tRAS", bits(t204, 14, 8)),
        (p, "tRC", bits(t208, 7, 0)),
        (s, "tRRD_S", bits(t20c, 4, 0)),
        (s, "tRRD_L", bits(t20c, 12, 8)),
        (s, "tFAW", bits(t210, 7, 0)),
        (s, "tWTR_S", bits(t214, 12, 8)),
        (s, "tWTR_L", bits(t214, 22, 16)),
        (s, "tWR", bits(t218, 7, 0)),
        (s, "tRTP", bits(t20c, 28, 24)),
        (s, "tCWL", bits(t214, 5, 0)),
        (s, "tRFC", bits(rfc, 15, 0)),
        (s, "tRFC2", bits(rfc, 31, 16)),
        (s, "tRFCsb", bits(rfcsb, 10, 0)),
        (s, "tREFI", bits(t230, 15, 0)),
        (tt, "tRDRD_SC", bits(t220, 19, 16)),
        (tt, "tRDRD_SCL", bits(t220, 29, 24)),
        (tt, "tRDRD_SD", bits(t220, 11, 8)),
        (tt, "tRDRD_DD", bits(t220, 3, 0)),
        (tt, "tWRWR_SC", bits(t224, 19, 16)),
        (tt, "tWRWR_SCL", bits(t224, 29, 24)),
        (tt, "tWRWR_SD", bits(t224, 13, 8)),
        (tt, "tWRWR_DD", bits(t224, 3, 0)),
        (tt, "tRDWR", bits(t228, 13, 8)),
        (tt, "tWRRD", bits(t228, 3, 0)),
    ];
    Some(t)
}

/// FCLK, UCLK and MCLK (MHz) from the SMU's power-management table, when it can be read.
fn smu_clocks() -> Option<(f64, f64, f64)> {
    let version = crate::pawnio::with_smu(|s| s.version).ok()?;
    let layout = crate::sensors::smu::layout(version)?;
    let t = crate::pawnio::with_smu(|s| s.table(layout.floats)).ok()?.ok()?;
    let mut rs = Vec::new();
    crate::sensors::smu::readings(layout, &t, 0, &mut rs);
    let get = |id: &str| rs.iter().find(|r| r.id == id).map(|r| r.value);
    Some((get("cpu.fclk")?, get("cpu.uclk")?, get("cpu.mclk")?))
}

fn timings() -> Section {
    let mut s = Section::new("Timings");
    if !crate::collect::cpu::is_amd() {
        s.note("Reading the timings from the memory controller works on AMD Ryzen 7000 / 9000 so far; Intel support is planned.");
        return s;
    }
    let ddr5 = crate::pawnio::with_amd(|a| read_ddr5(&|addr| a.smn(addr).ok()));
    match ddr5 {
        Ok(Some(t)) if t.values.first().is_some_and(|v| v.2 > 0) => {
            let ns = |clk: u32| clk as f64 * 2000.0 / t.mt_s;
            s.note("Read from the CPU's memory controller (what the memory runs now), through PawnIO.");
            s.kv("Speed", format!("{:.0} MT/s (memory clock {:.0} MHz)", t.mt_s, t.mt_s / 2.0));
            s.kv("Command rate", if t.cmd2t { "2T" } else { "1T" });
            s.kv("Gear Down Mode", if t.gear_down { "On" } else { "Off" });
            if let Some((fclk, uclk, mclk)) = smu_clocks() {
                let ratio = if (uclk - mclk).abs() < 1.0 { "UCLK = MCLK, 1:1" } else { "UCLK = MCLK / 2, 1:2" };
                s.kv("Infinity Fabric (FCLK)", format!("{fclk:.0} MHz"));
                s.kv("Memory controller (UCLK)", format!("{uclk:.0} MHz ({ratio})"));
            }
            let cl = t.values[0].2;
            s.kv("First-word latency", format!("{:.2} ns (tCL {cl})", ns(cl)));
            let mut table = Table::new(&["Group", "Timing", "Clocks", "Time"]);
            for (g, name, v) in &t.values {
                let time = if *v > 0 && !name.starts_with("tREFI") { format!("{:.1} ns", ns(*v)) } else if *v > 0 { format!("{:.2} µs", ns(*v) / 1000.0) } else { String::new() };
                table.row(Level::Normal, vec![g.to_string(), name.to_string(), v.to_string(), time]);
            }
            s.table = Some(table);
        }
        Ok(_) => {
            s.note("PawnIO is available but the memory controller did not answer as a DDR5 controller (only AMD Ryzen 7000/9000 with DDR5 is supported).");
        }
        Err(e) => {
            let how = if crate::pawnio::installed() {
                "Restart PC Info as administrator (button at the top) to read them."
            } else {
                "They can be read through the free PawnIO driver (pawnio.eu, also installed by FanControl and LibreHardwareMonitor): install it, then run PC Info as administrator."
            };
            s.note(format!("Memory timings (tCL, tRCD, tRP, tRAS...) come from the CPU's memory controller: {e}. {how}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_labels() {
        assert_eq!(channel_of("P0 CHANNEL A").as_deref(), Some("A"));
        assert_eq!(channel_of("DIMM_B2").as_deref(), Some("B"));
        assert_eq!(channel_of("ChannelB-DIMM1").as_deref(), Some("B"));
        // MSI GF63 12UC (Intel 12th gen laptop): one channel on each of two controllers.
        assert_eq!(channel_of("Controller0-ChannelA-DIMM0").as_deref(), Some("0A"));
        assert_eq!(channel_of("Controller1-ChannelA-DIMM0").as_deref(), Some("1A"));
        assert_eq!(channel_of("BANK 0"), None);
    }

    #[test]
    fn part_numbers() {
        let r = |speed, cl| Some(Rated { speed, cl: Some(cl) });
        assert_eq!(decode_part("F5-6000J3038F16G"), r(6000, 30));
        assert_eq!(decode_part("F4-3600C16D-32GTZN"), r(3600, 16));
        assert_eq!(decode_part("CMK32GX5M2B6000C30"), r(6000, 30));
        assert_eq!(decode_part("CMH32GX5M2E6000C36"), r(6000, 36));
        assert_eq!(decode_part("KF560C30BBEK2-32"), r(6000, 30));
        assert_eq!(decode_part("KVR56U46BS8-16"), r(5600, 46));
        assert_eq!(decode_part("CP16G60C36U5B"), r(6000, 36));
        assert_eq!(decode_part("FF3D532G6000HC38A"), r(6000, 38));
        assert_eq!(decode_part("M425R2GA3BB0-CWMOD"), None);
    }
}
