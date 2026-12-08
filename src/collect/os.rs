//! OS & Drivers tab: Windows version and the settings that matter for games and stability,
//! devices with problems, installed drivers and recent updates.

use super::wmi_util::{self as w, Obj};
use crate::model::{Level, Section, Table, fmt_duration};
use crate::win;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

pub fn collect() -> Vec<Section> {
    let Some(con) = w::connect("ROOT\\CIMV2") else {
        let mut s = Section::new("OS & Drivers");
        s.note("Could not connect to WMI (ROOT\\CIMV2).");
        return vec![s];
    };
    let mut out = vec![windows_section(&con), settings(&con), super::boot::section(crate::win::is_admin())];
    out.push(problems(&con));
    out.extend(drivers(&con));
    out.push(updates(&con));
    out
}

/// "20250312000000.000000-000" → "2025-03-12".
pub fn cim_date(s: &str) -> String {
    if s.len() >= 8 && s[..8].chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..8])
    } else {
        s.to_string()
    }
}

fn windows_section(con: &wmi::WMIConnection) -> Section {
    let os = w::query(con, "SELECT Caption, Version, BuildNumber, OSArchitecture, InstallDate, LastBootUpTime, CSName FROM Win32_OperatingSystem")
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut s = Section::new("Windows");
    s.kv_opt("Edition", w::s(&os, "Caption"));
    let display = win::reg_string(NT, "DisplayVersion");
    let build = w::s(&os, "BuildNumber");
    let ubr = win::reg_dword(NT, "UBR");
    if let Some(b) = &build {
        let full = ubr.map(|u| format!("{b}.{u}")).unwrap_or_else(|| b.clone());
        s.kv("Version", display.map(|d| format!("{d} (build {full})")).unwrap_or(format!("build {full}")));
    }
    s.kv_opt("Architecture", w::s(&os, "OSArchitecture"));
    s.kv_opt("Computer name", w::s(&os, "CSName"));
    s.kv_opt("Installed", w::s(&os, "InstallDate").map(|d| cim_date(&d)));
    let boot = win::boot_time();
    let up = (chrono::Utc::now() - boot).num_seconds().max(0) as u64;
    s.kv("Last start", format!("{} (up {})", boot.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"), fmt_duration(up)));
    let fw = firmware();
    s.kv_opt("Firmware", fw);
    if reboot_pending() {
        s.kv_level("Restart pending", "Yes", Level::Warn, Some("Windows Update or an installer is waiting for a restart to finish.".into()));
    }
    s
}

fn firmware() -> Option<String> {
    use windows::Win32::System::SystemInformation::{FIRMWARE_TYPE, FirmwareTypeBios, FirmwareTypeUefi, GetFirmwareType};
    let mut t = FIRMWARE_TYPE::default();
    unsafe { GetFirmwareType(&mut t) }.ok()?;
    Some(if t == FirmwareTypeUefi { "UEFI" } else if t == FirmwareTypeBios { "Legacy BIOS" } else { "Unknown" }.to_string())
}

/// Name of the active power plan (WMI's Win32_PowerPlan fails on many PCs).
fn power_plan() -> Option<String> {
    use windows::Win32::System::Power::{PowerGetActiveScheme, PowerReadFriendlyName};
    unsafe {
        let mut g: *mut windows::core::GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut g).is_err() || g.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let ok = PowerReadFriendlyName(None, Some(g), None, None, Some(buf.as_mut_ptr().cast()), &mut size).is_ok();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(g.cast())));
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        ok.then(|| String::from_utf16_lossy(&buf[..end]))
    }
}

fn reboot_pending() -> bool {
    win::reg_key_exists(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired")
        || win::reg_key_exists(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending")
}

fn on_off(v: bool) -> &'static str {
    if v { "On" } else { "Off" }
}

fn settings(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Settings that matter for games and stability");
    // Secure Boot.
    if let Some(v) = win::reg_dword(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled") {
        let hint = (v == 0).then(|| "Some games' anti-cheat (Valorant, Battlefield 6, Call of Duty) requires Secure Boot.".to_string());
        s.kv_level("Secure Boot", on_off(v == 1), if v == 0 { Level::Warn } else { Level::Normal }, hint);
    }
    // Virtualization-based security and memory integrity.
    if let Some(dg) = w::connect("ROOT\\Microsoft\\Windows\\DeviceGuard")
        && let Some(o) = w::query(&dg, "SELECT VirtualizationBasedSecurityStatus, SecurityServicesRunning FROM Win32_DeviceGuard").into_iter().next()
    {
        let vbs = w::u64v(&o, "VirtualizationBasedSecurityStatus").unwrap_or(0);
        let running = w::s(&o, "SecurityServicesRunning").unwrap_or_default();
        let hvci = running.split(", ").any(|x| x == "2");
        s.kv(
            "Virtualization-based security",
            match vbs {
                2 => "Running",
                1 => "Enabled, not running",
                _ => "Off",
            },
        );
        s.kv_level(
            "Memory integrity (HVCI)",
            on_off(hvci),
            Level::Normal,
            hvci.then(|| "Protects the kernel; costs a few percent in some games. Some old drivers (and some tuning tools) refuse to load with it on.".to_string()),
        );
    }
    // Hardware-accelerated GPU scheduling.
    if let Some(v) = win::reg_dword(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode") {
        s.kv_level(
            "Hardware-accelerated GPU scheduling",
            on_off(v == 2),
            Level::Normal,
            Some("Needed for frame generation (AMD Fluid Motion Frames, DLSS FG). Settings › System › Display › Graphics.".into()),
        );
    }
    // Game Mode (on when the value is missing).
    let gm = win::reg_dword_in(HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled").unwrap_or(1);
    s.kv("Game Mode", on_off(gm != 0));
    // Fast startup.
    if let Some(v) = win::reg_dword(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", "HiberbootEnabled") {
        s.kv_level(
            "Fast startup",
            on_off(v == 1),
            Level::Normal,
            (v == 1).then(|| "Shutting down then hibernates the kernel: drivers and the uptime are not reset by a shutdown, only by a restart.".to_string()),
        );
    }
    s.kv_opt("Power plan", power_plan());
    let _ = con;
    s
}

/// Problem code meanings for the common Device Manager error codes.
fn problem_text(code: u64) -> &'static str {
    match code {
        1 => "not configured correctly",
        3 => "driver may be corrupted or the system is low on memory",
        10 => "cannot start",
        12 => "not enough free resources",
        14 => "needs a restart",
        18 => "drivers must be reinstalled",
        19 => "registry entry is damaged",
        21 => "Windows is removing it",
        22 => "disabled",
        24 => "not present or not working",
        28 => "no driver installed",
        29 => "disabled by the firmware",
        31 => "not working properly (driver failed to load)",
        32 => "driver service disabled",
        37 => "driver failed to initialise",
        39 => "driver missing or corrupted",
        41 => "driver loaded but the device was not found",
        43 => "stopped after reporting a problem",
        45 => "not connected",
        52 => "driver signature could not be verified",
        _ => "has a problem",
    }
}

fn problems(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Devices with problems");
    let list = w::query(con, "SELECT Name, PNPClass, ConfigManagerErrorCode, PNPDeviceID FROM Win32_PnPEntity WHERE ConfigManagerErrorCode <> 0");
    // Code 45 (not connected) is normal for devices that were plugged in once; listed apart.
    let (gone, real): (Vec<&Obj>, Vec<&Obj>) = list.iter().partition(|o| w::u64v(o, "ConfigManagerErrorCode") == Some(45));
    if real.is_empty() {
        s.kv("Status", "No device reports a problem");
    } else {
        let mut t = Table::new(&["Device", "Problem", "Class", "Code"]);
        for o in &real {
            let code = w::u64v(o, "ConfigManagerErrorCode").unwrap_or(0);
            let level = if code == 22 { Level::Normal } else { Level::Warn };
            t.row(level, vec![w::s(o, "Name").unwrap_or_else(|| "Unknown device".into()), problem_text(code).into(), w::s(o, "PNPClass").unwrap_or_default(), code.to_string()]);
        }
        s.table = Some(t);
    }
    if !gone.is_empty() {
        s.kv("Devices not connected now", format!("{} (remembered from earlier; normal)", gone.len()));
    }
    s
}

fn drivers(con: &wmi::WMIConnection) -> Vec<Section> {
    let list = w::query(con, "SELECT DeviceName, DeviceClass, DriverVersion, DriverDate, DriverProviderName, IsSigned, InfName FROM Win32_PnPSignedDriver");
    let mut rows: Vec<(String, String, String, String, String, bool)> = list
        .iter()
        .filter_map(|o| {
            let name = w::s(o, "DeviceName")?;
            Some((
                w::s(o, "DeviceClass").unwrap_or_default(),
                name,
                w::s(o, "DriverProviderName").unwrap_or_default(),
                w::s(o, "DriverVersion").unwrap_or_default(),
                w::s(o, "DriverDate").map(|d| cim_date(&d)).unwrap_or_default(),
                w::s(o, "IsSigned").is_none_or(|v| v == "Yes"),
            ))
        })
        .collect();
    rows.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
    let table = |filter: &dyn Fn(&(String, String, String, String, String, bool)) -> bool| {
        let mut t = Table::new(&["Device", "Class", "Provider", "Version", "Date"]);
        for r in rows.iter().filter(|r| filter(r)) {
            let level = if r.5 { Level::Normal } else { Level::Warn };
            let provider = if r.5 { r.2.clone() } else { format!("{} (unsigned)", r.2) };
            t.row(level, vec![r.1.clone(), r.0.clone(), provider, r.3.clone(), r.4.clone()]);
        }
        t
    };
    let mut makers = Section::new("Drivers from hardware makers");
    makers.note("Drivers not supplied by Microsoft: graphics, chipset, network, audio and the like. These are the ones worth keeping up to date.");
    makers.table = Some(table(&|r| !r.2.to_lowercase().starts_with("microsoft") && !r.2.is_empty()));
    let n = rows.iter().filter(|r| !r.2.is_empty()).count();
    let mut all = Section::new(format!("All drivers ({n})"));
    all.collapsed = true;
    all.table = Some(table(&|r| !r.2.is_empty()));
    vec![makers, all]
}

fn updates(con: &wmi::WMIConnection) -> Section {
    let mut s = Section::new("Recent Windows updates");
    let mut list: Vec<(chrono::NaiveDate, String, String)> = w::query(con, "SELECT HotFixID, Description, InstalledOn FROM Win32_QuickFixEngineering")
        .iter()
        .filter_map(|o| {
            let d = w::s(o, "InstalledOn")?;
            let date = chrono::NaiveDate::parse_from_str(&d, "%m/%d/%Y").ok()?;
            Some((date, w::s(o, "HotFixID").unwrap_or_default(), w::s(o, "Description").unwrap_or_default()))
        })
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0));
    if list.is_empty() {
        s.note("Windows did not list installed updates.");
        return s;
    }
    let mut t = Table::new(&["Installed", "Update", "Kind"]);
    for (d, id, desc) in list.iter().take(10) {
        t.row(Level::Normal, vec![d.format("%Y-%m-%d").to_string(), id.clone(), desc.clone()]);
    }
    s.table = Some(t);
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn cim_dates() {
        assert_eq!(super::cim_date("20250312000000.000000-000"), "2025-03-12");
        assert_eq!(super::cim_date("n/a"), "n/a");
    }
}
