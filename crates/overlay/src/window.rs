//! The overlay window: a small translucent panel over every other window (also over
//! borderless fullscreen games), that mouse clicks pass through and that never takes the
//! keyboard focus. It is a plain Win32 layered window on a thread of its own, drawn with
//! GDI into a 32-bit bitmap with per-pixel alpha, so it keeps working while the main window
//! is hidden in the tray and costs the game nothing but a redraw a few times a second.
//!
//! Exclusive fullscreen games own the screen: nothing can be drawn over them, there the
//! overlay is not visible (borderless / windowed is).

use crate::frames::Stats;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// What the panel shows. The main program fills it.
#[derive(Clone, Default)]
pub struct Data {
    /// The game's frame statistics, None while it shows no frames.
    pub frames: Option<Stats>,
    /// Lines below the chart: ("GPU", "62 °C · 210 W · 6.1 / 16 GB").
    pub rows: Vec<(String, String)>,
    /// The last line, dimmed: the game's process and resolution.
    pub footer: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub corner: Corner,
    /// Background opacity, 0–255 (text stays opaque).
    pub opacity: u8,
    /// 1.0 = 100 %.
    pub scale: f32,
}

impl Default for Config {
    fn default() -> Config {
        Config { corner: Corner::TopLeft, opacity: 200, scale: 1.0 }
    }
}

const WM_REDRAW: u32 = WM_APP + 1;
const WM_SHOW: u32 = WM_APP + 2;
const WM_HOTKEY_SET: u32 = WM_APP + 3;
const HOTKEY_ID: i32 = 1;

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
}

struct Shared {
    data: Mutex<Data>,
    config: Mutex<Config>,
    on_hotkey: Box<dyn Fn() + Send + Sync>,
}

static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

/// The running overlay window (hidden until [`Overlay::show`]).
pub struct Overlay {
    hwnd: Arc<AtomicIsize>,
    shared: Arc<Shared>,
}

impl Overlay {
    /// Creates the window on its own thread and registers Ctrl+Shift+O, which calls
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
                let inst = GetModuleHandleW(None).unwrap_or_default();
                let class = w!("PCInfoOverlay");
                let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
                RegisterClassW(&wc);
                let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let wnd = match CreateWindowExW(ex, class, w!("PC Info overlay"), WS_POPUP, 0, 0, 10, 10, None, None, Some(inst.into()), None) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = tx.send(Err(format!("the overlay window could not be created: {e}")));
                        return;
                    }
                };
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
        WM_HOTKEY_SET => {
            register(hwnd, &HOTKEY.lock().unwrap().clone());
            LRESULT(0)
        }
        WM_SHOW => {
            unsafe {
                let _ = ShowWindow(hwnd, if wp.0 != 0 { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if wp.0 != 0 {
                redraw(hwnd);
            }
            LRESULT(0)
        }
        WM_REDRAW => {
            if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                redraw(hwnd);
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

/// Width of `s` in pixels with font `f`.
fn measure(f: HFONT, s: &str) -> i32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, f.into());
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w, &mut size);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        size.cx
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
fn redraw(hwnd: HWND) {
    let Some(shared) = SHARED.lock().unwrap().clone() else { return };
    let data = shared.data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let cfg = *shared.config.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = paint(&data, &cfg) else { return };
    place(hwnd, &c, &cfg);
}

/// The panel as a premultiplied 32-bit bitmap.
fn paint(data: &Data, cfg: &Config) -> Option<Canvas> {
    let k = cfg.scale.clamp(0.5, 3.0);
    let s = |v: i32| (v as f32 * k).round() as i32;
    // Wide enough for the longest line.
    let width = {
        let small = font(s(13), false);
        let longest = data.rows.iter().map(|(_, v)| measure(small, v) + s(44)).chain(std::iter::once(measure(small, &data.footer))).max().unwrap_or(0);
        unsafe {
            let _ = DeleteObject(small.into());
        }
        (s(14) + longest + s(14)).max(s(280))
    };
    let row_h = s(19);
    let height = s(8 + 48 + 6 + 36 + 8) + row_h * data.rows.len() as i32 + s(22);
    let mut c = Canvas::new(width, height)?;
    c.rect(0, 0, width, height, BG);
    c.rect(0, 0, s(4), height, ACCENT);
    unsafe {
        SetBkMode(c.dc, TRANSPARENT);
    }
    let (big, small, bold) = (font(s(40), true), font(s(13), false), font(s(13), true));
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
    // Frame time chart: one bar per frame, newest on the right. The scale follows the
    // frame times (steady frames fill about half), hitches (twice the usual) are red.
    let (gx, gy, gw, gh) = (x0, s(56), width - x0 - s(10), s(36));
    c.rect(gx, gy, gw, gh, PANEL);
    if let Some(f) = &data.frames {
        let hist = &f.history_ms;
        let mut sorted = hist.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let usual = sorted.get(sorted.len() / 2).copied().unwrap_or(16.7).max(0.5);
        let top = hist.iter().copied().fold(usual * 2.0, f32::max) * 1.1;
        let n = hist.len().min(gw as usize);
        let cw = c.w;
        let px = c.px();
        for (i, &ms) in hist[hist.len() - n..].iter().enumerate() {
            let x = gx + gw - n as i32 + i as i32;
            let bar = ((ms / top) * gh as f32).round().clamp(1.0, gh as f32) as i32;
            let rgb = if ms > usual * 2.0 { BAD } else { ACCENT };
            for y in gy + gh - bar..gy + gh {
                px[(y * cw + x) as usize] = rgb;
            }
        }
    }
    // Sensor rows.
    let mut y = gy + gh + s(8);
    for (label, value) in &data.rows {
        text(c.dc, bold, x0, y, ACCENT, label);
        text(c.dc, small, x0 + s(44), y, TEXT, value);
        y += row_h;
    }
    text(c.dc, small, x0, y + s(2), DIM, &data.footer);
    unsafe {
        let _ = DeleteObject(big.into());
        let _ = DeleteObject(small.into());
        let _ = DeleteObject(bold.into());
    }
    // GDI leaves alpha at 0: give every pixel the panel's opacity (text fully opaque),
    // round the corners, and premultiply as UpdateLayeredWindow wants.
    let radius = s(8) as f32;
    let (w, h) = (width, height);
    let opacity = cfg.opacity as u32;
    let px = c.px();
    for yy in 0..h {
        for xx in 0..w {
            let i = (yy * w + xx) as usize;
            let rgb = px[i] & 0xFFFFFF;
            // Distance outside the rounded corner.
            let cx = if (xx as f32) < radius { radius - xx as f32 - 0.5 } else if xx as f32 > w as f32 - radius { xx as f32 + 0.5 - (w as f32 - radius) } else { 0.0 };
            let cy = if (yy as f32) < radius { radius - yy as f32 - 0.5 } else if yy as f32 > h as f32 - radius { yy as f32 + 0.5 - (h as f32 - radius) } else { 0.0 };
            let inside = (radius + 0.5 - (cx * cx + cy * cy).sqrt()).clamp(0.0, 1.0);
            let base = if rgb == BG || rgb == PANEL { opacity } else { 255 };
            let a = (base as f32 * inside) as u32;
            let pm = |ch: u32| (ch * a / 255) & 0xFF;
            px[i] = (a << 24) | (pm(rgb >> 16) << 16) | (pm((rgb >> 8) & 0xFF) << 8) | pm(rgb & 0xFF);
        }
    }
    Some(c)
}

fn place(hwnd: HWND, c: &Canvas, cfg: &Config) {
    let s = |v: i32| (v as f32 * cfg.scale.clamp(0.5, 3.0)).round() as i32;
    let (w, h) = (c.w, c.h);
    // Position: the chosen corner of the monitor with the foreground window.
    unsafe {
        let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let m = s(12);
        let x = match cfg.corner {
            Corner::TopLeft | Corner::BottomLeft => r.left + m,
            _ => r.right - w - m,
        };
        let y = match cfg.corner {
            Corner::TopLeft | Corner::TopRight => r.top + m,
            _ => r.bottom - h - m,
        };
        let pos = POINT { x, y };
        let size = SIZE { cx: w, cy: h };
        let src = POINT::default();
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        let _ = UpdateLayeredWindow(hwnd, None, Some(&pos), Some(&size), Some(c.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
        // Games may make themselves topmost too: stay above them.
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Saves the panel for `data` as a PNG (for checking the look without a screen capture).
pub fn save_png(data: &Data, cfg: &Config, path: &std::path::Path) -> Result<(), String> {
    let mut c = paint(data, cfg).ok_or("drawing failed")?;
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
        let mut hist: Vec<f32> = (0..240).map(|i| 6.9 + ((i * 7) % 5) as f32 * 0.3).collect();
        hist[180] = 24.0;
        let data = Data {
            frames: Some(Stats { fps: 144.0, avg_fps: 141.3, low1_fps: 98.0, frametime_ms: 6.9, history_ms: hist }),
            rows: vec![
                ("GPU".into(), "61 °C · hot 74 °C · 248 W · 97 % · 6.1 / 16 GB".into()),
                ("CPU".into(), "68 °C · 88 W · 34 %".into()),
                ("RAM".into(), "14.2 / 32 GB".into()),
            ],
            footer: "FortniteClient-Win64-Shipping.exe · 2560×1440".into(),
        };
        for h in HOTKEYS {
            assert!(parse_hotkey(h).is_some(), "{h}");
        }
        assert_eq!(parse_hotkey("Ctrl+Alt+F12").map(|x| x.1), Some(0x7B));
        let path = std::env::var("PCINFO_OVERLAY_PNG").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("pcinfo-overlay-test.png"));
        save_png(&data, &Config::default(), &path).unwrap();
        save_png(&Data { frames: None, ..data }, &Config::default(), &path.with_extension("empty.png")).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 1000);
    }
}
