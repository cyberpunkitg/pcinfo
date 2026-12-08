//! The game overlay's controller: which program counts as the game, its frame statistics
//! (`pcinfo_overlay::frames`) and the sensors, handed to the overlay window
//! (`pcinfo_overlay::window`) twice a second. The hotkey (Ctrl+Alt+O by default) or the switch in the window turns
//! it on and off. Frame tracing runs only while the overlay is on.

use pcinfo_overlay::frames::{self, Frames};
use pcinfo_overlay::window::{Data, Overlay};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow, GetWindowThreadProcessId};

static ON: AtomicBool = AtomicBool::new(false);
static ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static HOTKEY_WANTED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Switches the hotkey (the overlay thread applies it within 200 ms).
pub fn set_hotkey(name: &str) {
    *HOTKEY_WANTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_string());
}

/// False when another program holds the chosen hotkey.
pub fn hotkey_ok() -> bool {
    pcinfo_overlay::window::hotkey_ok()
}

pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Why the overlay or the frame tracing does not work, if it does not.
pub fn error() -> Option<String> {
    ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Starts the controller thread once (the window stays hidden until turned on).
pub fn start(sensors: crate::sensors::Shared) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        // PCINFO_OVERLAY=1 starts with the overlay on (for checking it).
        if std::env::var_os("PCINFO_OVERLAY").is_some() {
            set_on(true);
        }
        let _ = std::thread::Builder::new().name("overlay".into()).spawn(move || run(sensors));
    });
}

fn set_error(e: Option<String>) {
    *ERROR.lock().unwrap_or_else(|e| e.into_inner()) = e;
}

/// The foreground window's process and its client size, unless it is PC Info itself.
fn foreground() -> Option<(u32, (i32, i32))> {
    unsafe {
        let w = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let mut r = RECT::default();
        let _ = GetClientRect(w, &mut r);
        Some((pid, (r.right - r.left, r.bottom - r.top)))
    }
}

fn exe_name(pid: u32) -> String {
    crate::procs::image_path(pid)
        .and_then(|p| std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("process {pid}"))
}

fn run(sensors: crate::sensors::Shared) {
    let mut hotkey = crate::ui::settings_read().overlay_hotkey;
    let overlay = match Overlay::start(&hotkey, || set_on(!is_on())) {
        Ok(o) => o,
        Err(e) => return set_error(Some(e)),
    };
    let mut tracing: Option<Frames> = None;
    let mut shown = false;
    // The game: the last foreground program that drew frames (switching to PC Info or the
    // desktop keeps it).
    let mut game: Option<(u32, (i32, i32))> = None;
    loop {
        let wanted = HOTKEY_WANTED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(h) = wanted.filter(|h| *h != hotkey) {
            overlay.set_hotkey(&h);
            hotkey = h;
        }
        if !is_on() {
            if shown {
                overlay.show(false);
                shown = false;
                tracing = None;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        if tracing.is_none() {
            match frames::start() {
                Ok(f) => {
                    tracing = Some(f);
                    set_error(None);
                }
                Err(e) => set_error(Some(format!("frame rates are not available: {e}"))),
            }
        }
        if let Some(fg) = foreground() {
            if game.is_none_or(|g| g.0 != fg.0) && tracing.as_ref().is_some_and(|t| t.stats(fg.0).is_some()) {
                game = Some(fg);
            } else if game.is_some_and(|g| g.0 == fg.0) {
                game = Some(fg);
            }
        }
        let frames = game.and_then(|(pid, _)| tracing.as_ref()?.stats(pid));
        let snap = sensors.lock().unwrap_or_else(|e| e.into_inner()).snapshot.clone();
        let footer = match game {
            Some((pid, (w, h))) if w > 0 => format!("{} · {w}×{h}", exe_name(pid)),
            Some((pid, _)) => exe_name(pid),
            None => format!("switch to a game ({hotkey} hides this)"),
        };
        overlay.update(Data { frames, rows: rows(&snap), footer });
        if !shown {
            overlay.show(true);
            shown = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// GPU (the one the tests use: the discrete one by default), CPU and RAM lines.
fn rows(snap: &[crate::sensors::Sensor]) -> Vec<(String, String)> {
    use crate::stress::gpu::{test_gpu, test_sensors};
    let get = |suffix: &str| test_sensors(snap, suffix).next().map(|s| s.value);
    let v = |id: &str| snap.iter().find(|s| s.id == id).map(|s| s.value);
    let gb = |b: f64| b / (1u64 << 30) as f64;
    let mut out = Vec::new();
    let mut gpu = Vec::new();
    if let Some(t) = get(".temp") {
        gpu.push(format!("{t:.0} °C"));
    }
    if let Some(t) = get(".hotspot") {
        gpu.push(format!("hot {t:.0} °C"));
    }
    if let Some(p) = get(".power").or_else(|| get(".tbp")) {
        gpu.push(format!("{p:.0} W"));
    }
    if let Some(l) = get(".load").or_else(|| get(".usage")) {
        gpu.push(format!("{l:.0} %"));
    }
    if let Some(u) = get(".vram") {
        let total = test_gpu().map(|g| g.vram as f64).filter(|&t| t > 0.0);
        gpu.push(match total {
            Some(t) => format!("{:.1} / {:.0} GB", gb(u), gb(t)),
            None => format!("{:.1} GB", gb(u)),
        });
    }
    if !gpu.is_empty() {
        out.push(("GPU".to_string(), gpu.join(" · ")));
    }
    let mut cpu = Vec::new();
    if let Some(t) = v("cpu.temp") {
        cpu.push(format!("{t:.0} °C"));
    }
    if let Some(p) = v("cpu.power") {
        cpu.push(format!("{p:.0} W"));
    }
    if let Some(l) = v("cpu.load") {
        cpu.push(format!("{l:.0} %"));
    }
    if !cpu.is_empty() {
        out.push(("CPU".to_string(), cpu.join(" · ")));
    }
    if let (Some(u), Some(t)) = (v("mem.used"), v("mem.total")) {
        out.push(("RAM".to_string(), format!("{:.1} / {:.0} GB", gb(u), gb(t))));
    }
    out
}
