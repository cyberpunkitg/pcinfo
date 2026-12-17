//! What happened when PC Info closed by itself: a log for the person to send.
//!
//! - `%LOCALAPPDATA%\pcinfo\startup.log` is rewritten at every start with the steps the
//!   program got through ([`step`]); if it dies without a word, the last line says where.
//! - `%LOCALAPPDATA%\pcinfo\crash.log` gets an entry for every crash: a Rust panic (message,
//!   place in the code, thread, backtrace) or a native crash (exception code and the DLL it
//!   happened in, e.g. inside a graphics driver), with the startup steps.
//! - A message box tells the person where the log is, so a crash is never silent.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static STEPS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// One message box per process: a crash can set off more errors on other threads.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// Why wgpu lost the device the window draws with (a graphics driver update or reset),
/// from its device-lost callback.
static GPU_LOST: Mutex<Option<String>> = Mutex::new(None);
/// Set by the panic hook when the panic came from the lost device: start again instead of
/// the error box. The value: the window was hidden in the tray.
static RESTART: Mutex<Option<bool>> = Mutex::new(None);
/// At most this many restarts after a lost device within an hour; after that the error box.
const GPU_RESTARTS_PER_HOUR: u32 = 5;

/// wgpu's device-lost callback (not for the device being dropped at exit).
pub fn gpu_lost(what: String) {
    step(&format!("GPU device lost: {what}"));
    if let Ok(mut g) = GPU_LOST.lock() {
        *g = Some(what);
    }
}

/// After the window ended in a panic: whether to start again because the GPU device was
/// lost, and if so whether the window was hidden.
pub fn restart_after_gpu_loss() -> Option<bool> {
    RESTART.lock().ok()?.take()
}

/// `PCINFO_GPU_RESTARTS` = "count,first unix second" of the restarts in a row.
pub fn gpu_restarts() -> (u32, i64) {
    let now = chrono::Utc::now().timestamp();
    let v = std::env::var("PCINFO_GPU_RESTARTS").unwrap_or_default();
    let mut it = v.split(',').map(|x| x.trim().parse::<i64>().ok());
    match (it.next().flatten(), it.next().flatten()) {
        (Some(n), Some(t)) if now - t < 3600 => (n as u32, t),
        _ => (0, now),
    }
}

/// A panic that means the GPU device is gone: wgpu reported it, or egui's renderer could
/// not get a buffer from the device (what a lost device looks like to it).
fn from_lost_gpu(msg: &str) -> bool {
    GPU_LOST.try_lock().map(|g| g.is_some()).unwrap_or(false)
        || msg.contains("Failed to create staging buffer")
        || msg.to_ascii_lowercase().contains("device lost")
        || msg.to_ascii_lowercase().contains("device is lost")
}

pub fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo"))
}

pub fn crash_log() -> Option<PathBuf> {
    dir().map(|d| d.join("crash.log"))
}

fn header() -> String {
    // The program's load address turns backtrace addresses into offsets that can be looked
    // up in the build's pcinfo.pdb.
    let base = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.map(|m| m.0 as usize).unwrap_or(0);
    format!(
        "PC Info {} | {} | Windows build {} | loaded at 0x{base:X}",
        env!("CARGO_PKG_VERSION"),
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        crate::win::reg_string(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild").unwrap_or_default()
    )
}

/// Records a startup step (in memory and in startup.log, flushed at once).
pub fn step(what: &str) {
    let line = format!("{} {what}", chrono::Local::now().format("%H:%M:%S%.3f"));
    let first = {
        let mut s = STEPS.lock().unwrap_or_else(|e| e.into_inner());
        s.push(line.clone());
        s.len() == 1
    };
    // Only the window writes startup.log: a command-line run (--hwtest, --bench...) would
    // replace the log of the window's last start.
    if !GUI.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(d) = dir() else { return };
    let _ = std::fs::create_dir_all(&d);
    let p = d.join("startup.log");
    let f = if first { std::fs::File::create(&p) } else { std::fs::OpenOptions::new().append(true).open(&p) };
    if let Ok(mut f) = f {
        if first {
            let _ = writeln!(f, "{}", header());
        }
        let _ = writeln!(f, "{line}");
    }
}

/// Appends an entry to crash.log; returns its path.
pub fn write(kind: &str, text: &str) -> Option<PathBuf> {
    let p = crash_log()?;
    let _ = std::fs::create_dir_all(p.parent()?);
    let steps = STEPS.lock().map(|s| s.join("\n")).unwrap_or_default();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok()?;
    let _ = writeln!(f, "==== {} | {kind}\n{text}\n-- startup steps --\n{steps}\n", header());
    Some(p)
}

/// A modal error box. `PCINFO_NO_DIALOGS=1` skips it (for automated checks).
pub fn message_box(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_TOPMOST, MessageBoxW};
    use windows::core::HSTRING;
    if std::env::var_os("PCINFO_NO_DIALOGS").is_some() {
        return;
    }
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONERROR | MB_TOPMOST);
    }
}

fn tell(kind: &str, summary: &str, log: Option<PathBuf>) {
    if SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    let where_ = log.map(|p| format!("\n\nDetails were saved to:\n{}\n\nPlease send this file to the developer.", p.display())).unwrap_or_default();
    message_box("PC Info stopped", &format!("PC Info ran into a problem and has to close ({kind}).\n\n{summary}{where_}"));
}

/// Installs the panic hook and the native crash handler. `gui`: show a message box (not in
/// the console modes, where the error is printed).
/// The window runs (not a command-line mode).
static GUI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A report being written (`--hwtest`): a crash adds a line to it too, so the file itself
/// says that the run did not finish and why.
static REPORT: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn also_report_to(path: &std::path::Path) {
    if let Ok(mut r) = REPORT.lock() {
        *r = Some(path.to_path_buf());
    }
}

fn note_in_report(summary: &str) {
    // try_lock: never wait inside a crash handler.
    let Some(p) = REPORT.try_lock().ok().and_then(|r| r.clone()) else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(p) {
        let _ = writeln!(f, "== crashed: {summary}");
    }
}

pub fn install(gui: bool) {
    GUI.store(gui, std::sync::atomic::Ordering::Relaxed);
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".into());
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let bt = std::backtrace::Backtrace::force_capture();
        let log = write("panic", &format!("thread '{thread}' panicked at {place}:\n{msg}\n\n{bt}"));
        note_in_report(&format!("panic in thread '{thread}' at {place}: {msg}"));
        // A panic on a helper thread only ends that thread (the tab or sensor it served
        // stops updating); on the main thread the program ends.
        if gui && std::thread::current().name() == Some("main") {
            if from_lost_gpu(&msg) && gpu_restarts().0 < GPU_RESTARTS_PER_HOUR {
                // The graphics driver was updated or reset: main() starts PC Info again.
                if let Ok(mut r) = RESTART.try_lock() {
                    *r = Some(crate::tray::main_hidden());
                }
            } else {
                tell("an error in PC Info itself", &format!("{msg}\n({place})"), log);
            }
        }
        default(info);
    }));
    unsafe {
        windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(if gui { native_gui } else { native_quiet }));
    }
}

unsafe extern "system" fn native_gui(e: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let (summary, log) = native(e);
    tell("a crash", &summary, log);
    0 // EXCEPTION_CONTINUE_SEARCH: let Windows end the process and report it as usual
}

unsafe extern "system" fn native_quiet(e: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let (summary, _) = native(e);
    note_in_report(&summary);
    eprintln!("{summary}");
    0
}

/// Exception code, address and the module the address is in.
fn native(e: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> (String, Option<PathBuf>) {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
    let rec = unsafe { e.as_ref().and_then(|e| e.ExceptionRecord.as_ref()) };
    let Some(rec) = rec else { return ("unknown native exception".into(), write("native crash", "no exception record")) };
    let code = rec.ExceptionCode.0 as u32;
    let addr = rec.ExceptionAddress as usize;
    let mut module = HMODULE::default();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(addr as *const u16),
            &mut module,
        )
    }
    .is_ok();
    let (name, offset) = if ok {
        let mut buf = [0u16; 260];
        let n = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
        (String::from_utf16_lossy(&buf[..n]), addr - module.0 as usize)
    } else {
        ("unknown module".into(), addr)
    };
    let what = match code {
        0xC000_0005 => "access violation",
        0xC000_00FD => "stack overflow",
        0xC000_001D => "illegal instruction (the CPU lacks an instruction set the code used)",
        0xC000_0094 => "integer division by zero",
        0xC000_0409 => "fast fail / stack buffer overrun",
        0xE06D_7363 => "C++ exception",
        _ => "exception",
    };
    let mut detail = format!("{what} (0x{code:08X}) in {name} at +0x{offset:X}");
    if code == 0xC000_0005 && rec.NumberParameters >= 2 {
        let op = match rec.ExceptionInformation[0] {
            0 => "reading",
            1 => "writing",
            8 => "executing",
            _ => "accessing",
        };
        detail += &format!(", {op} address 0x{:X}", rec.ExceptionInformation[1]);
    }
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
    let log = write("native crash", &format!("{detail}\nthread '{thread}'"));
    (detail, log)
}
