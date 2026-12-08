//! Storage tab: drives, health (NVMe SMART), partitions, file systems, free space, TRIM.

use super::disk_ioctl::{Drive, NvmeHealth};
use super::wmi_util::{self as w, Obj};
use crate::model::{Level, Section, fmt_bytes, fmt_bytes_dec};
use crate::win;

pub fn bus_type(code: u64) -> &'static str {
    match code {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        4 => "IEEE 1394",
        5 => "SSA",
        6 => "Fibre Channel",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        15 => "File-backed virtual",
        16 => "Storage Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => "Unknown bus",
    }
}

fn media_type(code: u64) -> &'static str {
    match code {
        3 => "HDD",
        4 => "SSD",
        5 => "SCM",
        _ => "Unspecified",
    }
}

/// MSFT_PhysicalDisk.HealthStatus → (level, " — text" suffix).
pub fn health_status(code: u64) -> (Level, &'static str) {
    match code {
        0 => (Level::Normal, ""),
        1 => (Level::Warn, " — Windows reports a WARNING"),
        2 => (Level::Bad, " — Windows reports it UNHEALTHY"),
        _ => (Level::Normal, ""),
    }
}

fn gpt_type(guid: &str) -> &'static str {
    match guid.trim_matches(['{', '}']).to_ascii_lowercase().as_str() {
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b" => "EFI system",
        "e3c9e316-0b5c-4db8-817d-f92df00215ae" => "Microsoft reserved",
        "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7" => "Basic data",
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac" => "Windows recovery",
        "5808c8aa-7e8f-42e0-85d2-e1e90434cfb3" => "LDM metadata",
        "af9b60a0-1431-4f62-bc68-3311714a69ad" => "LDM data",
        "e75caf8f-f680-4cee-afa3-b001e56efc2d" => "Storage Spaces",
        "0fc63daf-8483-4772-8e79-3d69d8477de4" => "Linux file system",
        "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f" => "Linux swap",
        _ => "Other",
    }
}

pub fn collect() -> Vec<Section> {
    let Some(con) = w::connect("ROOT\\Microsoft\\Windows\\Storage") else {
        let mut s = Section::new("Storage");
        s.note("Could not connect to WMI (ROOT\\Microsoft\\Windows\\Storage).");
        return vec![s];
    };
    let admin = win::is_admin();
    let mut phys = w::query(&con, "SELECT * FROM MSFT_PhysicalDisk");
    phys.sort_by_key(|d| w::u64v(d, "DeviceId").unwrap_or(u64::MAX));
    let disks = w::query(&con, "SELECT Number, PartitionStyle, IsBoot, IsSystem, BootFromDisk, Path FROM MSFT_Disk");
    let parts = w::query(&con, "SELECT DiskNumber, PartitionNumber, AccessPaths, Size, Offset, GptType, MbrType, IsBoot, IsSystem, IsHidden FROM MSFT_Partition");
    let vols = w::query(&con, "SELECT Path, DriveLetter, FileSystem, FileSystemLabel, Size, SizeRemaining, HealthStatus FROM MSFT_Volume");
    // Reliability counters need administrator rights; used for drives that are not NVMe.
    let rel = if admin { w::query(&con, "SELECT * FROM MSFT_StorageReliabilityCounter") } else { Vec::new() };

    let mut out = vec![trim_section()];
    for pd in &phys {
        let Some(num) = w::u64v(pd, "DeviceId") else { continue };
        let disk = disks.iter().find(|d| w::u64v(d, "Number") == Some(num));
        out.push(drive_section(num as u32, pd, disk, &parts, &vols, &rel, admin));
    }
    out
}

fn trim_section() -> Section {
    let mut s = Section::new("TRIM (Windows)");
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\FileSystem";
    for (fs, val) in [("NTFS", "DisableDeleteNotification"), ("ReFS", "RefsDisableDeleteNotification")] {
        match win::reg_dword(KEY, val) {
            Some(0) => s.kv_level(fs, "Enabled", Level::Good, None),
            Some(_) => s.kv_level(
                fs,
                "Disabled",
                Level::Warn,
                Some("Windows does not send TRIM to SSDs for this file system. Enable: fsutil behavior set DisableDeleteNotify 0".into()),
            ),
            None => s.kv(fs, "Enabled (default)"),
        };
    }
    s
}

fn drive_section(
    num: u32,
    pd: &Obj,
    disk: Option<&Obj>,
    parts: &[Obj],
    vols: &[Obj],
    rel: &[Obj],
    admin: bool,
) -> Section {
    let name = w::s(pd, "FriendlyName").unwrap_or_else(|| format!("Disk {num}"));
    let size = w::u64v(pd, "Size").unwrap_or(0);
    let mut s = Section::new(format!("Disk {num}: {name} ({})", fmt_bytes_dec(size)));
    let bus = w::u64v(pd, "BusType").unwrap_or(0);

    let mut dev = Section::new("Device");
    dev.kv_opt("Model", w::s(pd, "Model").or_else(|| w::s(pd, "FriendlyName")));
    dev.kv_opt("Serial number", w::s(pd, "SerialNumber").map(|v| v.trim_end_matches('.').to_string()));
    dev.kv_opt("Firmware", w::s(pd, "FirmwareVersion"));
    dev.kv("Interface", bus_type(bus));
    dev.kv("Type", media_type(w::u64v(pd, "MediaType").unwrap_or(0)));
    dev.kv("Capacity", format!("{} ({})", fmt_bytes_dec(size), fmt_bytes(size)));
    if let Some(sp) = w::u64v(pd, "SpindleSpeed")
        && sp > 0
        && sp != u32::MAX as u64
    {
        dev.kv("Spindle speed", format!("{sp} RPM"));
    }
    let (lvl, txt) = health_status(w::u64v(pd, "HealthStatus").unwrap_or(5));
    dev.kv_level("Windows health status", if txt.is_empty() { "Healthy" } else { txt.trim_start_matches(" — ") }, lvl, None);
    if let Some(d) = disk {
        dev.kv_opt(
            "Partition style",
            w::u64v(d, "PartitionStyle").map(|p| match p {
                1 => "MBR",
                2 => "GPT",
                _ => "Not initialized",
            }),
        );
        let mut roles = Vec::new();
        if w::boolv(d, "IsSystem") == Some(true) {
            roles.push("system");
        }
        if w::boolv(d, "IsBoot") == Some(true) {
            roles.push("boot (Windows)");
        }
        if !roles.is_empty() {
            dev.kv("Role", roles.join(", "));
        }
    }
    let drive = Drive::open(num, false).ok();
    if let Some(t) = drive.as_ref().and_then(|d| d.trim_supported()) {
        dev.kv("TRIM support (device)", if t { "Yes" } else { "No" });
    }
    s.child(dev);

    // Health
    let mut health = Section::new("Health (SMART)");
    let mut have_health = false;
    if bus == 17 {
        let res = drive
            .as_ref()
            .map(|d| d.nvme_health())
            .unwrap_or_else(|| Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005u32 as i32))));
        let res = match res {
            Err(_) if admin => Drive::open(num, true).and_then(|d| d.nvme_health()),
            r => r,
        };
        match res {
            Ok(h) => {
                nvme_rows(&mut health, &h);
                let key = w::s(pd, "SerialNumber").map(|v| v.trim().trim_end_matches('.').to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| name.clone());
                let hist = super::wear::record(
                    &key,
                    super::wear::Point {
                        day: chrono::Local::now().format("%Y-%m-%d").to_string(),
                        used: h.percentage_used,
                        written: h.data_units_written.min(u64::MAX as u128) as u64,
                        poh: h.power_on_hours.min(u64::MAX as u128) as u64,
                    },
                );
                super::wear::rows(&mut health, &hist);
                have_health = true;
            }
            Err(e) => {
                health.note(format!("NVMe health log could not be read: {}", e.message()));
            }
        }
    }
    if !have_health {
        let dev_id = w::s(pd, "DeviceId");
        if let Some(r) = rel.iter().find(|r| w::s(r, "DeviceId") == dev_id) {
            reliability_rows(&mut health, r);
            have_health = true;
        }
    }
    if let Some(t) = drive.as_ref().and_then(|d| d.temperatures()) {
        if let Some(&cur) = t.sensors.first() {
            let level = if t.critical > 0 && cur >= t.critical {
                Level::Bad
            } else if t.warning > 0 && cur >= t.warning {
                Level::Warn
            } else {
                Level::Normal
            };
            health.kv_level("Temperature now", format!("{cur} °C"), level, None);
        }
        if t.warning > 0 {
            health.kv("Warning / critical threshold", format!("{} °C / {} °C", t.warning, t.critical));
        }
    }
    if !have_health && !admin {
        health.note("SMART attributes of this drive need administrator rights. Use \"Restart as administrator\".");
    }
    if !health.is_empty() {
        s.child(health);
    }

    // Partitions
    let mut my_parts: Vec<&Obj> = parts.iter().filter(|p| w::u64v(p, "DiskNumber") == Some(num as u64)).collect();
    my_parts.sort_by_key(|p| w::u64v(p, "Offset").unwrap_or(0));
    for p in my_parts {
        s.child(partition_section(p, vols));
    }
    s
}

fn nvme_rows(s: &mut Section, h: &NvmeHealth) {
    let warns = h.critical_warning_text();
    if warns.is_empty() {
        s.kv_level("Critical warnings", "None", Level::Good, None);
    } else {
        s.kv_level("Critical warnings", warns.join("; "), Level::Bad, Some("The drive itself reports a problem. Back up your data.".into()));
    }
    let used_level = match h.percentage_used {
        0..=79 => Level::Normal,
        80..=99 => Level::Warn,
        _ => Level::Bad,
    };
    s.kv_level(
        "Wear (percentage used)",
        format!("{}% (life left ≈ {}%)", h.percentage_used, 100u32.saturating_sub(h.percentage_used as u32)),
        used_level,
        Some("Share of the rated write endurance already used, as the drive estimates it. Can exceed 100%.".into()),
    );
    let spare_level = if h.available_spare < h.spare_threshold { Level::Bad } else { Level::Normal };
    s.kv_level(
        "Available spare",
        format!("{}% (threshold {}%)", h.available_spare, h.spare_threshold),
        spare_level,
        Some("Reserve flash blocks that replace worn-out ones.".into()),
    );
    s.kv("Temperature (SMART)", format!("{} °C", h.temperature_c));
    if !h.temp_sensors_c.is_empty() {
        s.kv("Temperature sensors", h.temp_sensors_c.iter().map(|t| format!("{t} °C")).collect::<Vec<_>>().join(", "));
    }
    // One data unit = 1000 × 512 bytes.
    let units = |u: u128| fmt_bytes_dec((u.saturating_mul(512_000)).min(u64::MAX as u128) as u64);
    s.kv("Data written", units(h.data_units_written));
    s.kv("Data read", units(h.data_units_read));
    s.kv("Power-on hours", format!("{} h ({} days)", h.power_on_hours, h.power_on_hours / 24));
    s.kv("Power cycles", h.power_cycles.to_string());
    s.kv_level(
        "Unsafe shutdowns",
        h.unsafe_shutdowns.to_string(),
        Level::Normal,
        Some("Power lost before the drive was told to shut down (crash, hard reset, power cut).".into()),
    );
    s.kv_level(
        "Media / data integrity errors",
        h.media_errors.to_string(),
        if h.media_errors > 0 { Level::Bad } else { Level::Normal },
        Some("Unrecovered data errors. Any non-zero value is a reason to back up and watch the drive.".into()),
    );
    s.kv("Error log entries", h.error_log_entries.to_string());
    s.kv("Controller busy time", format!("{} min", h.controller_busy_min));
    s.kv("Host read / write commands", format!("{} / {}", h.host_reads, h.host_writes));
    let hot = h.warning_temp_min + h.critical_temp_min;
    s.kv_level(
        "Time above warning / critical temp",
        format!("{} min / {} min", h.warning_temp_min, h.critical_temp_min),
        if h.critical_temp_min > 0 { Level::Warn } else { Level::Normal },
        (hot > 0).then(|| "The drive has run hot enough to throttle. Check airflow or the M.2 heatsink.".into()),
    );
}

fn reliability_rows(s: &mut Section, r: &Obj) {
    s.kv_opt("Temperature", w::u64v(r, "Temperature").filter(|&t| t > 0).map(|t| format!("{t} °C")));
    s.kv_opt("Max temperature", w::u64v(r, "TemperatureMax").filter(|&t| t > 0).map(|t| format!("{t} °C")));
    s.kv_opt("Wear", w::u64v(r, "Wear").map(|x| format!("{x}%")));
    s.kv_opt("Power-on hours", w::u64v(r, "PowerOnHours").map(|x| format!("{x} h")));
    s.kv_opt("Start/stop cycles", w::s(r, "StartStopCycleCount"));
    s.kv_opt("Read errors (total / corrected / uncorrected)", {
        let t = w::s(r, "ReadErrorsTotal");
        t.map(|t| {
            format!(
                "{t} / {} / {}",
                w::s(r, "ReadErrorsCorrected").unwrap_or("-".into()),
                w::s(r, "ReadErrorsUncorrected").unwrap_or("-".into())
            )
        })
    });
    s.kv_opt("Write errors (total)", w::s(r, "WriteErrorsTotal"));
}

fn partition_section(p: &Obj, vols: &[Obj]) -> Section {
    let pnum = w::u64v(p, "PartitionNumber").unwrap_or(0);
    let paths = w::strings(p, "AccessPaths");
    let letter = paths.iter().find(|a| a.len() == 3 && a.ends_with(":\\")).cloned();
    let size = w::u64v(p, "Size").unwrap_or(0);
    let kind = w::s(p, "GptType").map(|g| gpt_type(&g)).unwrap_or_else(|| {
        if w::u64v(p, "MbrType").is_some() { "MBR partition" } else { "Partition" }
    });
    let title = match &letter {
        Some(l) => format!("Partition {pnum} ({}) — {kind}, {}", l.trim_end_matches('\\'), fmt_bytes(size)),
        None => format!("Partition {pnum} — {kind}, {}", fmt_bytes(size)),
    };
    let mut s = Section::new(title);
    s.collapsed = true;
    s.kv("Size", fmt_bytes(size));
    s.kv_opt("Offset", w::u64v(p, "Offset").map(fmt_bytes));
    let mut flags = Vec::new();
    if w::boolv(p, "IsSystem") == Some(true) {
        flags.push("system");
    }
    if w::boolv(p, "IsBoot") == Some(true) {
        flags.push("boot");
    }
    if w::boolv(p, "IsHidden") == Some(true) {
        flags.push("hidden");
    }
    if !flags.is_empty() {
        s.kv("Flags", flags.join(", "));
    }
    let vol = vols.iter().find(|v| w::s(v, "Path").is_some_and(|vp| paths.iter().any(|a| a.eq_ignore_ascii_case(&vp))));
    if let Some(v) = vol {
        s.kv_opt("File system", w::s(v, "FileSystem"));
        s.kv_opt("Label", w::s(v, "FileSystemLabel"));
        if let (Some(total), Some(free)) = (w::u64v(v, "Size"), w::u64v(v, "SizeRemaining"))
            && total > 0
        {
            let pct = free as f64 / total as f64 * 100.0;
            // Only volumes you store files on; small hidden partitions are meant to be nearly full.
            let level = if letter.is_none() {
                Level::Normal
            } else if pct < 5.0 {
                Level::Bad
            } else if pct < 10.0 {
                Level::Warn
            } else {
                Level::Normal
            };
            s.kv_level(
                "Free space",
                format!("{} of {} ({pct:.0}% free)", fmt_bytes(free), fmt_bytes(total)),
                level,
                (level != Level::Normal).then(|| "Low free space slows SSDs down and can break Windows updates.".into()),
            );
        }
    }
    s
}
