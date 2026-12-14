//! The overlay window: a small translucent panel over every other window (also over
//! borderless fullscreen games), that mouse clicks pass through and that never takes the
//! keyboard focus. It is a plain Win32 window on a thread of its own, drawn with GDI into a
//! 32-bit bitmap with per-pixel alpha and shown through a swap chain (see `surface`: the
//! classic way cost games frames), so it keeps working while the main window is hidden in
//! the tray.
//!
//! Exclusive fullscreen games own the screen: nothing can be drawn over them, there the
//! overlay is not visible (borderless / windowed is).

use crate::frames::Stats;
use crate::graph::{COLS, Mode, Plot};
use crate::surface::Surface;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// How a row's value is coloured.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tone {
    #[default]
    Normal,
    Good,
    Warn,
    Dim,
}

/// One line below the chart: ("GPU", "62 °C · 210 W · 6.1 / 16 GB").
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

impl Row {
    pub fn new(label: &str, value: String) -> Row {
        Row { label: label.to_string(), value, tone: Tone::Normal }
    }
}

/// What the panel shows. The main program fills it.
#[derive(Clone, Default, PartialEq)]
pub struct Data {
    /// The game's frame statistics, None while it shows no frames.
    pub frames: Option<Stats>,
    /// Lines below the chart.
    pub rows: Vec<Row>,
    /// The last line, dimmed: the game's process and resolution.
    pub footer: String,
    /// The frame time / frame rate graph, None when turned off.
    pub graph: Option<Plot>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub corner: Corner,
    /// Background opacity, 0–255 (text stays opaque).
    pub opacity: u8,
    /// 1.0 = 100 %.
    pub scale: f32,
    /// A place the user dragged the panel to, instead of the corner: the share (0-1) of the
    /// free room left and above it on the monitor, so it stays put across resolutions.
    pub pos: Option<(f32, f32)>,
    /// The colour of the side bar, labels and chart bars (0xRRGGBB).
    pub accent: u32,
}

impl Default for Config {
    fn default() -> Config {
        Config { corner: Corner::TopLeft, opacity: 200, scale: 1.0, pos: None, accent: ACCENT }
    }
}

/// While true the panel takes the mouse and can be dragged.
static MOVING: AtomicBool = AtomicBool::new(false);
/// Where the user dropped the panel last (taken by the app to remember it).
static MOVED: Mutex<Option<(f32, f32)>> = Mutex::new(None);

/// The position from the last drag, once.
pub fn take_moved() -> Option<(f32, f32)> {
    MOVED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

const WM_REDRAW: u32 = WM_APP + 1;
const WM_SHOW: u32 = WM_APP + 2;
const WM_HOTKEY_SET: u32 = WM_APP + 3;
const WM_MOVEMODE: u32 = WM_APP + 4;
const HOTKEY_ID: i32 = 1;
const HOTKEY_TIMER: usize = 1;

/// Hotkeys to choose from. Ctrl+Shift+O is AMD Software's own overlay, Alt+Z NVIDIA's,
/// Win+Alt+R / Win+G the Xbox Game Bar: none of these are offered.
pub const HOTKEYS: [&str; 5] = ["Ctrl+Alt+O", "Ctrl+Alt+F12", "Ctrl+Shift+F12", "Alt+Shift+O", "Ctrl+Alt+P"];

/// (modifiers, virtual key) for one of [`HOTKEYS`].
fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut key = None;
    for part in s.split('+') {
        match part {
            "Ctrl" => mods |= MOD_CONTROL,
            "Alt" => mods |= MOD_ALT,
            "Shift" => mods |= MOD_SHIFT,
            k if k.len() == 1 => key = Some(k.as_bytes()[0].to_ascii_uppercase() as u32),
            k if k.starts_with('F') => key = k[1..].parse::<u32>().ok().filter(|n| (1..=24).contains(n)).map(|n| 0x70 + n - 1),
            _ => return None,
        }
    }
    Some((mods, key?))
}

/// Whether the current hotkey could be registered (another program may hold it).
static HOTKEY_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HOTKEY: Mutex<String> = Mutex::new(String::new());

pub fn hotkey_ok() -> bool {
    HOTKEY_OK.load(Ordering::Relaxed)
}

fn register(hwnd: HWND, name: &str) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
    }
    let ok = parse_hotkey(name).is_some_and(|(m, k)| unsafe { RegisterHotKey(Some(hwnd), HOTKEY_ID, m, k) }.is_ok());
    HOTKEY_OK.store(ok, Ordering::Relaxed);
    // Taken, often by an older copy of PC Info that is still closing: try again until it is
    // free, or the hotkey would stay dead until the next start.
    unsafe {
        if ok {
            let _ = KillTimer(Some(hwnd), HOTKEY_TIMER);
        } else {
            SetTimer(Some(hwnd), HOTKEY_TIMER, 2000, None);
        }
    }
}

struct Shared {
    data: Mutex<Data>,
    config: Mutex<Config>,
    on_hotkey: Box<dyn Fn() + Send + Sync>,
}

static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

/// `PCINFO_OVERLAY_CLASSIC=1` draws with UpdateLayeredWindow, to compare the two.
fn classic() -> bool {
    static C: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *C.get_or_init(|| std::env::var_os("PCINFO_OVERLAY_CLASSIC").is_some())
}

/// The running overlay window (hidden until [`Overlay::show`]).
pub struct Overlay {
    hwnd: Arc<AtomicIsize>,
    shared: Arc<Shared>,
}

impl Overlay {
    /// Creates the window on its own thread and registers `hotkey`, which calls
    /// `on_hotkey` (from the overlay thread). Returns once the window exists.
    pub fn start(hotkey: &str, on_hotkey: impl Fn() + Send + Sync + 'static) -> Result<Overlay, String> {
        *HOTKEY.lock().unwrap() = hotkey.to_string();
        let shared = Arc::new(Shared { data: Mutex::new(Data::default()), config: Mutex::new(Config::default()), on_hotkey: Box::new(on_hotkey) });
        *SHARED.lock().unwrap() = Some(shared.clone());
        let hwnd = Arc::new(AtomicIsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let h = hwnd.clone();
        std::thread::Builder::new()
            .name("overlay-window".into())
            .spawn(move || unsafe {
                use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                let inst = GetModuleHandleW(None).unwrap_or_default();
                let class = w!("PCInfoOverlay");
                let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
                RegisterClassW(&wc);
                let mut ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                if !classic() {
                    ex |= WS_EX_NOREDIRECTIONBITMAP;
                }
                let wnd = match CreateWindowExW(ex, class, w!("PC Info overlay"), WS_POPUP, 0, 0, 10, 10, None, None, Some(inst.into()), None) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = tx.send(Err(format!("the overlay window could not be created: {e}")));
                        return;
                    }
                };
                if !classic() {
                    // Layered only so that clicks pass through; the picture has its own alpha.
                    let _ = SetLayeredWindowAttributes(wnd, COLORREF(0), 255, LWA_ALPHA);
                }
                h.store(wnd.0 as isize, Ordering::SeqCst);
                register(wnd, &HOTKEY.lock().unwrap().clone());
                let _ = tx.send(Ok(()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())??;
        Ok(Overlay { hwnd, shared })
    }

    fn post(&self, msg: u32, w: usize) {
        let h = HWND(self.hwnd.load(Ordering::SeqCst) as *mut _);
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(w), LPARAM(0));
        }
    }

    /// Changes the hotkey (one of [`HOTKEYS`]); see [`hotkey_ok`] for the result.
    pub fn set_hotkey(&self, name: &str) {
        *HOTKEY.lock().unwrap() = name.to_string();
        self.post(WM_HOTKEY_SET, 0);
    }

    pub fn show(&self, on: bool) {
        self.post(WM_SHOW, on as usize);
    }

    /// New values; the panel redraws.
    pub fn update(&self, data: Data) {
        *self.shared.data.lock().unwrap_or_else(|e| e.into_inner()) = data;
        self.post(WM_REDRAW, 0);
    }

    /// Move mode: the panel stops letting clicks through and can be dragged with the mouse.
    pub fn set_move_mode(&self, on: bool) {
        self.post(WM_MOVEMODE, on as usize);
    }

    /// A new graph only (between the slower updates of the numbers); redraws if it moved.
    pub fn update_graph(&self, g: Option<Plot>) {
        let mut d = self.shared.data.lock().unwrap_or_else(|e| e.into_inner());
        if d.graph != g {
            d.graph = g;
            drop(d);
            self.post(WM_REDRAW, 0);
        }
    }

    pub fn set_config(&self, c: Config) {
        *self.shared.config.lock().unwrap_or_else(|e| e.into_inner()) = c;
        self.post(WM_REDRAW, 0);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wp.0 as i32 == HOTKEY_ID => {
            if let Some(s) = SHARED.lock().unwrap().clone() {
                (s.on_hotkey)();
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == HOTKEY_TIMER => {
            register(hwnd, &HOTKEY.lock().unwrap().clone());
            LRESULT(0)
        }
        WM_HOTKEY_SET => {
            register(hwnd, &HOTKEY.lock().unwrap().clone());
            LRESULT(0)
        }
        WM_SHOW => {
            unsafe {
                let _ = ShowWindow(hwnd, if wp.0 != 0 { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if wp.0 != 0 {
                // Shown again: draw even if the values did not change.
                LAST.with(|l| *l.borrow_mut() = None);
                redraw(hwnd);
            } else {
                // Hidden, the panel holds on to nothing on the GPU.
                SURFACE.with(|s| *s.borrow_mut() = None);
            }
            LRESULT(0)
        }
        WM_REDRAW => {
            if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_MOVEMODE => {
            let on = wp.0 != 0;
            MOVING.store(on, Ordering::SeqCst);
            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let t = WS_EX_TRANSPARENT.0 as isize;
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if on { ex & !t } else { ex | t });
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            LAST.with(|l| *l.borrow_mut() = None);
            redraw(hwnd);
            LRESULT(0)
        }
        // In move mode the whole panel is a title bar: Windows drags it.
        WM_NCHITTEST if MOVING.load(Ordering::SeqCst) => LRESULT(HTCAPTION as isize),
        WM_EXITSIZEMOVE => {
            unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(mon, &mut mi);
                let m = mi.rcMonitor;
                let share = |pos: i32, lo: i32, room: i32| if room > 0 { ((pos - lo) as f32 / room as f32).clamp(0.0, 1.0) } else { 0.0 };
                let p = (share(r.left, m.left, (m.right - m.left) - (r.right - r.left)), share(r.top, m.top, (m.bottom - m.top) - (r.bottom - r.top)));
                if let Some(s) = SHARED.lock().unwrap().clone() {
                    s.config.lock().unwrap_or_else(|e| e.into_inner()).pos = Some(p);
                }
                *MOVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

// Colours (0x00RRGGBB).
const BG: u32 = 0x12141a;
const PANEL: u32 = 0x1d2029;
const ACCENT: u32 = 0x29c7ac;
const TEXT: u32 = 0xe8eaf0;
const DIM: u32 = 0x8a90a0;
const GOOD: u32 = 0x5ad17a;
const WARN: u32 = 0xf0c24a;
const BAD: u32 = 0xf05a5a;

fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

fn fps_color(fps: f64) -> u32 {
    if fps >= 60.0 {
        GOOD
    } else if fps >= 30.0 {
        WARN
    } else {
        BAD
    }
}

/// A 32-bit top-down bitmap selected into a memory DC.
struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Canvas> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(dc, bmp.into());
            Some(Canvas { dc, bmp, old, bits: bits as *mut u32, w, h })
        }
    }

    fn px(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        let (cw, ch) = (self.w, self.h);
        let px = self.px();
        for yy in y.max(0)..(y + h).min(ch) {
            for xx in x.max(0)..(x + w).min(cw) {
                px[(yy * cw + xx) as usize] = rgb;
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The three fonts of one scale and a memory DC for measuring text, kept between redraws.
struct Fonts {
    scale: f32,
    big: HFONT,
    small: HFONT,
    bold: HFONT,
    dc: HDC,
}

impl Fonts {
    fn new(k: f32) -> Fonts {
        let s = |v: i32| (v as f32 * k).round() as i32;
        Fonts { scale: k, big: font(s(40), true), small: font(s(13), false), bold: font(s(13), true), dc: unsafe { CreateCompatibleDC(None) } }
    }

    /// Width of `s` in pixels with font `f`.
    fn measure(&self, f: HFONT, s: &str) -> i32 {
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let old = SelectObject(self.dc, f.into());
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(self.dc, &w, &mut size);
            SelectObject(self.dc, old);
            size.cx
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.big.into());
            let _ = DeleteObject(self.small.into());
            let _ = DeleteObject(self.bold.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static FONTS: std::cell::RefCell<Option<Fonts>> = const { std::cell::RefCell::new(None) };
    /// The bitmap of the last redraw, reused while the panel keeps its size.
    static CANVAS: std::cell::RefCell<Option<Canvas>> = const { std::cell::RefCell::new(None) };
    /// Where the bitmap is shown, while the panel is visible.
    static SURFACE: std::cell::RefCell<Option<Surface>> = const { std::cell::RefCell::new(None) };
    /// What was drawn last and where, to skip redraws that would change nothing.
    static LAST: std::cell::RefCell<Option<(Data, Config, isize)>> = const { std::cell::RefCell::new(None) };
    /// When the window last re-asserted being topmost.
    static TOPMOST_AT: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with this thread's fonts for scale `k`.
fn with_fonts<R>(k: f32, f: impl FnOnce(&Fonts) -> R) -> R {
    FONTS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.as_ref().is_none_or(|x| x.scale != k) {
            *cell = Some(Fonts::new(k));
        }
        f(cell.as_ref().unwrap())
    })
}

fn font(px: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            w!("Segoe UI"),
        )
    }
}

fn text(dc: HDC, f: HFONT, x: i32, y: i32, rgb: u32, s: &str) -> i32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let old = SelectObject(dc, f.into());
        SetTextColor(dc, colorref(rgb));
        let _ = TextOutW(dc, x, y, &w);
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w, &mut size);
        SelectObject(dc, old);
        size.cx
    }
}

/// Draws the panel and puts it in its corner of the screen the foreground window is on.
/// Nothing happens when neither the values, the settings nor the monitor changed.
fn redraw(hwnd: HWND) {
    let Some(shared) = SHARED.lock().unwrap().clone() else { return };
    let mut data = shared.data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if MOVING.load(Ordering::SeqCst) {
        data.footer = "Drag this panel · press Done in PC Info".into();
    }
    let cfg = *shared.config.lock().unwrap_or_else(|e| e.into_inner());
    let mon = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
    let key = (data, cfg, mon.0 as isize);
    let same = LAST.with(|l| l.borrow().as_ref() == Some(&key));
    if same {
        keep_topmost(hwnd, false);
        return;
    }
    let shown = CANVAS.with(|cell| {
        let mut cell = cell.borrow_mut();
        paint(&key.0, &cfg, &mut cell) && place(hwnd, cell.as_mut().unwrap(), &cfg, mon)
    });
    // Not shown (the graphics driver restarts): the next update tries again.
    LAST.with(|l| *l.borrow_mut() = shown.then_some(key));
}

/// Games may make themselves topmost too: stay above them (every couple of seconds is
/// enough, `now` forces it).
fn keep_topmost(hwnd: HWND, now: bool) {
    let due = TOPMOST_AT.with(|t| now || t.get().is_none_or(|at| at.elapsed().as_secs_f32() >= 2.0));
    if due {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        TOPMOST_AT.with(|t| t.set(Some(std::time::Instant::now())));
    }
}

fn tone_color(t: Tone) -> u32 {
    match t {
        Tone::Normal => TEXT,
        Tone::Good => GOOD,
        Tone::Warn => WARN,
        Tone::Dim => DIM,
    }
}

/// Draws the panel into `canvas` (reused when the size is the same) as a premultiplied
/// 32-bit bitmap. False if no bitmap could be made.
fn paint(data: &Data, cfg: &Config, canvas: &mut Option<Canvas>) -> bool {
    let k = cfg.scale.clamp(0.5, 3.0);
    with_fonts(k, |f| paint_with(data, cfg, f, canvas))
}

fn paint_with(data: &Data, cfg: &Config, fonts: &Fonts, canvas: &mut Option<Canvas>) -> bool {
    let k = fonts.scale;
    let s = |v: i32| (v as f32 * k).round() as i32;
    let (big, small, bold) = (fonts.big, fonts.small, fonts.bold);
    // Wide enough for the longest line.
    let width = {
        let longest = data.rows.iter().map(|r| fonts.measure(small, &r.value) + s(44)).chain(std::iter::once(fonts.measure(small, &data.footer))).max().unwrap_or(0);
        (s(14) + longest + s(14)).max(s(280))
    };
    let row_h = s(19);
    let chart_h = data.graph.as_ref().map_or(0, |g| s(g.height + 8));
    let height = s(8 + 48 + 6) + chart_h + row_h * data.rows.len() as i32 + s(22);
    let accent = cfg.accent;
    if canvas.as_ref().is_none_or(|c| c.w != width || c.h != height) {
        *canvas = None;
        *canvas = Canvas::new(width, height);
    }
    let Some(c) = canvas.as_mut() else { return false };
    c.rect(0, 0, width, height, BG);
    c.rect(0, 0, s(4), height, accent);
    unsafe {
        SetBkMode(c.dc, TRANSPARENT);
    }
    let x0 = s(14);
    // Frame rate, large, coloured by how smooth it is; the details to its right.
    match &data.frames {
        Some(f) => {
            let wfps = text(c.dc, big, x0, s(2), fps_color(f.fps), &format!("{:.0}", f.fps));
            text(c.dc, bold, x0 + wfps + s(4), s(30), DIM, "FPS");
            let xr = s(150);
            for (i, (label, value, rgb)) in [
                ("avg", format!("{:.0}", f.avg_fps), TEXT),
                ("1% low", format!("{:.0}", f.low1_fps), fps_color(f.low1_fps)),
                ("frame", format!("{:.1} ms", f.frametime_ms), TEXT),
            ]
            .into_iter()
            .enumerate()
            {
                let y = s(6) + i as i32 * s(15);
                text(c.dc, small, xr, y, DIM, label);
                text(c.dc, bold, xr + s(52), y, rgb, &value);
            }
        }
        None => {
            text(c.dc, big, x0, s(2), DIM, "—");
            text(c.dc, small, s(60), s(14), DIM, "waiting for the game's frames");
        }
    }
    let gy = s(56);
    let gh = data.graph.as_ref().map_or(0, |g| s(g.height));
    if let Some(g) = &data.graph {
        draw_graph(c, fonts, g, accent, (x0, gy, width - x0 - s(10), gh));
    }
    // Sensor rows.
    let mut y = if data.graph.is_none() { gy } else { gy + gh + s(8) };
    for r in &data.rows {
        text(c.dc, bold, x0, y, accent, &r.label);
        text(c.dc, small, x0 + s(44), y, tone_color(r.tone), &r.value);
        y += row_h;
    }
    text(c.dc, small, x0, y + s(2), DIM, &data.footer);
    // Let GDI finish its drawing before the pixels are touched directly.
    unsafe {
        let _ = GdiFlush();
    }
    // GDI leaves alpha at 0: give every pixel the panel's opacity (text fully opaque),
    // round the corners, and premultiply as UpdateLayeredWindow wants.
    let radius = s(8) as f32;
    let (w, h) = (width, height);
    let opacity = cfg.opacity as u32;
    let px = c.px();
    let pm = |rgb: u32, a: u32| {
        let ch = |v: u32| (v * a / 255) & 0xFF;
        (a << 24) | (ch(rgb >> 16) << 16) | (ch((rgb >> 8) & 0xFF) << 8) | ch(rgb & 0xFF)
    };
    // The background colours become the same pixel every time: compute it once.
    let (bg, panel) = (pm(BG, opacity), pm(PANEL, opacity));
    let r = radius.ceil() as i32;
    for yy in 0..h {
        let corner_row = yy < r || yy >= h - r;
        for xx in 0..w {
            let i = (yy * w + xx) as usize;
            let rgb = px[i] & 0xFFFFFF;
            let inside = if corner_row && (xx < r || xx >= w - r) {
                // Distance outside the rounded corner.
                let cx = if (xx as f32) < radius { radius - xx as f32 - 0.5 } else if xx as f32 > w as f32 - radius { xx as f32 + 0.5 - (w as f32 - radius) } else { 0.0 };
                let cy = if (yy as f32) < radius { radius - yy as f32 - 0.5 } else if yy as f32 > h as f32 - radius { yy as f32 + 0.5 - (h as f32 - radius) } else { 0.0 };
                (radius + 0.5 - (cx * cx + cy * cy).sqrt()).clamp(0.0, 1.0)
            } else {
                1.0
            };
            px[i] = if inside >= 1.0 && rgb == BG {
                bg
            } else if inside >= 1.0 && rgb == PANEL {
                panel
            } else {
                let base = if rgb == BG || rgb == PANEL { opacity } else { 255 };
                pm(rgb, (base as f32 * inside) as u32)
            };
        }
    }
    true
}

/// The graph in `(x, y, w, h)`: the curve on the left, the now / min / max labels on the
/// right. The curve is one polyline over the columns that have frames, and stutters one
/// polypolyline drawn over it in red: two GDI calls, whatever the window length.
fn draw_graph(c: &mut Canvas, fonts: &Fonts, g: &Plot, accent: u32, (x, y, w, h): (i32, i32, i32, i32)) {
    let k = fonts.scale;
    let s = |v: i32| (v as f32 * k).round() as i32;
    let label_w = s(60);
    let gw = (w - label_w - s(6)).max(COLS as i32 / 4);
    c.rect(x, y, gw, h, PANEL);
    let top = g.top.max(1e-3);
    let ypos = |v: f32| y + h - 1 - ((v / top).clamp(0.0, 1.0) * (h - 1) as f32).round() as i32;
    let xpos = |i: usize| x + (i as i32 * (gw - 1)) / (COLS as i32 - 1);
    // Target: a dotted line at the monitor's refresh rate, if it fits the scale.
    if let Some(t) = g.target.filter(|&t| t > 0.0 && t < top) {
        let ty = ypos(t);
        let (cw, rgb) = (c.w, GOOD);
        let px = c.px();
        for xx in (x..x + gw).filter(|xx| (xx - x) % 6 < 3) {
            px[(ty * cw + xx) as usize] = rgb;
        }
    }
    // The columns with frames are one run (frames cover the time between them).
    let first = g.cols.iter().position(|&v| v >= 0.0);
    let last = g.cols.iter().rposition(|&v| v >= 0.0);
    if let (Some(a), Some(b)) = (first, last) {
        let mut pts = [POINT::default(); COLS];
        for i in a..=b {
            pts[i] = POINT { x: xpos(i), y: ypos(g.cols[i].max(0.0)) };
        }
        let width = ((1.5 * k).round() as i32).max(1);
        unsafe {
            let pen = CreatePen(PS_SOLID, width, colorref(accent));
            let old = SelectObject(c.dc, pen.into());
            let _ = Polyline(c.dc, &pts[a..=b]);
            // Each run of stutter columns, with one point either side so it joins the curve.
            let mut runs = [POINT::default(); COLS * 2];
            let mut counts = [0u32; COLS];
            let (mut n_pts, mut n_runs) = (0usize, 0usize);
            let mut i = a;
            while i <= b {
                if !g.stutter[i] {
                    i += 1;
                    continue;
                }
                let start = i.saturating_sub(1).max(a);
                while i <= b && g.stutter[i] {
                    i += 1;
                }
                let end = i.min(b);
                for p in &pts[start..=end] {
                    runs[n_pts] = *p;
                    n_pts += 1;
                }
                counts[n_runs] = (end - start + 1) as u32;
                n_runs += 1;
            }
            if n_runs > 0 {
                let red = CreatePen(PS_SOLID, width + 1, colorref(BAD));
                SelectObject(c.dc, red.into());
                let _ = PolyPolyline(c.dc, runs.as_ptr(), &counts[..n_runs]);
                SelectObject(c.dc, pen.into());
                let _ = DeleteObject(red.into());
            }
            SelectObject(c.dc, old);
            let _ = DeleteObject(pen.into());
        }
    }
    // Labels: now (large), lowest and highest in the window.
    let lx = x + gw + s(6);
    let (fmt, unit): (fn(f32) -> String, &str) = match g.mode {
        Mode::Frametime => (|v| format!("{v:.1}"), "ms"),
        Mode::Fps => (|v| format!("{v:.0}"), "fps"),
    };
    let step = (h / 3).max(s(13));
    match g.now {
        Some(now) => {
            text(c.dc, fonts.bold, lx, y, TEXT, &format!("{} {unit}", fmt(now)));
            // The worse end gets red when it is a stutter: the max frame time, the min frame rate.
            let (lo_rgb, hi_rgb) = match (g.mode, g.worst_stutter) {
                (Mode::Frametime, true) => (DIM, BAD),
                (Mode::Fps, true) => (BAD, DIM),
                _ => (DIM, DIM),
            };
            text(c.dc, fonts.small, lx, y + step, lo_rgb, &format!("min {}", fmt(g.min)));
            text(c.dc, fonts.small, lx, y + 2 * step, hi_rgb, &format!("max {}", fmt(g.max)));
        }
        None => {
            text(c.dc, fonts.bold, lx, y, DIM, &format!("— {unit}"));
        }
    }
}

/// Puts the bitmap on the screen, in its place. False when that did not work.
fn place(hwnd: HWND, c: &mut Canvas, cfg: &Config, mon: HMONITOR) -> bool {
    let s = |v: i32| (v as f32 * cfg.scale.clamp(0.5, 3.0)).round() as i32;
    let (w, h) = (c.w, c.h);
    // Position: the chosen corner of the monitor with the foreground window.
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let m = s(12);
        let (x, y) = match cfg.pos {
            Some((fx, fy)) => (r.left + ((r.right - r.left - w).max(0) as f32 * fx).round() as i32, r.top + ((r.bottom - r.top - h).max(0) as f32 * fy).round() as i32),
            None => (
                match cfg.corner {
                    Corner::TopLeft | Corner::BottomLeft => r.left + m,
                    _ => r.right - w - m,
                },
                match cfg.corner {
                    Corner::TopLeft | Corner::TopRight => r.top + m,
                    _ => r.bottom - h - m,
                },
            ),
        };
        let pos = POINT { x, y };
        // While being dragged the panel stays where the mouse put it.
        let moving = MOVING.load(Ordering::SeqCst) && IsWindowVisible(hwnd).as_bool();
        if !classic() {
            let mut at = RECT::default();
            let _ = GetWindowRect(hwnd, &mut at);
            let stay = moving || (at.left, at.top) == (x, y);
            if !stay || (at.right - at.left, at.bottom - at.top) != (w, h) {
                let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | if stay { SWP_NOMOVE } else { SET_WINDOW_POS_FLAGS(0) });
            }
            let ok = show(hwnd, c);
            keep_topmost(hwnd, false);
            return ok;
        }
        let size = SIZE { cx: w, cy: h };
        let src = POINT::default();
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        let _ = UpdateLayeredWindow(hwnd, None, if moving { None } else { Some(&pos) }, Some(&size), Some(c.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
    }
    keep_topmost(hwnd, false);
    true
}

/// Shows the bitmap through the swap chain, made when it is first needed and again after the
/// graphics driver took it away.
fn show(hwnd: HWND, c: &mut Canvas) -> bool {
    let (w, h) = (c.w, c.h);
    SURFACE.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_none() {
            *s = Surface::new(hwnd, (w, h)).ok();
        }
        let ok = s.as_mut().is_some_and(|s| s.show(c.px(), w, h).is_ok());
        if !ok {
            *s = None;
        }
        ok
    })
}

/// Saves the panel for `data` as a PNG (for checking the look without a screen capture).
pub fn save_png(data: &Data, cfg: &Config, path: &std::path::Path) -> Result<(), String> {
    let mut canvas = None;
    if !paint(data, cfg, &mut canvas) {
        return Err("drawing failed".into());
    }
    let mut c = canvas.unwrap();
    let (w, h) = (c.w as u32, c.h as u32);
    // Un-premultiply onto a dark grey backdrop so the translucency shows.
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            let p = c.px()[(y * w + x) as usize];
            let a = p >> 24;
            let back = 0x40u32;
            let ch = |v: u32| (v + back * (255 - a) / 255).min(255) as u8;
            raw.extend_from_slice(&[ch((p >> 16) & 0xFF), ch((p >> 8) & 0xFF), ch(p & 0xFF), 255]);
        }
    }
    std::fs::write(path, png(w, h, &raw)).map_err(|e| e.to_string())
}

/// A minimal PNG writer (RGBA, deflate "stored" blocks, no compression).
fn png(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
    }
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws a sample panel; with PCINFO_OVERLAY_PNG=<file> it is kept for a look.
    #[test]
    fn paints_a_sample_panel() {
        let (mut g, end) = crate::graph::tests::sample(144.0, 12.0, 8.0, 40.0);
        let now = end + 2_000_000;
        let plot = g.plot(now, 10_000_000.0, 10.0, Mode::Frametime, Some(144.0), 64);
        let data = Data {
            frames: Some(Stats { fps: 144.0, avg_fps: 141.3, low1_fps: 98.0, frametime_ms: 6.9 }),
            rows: vec![
                Row::new("GPU", "61 °C · hot 74 °C · 248 W · 97 % · 6.1 / 16 GB".into()),
                Row::new("CPU", "68 °C · 88 W · 34 %".into()),
                Row::new("RAM", "14.2 / 32 GB".into()),
                Row { tone: Tone::Good, ..Row::new("Sync", "FreeSync on · 48–180 Hz · in range".into()) },
            ],
            footer: "FortniteClient-Win64-Shipping.exe · 2560×1440".into(),
            graph: plot,
        };
        for h in HOTKEYS {
            assert!(parse_hotkey(h).is_some(), "{h}");
        }
        assert_eq!(parse_hotkey("Ctrl+Alt+F12").map(|x| x.1), Some(0x7B));
        let path = std::env::var("PCINFO_OVERLAY_PNG").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("pcinfo-overlay-test.png"));
        save_png(&data, &Config::default(), &path).unwrap();
        let fps = Data { graph: g.plot(now, 10_000_000.0, 10.0, Mode::Fps, Some(144.0), 40), ..data.clone() };
        save_png(&fps, &Config::default(), &path.with_extension("fps.png")).unwrap();
        save_png(&Data { frames: None, graph: Some(Plot::empty(Mode::Frametime, 40)), ..data }, &Config::default(), &path.with_extension("empty.png")).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 1000);
    }
}
