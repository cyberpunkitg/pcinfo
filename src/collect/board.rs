//! Motherboard & BIOS tab: board, firmware, Secure Boot, TPM, VBS, Resizable BAR.

use super::wmi_util::{self as w};
use crate::model::{Level, Section};
use crate::win;

pub fn chipset_from_model(model: &str) -> Option<&'static str> {
    // Board names carry the chipset; Windows has no API that names it directly.
    const CHIPSETS: [(&str, &str); 26] = [
        ("X870E", "AMD X870E"),
        ("X870", "AMD X870"),
        ("B850", "AMD B850"),
        ("B840", "AMD B840"),
        ("X670E", "AMD X670E"),
        ("X670", "AMD X670"),
        ("B650E", "AMD B650E"),
        ("B650", "AMD B650"),
        ("A620", "AMD A620"),
        ("X570", "AMD X570"),
        ("B550", "AMD B550"),
        ("A520", "AMD A520"),
        ("X470", "AMD X470"),
        ("B450", "AMD B450"),
        ("Z890", "Intel Z890"),
        ("B860", "Intel B860"),
        ("H810", "Intel H810"),
        ("Z790", "Intel Z790"),
        ("B760", "Intel B760"),
        ("H770", "Intel H770"),
        ("H610", "Intel H610"),
        ("Z690", "Intel Z690"),
        ("B660", "Intel B660"),
        ("Z590", "Intel Z590"),
        ("B560", "Intel B560"),
        ("Z490", "Intel Z490"),
    ];
    let up = model.to_ascii_uppercase();
    CHIPSETS.iter().find(|(tok, _)| up.contains(tok)).map(|(_, n)| *n)
}

pub fn collect() -> Vec<Section> {
    let con = w::connect("ROOT\\CIMV2");
    let first = |q: &str| con.as_ref().and_then(|c| w::query(c, q).into_iter().next()).unwrap_or_default();
    let bb = first("SELECT Manufacturer, Product, Version FROM Win32_BaseBoard");
    let bios = first("SELECT Manufacturer, SMBIOSBIOSVersion, ReleaseDate, SMBIOSMajorVersion, SMBIOSMinorVersion FROM Win32_BIOS");
    let cpu = first("SELECT VirtualizationFirmwareEnabled FROM Win32_Processor");

    let mut board = Section::new("Motherboard");
    board.kv_opt("Manufacturer", w::s(&bb, "Manufacturer"));
    let model = w::s(&bb, "Product").unwrap_or_default();
    board.kv("Model", model.clone());
    board.kv_opt("Revision", w::s(&bb, "Version"));
    if let Some(c) = chipset_from_model(&model) {
        board.kv_level("Chipset", c, Level::Normal, Some("Taken from the board model name.".into()));
    }

    let mut fw = Section::new("BIOS / UEFI");
    fw.kv_opt("Vendor", w::s(&bios, "Manufacturer"));
    fw.kv_opt("Version", w::s(&bios, "SMBIOSBIOSVersion"));
    fw.kv_opt("Release date", w::date(&bios, "ReleaseDate"));
    if let (Some(a), Some(b)) = (w::u64v(&bios, "SMBIOSMajorVersion"), w::u64v(&bios, "SMBIOSMinorVersion")) {
        fw.kv("SMBIOS version", format!("{a}.{b}"));
    }
    fw.kv("Boot mode", firmware_type());
    match win::reg_dword(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", "HiberbootEnabled") {
        Some(1) => {
            fw.kv_level(
                "Fast startup",
                "On",
                Level::Normal,
                Some("Shutdown hibernates the kernel, so \"Uptime\" keeps counting across shutdowns; Restart does a full boot.".into()),
            );
        }
        Some(_) => {
            fw.kv("Fast startup", "Off");
        }
        None => {}
    }

    let mut sec = Section::new("Security");
    match win::reg_dword(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled") {
        Some(1) => sec.kv_level("Secure Boot", "On", Level::Good, None),
        Some(_) => sec.kv_level("Secure Boot", "Off", Level::Normal, Some("Some games' anti-cheat systems (for example Battlefield 6) require Secure Boot.".into())),
        None => sec.kv("Secure Boot", "Not supported (legacy BIOS boot)"),
    };
    tpm(&mut sec);
    if let Some(v) = w::boolv(&cpu, "VirtualizationFirmwareEnabled") {
        sec.kv("CPU virtualization (SVM / VT-x)", if v { "Enabled in BIOS" } else { "Disabled in BIOS" });
    }
    device_guard(&mut sec);

    let mut bar = Section::new("Resizable BAR / Smart Access Memory");
    resizable_bar(&mut bar);

    vec![board, fw, sec, bar]
}

fn firmware_type() -> &'static str {
    use windows::Win32::System::SystemInformation::{FIRMWARE_TYPE, GetFirmwareType};
    let mut t = FIRMWARE_TYPE(0);
    if unsafe { GetFirmwareType(&mut t) }.is_err() {
        return "Unknown";
    }
    match t.0 {
        1 => "Legacy BIOS (CSM)",
        2 => "UEFI",
        _ => "Unknown",
    }
}

fn tpm(s: &mut Section) {
    // TPM_DEVICE_INFO { structVersion, tpmVersion, tpmInterfaceType, tpmImpRevision }
    let mut info = [1u32, 0, 0, 0];
    let r = unsafe { windows::Win32::System::TpmBaseServices::Tbsi_GetDeviceInfo(16, info.as_mut_ptr().cast()) };
    if r != 0 {
        s.kv_level("TPM", "Not found", Level::Warn, Some("Windows 11 requires TPM 2.0. On AMD boards enable \"AMD fTPM\" in BIOS.".into()));
        return;
    }
    let ver = match info[1] {
        1 => "1.2",
        2 => "2.0",
        _ => "unknown version",
    };
    // TPM_IFTYPE_*: 2 = TrustZone, 4 = software emulator, 5 = SPB-attached; 1 and 3 are ordinary.
    let iface = match info[2] {
        2 => " (TrustZone)",
        4 => " (emulator)",
        5 => " (SPB)",
        _ => "",
    };
    s.kv_level("TPM", format!("TPM {ver}{iface}"), if info[1] == 2 { Level::Good } else { Level::Warn }, None);
    // Win32_Tpm is admin-only; without admin the query only fails after a ~5 s timeout.
    if win::is_admin()
        && let Some(con) = w::connect("ROOT\\CIMV2\\Security\\MicrosoftTpm")
        && let Some(t) = w::query(&con, "SELECT ManufacturerIdTxt, ManufacturerVersion, IsEnabled_InitialValue FROM Win32_Tpm").into_iter().next()
    {
        let maker = w::s(&t, "ManufacturerIdTxt").unwrap_or_default();
        let fwv = w::s(&t, "ManufacturerVersion").unwrap_or_default();
        let kind = if maker.eq_ignore_ascii_case("AMD") || maker.eq_ignore_ascii_case("INTC") { " (firmware TPM in the CPU)" } else { "" };
        s.kv("TPM maker / firmware", format!("{maker} {fwv}{kind}").trim().to_string());
    }
}

fn device_guard(s: &mut Section) {
    let Some(con) = w::connect("ROOT\\Microsoft\\Windows\\DeviceGuard") else { return };
    let Some(dg) = w::query(&con, "SELECT VirtualizationBasedSecurityStatus, SecurityServicesRunning FROM Win32_DeviceGuard").into_iter().next() else {
        return;
    };
    let vbs = w::u64v(&dg, "VirtualizationBasedSecurityStatus").unwrap_or(0);
    s.kv(
        "Virtualization-based security",
        match vbs {
            2 => "Running",
            1 => "Enabled, not running",
            _ => "Off",
        },
    );
    let running = w::strings(&dg, "SecurityServicesRunning");
    let hvci = running.iter().any(|v| v == "2");
    s.kv_level(
        "Memory integrity (HVCI)",
        if hvci { "On" } else { "Off" },
        Level::Normal,
        hvci.then(|| "Memory integrity protects the kernel but can cost a few percent of CPU performance in games.".into()),
    );
}

fn resizable_bar(s: &mut Section) {
    const BIOS_HINT: &str = "Enable \"Above 4G Decoding\" and \"Re-Size BAR Support\" in BIOS (needs UEFI boot and CSM off).                              Gains are game-dependent, up to ~10% on Radeon.";
    let gpus: Vec<_> = crate::hw::gpus().into_iter().filter(|g| !g.integrated).collect();
    let mut any = false;
    // (any window says off, any says on)
    let (mut bar_off, mut bar_on) = (false, false);
    let mut d3d_off_bar_on = false;

    // 1. The window the firmware gave each card: works on any GPU and Windows version.
    for g in &gpus {
        let Some(d) = g.devinst else { continue };
        let w = super::bar::windows(d);
        let Some(v) = super::bar::verdict(&w, g.dedicated_vram) else { continue };
        any = true;
        let (text, level) = v.text(g.dedicated_vram);
        s.kv_level(format!("{} (BAR window)", g.name.trim()), text, level, (!v.on).then(|| BIOS_HINT.to_string()));
        if v.on {
            bar_on = true;
        } else {
            bar_off = true;
        }
        // A window above 4 GB can only be placed with Above 4G Decoding on.
        if w.iter().any(|w| w.above_4g()) {
            s.kv_level(format!("{}: Above 4G Decoding", g.name.trim()), "On (windows placed above 4 GB)", Level::Good, None);
        } else if !v.on {
            s.kv_level(format!("{}: Above 4G Decoding", g.name.trim()), "Probably off (all windows below 4 GB)", Level::Warn, None);
        }
    }

    // 2. Windows itself: D3D12 GPU upload heaps (Windows 11 24H2+, recent drivers).
    for g in &gpus {
        let caps = super::d3d::caps_for_luid(g.luid.LowPart, g.luid.HighPart);
        if let Some(on) = caps.and_then(|c| c.resizable_bar) {
            any = true;
            let window_on = g.devinst.and_then(|d| super::bar::verdict(&super::bar::windows(d), g.dedicated_vram)).is_some_and(|v| v.on);
            if !on && window_on {
                d3d_off_bar_on = true;
            }
            s.kv_level(
                format!("{} (Windows / D3D12)", g.name.trim()),
                if on { "Active (GPU upload heaps)" } else { "Not active" },
                if on {
                    Level::Good
                } else if window_on {
                    Level::Normal
                } else {
                    Level::Warn
                },
                (!on && !window_on).then(|| BIOS_HINT.to_string()),
            );
        }
    }

    // 3. The vendor's own switch (AMD Smart Access Memory), from each GPU's provider.
    for p in crate::providers::gpu::all() {
        let Some(b) = p.resizable_bar() else { continue };
        let label = format!("{} ({})", p.gpu().name.trim(), b.name);
        match (b.supported, b.enabled) {
            (true, true) => s.kv_level(label, "Enabled", Level::Good, None),
            (true, false) => s.kv_level(label, "Supported, off", Level::Warn, Some("Turn it on in AMD Software: Performance > Tuning, or enable Re-Size BAR in BIOS.".into())),
            (false, _) => s.kv(label, "Not supported"),
        };
        any = true;
    }

    if !any {
        s.note("Could not determine Resizable BAR state.");
        return;
    }
    if bar_off {
        if firmware_type().starts_with("Legacy") {
            s.note(
                "Windows boots in Legacy BIOS (CSM) mode, and Resizable BAR needs UEFI boot.                  Converting the system disk to GPT (Microsoft's MBR2GPT tool) and turning CSM off in BIOS makes it possible.",
            );
        } else {
            s.note("Resizable BAR is off. It is a BIOS setting: Above 4G Decoding and Re-Size BAR Support (CSM off).");
        }
    } else if bar_on && d3d_off_bar_on {
        s.note(
            "The BIOS gives the full window, so Resizable BAR works for the driver and games.              Windows' own GPU upload heaps need Windows 11 24H2 or later and a recent driver.",
        );
    }
}
