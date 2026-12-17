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
use pcinfo_overlay::graph::{FrameGraph, Mode, Plot};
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

/// Which lines the panel shows and in what order (Settings > Game overlay > Lines).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Lines {
    /// (key, shown) in display order; keys: gpu, cpu, ram, clocks, limit, sync, time.
    pub order: Vec<(String, bool)>,
    /// GPU parts: temperature, hotspot, power, load, VRAM.
    pub gpu: [bool; 5],
    /// CPU parts: temperature, power, load.
    pub cpu: [bool; 3],
    /// Versions before the graph settings saved only "chart on/off": read once, then the
    /// graph mode replaces it (never written again).
    #[serde(skip_serializing)]
    pub chart: bool,
    /// The graph under the frame rate.
    pub graph: GraphMode,
    /// Graph size: 0 S, 1 M, 2 L.
    pub graph_size: u8,
    /// Seconds the graph shows, one of [`GRAPH_SECS`].
    pub graph_secs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphMode {
    Off,
    #[default]
    Frametime,
    Fps,
}

pub const GRAPH_MODES: [(GraphMode, &str); 3] = [(GraphMode::Off, "Off"), (GraphMode::Frametime, "Frametime"), (GraphMode::Fps, "FPS graph")];
pub const GRAPH_SIZES: [&str; 3] = ["S", "M", "L"];
/// Graph heights (pixels at 100 %) for S, M, L.
const GRAPH_HEIGHTS: [i32; 3] = [40, 64, 96];
pub const GRAPH_SECS: [u32; 3] = [5, 10, 20];
/// While a graph is shown the panel moves this often (ms): ETW delivers frames every
/// 100 ms, faster would redraw the same picture.
const GRAPH_TICK_MS: u64 = 100;

pub const LINE_KEYS: [(&str, &str); 7] = [
    ("gpu", "GPU"),
    ("cpu", "CPU"),
    ("ram", "RAM"),
    ("clocks", "Clocks (GPU core, CPU average)"),
    ("limit", "What limits the frame rate"),
    ("sync", "FreeSync / G-SYNC"),
    ("time", "Time of day"),
];
pub const GPU_PARTS: [&str; 5] = ["temperature", "hotspot", "power", "load", "VRAM"];
pub const CPU_PARTS: [&str; 3] = ["temperature", "power", "load"];

impl Default for Lines {
    fn default() -> Self {
        let on = |k: &str| !matches!(k, "clocks" | "time");
        Lines { order: LINE_KEYS.iter().map(|(k, _)| (k.to_string(), on(k))).collect(), gpu: [true; 5], cpu: [true; 3], chart: true, graph: GraphMode::Frametime, graph_size: 0, graph_secs: 10 }
    }
}

impl Lines {
    /// Keys missing from a saved list (added in a later version) go to the end, hidden.
    pub fn complete(mut self) -> Self {
        if !self.chart {
            self.graph = GraphMode::Off;
            self.chart = true;
        }
        self.graph_size = self.graph_size.min(2);
        if !GRAPH_SECS.contains(&self.graph_secs) {
            self.graph_secs = 10;
        }
        self.order.retain(|(k, _)| LINE_KEYS.iter().any(|(x, _)| x == k));
        for (k, _) in LINE_KEYS {
            if !self.order.iter().any(|(x, _)| x == k) {
                self.order.push((k.to_string(), false));
            }
        }
        self
    }
}

static LINES: Mutex<Option<Lines>> = Mutex::new(None);

pub fn set_lines(l: Lines) {
    *LINES.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
}
static MOVE: AtomicBool = AtomicBool::new(false);
static MOVE_APPLIED: AtomicBool = AtomicBool::new(false);

/// Corner (0 top left, 1 top right, 2 bottom left, 3 bottom right), dragged position, size.
pub fn set_layout(corner: u8, pos: Option<(f32, f32)>, scale: f32, accent: egui::Color32) {
    use pcinfo_overlay::window::{Config, Corner};
    let corner = match corner {
        1 => Corner::TopRight,
        2 => Corner::BottomLeft,
        3 => Corner::BottomRight,
        _ => Corner::TopLeft,
    };
    let accent = (accent.r() as u32) << 16 | (accent.g() as u32) << 8 | accent.b() as u32;
    *LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Config { corner, pos, scale, accent, ..Config::default() });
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
/// The game's monitor's refresh rate in mHz (0 = not known yet), for the graph's target line.
static REFRESH_MHZ: AtomicU32 = AtomicU32::new(0);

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

/// Turns the overlay on or off as the user asked (button, checkbox, hotkey) and remembers
/// it for the next start.
pub fn switch(on: bool) {
    set_on(on);
    let s = crate::ui::settings_read();
    if s.overlay_on != on {
        crate::ui::settings_write(&s);
    }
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
        let hz = crate::collect::display::refresh_hz_of(&gdi).unwrap_or(0.0);
        let mut slot = VRR.lock().unwrap_or_else(|e| e.into_inner());
        if slot.0 == gdi {
            slot.1 = v;
            REFRESH_MHZ.store((hz * 1000.0).round() as u32, Ordering::Relaxed);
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
    let overlay = match Overlay::start(&hotkey, || switch(!is_on())) {
        Ok(o) => o,
        Err(e) => return set_error(Some(e)),
    };
    let mut tracing: Option<Frames> = None;
    let mut shown = false;
    // The game: the last foreground program that drew frames (switching to PC Info or the
    // desktop keeps it).
    let mut game: Option<(u32, (i32, i32))> = None;
    let mut names: HashMap<u32, String> = HashMap::new();
    // The graph's frame history (made once) and its settings as of the last full update.
    let mut history = FrameGraph::new();
    let mut graph_cfg = (GraphMode::Off, 0u8, 10u32);
    // When the numbers and rows are due again; in between only the graph moves.
    let mut next_full = Instant::now();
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
        let refresh = Duration::from_millis(REFRESH_MS.load(Ordering::Relaxed) as u64);
        if on && Instant::now() < next_full {
            // A graph-only tick.
            overlay.update_graph(plot(&mut history, tracing.as_ref(), game.map(|g| g.0), graph_cfg));
            std::thread::sleep(Duration::from_millis(GRAPH_TICK_MS).min(next_full.saturating_duration_since(Instant::now())));
            continue;
        }
        next_full = Instant::now() + refresh;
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
                        REFRESH_MHZ.store(0, Ordering::Relaxed);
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
        let lines = LINES.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
        graph_cfg = (lines.graph, lines.graph_size, lines.graph_secs);
        let rows = {
            let s = sensors.lock().unwrap_or_else(|e| e.into_inner());
            let mut parts = rows(&s.snapshot, &lines);
            if let Some(v) = crate::sensors::limiter::verdict(&s.snapshot) {
                parts.push(("limit", Row { tone: if v.warn { pcinfo_overlay::window::Tone::Warn } else { pcinfo_overlay::window::Tone::Dim }, ..Row::new("Limit", v.text) }));
            }
            if game.is_some()
                && let Some(v) = VRR.lock().unwrap_or_else(|e| e.into_inner()).1.as_ref()
            {
                parts.push(("sync", sync_row(v, frames.as_ref())));
            }
            parts.push(("time", Row::new("Time", chrono::Local::now().format("%H:%M").to_string())));
            lines.order.iter().filter(|(_, on)| *on).filter_map(|(k, _)| parts.iter().find(|(p, _)| p == k).map(|(_, r)| r.clone())).collect::<Vec<_>>()
        };
        let footer = match game {
            Some((pid, (w, h))) => {
                let name = names.entry(pid).or_insert_with(|| exe_name(pid));
                if w > 0 { format!("{name} · {w}×{h}") } else { name.clone() }
            }
            None => format!("switch to a game ({hotkey} hides this)"),
        };
        let graph = plot(&mut history, tracing.as_ref(), game.map(|g| g.0), graph_cfg);
        overlay.update(Data { frames, rows, footer, graph });
        if !shown {
            overlay.show(true);
            shown = true;
        }
        let pause = if graph_cfg.0 == GraphMode::Off { refresh } else { Duration::from_millis(GRAPH_TICK_MS).min(refresh) };
        std::thread::sleep(pause);
    }
}

/// The graph for the game `pid` with `(mode, size, seconds)`: takes the presents that came
/// since the last call into `history` (no allocation) and lays out the window. None when the
/// graph is off; an empty graph while there are no frames, so the panel keeps its size.
fn plot(history: &mut FrameGraph, tracing: Option<&Frames>, pid: Option<u32>, (mode, size, secs): (GraphMode, u8, u32)) -> Option<Plot> {
    let mode = match mode {
        GraphMode::Off => return None,
        GraphMode::Frametime => Mode::Frametime,
        GraphMode::Fps => Mode::Fps,
    };
    let height = GRAPH_HEIGHTS[size.min(2) as usize];
    let (Some(t), Some(pid)) = (tracing, pid) else { return Some(Plot::empty(mode, height)) };
    if history.pid() != pid {
        history.reset(pid);
    }
    let freq = t.each_present_after(pid, history.last_tick(), |tick| history.push(tick));
    let hz = REFRESH_MHZ.load(Ordering::Relaxed) as f64 / 1000.0;
    Some(history.plot(t.now_ticks(), freq, secs as f64, mode, (hz > 0.0).then_some(hz), height).unwrap_or_else(|| Plot::empty(mode, height)))
}

/// GPU (the one the tests use: the discrete one by default), CPU, RAM and clock lines,
/// each with the parts chosen in `lines`.
fn rows(snap: &[crate::sensors::Sensor], lines: &Lines) -> Vec<(&'static str, Row)> {
    use crate::stress::gpu::{test_gpu, test_sensors};
    let get = |suffix: &str| test_sensors(snap, suffix).next().map(|s| s.value);
    let v = |id: &str| snap.iter().find(|s| s.id == id).map(|s| s.value);
    let gb = |b: f64| b / (1u64 << 30) as f64;
    let mut out = Vec::new();
    let mut gpu = Vec::new();
    let [g_temp, g_hot, g_power, g_load, g_vram] = lines.gpu;
    let [c_temp, c_power, c_load] = lines.cpu;
    if let Some(t) = get(".temp").filter(|_| g_temp) {
        gpu.push(format!("{t:.0} °C"));
    }
    if let Some(t) = get(".hotspot").filter(|_| g_hot) {
        gpu.push(format!("hot {t:.0} °C"));
    }
    if let Some(p) = get(".power").or_else(|| get(".tbp")).filter(|_| g_power) {
        gpu.push(format!("{p:.0} W"));
    }
    if let Some(l) = get(".load").or_else(|| get(".usage")).filter(|_| g_load) {
        gpu.push(format!("{l:.0} %"));
    }
    if let Some(u) = get(".vram").filter(|_| g_vram) {
        let total = test_gpu().map(|g| g.vram as f64).filter(|&t| t > 0.0);
        gpu.push(match total {
            Some(t) => format!("{:.1} / {:.0} GB", gb(u), gb(t)),
            None => format!("{:.1} GB", gb(u)),
        });
    }
    if !gpu.is_empty() {
        out.push(("gpu", Row::new("GPU", gpu.join(" · "))));
    }
    let mut cpu = Vec::new();
    if let Some(t) = v("cpu.temp").filter(|_| c_temp) {
        cpu.push(format!("{t:.0} °C"));
    }
    if let Some(p) = v("cpu.power").filter(|_| c_power) {
        cpu.push(format!("{p:.0} W"));
    }
    if let Some(l) = v("cpu.load").filter(|_| c_load) {
        cpu.push(format!("{l:.0} %"));
    }
    if !cpu.is_empty() {
        out.push(("cpu", Row::new("CPU", cpu.join(" · "))));
    }
    if let (Some(u), Some(t)) = (v("mem.used"), v("mem.total")) {
        out.push(("ram", Row::new("RAM", format!("{:.1} / {:.0} GB", gb(u), gb(t)))));
    }
    let mut clocks = Vec::new();
    if let Some(c) = get(".clock") {
        clocks.push(format!("GPU {c:.0} MHz"));
    }
    if let Some(c) = v("cpu.clock.avg") {
        clocks.push(format!("CPU {:.2} GHz", c / 1000.0));
    }
    if !clocks.is_empty() {
        out.push(("clocks", Row::new("Clock", clocks.join(" · "))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(fps: f64) -> Stats {
        Stats { fps, avg_fps: fps, low1_fps: fps, frametime_ms: 1000.0 / fps }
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
