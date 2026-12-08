//! The game overlay's controller: which program counts as the game, its frame statistics
//! (`pcinfo_overlay::frames`) and the sensors, handed to the overlay window
//! (`pcinfo_overlay::window`) every 250 ms by default (Settings: 100–1000 ms). The hotkey (Ctrl+Alt+O
//! by default) or the switch in the window turns it on and off. Frame tracing runs only
//! while the overlay is on.
//!
//! Kept cheap for the game: the threads run below normal priority, the window redraws only
//! when a value changed, and the variable refresh rate (asked from the GPU driver, which is
//! slow) is looked up on a thread of its own every 15 s or when the game moves to another
//! monitor.

use crate::collect::display::VrrNow;
use pcinfo_overlay::frames::{self, Frames, Stats};
use pcinfo_overlay::window::{Data, Overlay, Row, Tone};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow, GetWindowThreadProcessId};

static ON: AtomicBool = AtomicBool::new(false);
/// Layout chosen in the side panel, applied by the overlay thread.
static LAYOUT: Mutex<Option<pcinfo_overlay::window::Config>> = Mutex::new(None);
static MOVE: AtomicBool = AtomicBool::new(false);
static MOVE_APPLIED: AtomicBool = AtomicBool::new(false);

/// Corner (0 top left, 1 top right, 2 bottom left, 3 bottom right), dragged position, size.
pub fn set_layout(corner: u8, pos: Option<(f32, f32)>, scale: f32) {
    use pcinfo_overlay::window::{Config, Corner};
    let corner = match corner {
        1 => Corner::TopRight,
        2 => Corner::BottomLeft,
        3 => Corner::BottomRight,
        _ => Corner::TopLeft,
    };
    *LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Config { corner, pos, scale, ..Config::default() });
}

/// Move mode (drag the panel); turns the overlay on so there is something to drag.
pub fn set_moving(on: bool) {
    if on {
        set_on(true);
    }
    MOVE.store(on, Ordering::Relaxed);
}

pub fn moving() -> bool {
    MOVE.load(Ordering::Relaxed)
}

/// Where the user dragged the panel, once (to remember it).
pub fn take_moved() -> Option<(f32, f32)> {
    pcinfo_overlay::window::take_moved()
}
static REFRESH_MS: AtomicU32 = AtomicU32::new(250);
/// The game's monitor (GDI name) and what its driver said about VRR.
static VRR: Mutex<(String, Option<VrrNow>)> = Mutex::new((String::new(), None));

/// How often the panel refreshes (ms).
pub fn set_refresh_ms(ms: u32) {
    REFRESH_MS.store(ms.clamp(50, 5000), Ordering::Relaxed);
}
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
        set_refresh_ms(crate::ui::settings_read().overlay_refresh_ms);
        let _ = std::thread::Builder::new().name("overlay".into()).spawn(move || {
            lower_priority();
            run(sensors)
        });
        let _ = std::thread::Builder::new().name("overlay-vrr".into()).spawn(|| {
            lower_priority();
            vrr_loop()
        });
    });
}

fn set_error(e: Option<String>) {
    *ERROR.lock().unwrap_or_else(|e| e.into_inner()) = e;
}

fn lower_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// The foreground window, its process and its client size, unless it is PC Info itself.
fn foreground() -> Option<(HWND, u32, (i32, i32))> {
    unsafe {
        let w = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let mut r = RECT::default();
        let _ = GetClientRect(w, &mut r);
        Some((w, pid, (r.right - r.left, r.bottom - r.top)))
    }
}

/// The GDI name (`\\.\DISPLAY1`) of the monitor a window is on.
fn monitor_of(w: HWND) -> Option<String> {
    unsafe {
        let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi as *mut _ as *mut MONITORINFO).as_bool().then(|| {
            let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            String::from_utf16_lossy(&mi.szDevice[..n])
        })
    }
}

fn exe_name(pid: u32) -> String {
    crate::procs::image_path(pid)
        .and_then(|p| std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("process {pid}"))
}

/// Keeps `VRR` current while the overlay is on: when the game's monitor changes and every
/// 15 s (the user may switch FreeSync in the driver meanwhile).
fn vrr_loop() {
    let mut done: Option<(String, Instant)> = None;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if !is_on() {
            done = None;
            continue;
        }
        let gdi = VRR.lock().unwrap_or_else(|e| e.into_inner()).0.clone();
        if gdi.is_empty() || done.as_ref().is_some_and(|(g, at)| *g == gdi && at.elapsed() < Duration::from_secs(15)) {
            continue;
        }
        let v = crate::collect::display::vrr_of(&gdi);
        let mut slot = VRR.lock().unwrap_or_else(|e| e.into_inner());
        if slot.0 == gdi {
            slot.1 = v;
        }
        done = Some((gdi, Instant::now()));
    }
}

/// The "Sync" row: is variable refresh on for the game's monitor, and is the game's frame
/// rate inside the range where it works.
fn sync_row(v: &VrrNow, frames: Option<&Stats>) -> Row {
    let (value, tone) = match (v.supported, v.enabled) {
        (false, _) => (format!("{} not supported by this monitor", v.name), Tone::Dim),
        (true, false) => (format!("{} off (turn it on in the driver)", v.name), Tone::Warn),
        (true, true) => {
            let mut parts = vec![format!("{} on", v.name)];
            let mut tone = Tone::Good;
            if let Some((lo, hi)) = v.range {
                parts.push(format!("{lo}–{hi} Hz"));
                if let Some(f) = frames {
                    let fps = f.fps;
                    let lfc = hi >= lo * 2;
                    if fps > hi as f64 + 1.0 {
                        parts.push("above range: cap the frame rate".into());
                        tone = Tone::Warn;
                    } else if fps >= lo as f64 {
                        parts.push("working".into());
                    } else if lfc {
                        parts.push("working (LFC)".into());
                    } else {
                        parts.push("below range".into());
                        tone = Tone::Warn;
                    }
                }
            }
            (parts.join(" · "), tone)
        }
    };
    Row { tone, ..Row::new("Sync", value) }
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
    let mut names: HashMap<u32, String> = HashMap::new();
    loop {
        let wanted = HOTKEY_WANTED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(h) = wanted.filter(|h| *h != hotkey) {
            overlay.set_hotkey(&h);
            hotkey = h;
        }
        if let Some(c) = LAYOUT.lock().unwrap_or_else(|e| e.into_inner()).take() {
            overlay.set_config(c);
        }
        let mv = MOVE.load(Ordering::Relaxed) && is_on();
        if mv != MOVE_APPLIED.swap(mv, Ordering::Relaxed) {
            overlay.set_move_mode(mv);
        }
        let on = is_on();
        if !on && shown {
            overlay.show(false);
            shown = false;
        }
        // Hidden and not recording game sessions: no trace at all.
        if !on && !crate::fps_log::recording() {
            crate::fps_log::recorder().lock().unwrap_or_else(|e| e.into_inner()).stop();
            tracing = None;
            std::thread::sleep(Duration::from_millis(200));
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
        let mut frames = None;
        if let Some((hwnd, pid, size)) = foreground() {
            let is_game = game.is_some_and(|g| g.0 == pid);
            if !is_game {
                frames = tracing.as_ref().and_then(|t| t.stats(pid));
            }
            if is_game || frames.is_some() {
                game = Some((pid, size));
                // The game's monitor, for the VRR thread.
                if let Some(gdi) = monitor_of(hwnd) {
                    let mut slot = VRR.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.0 != gdi {
                        *slot = (gdi, None);
                    }
                }
            }
        }
        if frames.is_none() {
            frames = game.and_then(|(pid, _)| tracing.as_ref()?.stats(pid));
        }
        if names.len() > 64 {
            names.clear();
        }
        if let Some(t) = tracing.as_ref() {
            let snap = sensors.lock().unwrap_or_else(|e| e.into_inner()).snapshot.clone();
            let g = game.map(|(pid, _)| (pid, names.entry(pid).or_insert_with(|| exe_name(pid)).clone()));
            crate::fps_log::recorder().lock().unwrap_or_else(|e| e.into_inner()).update(g.as_ref().map(|(p, n)| (*p, n.as_str())), t, &snap);
        }
        if !on {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let mut rows = {
            let s = sensors.lock().unwrap_or_else(|e| e.into_inner());
            let mut r = rows(&s.snapshot);
            if let Some(v) = crate::sensors::limiter::verdict(&s.snapshot) {
                r.push(Row { tone: if v.warn { pcinfo_overlay::window::Tone::Warn } else { pcinfo_overlay::window::Tone::Dim }, ..Row::new("Limit", v.text) });
            }
            r
        };
        if game.is_some()
            && let Some(v) = VRR.lock().unwrap_or_else(|e| e.into_inner()).1.as_ref()
        {
            rows.push(sync_row(v, frames.as_ref()));
        }
        let footer = match game {
            Some((pid, (w, h))) => {
                let name = names.entry(pid).or_insert_with(|| exe_name(pid));
                if w > 0 { format!("{name} · {w}×{h}") } else { name.clone() }
            }
            None => format!("switch to a game ({hotkey} hides this)"),
        };
        overlay.update(Data { frames, rows, footer });
        if !shown {
            overlay.show(true);
            shown = true;
        }
        std::thread::sleep(Duration::from_millis(REFRESH_MS.load(Ordering::Relaxed) as u64));
    }
}

/// GPU (the one the tests use: the discrete one by default), CPU and RAM lines.
fn rows(snap: &[crate::sensors::Sensor]) -> Vec<Row> {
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
        out.push(Row::new("GPU", gpu.join(" · ")));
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
        out.push(Row::new("CPU", cpu.join(" · ")));
    }
    if let (Some(u), Some(t)) = (v("mem.used"), v("mem.total")) {
        out.push(Row::new("RAM", format!("{:.1} / {:.0} GB", gb(u), gb(t))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(fps: f64) -> Stats {
        Stats { fps, avg_fps: fps, low1_fps: fps, frametime_ms: 1000.0 / fps, history_ms: vec![] }
    }

    #[test]
    fn sync_row_says_whether_vrr_works() {
        let on = VrrNow { name: "FreeSync", supported: true, enabled: true, range: Some((48, 180)) };
        assert_eq!(sync_row(&on, Some(&stats(120.0))).value, "FreeSync on · 48–180 Hz · working");
        assert_eq!(sync_row(&on, Some(&stats(240.0))).tone, Tone::Warn);
        assert!(sync_row(&on, Some(&stats(30.0))).value.ends_with("(LFC)"));
        let narrow = VrrNow { range: Some((48, 75)), ..on.clone() };
        assert_eq!(sync_row(&narrow, Some(&stats(30.0))).tone, Tone::Warn);
        let off = VrrNow { enabled: false, ..on.clone() };
        assert_eq!(sync_row(&off, None).tone, Tone::Warn);
        assert_eq!(sync_row(&on, None).value, "FreeSync on · 48–180 Hz");
    }
}

#[cfg(test)]
mod hw {
    /// What the drivers say about every monitor (run with --ignored --nocapture).
    #[test]
    #[ignore]
    fn vrr_of_each_monitor() {
        for d in crate::collect::displays_win::displays() {
            println!("{} {}: {:?}", d.gdi, d.name, crate::collect::display::vrr_of(&d.gdi));
        }
    }
}
