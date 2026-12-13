//! Crash history: blue screens, unexpected restarts, GPU driver timeouts and black-screen
//! reports, hardware errors (WHEA) and program crashes.
//!
//! Records come from the System and Application event logs and from the dump files in
//! `C:\Windows\LiveKernelReports` (readable without admin; the newest GPU dumps are often
//! there and nowhere else). They are grouped into incidents, explained in plain English and
//! linked to the GPU tuning state PC Info last saw before each one.

use super::evtlog::{self, Event};
use crate::model::{Level, Section, Table};
use crate::tuning_log;
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Incident kinds; the order is the priority when one incident holds several records.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
enum Kind {
    Bsod,
    WheaFatal,
    Unexpected,
    GpuTimeout,
    WheaCorrected,
    BlackScreen,
    GpuDiag,
    VendorReport,
    LiveOther,
}

impl Kind {
    fn gpu_family(self) -> bool {
        matches!(self, Kind::GpuTimeout | Kind::BlackScreen | Kind::GpuDiag | Kind::VendorReport | Kind::LiveOther)
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Bsod => "Blue screen (BSOD)",
            Kind::WheaFatal => "Fatal hardware error",
            Kind::Unexpected => "Unexpected restart or power loss",
            Kind::GpuTimeout => "GPU driver timeout (TDR)",
            Kind::WheaCorrected => "Corrected hardware errors",
            Kind::BlackScreen => "Black screen detected",
            Kind::GpuDiag => "Graphics diagnostic report",
            Kind::VendorReport => "Graphics driver report",
            Kind::LiveOther => "Kernel diagnostic report",
        }
    }
    fn level(self) -> Level {
        match self {
            Kind::Bsod | Kind::WheaFatal | Kind::Unexpected => Level::Bad,
            Kind::GpuTimeout | Kind::WheaCorrected => Level::Warn,
            _ => Level::Normal,
        }
    }
}

#[derive(Clone, Debug)]
struct Record {
    time: DateTime<Utc>,
    kind: Kind,
    code: Option<u32>,
    /// Short label for the code column: "0x141", "AMD watchdog".
    label: String,
    detail: Vec<String>,
    /// Dump file behind it, lower-case file name, for de-duplication.
    file: Option<String>,
    /// The time is an estimate (last sign of life before a crash).
    approx: bool,
    /// For crash records: when Windows noticed it (the next boot).
    noticed: Option<DateTime<Utc>>,
    power_button: bool,
}

impl Record {
    fn new(time: DateTime<Utc>, kind: Kind, code: Option<u32>, label: impl Into<String>) -> Self {
        Record { time, kind, code, label: label.into(), detail: Vec::new(), file: None, approx: false, noticed: None, power_button: false }
    }
}

// ---------------------------------------------------------------------------
// Bug check / live dump codes

/// Name and plain-English meaning of a stop or live-dump code.
fn code_info(code: u32) -> Option<(&'static str, &'static str)> {
    Some(match code {
        0x0A => ("IRQL_NOT_LESS_OR_EQUAL", "A driver or the kernel touched memory it was not allowed to at that moment. Usually a faulty driver; unstable RAM or CPU settings (EXPO, Curve Optimizer) cause it too."),
        0x19 => ("BAD_POOL_HEADER", "Kernel memory was damaged. Usually a driver, sometimes unstable RAM."),
        0x1A => ("MEMORY_MANAGEMENT", "Windows found its memory bookkeeping corrupted. Unstable RAM settings (EXPO, FCLK, tight timings) are the most common cause; a faulty driver or a bad module also."),
        0x1E => ("KMODE_EXCEPTION_NOT_HANDLED", "Kernel code raised an error nobody handled. Usually a driver; unstable CPU settings can cause it too."),
        0x24 => ("NTFS_FILE_SYSTEM", "A file system error. Check the drive (chkdsk, SMART on the Storage tab)."),
        0x3B => ("SYSTEM_SERVICE_EXCEPTION", "An error inside a system call, usually from a driver (graphics, anti-cheat, antivirus). Unstable CPU or RAM settings can cause it too."),
        0x4E => ("PFN_LIST_CORRUPT", "Windows' list of memory pages was damaged: a driver or unstable RAM."),
        0x50 => ("PAGE_FAULT_IN_NONPAGED_AREA", "Something read memory that must always be there. Faulty drivers, unstable RAM, or a failing drive."),
        0x77 => ("KERNEL_STACK_INPAGE_ERROR", "Windows could not read kernel data back from the disk. Check the drive's health."),
        0x7A => ("KERNEL_DATA_INPAGE_ERROR", "Windows could not read needed data back from the disk (page file). Check the drive's health and connection."),
        0x7E => ("SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", "A system thread crashed; the minidump names the driver."),
        0x7F => ("UNEXPECTED_KERNEL_MODE_TRAP", "The CPU raised a trap the kernel could not handle: often unstable CPU or RAM, sometimes a driver."),
        0x9C => ("MACHINE_CHECK_EXCEPTION", "The CPU reported a fatal hardware error (older form of 0x124)."),
        0x9F => ("DRIVER_POWER_STATE_FAILURE", "A driver did not finish a power change in time: going to sleep, waking up, or a device switching off. Parameter 1 = 0x3 means a device held a power request too long; the minidump names it. Usually fixed by updating chipset, network, USB or graphics drivers; rarely caused by overclocking."),
        0xA0 => ("INTERNAL_POWER_ERROR", "A power-management error, usually during sleep or hibernation."),
        0xBE => ("ATTEMPTED_WRITE_TO_READONLY_MEMORY", "A driver wrote to read-only memory: a driver bug."),
        0xC2 => ("BAD_POOL_CALLER", "A driver made an invalid memory request: a driver bug."),
        0xC4 => ("DRIVER_VERIFIER_DETECTED_VIOLATION", "Driver Verifier (a debugging tool that is switched on) caught a driver bug."),
        0xC5 => ("DRIVER_CORRUPTED_EXPOOL", "A driver damaged kernel memory."),
        0xD1 => ("DRIVER_IRQL_NOT_LESS_OR_EQUAL", "A driver accessed memory at the wrong moment; the minidump names it (network, graphics and storage drivers are common)."),
        0xEF => ("CRITICAL_PROCESS_DIED", "A process Windows cannot run without stopped: damaged system files, a failing drive, or unstable hardware."),
        0xF4 => ("CRITICAL_OBJECT_TERMINATION", "A process Windows cannot run without stopped, often because the drive stopped answering."),
        0xFC => ("ATTEMPTED_EXECUTE_OF_NOEXECUTE_MEMORY", "Code ran from memory marked as data: a driver bug or memory errors."),
        0x101 => ("CLOCK_WATCHDOG_TIMEOUT", "One CPU core stopped answering the others. Typical of an unstable CPU: a too aggressive Curve Optimizer or PBO setting, or too low a voltage."),
        0x109 => ("CRITICAL_STRUCTURE_CORRUPTION", "Kernel code or data was modified: a bad driver or memory errors."),
        0x10E => ("VIDEO_MEMORY_MANAGEMENT_INTERNAL", "The graphics memory manager found an error: graphics driver or an unstable VRAM overclock."),
        0x113 => ("VIDEO_DXGKRNL_FATAL_ERROR", "The DirectX graphics kernel hit a fatal error."),
        0x116 => ("VIDEO_TDR_FAILURE", "The graphics driver hung and Windows could not reset it, so it stopped with a blue screen. Same causes as GPU timeouts: unstable GPU tuning, the driver, or power delivery."),
        0x117 => ("VIDEO_TDR_TIMEOUT_DETECTED", "The graphics driver did not respond in time and Windows reset it: the picture froze or went black for a few seconds."),
        0x119 => ("VIDEO_SCHEDULER_INTERNAL_ERROR", "The GPU scheduler found an inconsistency: graphics driver problem or an unstable GPU."),
        0x124 => ("WHEA_UNCORRECTABLE_ERROR", "The CPU reported a hardware error it could not correct. With PBO, Curve Optimizer or EXPO the usual cause is an unstable setting; at stock it can mean overheating or a failing part."),
        0x12B => ("FAULTY_HARDWARE_CORRUPTED_PAGE", "Memory returned wrong data: unstable RAM settings or a bad module."),
        0x133 => ("DPC_WATCHDOG_VIOLATION", "A driver kept a CPU core busy for too long. Storage (SSD firmware or driver) and network drivers are common causes."),
        0x139 => ("KERNEL_SECURITY_CHECK_FAILURE", "The kernel found damaged data structures: a driver bug or memory errors."),
        0x13A => ("KERNEL_MODE_HEAP_CORRUPTION", "A driver damaged kernel heap memory."),
        0x141 => ("VIDEO_ENGINE_TIMEOUT_DETECTED", "A GPU engine stopped responding and Windows reset the graphics driver (TDR). You see a freeze, black screen or flicker for a few seconds, or the game crashes. Common causes: unstable GPU tuning (undervolt too deep, core or VRAM clock too high), a driver bug in a particular game, or unstable power to the card."),
        0x154 => ("UNEXPECTED_STORE_EXCEPTION", "Windows' compressed memory store failed: usually the drive or RAM."),
        0x193 => ("VIDEO_DXGKRNL_LIVEDUMP", "A diagnostic snapshot from the DirectX graphics kernel, taken when it saw something wrong, usually right after a GPU reset. Not a crash by itself."),
        0x1A1 => ("WIN32K_CALLOUT_WATCHDOG_LIVEDUMP", "The desktop waited too long for a driver; Windows took a diagnostic snapshot."),
        0x1A8 => ("VIDEO_DXGKRNL_BLACK_SCREEN_LIVEDUMP", "Windows noticed a black screen (no picture after a display mode change, waking up, a monitor or TV switching on or off, or a game changing resolution) and took a snapshot. Harmless if the picture came back; many of them point to the cable, the monitor or TV handshake, or the driver."),
        0x1B8 => ("VIDEO_MINIPORT_BLACK_SCREEN_LIVEDUMP", "The graphics driver's side of a black-screen snapshot; comes together with 0x1A8."),
        0x1CC => ("EXRESOURCE_TIMEOUT_LIVEDUMP", "A kernel lock was held too long; Windows took a diagnostic snapshot."),
        _ => return None,
    })
}

fn code_name(code: u32) -> String {
    code_info(code).map_or_else(|| format!("0x{code:X}"), |(n, _)| n.to_string())
}

/// Graphics-vendor live dumps (AMD writes 0xA1000001 / 0xA2000002 into AMD_* folders).
fn vendor_label(folder: &str) -> Option<&'static str> {
    let f = folder.to_ascii_uppercase();
    if f.starts_with("AMD_WATCHDOG") {
        Some("AMD watchdog")
    } else if f.starts_with("AMD_REPORT_UM") {
        Some("AMD user-mode report")
    } else if f.starts_with("AMD_") {
        Some("AMD report")
    } else if f.starts_with("NV") {
        Some("NVIDIA report")
    } else {
        None
    }
}

fn kind_of(code: u32, folder: &str) -> Kind {
    match code {
        0x141 | 0x117 => Kind::GpuTimeout,
        0x1A8 | 0x1B8 => Kind::BlackScreen,
        0x193 | 0x113 | 0x10E | 0x119 => Kind::GpuDiag,
        _ if vendor_label(folder).is_some() || code >> 28 == 0xA => Kind::VendorReport,
        _ => Kind::LiveOther,
    }
}

fn label_of(code: u32, folder: &str) -> String {
    match vendor_label(folder) {
        Some(v) if code >> 28 == 0xA || code == 0 => v.to_string(),
        _ => format!("0x{code:X}"),
    }
}

// ---------------------------------------------------------------------------
// Dump files

fn windows_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
}

/// Stop code and four parameters from a kernel dump header.
fn dump_header(path: &Path) -> Option<(u32, [u64; 4])> {
    use std::io::Read;
    let mut b = [0u8; 0x60];
    std::fs::File::open(path).ok()?.read_exact(&mut b).ok()?;
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    match &b[0..8] {
        b"PAGEDU64" => Some((u32_at(0x38), [u64_at(0x40), u64_at(0x48), u64_at(0x50), u64_at(0x58)])),
        b"PAGEDUMP" => Some((u32_at(0x20), [u32_at(0x24) as u64, u32_at(0x28) as u64, u32_at(0x2C) as u64, u32_at(0x30) as u64])),
        _ => None,
    }
}

fn mtime(path: &Path) -> Option<DateTime<Utc>> {
    std::fs::metadata(path).ok()?.modified().ok().map(DateTime::<Utc>::from)
}

fn file_key(path: &str) -> String {
    Path::new(path.trim_start_matches(r"\\?\")).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Dumps in LiveKernelReports (and its sub-folders): GPU timeouts, black screens, vendor reports.
fn live_dumps() -> Vec<Record> {
    let root = windows_dir().join("LiveKernelReports");
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let folder = e.file_name().to_string_lossy().to_string();
                if let Ok(sub) = std::fs::read_dir(&p) {
                    files.extend(sub.flatten().map(|f| (f.path(), folder.clone())));
                }
            } else {
                // Loose files: the folder is the part of the name before the date.
                let folder = e.file_name().to_string_lossy().split('-').next().unwrap_or_default().to_string();
                files.push((p, folder));
            }
        }
    }
    let mut out = Vec::new();
    for (path, folder) in files {
        if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("dmp")) {
            continue;
        }
        let Some(time) = mtime(&path) else { continue };
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut r = match dump_header(&path) {
            Some((code, p)) => {
                let mut r = Record::new(time, kind_of(code, &folder), Some(code), label_of(code, &folder));
                if code_info(code).is_some() && code >> 28 != 0xA {
                    r.detail.push(format!("Parameters: 0x{:X}, 0x{:X}, 0x{:X}, 0x{:X}", p[0], p[1], p[2], p[3]));
                }
                r
            }
            None => {
                let kind = if folder.to_ascii_uppercase().starts_with("WATCHDOG") { Kind::GpuDiag } else { Kind::LiveOther };
                let mut r = Record::new(time, kind, None, format!("incomplete {folder} dump"));
                if len < 64 * 1024 {
                    r.detail.push("An incomplete dump: the PC went down while Windows was writing it.".into());
                }
                r
            }
        };
        r.file = Some(file_key(&path.to_string_lossy()));
        out.push(r);
    }
    out
}

/// Minidumps of blue screens. The folder is admin-only on most systems: Err(()) then.
fn minidumps() -> Result<Vec<(String, u32, [u64; 4], DateTime<Utc>)>, ()> {
    let rd = std::fs::read_dir(windows_dir().join("Minidump")).map_err(|_| ())?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if let (Some((code, params)), Some(t)) = (dump_header(&p), mtime(&p)) {
            out.push((file_key(&p.to_string_lossy()), code, params, t));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Event logs

fn xpath_time(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// GPU driver timeouts, blue screens and unexpected restarts after `t`, for
/// the tuning guard: (time, what happened), oldest first.
pub fn trouble_since(t: DateTime<Utc>) -> Vec<(DateTime<Utc>, String)> {
    let xp = format!(
        "*[System[TimeCreated[@SystemTime>'{}'] and ((Provider[@Name='Display'] and EventID=4101)           or (Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41)           or (Provider[@Name='EventLog'] and EventID=6008)           or (Provider[@Name='BugCheck'] and EventID=1001))]]",
        xpath_time(t)
    );
    let mut out: Vec<(DateTime<Utc>, String)> = evtlog::query("System", &xp, false, 50)
        .into_iter()
        .map(|e| {
            let what = match e.provider.as_str() {
                "Display" => "GPU driver timeout (the display driver stopped responding and was reset)",
                "BugCheck" => "Blue screen",
                _ => "Unexpected restart",
            };
            (e.time, what.to_string())
        })
        .collect();
    // Black-screen reports are left out: Windows files them on monitor wake-ups too.
    for r in live_dumps().into_iter().filter(|r| r.time > t && r.kind == Kind::GpuTimeout) {
        out.push((r.time, format!("{} ({})", r.kind.title(), r.label)));
    }
    out.sort_by_key(|x| x.0);
    out
}

/// Whether Windows logged a normal shutdown or restart between `from` and `to` (Kernel-General
/// 13 "The operating system is shutting down", or EventLog 6006 "The Event log service was
/// stopped"). A crash, freeze or power loss logs neither.
pub fn clean_shutdown_between(from: DateTime<Utc>, to: DateTime<Utc>) -> bool {
    let xp = format!(
        "*[System[TimeCreated[@SystemTime>'{}' and @SystemTime<'{}'] and ((Provider[@Name='Microsoft-Windows-Kernel-General'] and EventID=13) or (Provider[@Name='EventLog'] and EventID=6006))]]",
        xpath_time(from),
        xpath_time(to)
    );
    !evtlog::query("System", &xp, false, 1).is_empty()
}

/// The newest System log event before `t`: the last sign of life before a crash.
fn last_alive(t: DateTime<Utc>) -> Option<DateTime<Utc>> {
    evtlog::query("System", &format!("*[System[TimeCreated[@SystemTime<'{}']]]", xpath_time(t)), true, 1).first().map(|e| e.time)
}

/// "0x0000009f (0x0000000000000003, 0xffff..., ...)" from a BugCheck 1001 event.
fn parse_bugcheck_text(s: &str) -> Option<(u32, Vec<String>)> {
    let s = s.trim();
    let (code, rest) = s.split_once(' ').unwrap_or((s, ""));
    let code = u32::from_str_radix(code.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()?;
    let params = rest.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    Some((code, params))
}

/// Logical processor number and core for each APIC id, to say which core a WHEA error hit.
fn apic_cores() -> HashMap<u64, (u32, usize)> {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
    let topo = super::cpu::topology();
    let mut map = HashMap::new();
    unsafe {
        let th = GetCurrentThread();
        for (core, threads) in topo.cores.iter().enumerate() {
            for &lp in threads {
                if lp >= 64 || SetThreadAffinityMask(th, 1usize << lp) == 0 {
                    continue;
                }
                std::thread::yield_now();
                let max = core::arch::x86_64::__cpuid(0).eax;
                let apic = if max >= 0xB {
                    core::arch::x86_64::__cpuid_count(0xB, 0).edx as u64
                } else {
                    (core::arch::x86_64::__cpuid(1).ebx >> 24) as u64
                };
                map.insert(apic, (lp, core));
            }
        }
        SetThreadAffinityMask(th, usize::MAX);
    }
    map
}

fn whea_record(e: &Event, apic: &HashMap<u64, (u32, usize)>, pci_names: &HashMap<String, String>) -> Record {
    let fatal = e.id == 18;
    let mut r = Record::new(e.time, if fatal { Kind::WheaFatal } else { Kind::WheaCorrected }, None, format!("WHEA {}", e.id));
    let source = e.get("ErrorSource").map(|s| match s {
        "0" => "Machine Check Exception".to_string(),
        "1" => "Corrected Machine Check".to_string(),
        "2" => "Corrected Platform Error".to_string(),
        "3" => "NMI".to_string(),
        "4" => "PCI Express (AER)".to_string(),
        "5" | "12" => "Generic".to_string(),
        "7" => "Boot error".to_string(),
        other => other.to_string(),
    });
    let mut what = Vec::new();
    if let Some(s) = source {
        what.push(format!("source: {s}"));
    }
    if let Some(a) = e.get_u64("ApicId") {
        match apic.get(&a) {
            Some((lp, core)) => {
                what.push(format!("core {core} (thread {lp})"));
                r.label = format!("WHEA {} · core {core}", e.id);
            }
            None => what.push(format!("APIC id {a}")),
        }
    }
    if let Some(b) = e.get("MCABank") {
        what.push(format!("MCA bank {b}"));
    }
    for key in ["PrimaryDeviceName", "SecondaryDeviceName", "DeviceName"] {
        if let Some(d) = e.get(key) {
            let name = pci_names.iter().find(|(id, _)| d.to_lowercase().starts_with(id.as_str())).map(|(_, n)| n.clone()).unwrap_or_else(|| d.to_string());
            what.push(format!("device: {name}"));
            if r.label.starts_with("WHEA") && key == "PrimaryDeviceName" {
                r.label = format!("WHEA {} · PCIe", e.id);
            }
        }
    }
    if what.is_empty() {
        what = e.data.iter().filter(|(n, v)| !n.is_empty() && !v.is_empty() && n != "RawData").take(5).map(|(n, v)| format!("{n} = {v}")).collect();
    }
    r.detail.push(what.join(", "));
    r
}

// ---------------------------------------------------------------------------
// Program crashes

/// The graphics driver's rendering parts (DirectX, Vulkan, OpenGL). A crash inside them is
/// what unstable GPU tuning looks like from a game. The control libraries (ADL: atiadlxx,
/// atiadlxy) are left out: their crashes are a tool talking to the driver, not the GPU.
fn gpu_module(module: &str) -> Option<&'static str> {
    let m = module.to_ascii_lowercase();
    const AMD: [&str; 9] = ["amdxc", "amdxx", "atidxx", "atiumd", "amdvlk", "atio6axx", "amdihk", "amfrt", "amdenc"];
    const NV: [&str; 5] = ["nvwgf2", "nvoglv", "nvd3dum", "nvcuda", "nvldumd"];
    const INTEL: [&str; 4] = ["igd10", "igd12", "igdusc", "igxel"];
    if AMD.iter().any(|p| m.starts_with(p)) {
        Some("Inside the AMD graphics driver")
    } else if NV.iter().any(|p| m.starts_with(p)) {
        Some("Inside the NVIDIA graphics driver")
    } else if INTEL.iter().any(|p| m.starts_with(p)) {
        Some("Inside the Intel graphics driver")
    } else {
        None
    }
}

fn control_module(module: &str) -> bool {
    let m = module.to_ascii_lowercase();
    m.starts_with("atiadlx") || m.starts_with("nvapi")
}

fn exception_name(code: &str) -> String {
    let c = code.trim().trim_start_matches("0x").to_ascii_lowercase();
    let name = match c.as_str() {
        "c0000005" => "access violation",
        "c0000006" => "in-page error",
        "c000001d" => "illegal instruction",
        "c0000094" => "integer divide by zero",
        "c0000096" => "privileged instruction",
        "c00000fd" => "stack overflow",
        "c0000142" => "DLL failed to initialise",
        "c0000374" => "heap corruption",
        "c0000409" => "fail-fast / stack buffer overrun",
        "c0000417" => "invalid parameter",
        "c0000602" => "fail-fast",
        "80000003" => "breakpoint",
        "e06d7363" => "C++ exception",
        _ => "",
    };
    if name.is_empty() { format!("0x{c}") } else { format!("0x{c} ({name})") }
}

struct AppCrash {
    time: DateTime<Utc>,
    app: String,
    module: String,
    exception: String,
    gpu: Option<&'static str>,
    control: bool,
}

fn app_crashes() -> Vec<AppCrash> {
    evtlog::query("Application", "*[System[Provider[@Name='Application Error'] and EventID=1000]]", true, 500)
        .into_iter()
        .map(|e| {
            let module = e.at(3).unwrap_or("?").to_string();
            AppCrash {
                time: e.time,
                app: format!("{} {}", e.at(0).unwrap_or("?"), e.at(1).unwrap_or_default()).trim().to_string(),
                gpu: gpu_module(&module),
                control: control_module(&module),
                module: format!("{module} {}", e.at(4).unwrap_or_default()).trim().to_string(),
                exception: e.at(6).map(exception_name).unwrap_or_default(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Collection

struct Collected {
    records: Vec<Record>,
    oldest_log: Option<DateTime<Utc>>,
    minidump_denied: bool,
    wer_repeats: usize,
}

fn collect_records() -> Collected {
    let mut records = live_dumps();
    let mut seen_files: HashSet<String> = records.iter().filter_map(|r| r.file.clone()).collect();

    let sys = evtlog::query(
        "System",
        "*[System[(Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) \
          or (Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and EventID=1001) \
          or (Provider[@Name='BugCheck'] and EventID=1001) \
          or Provider[@Name='Microsoft-Windows-WHEA-Logger'] \
          or (Provider[@Name='Display'] and EventID=4101) \
          or (Provider[@Name='Microsoft-Windows-Kernel-General'] and EventID=12)]]",
        false,
        50_000,
    );
    let boots: Vec<DateTime<Utc>> = sys.iter().filter(|e| e.provider == "Microsoft-Windows-Kernel-General" && e.id == 12).map(|e| e.time).collect();
    let boot_before = |t: DateTime<Utc>| boots.iter().copied().filter(|b| *b <= t && t - *b < Duration::minutes(10)).max().unwrap_or(t - Duration::seconds(30));
    // Crash time: the latest of the last log event and the last dump file before that boot.
    let dump_times: Vec<DateTime<Utc>> = records.iter().map(|r| r.time).collect();
    let crash_time = |noticed: DateTime<Utc>| -> DateTime<Utc> {
        let boot = boot_before(noticed);
        let log = last_alive(boot);
        let dump = dump_times.iter().copied().filter(|d| *d < boot && boot - *d < Duration::hours(3)).max();
        log.into_iter().chain(dump).max().unwrap_or(noticed)
    };

    let apic = if sys.iter().any(|e| e.provider.contains("WHEA")) { apic_cores() } else { HashMap::new() };
    let pci_names: HashMap<String, String> = if sys.iter().any(|e| e.provider.contains("WHEA")) {
        super::pci::enumerate().into_iter().map(|d| (d.instance_id.to_lowercase(), d.name)).collect()
    } else {
        HashMap::new()
    };

    // Crash records first (Kernel-Power 41), then blue-screen details merged into them.
    for e in &sys {
        match (e.provider.as_str(), e.id) {
            ("Microsoft-Windows-Kernel-Power", 41) => {
                let code = e.get_u64("BugcheckCode").unwrap_or(0) as u32;
                let kind = if code != 0 { Kind::Bsod } else { Kind::Unexpected };
                let mut r = Record::new(crash_time(e.time), kind, (code != 0).then_some(code), if code != 0 { format!("0x{code:X}") } else { "Kernel-Power 41".into() });
                r.approx = true;
                r.noticed = Some(e.time);
                r.power_button = e.get_u64("PowerButtonTimestamp").unwrap_or(0) != 0 || e.get("LongPowerButtonPressDetected") == Some("true");
                if r.power_button {
                    r.detail.push("The power button was pressed or held: the PC was switched off by hand, usually because it had frozen.".into());
                }
                if e.get_u64("SleepInProgress").unwrap_or(0) != 0 {
                    r.detail.push("It happened while the PC was going to sleep or waking up.".into());
                }
                if let Some(n) = e.get_u64("WHEABootErrorCount").filter(|&n| n > 0) {
                    r.detail.push(format!("{n} hardware error(s) were reported during the next start."));
                }
                records.push(r);
            }
            ("Display", 4101) => {
                let mut r = Record::new(e.time, Kind::GpuTimeout, None, "Display 4101");
                r.detail.push(format!("Display driver {} stopped responding and was reset.", e.at(0).unwrap_or("?")));
                records.push(r);
            }
            (p, _) if p.contains("WHEA") => records.push(whea_record(e, &apic, &pci_names)),
            _ => {}
        }
    }
    for e in sys.iter().filter(|e| e.id == 1001 && (e.provider.contains("WER-SystemErrorReporting") || e.provider == "BugCheck")) {
        let text = e.get("param1").or_else(|| e.at(0)).unwrap_or_default();
        let Some((code, params)) = parse_bugcheck_text(text) else { continue };
        let dump = e.get("param2").or_else(|| e.at(1)).map(|s| s.to_string());
        let mut lines = vec![format!("Parameters: {}", params.join(", "))];
        if let Some(d) = &dump {
            lines.push(format!("Minidump: {d}"));
        }
        let existing = records.iter_mut().find(|r| r.kind == Kind::Bsod && r.noticed.is_some_and(|n| (n - e.time).num_minutes().abs() <= 10));
        match existing {
            Some(r) => {
                r.code = Some(code);
                r.label = format!("0x{code:X}");
                r.detail.extend(lines);
                r.file = dump.as_deref().map(file_key);
            }
            None => {
                let mut r = Record::new(crash_time(e.time), Kind::Bsod, Some(code), format!("0x{code:X}"));
                r.approx = true;
                r.noticed = Some(e.time);
                r.detail = lines;
                r.file = dump.as_deref().map(file_key);
                records.push(r);
            }
        }
    }
    seen_files.extend(records.iter().filter_map(|r| r.file.clone()));

    // Minidumps (admin): blue screens the logs no longer hold.
    let minidump_denied = match minidumps() {
        Ok(list) => {
            for (key, code, p, t) in list {
                if seen_files.insert(key.clone()) {
                    let mut r = Record::new(t, Kind::Bsod, Some(code), format!("0x{code:X}"));
                    r.approx = true;
                    r.detail.push(format!("Parameters: 0x{:X}, 0x{:X}, 0x{:X}, 0x{:X}", p[0], p[1], p[2], p[3]));
                    r.detail.push(format!("Minidump {key}, written at the next start."));
                    r.file = Some(key);
                    records.push(r);
                }
            }
            false
        }
        Err(()) => true,
    };

    // Windows Error Reporting: dumps that were deleted since. WER re-sends the same reports
    // many times, so each dump counts once.
    let wer = evtlog::query(
        "Application",
        "*[System[Provider[@Name='Windows Error Reporting'] and EventID=1001] and EventData[Data='LiveKernelEvent' or Data='BlueScreen']]",
        false,
        100_000,
    );
    let wer_total = wer.len();
    let mut wer_unique = HashSet::new();
    for e in &wer {
        let Some(name) = e.at(2) else { continue };
        let Some(code) = e.at(5).and_then(|c| u32::from_str_radix(c.trim(), 16).ok()) else { continue };
        let files = e.at(15).unwrap_or_default();
        let Some(dump) = files.lines().map(str::trim).find(|l| l.to_ascii_lowercase().ends_with(".dmp")) else { continue };
        let key = file_key(dump);
        wer_unique.insert(key.clone());
        if !seen_files.insert(key.clone()) {
            continue;
        }
        let folder = Path::new(dump.trim_start_matches(r"\\?\")).parent().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let stem = key.trim_end_matches(".dmp");
        let mut r = if name == "BlueScreen" {
            // Minidump names are MMDDYY-NNNNN-NN: the date only.
            let date = NaiveDate::parse_from_str(stem.get(..6).unwrap_or_default(), "%m%d%y").ok();
            let Some(t) = date.and_then(|d| Local.from_local_datetime(&d.and_hms_opt(12, 0, 0)?).single()) else { continue };
            let mut r = Record::new(t.with_timezone(&Utc), Kind::Bsod, Some(code), format!("0x{code:X}"));
            r.approx = true;
            r.detail.push("Only the date is known.".into());
            r
        } else {
            // Live dumps are PREFIX-YYYYMMDD-HHMM.
            let parts: Vec<&str> = stem.rsplitn(3, '-').collect();
            let t = (parts.len() == 3)
                .then(|| NaiveDateTime::parse_from_str(&format!("{}{}", parts[1], parts[0]), "%Y%m%d%H%M").ok())
                .flatten()
                .and_then(|n| Local.from_local_datetime(&n).single());
            let Some(t) = t else { continue };
            Record::new(t.with_timezone(&Utc), kind_of(code, &folder), Some(code), label_of(code, &folder))
        };
        r.detail.push("The dump file has been deleted since; known from Windows Error Reporting.".into());
        r.file = Some(key);
        records.push(r);
    }

    let oldest_log = evtlog::query("System", "*", false, 1).first().map(|e| e.time);
    Collected { records, oldest_log, minidump_denied, wer_repeats: if wer_unique.is_empty() { 0 } else { wer_total / wer_unique.len() } }
}

// ---------------------------------------------------------------------------
// Incidents

struct Incident {
    kind: Kind,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    records: Vec<Record>,
    notes: Vec<String>,
}

impl Incident {
    fn approx(&self) -> bool {
        self.records.iter().all(|r| r.approx)
    }
}

fn group(mut records: Vec<Record>) -> Vec<Incident> {
    records.sort_by_key(|r| r.time);
    let mut out: Vec<Incident> = Vec::new();
    // Corrected WHEA errors: one row per day and component.
    let mut whea: BTreeMap<(NaiveDate, String), Vec<Record>> = BTreeMap::new();
    for r in records {
        if r.kind == Kind::WheaCorrected {
            whea.entry((r.time.with_timezone(&Local).date_naive(), r.label.clone())).or_default().push(r);
            continue;
        }
        if r.kind.gpu_family()
            && let Some(last) = out.last_mut()
            && last.kind.gpu_family()
            && r.time - last.end <= Duration::minutes(5)
        {
            last.end = r.time;
            last.kind = last.kind.min(r.kind);
            last.records.push(r);
            continue;
        }
        out.push(Incident { kind: r.kind, start: r.time, end: r.time, records: vec![r], notes: Vec::new() });
    }
    for ((_, _), rs) in whea {
        let (start, end) = (rs.first().unwrap().time, rs.last().unwrap().time);
        let mut inc = Incident { kind: Kind::WheaCorrected, start, end, records: rs, notes: Vec::new() };
        if inc.records.len() > 1 {
            inc.notes.push(format!(
                "{} errors between {} and {}.",
                inc.records.len(),
                start.with_timezone(&Local).format("%H:%M"),
                end.with_timezone(&Local).format("%H:%M")
            ));
        }
        out.push(inc);
    }
    out.sort_by_key(|i| i.start);

    // Link crashes to a GPU incident or a fatal hardware error just before them.
    let crash_idx: Vec<usize> = (0..out.len()).filter(|&i| matches!(out[i].kind, Kind::Bsod | Kind::Unexpected)).collect();
    let mut used: HashSet<usize> = HashSet::new();
    let mut prev_crash: Option<DateTime<Utc>> = None;
    let mut run = 1;
    for ci in crash_idx {
        let t = out[ci].start;
        // Restarts in a row: the PC kept crashing right after starting.
        match prev_crash {
            Some(p) if t - p <= Duration::minutes(15) => {
                run += 1;
                out[ci].notes.push(format!(
                    "Crash {run} in a row, {} min after the previous one. Several crashes in a row usually follow a settings change (BIOS, EXPO, overclock or undervolt) that is unstable right from the start.",
                    (t - p).num_minutes().max(1)
                ));
            }
            _ => run = 1,
        }
        prev_crash = Some(t);
        let what = if out[ci].kind == Kind::Bsod { "a blue screen" } else { "an unexpected restart" };
        let prior = (0..out.len()).rev().find(|&j| {
            j != ci
                && !used.contains(&j)
                && matches!(out[j].kind, Kind::GpuTimeout | Kind::BlackScreen | Kind::GpuDiag | Kind::VendorReport | Kind::WheaFatal)
                && out[j].end <= t + Duration::minutes(1)
                && t - out[j].end <= Duration::minutes(10)
        });
        if let Some(j) = prior {
            used.insert(j);
        }
        if let Some(j) = prior {
            let mins = (t - out[j].end).num_minutes().max(0);
            let prior_what = match out[j].kind {
                Kind::GpuTimeout => "a GPU driver timeout",
                Kind::WheaFatal => "a fatal hardware error",
                Kind::BlackScreen => "a black-screen report",
                _ => "a graphics driver report",
            };
            let note_crash = if mins == 0 { format!("Came right after {prior_what}.") } else { format!("Came {mins} min after {prior_what}.") };
            out[ci].notes.push(note_crash);
            let at = t.with_timezone(&Local).format("%H:%M");
            out[j].notes.push(format!("Followed by {what} at about {at}."));
        }
    }
    out.reverse();
    out
}

fn ago(d: Duration) -> String {
    if d.num_days() >= 2 {
        format!("{} days", d.num_days())
    } else if d.num_hours() >= 1 {
        format!("{} h", d.num_hours())
    } else {
        format!("{} min", d.num_minutes().max(1))
    }
}

fn tuning_text(log: &[tuning_log::Entry], t: DateTime<Utc>) -> String {
    let t = t.with_timezone(&Local);
    match tuning_log::at(log, t) {
        Some(e) => {
            let age = e.when().map(|w| t - w).unwrap_or_default();
            let src = if e.source == "observed" { "seen" } else { "set" };
            format!("{} ({src} {} before)", e.state, ago(age))
        }
        None => "Not recorded".into(),
    }
}

fn codes_text(inc: &Incident) -> String {
    let mut counts: Vec<(Kind, String, usize)> = Vec::new();
    for r in &inc.records {
        match counts.iter_mut().find(|(_, l, _)| *l == r.label) {
            Some(c) => c.2 += 1,
            None => counts.push((r.kind, r.label.clone(), 1)),
        }
    }
    counts.sort_by_key(|c| c.0);
    counts.iter().map(|(_, l, n)| if *n > 1 { format!("{l} ×{n}") } else { l.clone() }).collect::<Vec<_>>().join(" · ")
}

fn incident_title(inc: &Incident) -> String {
    match inc.kind {
        Kind::Unexpected if inc.records.iter().any(|r| r.power_button) => "Switched off with the power button".into(),
        Kind::Bsod => match inc.records.iter().find_map(|r| r.code) {
            Some(c) => format!("Blue screen: {}", code_name(c)),
            None => Kind::Bsod.title().into(),
        },
        k => k.title().into(),
    }
}

fn incident_details(inc: &Incident) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut push = |l: String| {
        if !l.is_empty() && !lines.contains(&l) {
            lines.push(l);
        }
    };
    for n in &inc.notes {
        push(n.clone());
    }
    match inc.kind {
        Kind::Unexpected => push("No blue screen was recorded.".into()),
        Kind::GpuTimeout | Kind::BlackScreen | Kind::GpuDiag | Kind::VendorReport if inc.records.len() > 1 => {
            let span = (inc.end - inc.start).num_minutes();
            push(format!("{} dumps{}.", inc.records.len(), if span > 0 { format!(" over {span} min") } else { String::new() }));
        }
        _ => {}
    }
    for r in &inc.records {
        if matches!(inc.kind, Kind::Bsod | Kind::Unexpected | Kind::WheaFatal) || r.kind == Kind::LiveOther || r.detail.iter().any(|d| d.starts_with("An incomplete")) {
            for d in &r.detail {
                if !(d.starts_with("Parameters") && inc.kind.gpu_family()) {
                    push(d.clone());
                }
            }
        } else if r.kind == Kind::WheaCorrected {
            push(r.detail.join(" "));
        }
        if let Some(n) = r.noticed {
            push(format!("Windows noticed it at the next start, {}.", n.with_timezone(&Local).format("%H:%M")));
        }
    }
    if inc.records.iter().all(|r| r.detail.iter().any(|d| d.starts_with("The dump file has been deleted"))) {
        push("Known from Windows Error Reporting; the dump files are deleted.".into());
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------

/// The crashes found by the last `collect`, for Home.
#[derive(Clone, Default)]
pub struct History {
    /// Newest first: local time, what happened, whether it is red (else yellow).
    pub crashes: Vec<(NaiveDateTime, String, bool)>,
    /// How far back the logs go.
    pub since: Option<NaiveDateTime>,
}

static HISTORY: std::sync::Mutex<Option<std::sync::Arc<History>>> = std::sync::Mutex::new(None);

/// None until the crash history was read for the first time.
pub fn history() -> Option<std::sync::Arc<History>> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What counts as a crash there: reports without a visible failure do not.
fn crash_list(incidents: &[Incident], apps: &[AppCrash]) -> Vec<(NaiveDateTime, String, bool)> {
    let local = |t: DateTime<Utc>| t.with_timezone(&Local).naive_local();
    let mut out: Vec<_> = incidents
        .iter()
        .filter(|i| matches!(i.kind, Kind::Bsod | Kind::WheaFatal | Kind::Unexpected | Kind::GpuTimeout))
        .map(|i| (local(i.start), incident_title(i), i.kind.level() == Level::Bad))
        .chain(apps.iter().filter(|a| a.gpu.is_some()).map(|a| (local(a.time), format!("{} crashed in the graphics driver", a.app), false)))
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.0));
    out
}

/// How serious the crashes of one kind are today: after a quiet week red becomes yellow, after
/// a quiet month they are only history.
fn faded(level: Level, last: DateTime<Utc>, now: DateTime<Utc>) -> Level {
    match (now - last).num_days() {
        ..7 => level,
        7..30 if level == Level::Bad => Level::Warn,
        7..30 => level,
        _ => Level::Normal,
    }
}

pub fn collect() -> Vec<Section> {
    let c = collect_records();
    let incidents = group(c.records);
    let apps = app_crashes();
    let log = tuning_log::read();
    let now = Utc::now();
    let month = now - Duration::days(30);

    // Summary
    let mut sum = Section::new("Summary");
    let since = c.oldest_log.into_iter().chain(incidents.iter().map(|i| i.start)).min();
    let history = History { crashes: crash_list(&incidents, &apps), since: since.map(|t| t.with_timezone(&Local).naive_local()) };
    *HISTORY.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(history));
    if let Some(s) = since {
        sum.kv("Covered", format!("Since {} (older events have rotated out of the Windows logs)", s.with_timezone(&Local).format("%Y-%m-%d")));
    }
    let count = |k: Kind| {
        let all: Vec<&Incident> = incidents.iter().filter(|i| i.kind == k).collect();
        let recent = all.iter().filter(|i| i.start >= month).count();
        (all.len(), recent, all.first().map(|i| i.start))
    };
    for (k, label) in [
        (Kind::Bsod, "Blue screens"),
        (Kind::Unexpected, "Unexpected restarts"),
        (Kind::GpuTimeout, "GPU driver timeouts"),
        (Kind::BlackScreen, "Black-screen reports"),
        (Kind::WheaFatal, "Fatal hardware errors"),
        (Kind::WheaCorrected, "Corrected hardware errors (days)"),
    ] {
        let (n, recent, last) = count(k);
        if n == 0 {
            let lvl = if matches!(k, Kind::Bsod | Kind::Unexpected | Kind::GpuTimeout | Kind::WheaFatal) { Level::Good } else { Level::Normal };
            sum.kv_level(label, "None", lvl, None);
            continue;
        }
        let lvl = last.map_or(Level::Normal, |t| faded(k.level(), t, now));
        let last = last.map(|t| t.with_timezone(&Local).format("%Y-%m-%d").to_string()).unwrap_or_default();
        sum.kv_level(label, format!("{n} ({recent} in the last 30 days, last on {last})"), lvl, None);
    }
    let gpu_apps = apps.iter().filter(|a| a.gpu.is_some()).count();
    let gpu_apps_recent = apps.iter().filter(|a| a.gpu.is_some() && a.time >= month).count();
    sum.kv_level(
        "Program crashes",
        format!("{} ({gpu_apps} inside the graphics driver)", apps.len()),
        if gpu_apps_recent > 0 { Level::Warn } else { Level::Normal },
        None,
    );
    // Current GPU tuning next to GPU trouble.
    let gpu_trouble = incidents.iter().any(|i| i.kind == Kind::GpuTimeout && i.start >= month) || gpu_apps_recent > 0;
    let current = crate::tuning::tuners().ok().and_then(|l| l.first()?.caps().ok()?.state);
    if let Some((state, stock)) = current {
        if gpu_trouble && !stock {
            sum.kv_level(
                "GPU tuning now",
                state,
                Level::Warn,
                Some(
                    "GPU driver timeouts and crashes inside the graphics driver are typical signs of an unstable undervolt \
                     or overclock, though drivers and particular games cause them too. To find out, run at stock for a few \
                     days (AMD Software → Performance → Tuning → Reset). If the timeouts stop, the tuning was too \
                     aggressive; if they continue at stock, look at the driver version, the games involved, or power delivery."
                        .into(),
                ),
            );
        } else {
            sum.kv("GPU tuning now", state);
        }
    }

    // Incidents
    let mut inc_sec = Section::new("Incidents");
    if incidents.is_empty() {
        inc_sec.note("No crashes, unexpected restarts, GPU timeouts or hardware errors found.");
    } else {
        let mut t = Table::new(&["When", "What happened", "Codes", "Details", "GPU tuning then"]);
        for inc in incidents.iter().take(400) {
            let when = inc.start.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
            t.row(
                inc.kind.level(),
                vec![
                    if inc.approx() { format!("≈ {when}") } else { when },
                    incident_title(inc),
                    codes_text(inc),
                    incident_details(inc),
                    tuning_text(&log, inc.start),
                ],
            );
        }
        inc_sec.table = Some(t);
        inc_sec.note(
            "\"≈\" marks crashes whose exact time Windows does not know: the time shown is the last sign of life \
             (the last log entry or dump file before the restart).",
        );
    }

    // Meanings of the codes that occur.
    let mut meanings = Section::new("What the codes mean");
    let mut codes: Vec<u32> = incidents.iter().flat_map(|i| i.records.iter().filter_map(|r| r.code)).collect::<HashSet<_>>().into_iter().collect();
    codes.sort();
    for code in codes.iter().filter(|c| *c >> 28 != 0xA) {
        match code_info(*code) {
            Some((name, text)) => meanings.kv(format!("0x{code:X} {name}"), text),
            None => meanings.kv(format!("0x{code:X}"), "No description in PC Info; search Microsoft's \"Bug check code reference\" for this code."),
        };
    }
    if incidents.iter().any(|i| i.kind == Kind::VendorReport || i.records.iter().any(|r| r.kind == Kind::VendorReport)) {
        meanings.kv(
            "AMD watchdog / AMD reports",
            "Reports the AMD driver writes itself when its hang detection fires or its game-side (user-mode) part fails. They come together with GPU timeouts.",
        );
    }
    if incidents.iter().any(|i| i.kind == Kind::Unexpected) {
        meanings.kv(
            "Kernel-Power 41 (no blue screen)",
            "The PC restarted or lost power without shutting down and without a blue screen, so Windows could not record why. \
             Typical causes: an instant reboot from unstable CPU, RAM or GPU settings (overclock, undervolt, Curve Optimizer, EXPO), \
             the power supply switching off under load spikes, overheating protection, or the reset or power button.",
        );
    }
    if incidents.iter().any(|i| matches!(i.kind, Kind::WheaFatal | Kind::WheaCorrected)) {
        meanings.kv(
            "WHEA hardware errors",
            "Errors the hardware reported to Windows. Fatal ones (WHEA 18) stop the PC with BSOD 0x124. Corrected ones (WHEA 19 \
             for the CPU, 17 for PCIe) are harmless one at a time; many on the same CPU core usually mean that core's Curve \
             Optimizer offset is too aggressive, many on a PCIe device point to the link (riser, slot speed, dust).",
        );
    }

    // Program crashes
    let mut app_sec = Section::new("Program crashes");
    if apps.is_empty() {
        app_sec.note("No program crashes in the Application log.");
    } else {
        let mut t = Table::new(&["When", "Program", "Faulting module", "Exception", "Note", "GPU tuning then"]);
        for a in apps.iter().take(300) {
            let mut notes: Vec<String> = Vec::new();
            if let Some(g) = a.gpu {
                notes.push(g.into());
            }
            if a.control {
                notes.push("Inside the graphics driver's control library: a tool talking to the driver, not a GPU fault".into());
            }
            let after_tdr = incidents.iter().any(|i| {
                i.kind == Kind::GpuTimeout && a.time >= i.end - Duration::seconds(30) && a.time - i.end <= Duration::minutes(3)
            });
            if after_tdr {
                notes.push("Right after a GPU driver timeout".into());
            }
            t.row(
                if a.gpu.is_some() || after_tdr { Level::Warn } else { Level::Normal },
                vec![
                    a.time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
                    a.app.clone(),
                    a.module.clone(),
                    a.exception.clone(),
                    notes.join(". "),
                    tuning_text(&log, a.time),
                ],
            );
        }
        app_sec.table = Some(t);
    }

    // Sources and limits
    let mut src = Section::new("Where this comes from");
    src.note(
        "System and Application event logs, and the dump files in C:\\Windows\\LiveKernelReports. \
         \"GPU tuning then\" comes from PC Info's own log: it records the tuning state each time it starts \
         (and, from the Tuning stage on, every preset it applies), so events before the first record show \"Not recorded\".",
    );
    if let Some(first) = log.first().and_then(|e| e.when()) {
        src.kv("Tuning log since", first.format("%Y-%m-%d %H:%M").to_string());
    }
    if c.minidump_denied {
        src.kv_level(
            "Blue-screen minidumps",
            "Not readable without administrator rights",
            Level::Normal,
            Some("Blue screens are still listed from the event log; the minidump folder only adds ones the log no longer holds.".into()),
        );
    }
    if c.wer_repeats > 1 {
        src.kv_level(
            "Windows Error Reporting",
            format!("Re-sent the same reports about {} times each", c.wer_repeats),
            Level::Normal,
            Some("Its queue keeps retrying reports it cannot upload. Harmless; every report is counted once here. Disk Cleanup (\"Windows error reports\") empties the queue.".into()),
        );
    }

    vec![sum, inc_sec, meanings, app_sec, src]
}

#[cfg(test)]
mod fade_tests {
    use super::*;

    #[test]
    fn old_crashes_fade() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let at = |days| now - Duration::days(days);
        assert!(faded(Level::Bad, at(2), now) == Level::Bad);
        assert!(faded(Level::Bad, at(11), now) == Level::Warn);
        assert!(faded(Level::Warn, at(11), now) == Level::Warn);
        assert!(faded(Level::Bad, at(40), now) == Level::Normal);
    }
}
