//! Notification-area (tray) icon: shows CPU/GPU temperature in its tooltip, brings the
//! window back on click, and lets PC Info keep running in the background (USB log, GPU
//! tuning crash protection) when "Close to tray" is on.
//!
//! The icon lives on its own thread with a hidden window that receives the icon's mouse
//! messages and a 2-second timer for the tooltip. The main window is shown and hidden
//! directly with ShowWindow; eframe runs no frames while it is hidden, which is why the
//! tooltip is refreshed here and not from the UI code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const WM_TRAY: u32 = WM_APP + 1;
const TIP_TIMER: usize = 1;
const ID_OPEN: usize = 1;
const ID_EXIT: usize = 2;

/// Set when the user chose Exit, so the close request is not turned into "hide".
pub static QUITTING: AtomicBool = AtomicBool::new(false);

static TRAY_HWND: OnceLock<isize> = OnceLock::new();
static ON_EXIT: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static TIP: OnceLock<Box<dyn Fn() -> String + Send + Sync>> = OnceLock::new();

/// 32×32 icon: a blue rounded square with a white pulse line (also the window icon).
pub fn icon_rgba() -> (Vec<u8>, u32) {
    let n = 32usize;
    let mut px = vec![0u8; n * n * 4];
    let line = |x: usize| -> usize {
        match x {
            0..=8 => 20,
            9..=12 => 20 - (x - 8) * 3,
            13..=16 => 8 + (x - 12) * 4,
            17..=19 => 24 - (x - 16) * 3,
            _ => 15,
        }
    };
    for y in 0..n {
        for x in 0..n {
            let i = (y * n + x) * 4;
            // Rounded corners (radius 6).
            let (dx, dy) = (x.min(n - 1 - x) as i32, y.min(n - 1 - y) as i32);
            let corner = dx < 6 && dy < 6 && (6 - dx).pow(2) + (6 - dy).pow(2) > 36;
            if corner {
                continue;
            }
            let (mut r, mut g, mut b) = (0x2f, 0x6f, 0xe0);
            let ly = line(x.clamp(3, 28));
            if (3..=28).contains(&x) && (y as i32 - ly as i32).abs() <= 1 {
                (r, g, b) = (0xff, 0xff, 0xff);
            }
            px[i..i + 4].copy_from_slice(&[r, g, b, 0xff]);
        }
    }
    (px, n as u32)
}

fn make_icon() -> HICON {
    let (rgba, n) = icon_rgba();
    // CreateIcon wants BGRA colour bits and an AND mask (all zero: use the alpha channel).
    let bgra: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let and = vec![0u8; (n * n / 8) as usize];
    unsafe {
        let inst = GetModuleHandleW(None).ok().map(|h| windows::Win32::Foundation::HINSTANCE(h.0));
        CreateIcon(inst, n as i32, n as i32, 1, 32, and.as_ptr(), bgra.as_ptr()).unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}

/// Top-level "PC Info" windows (hidden ones included) with their process ids.
fn pcinfo_windows() -> Vec<(HWND, u32)> {
    let mut out = Vec::new();
    let mut h = unsafe { FindWindowExW(None, None, PCWSTR::null(), w!("PC Info")) }.ok();
    while let Some(w) = h {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
        out.push((w, pid));
        h = unsafe { FindWindowExW(None, Some(w), PCWSTR::null(), w!("PC Info")) }.ok();
    }
    out
}

/// The main PC Info window of this process.
fn main_window() -> Option<HWND> {
    let me = std::process::id();
    pcinfo_windows().into_iter().find(|&(_, pid)| pid == me).map(|(w, _)| w)
}

fn bring_back(w: HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
    unsafe {
        let _ = ShowWindow(w, SW_SHOW);
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        let _ = SetForegroundWindow(w);
        if GetForegroundWindow() == w {
            return;
        }
        // Windows gives the focus only to a program the user has just used, which is not the
        // case when a macro key starts PC Info again. An empty mouse event (no movement, no
        // button) makes this process the last one with input.
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(w);
        if GetForegroundWindow() != w {
            // Still refused (a program with administrator rights in front of a copy without
            // them): at least put the window above the others.
            for after in [HWND_TOPMOST, HWND_NOTOPMOST] {
                let _ = SetWindowPos(w, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

/// Shows the main window in front, from the tray or minimised. False if there is none (yet).
pub fn show_main() -> bool {
    let w = main_window();
    if let Some(w) = w {
        bring_back(w);
    }
    w.is_some()
}

/// Set when PC Info was started again while this copy ran: the window is wanted.
static WANTED: AtomicBool = AtomicBool::new(false);

/// PC Info was started again (`single`): shows the window, waiting for it if this copy is
/// still starting.
pub fn show_when_ready() {
    WANTED.store(true, Ordering::Relaxed);
    while !QUITTING.load(Ordering::Relaxed) && !show_main() {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// `--tray`: hides the window after the first frames, unless it was asked for meanwhile.
pub fn hide_at_start() {
    if !WANTED.load(Ordering::Relaxed) {
        hide_main();
    }
}

/// If a PC Info up to 0.1.23 is running hidden in the tray, shows it and returns true (so
/// this copy can exit instead of adding a second icon). Newer ones are found by `single`;
/// those old ones do not hold its mutex. A visible old copy is left alone.
pub fn show_other_instance() -> bool {
    let me = std::process::id();
    for (w, pid) in pcinfo_windows() {
        if pid != me && !unsafe { IsWindowVisible(w) }.as_bool() {
            // Windows only lets the foreground process hand focus to another one.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
            }
            bring_back(w);
            // An elevated copy ignores a copy without rights (Windows UIPI): then this
            // copy goes on, asks for rights itself and tries again from there.
            if unsafe { IsWindowVisible(w) }.as_bool() {
                return true;
            }
        }
    }
    false
}

/// What `replace_older_instance` did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Older {
    None,
    Closed,
    /// It has administrator rights and this copy does not.
    Left,
}

/// When a copy started before this exe was built waits hidden in the tray (an older build,
/// e.g. after an update), closes it so this one takes over instead of showing the old one.
/// Its tray icon is removed first (WM_CLOSE to the tray window), then the process ends.
pub fn replace_older_instance() -> Older {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let Some(built) = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok()?.modified().ok()) else { return Older::None };
    let me = std::process::id();
    let started = |pid: u32| -> Option<std::time::SystemTime> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
            let _ = CloseHandle(h);
            ok.then_some(())?;
            // FILETIME: 100 ns since 1601.
            let t = ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) / 10;
            let unix = t.checked_sub(11_644_473_600_000_000)?;
            Some(std::time::UNIX_EPOCH + std::time::Duration::from_micros(unix))
        }
    };
    let mut found = Older::None;
    for (w, pid) in pcinfo_windows() {
        if pid == me || unsafe { IsWindowVisible(w) }.as_bool() || !started(pid).is_some_and(|t| t < built) {
            continue;
        }
        unsafe {
            let mut h = FindWindowExW(None, None, PCWSTR::null(), w!("PC Info tray")).ok();
            while let Some(t) = h {
                let mut p = 0u32;
                GetWindowThreadProcessId(t, Some(&mut p));
                if p == pid {
                    let _ = PostMessageW(Some(t), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                h = FindWindowExW(None, Some(t), PCWSTR::null(), w!("PC Info tray")).ok();
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
        found = if crate::procs::terminate(pid).is_ok() { Older::Closed } else { Older::Left };
    }
    found
}

/// The window is in the tray or minimised, so drawing it would be for nobody.
pub fn main_hidden() -> bool {
    main_window().is_some_and(|w| unsafe { !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() })
}

pub fn hide_main() {
    if let Some(w) = main_window() {
        unsafe {
            let _ = ShowWindow(w, SW_HIDE);
        }
    }
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

fn set_tip(d: &mut NOTIFYICONDATAW, text: &str) {
    let w: Vec<u16> = text.encode_utf16().take(d.szTip.len() - 1).collect();
    d.szTip = [0; 128];
    d.szTip[..w.len()].copy_from_slice(&w);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = (lp.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                let _ = show_main();
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                unsafe {
                    let menu = CreatePopupMenu().unwrap_or_default();
                    let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Open PC Info"));
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Exit"));
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    // Needed so the menu closes when clicking elsewhere.
                    let _ = SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd, None);
                    let _ = DestroyMenu(menu);
                    match cmd.0 as usize {
                        ID_OPEN => {
                            let _ = show_main();
                        }
                        ID_EXIT => {
                            QUITTING.store(true, Ordering::Relaxed);
                            let _ = show_main();
                            if let Some(f) = ON_EXIT.get() {
                                f();
                            }
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIP_TIMER => {
            if let Some(f) = TIP.get() {
                let mut d = nid(hwnd);
                d.uFlags = NIF_TIP;
                set_tip(&mut d, &f());
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let d = nid(hwnd);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &d);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Adds the tray icon (once). `on_exit` is called when the user picks Exit; `tip` gives
/// the tooltip text (at most 127 characters) and is called every 2 seconds.
pub fn start(on_exit: impl Fn() + Send + Sync + 'static, tip: impl Fn() -> String + Send + Sync + 'static) {
    if TRAY_HWND.get().is_some() || ON_EXIT.set(Box::new(on_exit)).is_err() {
        return;
    }
    let _ = TIP.set(Box::new(tip));
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(|| unsafe {
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let class = HSTRING::from("PCInfoTray");
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
            RegisterClassW(&wc);
            let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), w!("PC Info tray"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(inst.into()), None) else {
                return;
            };
            let _ = TRAY_HWND.set(hwnd.0 as isize);
            let mut d = nid(hwnd);
            d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            d.uCallbackMessage = WM_TRAY;
            d.hIcon = make_icon();
            set_tip(&mut d, "PC Info");
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
            SetTimer(Some(hwnd), TIP_TIMER, 2000, None);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("spawn tray thread");
}

/// A Windows notification from the tray icon (alerts). Nothing happens without the icon.
pub fn notify(title: &str, text: &str) {
    let Some(&h) = TRAY_HWND.get() else { return };
    let mut d = nid(HWND(h as _));
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_WARNING;
    let t: Vec<u16> = title.encode_utf16().take(d.szInfoTitle.len() - 1).collect();
    d.szInfoTitle[..t.len()].copy_from_slice(&t);
    let b: Vec<u16> = text.encode_utf16().take(d.szInfo.len() - 1).collect();
    d.szInfo[..b.len()].copy_from_slice(&b);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

/// Removes the icon now (on exit; works from any thread, so no ghost icon is left).
pub fn stop() {
    if let Some(&h) = TRAY_HWND.get() {
        let d = nid(HWND(h as _));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
        }
    }
}
