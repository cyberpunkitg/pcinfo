//! Overview tab: one screen with the main facts about the PC.

use super::wmi_util::{self as w, Obj};
use crate::model::{Level, Section, fmt_bytes, fmt_bytes_dec, fmt_duration};
use crate::win;

const NT_CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

pub fn collect() -> Vec<Section> {
    let Some(con) = w::connect("ROOT\\CIMV2") else {
        let mut s = Section::new("Overview");
        s.note("Could not connect to WMI (ROOT\\CIMV2).");
        return vec![s];
    };
    let storage = w::connect("ROOT\\Microsoft\\Windows\\Storage");

    let mut out = vec![system(&con), cpu(&con), board(&con), memory(&con), gpu(&con)];
    if let Some(st) = storage {
        out.push(drives(&st));
    }
    out.extend(super::battery::section());
    out
}

fn first(con: &wmi::WMIConnection, q: &str) -> Obj {
    w::query(con, q).into_iter().next().unwrap_or_default()
}

fn system(con: &wmi::WMIConnection) -> Section {
    let os = first(con, "SELECT Caption, Version, BuildNumber, OSArchitecture, InstallDate, LastBootUpTime, CSName FROM Win32_OperatingSystem");
    let cs = first(con, "SELECT Manufacturer, Model, SystemType FROM Win32_ComputerSystem");
    let mut s = Section::new("System");
    s.kv_opt("Computer name", w::s(&os, "CSName"));

    let caption = w::s(&os, "Caption").unwrap_or_else(|| "Windows".into());
    let display = win::reg_string(NT_CURRENT_VERSION, "DisplayVersion");
    s.kv("Operating system", match &display {
        Some(d) => format!("{caption} ({d})"),
        None => caption,
    });
    let build = win::reg_string(NT_CURRENT_VERSION, "CurrentBuild").or_else(|| w::s(&os, "BuildNumber"));
    let ubr = win::reg_dword(NT_CURRENT_VERSION, "UBR");
    if let Some(b) = build {
        s.kv("Build", match ubr {
            Some(u) => format!("{b}.{u}"),
            None => b,
        });
    }
    s.kv_opt("Architecture", w::s(&os, "OSArchitecture"));
    s.kv_opt("Installed", w::date(&os, "InstallDate"));
    if let Some(boot) = w::datetime(&os, "LastBootUpTime") {
        s.kv("Last boot", boot.format("%Y-%m-%d %H:%M").to_string());
    }
    let uptime = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    s.kv("Uptime", fmt_duration(uptime));
    let maker = [w::s(&cs, "Manufacturer"), w::s(&cs, "Model")]
        .into_iter()
        .flatten()
        .filter(|v| !v.contains("To Be Filled") && !v.eq_ignore_ascii_case("System Product Name"))
        .collect::<Vec<_>>()
        .join(" ");
    s.kv("System", maker);
    let admin = win::is_admin();
    s.kv_level(
        "Running as administrator",
        if admin { "Yes" } else { "No" },
        Level::Normal,
        (!admin).then(|| "Some data (SMART of SATA drives, some sensors) needs administrator rights.".into()),
    );
    s
}

fn cpu(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("CPU");
    for p in w::query(con, "SELECT Name, Manufacturer, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, SocketDesignation, L2CacheSize, L3CacheSize, VirtualizationFirmwareEnabled FROM Win32_Processor") {
        s.kv_opt("Name", w::s(&p, "Name"));
        if let (Some(c), Some(t)) = (w::u64v(&p, "NumberOfCores"), w::u64v(&p, "NumberOfLogicalProcessors")) {
            s.kv("Cores / threads", format!("{c} / {t}"));
        }
        s.kv_opt("Base clock", w::u64v(&p, "MaxClockSpeed").map(|m| format!("{m} MHz")));
        s.kv_opt("Socket", w::s(&p, "SocketDesignation"));
        s.kv_opt("L2 cache", w::u64v(&p, "L2CacheSize").map(|k| fmt_bytes(k * 1024)));
        s.kv_opt("L3 cache", w::u64v(&p, "L3CacheSize").map(|k| fmt_bytes(k * 1024)));
        s.kv_opt(
            "Virtualization (SVM/VT-x)",
            w::boolv(&p, "VirtualizationFirmwareEnabled").map(|b| if b { "Enabled" } else { "Disabled" }),
        );
    }
    s
}

fn board(con: &wmi::WMIConnection) -> Section {
    let bb = first(con, "SELECT Manufacturer, Product, Version FROM Win32_BaseBoard");
    let bios = first(con, "SELECT Manufacturer, SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS");
    let mut s = Section::new("Motherboard");
    s.kv_opt("Manufacturer", w::s(&bb, "Manufacturer"));
    s.kv_opt("Model", w::s(&bb, "Product"));
    s.kv_opt("Revision", w::s(&bb, "Version"));
    s.kv_opt("BIOS version", w::s(&bios, "SMBIOSBIOSVersion"));
    s.kv_opt("BIOS date", w::date(&bios, "ReleaseDate"));
    s.kv_opt("BIOS vendor", w::s(&bios, "Manufacturer"));
    s
}

pub fn memory_type(code: u64) -> &'static str {
    match code {
        20 => "DDR",
        21 => "DDR2",
        24 => "DDR3",
        26 => "DDR4",
        27 => "LPDDR",
        28 => "LPDDR2",
        29 => "LPDDR3",
        30 => "LPDDR4",
        34 => "DDR5",
        35 => "LPDDR5",
        _ => "",
    }
}

fn memory(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Memory");
    let mods = w::query(con, "SELECT Capacity, Speed, ConfiguredClockSpeed, SMBIOSMemoryType, Manufacturer, PartNumber, BankLabel, DeviceLocator FROM Win32_PhysicalMemory");
    let total: u64 = mods.iter().filter_map(|m| w::u64v(m, "Capacity")).sum();
    if total > 0 {
        let kind = mods.first().and_then(|m| w::u64v(m, "SMBIOSMemoryType")).map(memory_type).unwrap_or("");
        let sizes: Vec<u64> = mods.iter().filter_map(|m| w::u64v(m, "Capacity")).collect();
        let layout = if sizes.iter().all(|&x| x == sizes[0]) {
            format!("{} × {}", sizes.len(), fmt_bytes(sizes[0]))
        } else {
            sizes.iter().map(|&x| fmt_bytes(x)).collect::<Vec<_>>().join(" + ")
        };
        s.kv("Installed", format!("{} ({layout}) {kind}", fmt_bytes(total)).trim().to_string());
        let configured = mods.first().and_then(|m| w::u64v(m, "ConfiguredClockSpeed"));
        let jedec = mods.first().and_then(|m| w::u64v(m, "Speed"));
        if let Some(c) = configured {
            let hint = (jedec == Some(c)).then(|| {
                "Memory runs at its JEDEC default speed. If the kit is rated higher, the EXPO/XMP profile is probably off in BIOS.".to_string()
            });
            s.kv_level("Speed", format!("{c} MT/s"), Level::Normal, hint);
        }
        s.kv_opt("JEDEC default speed", jedec.map(|j| format!("{j} MT/s")));
    }
    for m in &mods {
        let slot = [w::s(m, "BankLabel"), w::s(m, "DeviceLocator")].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        let slot = if slot.is_empty() { "Module".to_string() } else { slot };
        let desc = [
            w::u64v(m, "Capacity").map(fmt_bytes),
            w::s(m, "Manufacturer"),
            w::s(m, "PartNumber"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        s.kv(slot, desc);
    }
    let mut st: windows::Win32::System::SystemInformation::MEMORYSTATUSEX = Default::default();
    st.dwLength = size_of_val(&st) as u32;
    if unsafe { windows::Win32::System::SystemInformation::GlobalMemoryStatusEx(&mut st) }.is_ok() {
        s.kv(
            "In use",
            format!(
                "{} of {} ({}%)",
                fmt_bytes(st.ullTotalPhys - st.ullAvailPhys),
                fmt_bytes(st.ullTotalPhys),
                st.dwMemoryLoad
            ),
        );
    }
    s
}

fn gpu(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Graphics");
    let gpus = crate::hw::gpus();
    let vcs = w::query(con, "SELECT Name, DriverVersion, DriverDate, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate, PNPDeviceID FROM Win32_VideoController");
    for vc in &vcs {
        let name = w::s(vc, "Name").unwrap_or_else(|| "GPU".into());
        let mut g = Section::new(name.clone());
        if let Some(a) = gpus.iter().find(|a| a.name.trim() == name.trim()) {
            g.kv("Vendor", format!("{} (PCI {:04X}:{:04X})", win::vendor_name(a.vendor_id), a.vendor_id, a.device_id));
            g.kv("Type", if a.asleep() { format!("{} (asleep now)", a.kind()) } else { a.kind() });
            g.kv("Dedicated memory", fmt_bytes(a.dedicated_vram));
        }
        g.kv_opt("Driver version", w::s(vc, "DriverVersion"));
        g.kv_opt("Driver date", w::date(vc, "DriverDate"));
        if let (Some(x), Some(y)) = (w::u64v(vc, "CurrentHorizontalResolution"), w::u64v(vc, "CurrentVerticalResolution")) {
            let hz = w::u64v(vc, "CurrentRefreshRate").map(|h| format!(" @ {h} Hz")).unwrap_or_default();
            g.kv("Current mode", format!("{x} × {y}{hz}"));
        }
        s.child(g);
    }
    s
}

fn drives(st: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Drives");
    let mut disks = w::query(st, "SELECT DeviceId, FriendlyName, Size, BusType, MediaType, HealthStatus FROM MSFT_PhysicalDisk");
    disks.sort_by_key(|d| w::u64v(d, "DeviceId").unwrap_or(u64::MAX));
    for d in &disks {
        let id = w::s(d, "DeviceId").unwrap_or_default();
        let name = w::s(d, "FriendlyName").unwrap_or_default();
        let size = w::u64v(d, "Size").map(fmt_bytes_dec).unwrap_or_default();
        let bus = w::u64v(d, "BusType").map(super::storage::bus_type).unwrap_or("");
        let health = w::u64v(d, "HealthStatus").unwrap_or(0);
        let (level, hs) = super::storage::health_status(health);
        s.kv_level(format!("Disk {id}"), format!("{name}, {size}, {bus}{hs}"), level, None);
    }
    s
}
