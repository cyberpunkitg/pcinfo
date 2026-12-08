//! Windows settings that matter for games, each with what it is now, what is usually best
//! and the Windows page where it is changed (PC Info only opens the page: the user
//! changes the setting there).

use crate::win;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: &'static str,
    pub state: String,
    /// Some(true) = as recommended, Some(false) = worth changing, None = information only.
    pub good: Option<bool>,
    pub hint: String,
    /// Button text and what it opens (an ms-settings: page, a control panel, a URI).
    pub open: Option<(&'static str, &'static str)>,
}

fn check(name: &'static str, state: impl Into<String>, good: Option<bool>, hint: &str, open: Option<(&'static str, &'static str)>) -> Check {
    Check { name, state: state.into(), good, hint: hint.into(), open }
}

const GRAPHICS: (&str, &str) = ("Open Graphics settings", "ms-settings:display-advancedgraphics");

/// Windows 11's power mode (the slider on top of the plan): None before Windows 10 1709.
fn power_mode() -> Option<&'static str> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type F = unsafe extern "system" fn(*mut windows::core::GUID) -> u32;
    unsafe {
        let lib = LoadLibraryW(windows::core::w!("powrprof.dll")).ok()?;
        let f: F = std::mem::transmute(GetProcAddress(lib, windows::core::s!("PowerGetEffectiveOverlayScheme"))?);
        let mut g = windows::core::GUID::zeroed();
        if f(&mut g) != 0 {
            return None;
        }
        Some(match g.to_u128() {
            0x961cc777_2547_4f9d_8174_7d86181b8a7a => "Best power efficiency",
            0xded574b5_45a0_4f42_8737_46345c09c238 => "Best performance",
            0 => "Balanced",
            _ => "Custom",
        })
    }
}

/// The active power plan's GUID and name.
fn power_plan() -> Option<(u128, String)> {
    use windows::Win32::System::Power::{PowerGetActiveScheme, PowerReadFriendlyName};
    unsafe {
        let mut g: *mut windows::core::GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut g).is_err() || g.is_null() {
            return None;
        }
        let id = (*g).to_u128();
        let mut buf = [0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let ok = PowerReadFriendlyName(None, Some(g), None, None, Some(buf.as_mut_ptr().cast()), &mut size).is_ok();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(g.cast())));
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        ok.then(|| (id, String::from_utf16_lossy(&buf[..end])))
    }
}

const POWER_SAVER: u128 = 0xa1841308_3541_4fab_bc81_f71556f20b4a;

pub fn checks() -> Vec<Check> {
    let mut out = Vec::new();
    // Hardware-accelerated GPU scheduling.
    if let Some(v) = win::reg_dword(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode") {
        out.push(check(
            "Hardware-accelerated GPU scheduling",
            if v == 2 { "On" } else { "Off" },
            Some(v == 2),
            "Needed for frame generation (AMD Fluid Motion Frames, DLSS Frame Generation) and lowers latency a little. Takes effect after a restart.",
            Some(GRAPHICS),
        ));
    }
    // Game Mode (on when the value is missing).
    let gm = win::reg_dword_in(HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled").unwrap_or(1) != 0;
    out.push(check(
        "Game Mode",
        if gm { "On" } else { "Off" },
        Some(gm),
        "Gives the game priority and holds back Windows Update installs and notifications while you play.",
        Some(("Open Game Mode", "ms-settings:gaming-gamemode")),
    ));
    // Background recording ("record what happened"): the GPU encodes all the time.
    let hist = win::reg_dword_in(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "HistoricalCaptureEnabled").unwrap_or(0) != 0;
    out.push(check(
        "Background recording (Game Bar)",
        if hist { "On" } else { "Off" },
        Some(!hist),
        "Records the last minutes of every game all the time, which costs a few percent of GPU and some VRAM. Turn it off unless you use it; AMD ReLive / NVIDIA Instant Replay do the same if they are on.",
        Some(("Open Captures", "ms-settings:gaming-gamedvr")),
    ));
    // Optimizations for windowed games (flip model for older DX10/11 games).
    let dx = win::reg_string_in(HKEY_CURRENT_USER, r"Software\Microsoft\DirectX\UserGpuPreferences", "DirectXUserGlobalSettings").unwrap_or_default();
    let swap = if dx.contains("SwapEffectUpgradeEnable=1") {
        Some(true)
    } else if dx.contains("SwapEffectUpgradeEnable=0") {
        Some(false)
    } else {
        None
    };
    out.push(check(
        "Optimizations for windowed games",
        match swap {
            Some(true) => "On",
            Some(false) => "Off",
            None => "Windows default",
        },
        swap,
        "Lets borderless and windowed DirectX 10/11 games present like fullscreen ones: lower latency and working variable refresh rate (FreeSync / G-SYNC) in windowed mode.",
        Some(GRAPHICS),
    ));
    // Mouse acceleration.
    if let Some(v) = win::reg_string_in(HKEY_CURRENT_USER, r"Control Panel\Mouse", "MouseSpeed") {
        let on = v.trim() != "0";
        out.push(check(
            "Enhance pointer precision (mouse acceleration)",
            if on { "On" } else { "Off" },
            Some(!on),
            "Makes the pointer move further on fast flicks: muscle memory for aiming suffers. Most games use raw input and ignore it, but menus and some games do not.",
            Some(("Open Mouse settings", "control.exe main.cpl")),
        ));
    }
    // Power plan and mode.
    if let Some((id, name)) = power_plan() {
        out.push(check(
            "Power plan",
            name,
            Some(id != POWER_SAVER),
            "Balanced is right for Ryzen and recent Intel CPUs (they boost on their own); Power saver holds clocks down.",
            Some(("Open power plans", "control.exe powercfg.cpl")),
        ));
    }
    if let Some(m) = power_mode() {
        out.push(check(
            "Power mode",
            m,
            Some(m != "Best power efficiency"),
            "Windows 11's slider over the plan. \"Best performance\" keeps the CPU from dropping to low clocks between frames; \"Best power efficiency\" can cost FPS.",
            Some(("Open Power settings", "ms-settings:powersleep")),
        ));
    }
    // Memory integrity: security first, so information only.
    if let Some(dg) = super::wmi_util::connect("ROOT\\Microsoft\\Windows\\DeviceGuard")
        && let Some(o) = super::wmi_util::query(&dg, "SELECT SecurityServicesRunning FROM Win32_DeviceGuard").into_iter().next()
    {
        let hvci = super::wmi_util::s(&o, "SecurityServicesRunning").unwrap_or_default().split(", ").any(|x| x == "2");
        out.push(check(
            "Memory integrity (Core isolation)",
            if hvci { "On" } else { "Off" },
            None,
            "Protects the kernel from malicious drivers and costs a few percent in some games. Microsoft recommends keeping it on; turning it off is a trade of security for speed.",
            Some(("Open Core isolation", "windowsdefender://coreisolation")),
        ));
    }
    out.extend(freshness());
    // Shader caches.
    let (total, by) = super::shadercache::sizes();
    if total > 0 {
        let parts: Vec<String> = by.iter().map(|(w, n)| format!("{w} {}", super::shadercache::gb(*n))).collect();
        out.push(check(
            "Shader caches",
            format!("{} ({})", super::shadercache::gb(total), parts.join(", ")),
            None,
            "Compiled shaders the drivers keep so games load faster and stutter less. Clearing them is worth it after a driver update when a game stutters or crashes: the first start of each game afterwards takes longer while it rebuilds them. Close games first.",
            Some(("Clear…", CLEAR_SHADERS)),
        ));
    }
    out
}

/// The "Open" target that asks to clear the shader caches instead of opening a page.
pub const CLEAR_SHADERS: &str = "pcinfo:clear-shader-cache";

/// "20251120000000.000000-000" (WMI) → days since then.
fn age_days(wmi_date: &str) -> Option<i64> {
    let d = chrono::NaiveDate::parse_from_str(wmi_date.get(..8)?, "%Y%m%d").ok()?;
    Some((chrono::Local::now().date_naive() - d).num_days())
}

fn age_text(days: i64) -> String {
    match days {
        ..=45 => format!("{days} days old"),
        ..=730 => format!("{} months old", (days as f64 / 30.4).round() as i64),
        _ => format!("{:.1} years old", days as f64 / 365.25),
    }
}

/// How old the graphics driver and the BIOS are, with the maker's download page.
fn freshness() -> Vec<Check> {
    let mut out = Vec::new();
    let Some(con) = super::wmi_util::connect("ROOT\\CIMV2") else { return out };
    use super::wmi_util::{query, s};
    for o in query(&con, "SELECT Name, DriverVersion, DriverDate, PNPDeviceID FROM Win32_VideoController") {
        // Real cards only (not remote desktop or virtual display adapters).
        if !s(&o, "PNPDeviceID").is_some_and(|p| p.starts_with("PCI\\")) {
            continue;
        }
        let name = s(&o, "Name").unwrap_or_default();
        let Some(days) = s(&o, "DriverDate").as_deref().and_then(age_days) else { continue };
        let ver = s(&o, "DriverVersion").unwrap_or_default();
        let lower = name.to_lowercase();
        let link = if lower.contains("nvidia") || lower.contains("geforce") {
            Some(("Open NVIDIA drivers", "https://www.nvidia.com/en-us/drivers/"))
        } else if lower.contains("amd") || lower.contains("radeon") {
            Some(("Open AMD drivers", "https://www.amd.com/en/support/download/drivers.html"))
        } else {
            None
        };
        out.push(check(
            "Graphics driver",
            format!("{name}: {} (version {ver})", age_text(days)),
            Some(days <= 180),
            "New drivers bring fixes and speed-ups for recent games. Older than about half a year is worth an update; take the maker's driver, not the one from Windows Update.",
            link,
        ));
    }
    let bios = query(&con, "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS").into_iter().next();
    let board = query(&con, "SELECT Manufacturer, Product FROM Win32_BaseBoard").into_iter().next();
    if let Some(b) = bios
        && let Some(days) = s(&b, "ReleaseDate").as_deref().and_then(age_days)
    {
        let maker = board.as_ref().and_then(|o| s(o, "Manufacturer")).unwrap_or_default().to_lowercase();
        let product = board.as_ref().and_then(|o| s(o, "Product")).unwrap_or_default();
        let link = if maker.contains("asus") {
            Some(("Open ASUS downloads", "https://www.asus.com/support/download-center/"))
        } else if maker.contains("micro-star") || maker.contains("msi") {
            Some(("Open MSI downloads", "https://www.msi.com/support/download"))
        } else if maker.contains("gigabyte") {
            Some(("Open Gigabyte support", "https://www.gigabyte.com/Support"))
        } else if maker.contains("asrock") {
            Some(("Open ASRock support", "https://www.asrock.com/support/index.asp"))
        } else {
            None
        };
        out.push(check(
            "BIOS",
            format!("{} {}: {}", product, s(&b, "SMBIOSBIOSVersion").unwrap_or_default(), age_text(days)).trim().to_string(),
            Some(days <= 730),
            "A BIOS update brings CPU microcode, memory compatibility (EXPO / XMP) and security fixes. Update when it fixes something you need or when it is over two years old; follow the maker's instructions and never switch off the PC while it flashes.",
            link,
        ));
    }
    out
}

/// Opens a check's page: ms-settings / windowsdefender URIs through Explorer, control
/// panels through control.exe.
pub fn open(target: &str) {
    let _ = match target.split_once(' ') {
        Some((exe, arg)) => std::process::Command::new(exe).arg(arg).spawn(),
        None => std::process::Command::new("explorer.exe").arg(target).spawn(),
    };
}

#[cfg(test)]
mod tests {
    /// This PC's settings.
    #[test]
    #[ignore]
    fn hw_checks() {
        for c in super::checks() {
            println!("{:?} {}: {}", c.good, c.name, c.state);
        }
    }
}
