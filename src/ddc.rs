//! DDC/CI: talks to monitors over the display cable with MCCS VCP codes, through dxva2.
//!
//! Every request takes 40–100 ms and the capabilities request up to a few seconds, so all
//! of it runs on one worker thread and the UI only reads the shared state.
//!
//! Safety: only the codes listed in [`CONTROLS`] are ever written. Continuous values are
//! clamped to the maximum the monitor reports; list values (input, presets) must be among
//! the values the monitor lists in its capabilities string.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::BOOL;

/// Codes PC Info reads and may write, in display order: (code, name, continuous).
pub const CONTROLS: &[(u8, &str, bool)] = &[
    (0x10, "Brightness", true),
    (0x12, "Contrast", true),
    (0x87, "Sharpness", true),
    (0x62, "Volume", true),
    (0x16, "Red gain", true),
    (0x18, "Green gain", true),
    (0x1A, "Blue gain", true),
    (0x14, "Color preset", false),
    (0xDC, "Picture mode", false),
    (0x60, "Input", false),
];

/// Read-only codes shown as information.
const INFO: &[(u8, &str)] = &[(0xC0, "Usage time"), (0xC9, "Firmware"), (0xDF, "MCCS version")];

pub const INPUT: u8 = 0x60;

#[derive(Clone, Debug)]
pub struct Control {
    pub code: u8,
    pub name: &'static str,
    pub current: u32,
    pub max: u32,
    /// The value when PC Info first read it, for "Restore".
    pub original: u32,
    /// Allowed values of a list control, from the capabilities string.
    pub values: Vec<u32>,
    pub continuous: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Probing,
    Unsupported(String),
    Ready,
}

#[derive(Clone, Debug)]
pub struct Monitor {
    /// `\\.\DISPLAY1`
    pub gdi: String,
    pub description: String,
    pub model: Option<String>,
    pub status: Status,
    pub controls: Vec<Control>,
    pub info: Vec<(String, String)>,
    pub error: Option<String>,
}

enum Cmd {
    Set { gdi: String, code: u8, value: u32 },
    Rescan,
}

pub struct Ddc {
    state: Arc<Mutex<Vec<Monitor>>>,
    tx: Sender<Cmd>,
}

impl Ddc {
    /// Starts the worker; `on_change` runs whenever the state changes (UI repaint).
    pub fn start(on_change: impl Fn() + Send + 'static) -> Self {
        let state = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = channel();
        let shared = state.clone();
        std::thread::Builder::new().name("ddc".into()).spawn(move || worker(shared, rx, on_change)).expect("spawn ddc thread");
        Ddc { state, tx }
    }

    pub fn monitor(&self, gdi: &str) -> Option<Monitor> {
        self.state.lock().unwrap().iter().find(|m| m.gdi == gdi).cloned()
    }

    pub fn set(&self, gdi: &str, code: u8, value: u32) {
        let _ = self.tx.send(Cmd::Set { gdi: gdi.to_string(), code, value });
    }

    pub fn rescan(&self) {
        let _ = self.tx.send(Cmd::Rescan);
    }
}

struct Handle {
    gdi: String,
    pm: PHYSICAL_MONITOR,
}

fn monitors() -> Vec<(HMONITOR, String)> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(h) };
        true.into()
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list.into_iter()
        .filter_map(|h| unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            GetMonitorInfoW(h, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool().then(|| {
                let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                (h, String::from_utf16_lossy(&info.szDevice[..end]))
            })
        })
        .collect()
}

fn physical(h: HMONITOR) -> Vec<PHYSICAL_MONITOR> {
    unsafe {
        let mut n = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut n).is_err() || n == 0 {
            return Vec::new();
        }
        let mut v = vec![PHYSICAL_MONITOR::default(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(h, &mut v).is_err() {
            return Vec::new();
        }
        v
    }
}

fn read(pm: &PHYSICAL_MONITOR, code: u8) -> Option<(u32, u32)> {
    let (mut cur, mut max) = (0u32, 0u32);
    let mut kind = MC_VCP_CODE_TYPE::default();
    let ok = unsafe { GetVCPFeatureAndVCPFeatureReply(pm.hPhysicalMonitor, code, Some(&mut kind), &mut cur, Some(&mut max)) };
    (ok != 0).then_some((cur, max))
}

fn caps_string(pm: &PHYSICAL_MONITOR) -> Option<String> {
    unsafe {
        let mut len = 0u32;
        if GetCapabilitiesStringLength(pm.hPhysicalMonitor, &mut len) == 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if CapabilitiesRequestAndCapabilitiesReply(pm.hPhysicalMonitor, &mut buf) == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }
}

/// Parsed capabilities: `model(...)`, `mccs_ver(...)` and the VCP list with value lists.
#[derive(Default, Debug)]
pub struct Caps {
    pub model: Option<String>,
    pub mccs: Option<String>,
    pub vcp: HashMap<u8, Vec<u32>>,
}

/// The text inside `name(` … matching `)`.
fn group<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let lower = s.to_ascii_lowercase();
    let start = lower.find(&format!("{name}("))? + name.len() + 1;
    let mut depth = 1;
    for (i, c) in s[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[start..start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn parse_caps(s: &str) -> Caps {
    let mut c = Caps { model: group(s, "model").map(|m| m.trim().to_string()), mccs: group(s, "mccs_ver").map(|m| m.trim().to_string()), ..Default::default() };
    let Some(v) = group(s, "vcp") else { return c };
    // "02 04 10 12 14(05 08 0B) 60(0F 11 12) DF" — codes may also be written without spaces.
    let b = v.as_bytes();
    let mut i = 0;
    let mut last: Option<u8> = None;
    while i < b.len() {
        match b[i] {
            b'(' => {
                let close = v[i..].find(')').map_or(b.len(), |k| i + k);
                // Values are two hex digits each, with or without spaces between them.
                let vals: Vec<u32> = v[i + 1..close]
                    .split_whitespace()
                    .flat_map(|t| t.as_bytes().chunks(2).map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>())
                    .filter_map(|x| u32::from_str_radix(&x, 16).ok())
                    .collect();
                if let Some(code) = last {
                    c.vcp.insert(code, vals);
                }
                i = close + 1;
            }
            x if x.is_ascii_hexdigit() && i + 1 < b.len() && b[i + 1].is_ascii_hexdigit() => {
                if let Ok(code) = u8::from_str_radix(&v[i..i + 2], 16) {
                    c.vcp.entry(code).or_default();
                    last = Some(code);
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    c
}

/// Reads everything PC Info shows for one physical monitor.
fn probe(gdi: &str, pm: &PHYSICAL_MONITOR) -> Monitor {
    // PHYSICAL_MONITOR is packed: copy the array out before borrowing it.
    let desc = pm.szPhysicalMonitorDescription;
    let end = desc.iter().position(|&c| c == 0).unwrap_or(desc.len());
    let mut m = Monitor {
        gdi: gdi.to_string(),
        description: String::from_utf16_lossy(&desc[..end]),
        model: None,
        status: Status::Probing,
        controls: Vec::new(),
        info: Vec::new(),
        error: None,
    };
    let caps = caps_string(pm).map(|s| parse_caps(&s));
    // Without capabilities, a monitor that still answers brightness is usable for the
    // continuous controls; list controls need the capabilities' value lists.
    let listed = |code: u8| caps.as_ref().is_none_or(|c| c.vcp.contains_key(&code));
    for &(code, name, continuous) in CONTROLS {
        if !listed(code) || (caps.is_none() && !continuous) {
            continue;
        }
        let Some((cur, max)) = read(pm, code) else { continue };
        let values = caps.as_ref().and_then(|c| c.vcp.get(&code)).cloned().unwrap_or_default();
        // A continuous code with a value list in the capabilities is really a list.
        let continuous = continuous && values.is_empty();
        if continuous && (max == 0 || max > 10_000) {
            continue;
        }
        if !continuous && values.is_empty() {
            continue;
        }
        m.controls.push(Control { code, name, current: cur, max, original: cur, values, continuous });
    }
    for &(code, name) in INFO {
        if !listed(code) || caps.is_none() {
            continue;
        }
        let Some((cur, _)) = read(pm, code) else { continue };
        let v = match code {
            0xC0 => format!("{cur} hours"),
            0xC9 | 0xDF => format!("{}.{}", (cur >> 8) & 0xFF, cur & 0xFF),
            _ => cur.to_string(),
        };
        m.info.push((name.to_string(), v));
    }
    if let Some(c) = &caps {
        m.model = c.model.clone();
        if let Some(v) = &c.mccs
            && !m.info.iter().any(|(k, _)| k == "MCCS version")
        {
            m.info.push(("MCCS version".into(), v.clone()));
        }
    }
    m.status = if m.controls.is_empty() {
        Status::Unsupported(if caps.is_some() {
            "The monitor answers DDC/CI but offers none of the controls PC Info supports.".into()
        } else {
            "The monitor does not answer DDC/CI. It may be off in the monitor's own menu (often System → DDC/CI); TVs and some adapters do not support it.".into()
        })
    } else {
        Status::Ready
    };
    m
}

fn scan(state: &Mutex<Vec<Monitor>>, on_change: &dyn Fn()) -> Vec<Handle> {
    let mut handles = Vec::new();
    for (h, gdi) in monitors() {
        for pm in physical(h) {
            handles.push(Handle { gdi: gdi.clone(), pm });
        }
    }
    *state.lock().unwrap() = handles
        .iter()
        .map(|h| Monitor { gdi: h.gdi.clone(), description: String::new(), model: None, status: Status::Probing, controls: Vec::new(), info: Vec::new(), error: None })
        .collect();
    on_change();
    for (i, h) in handles.iter().enumerate() {
        let m = probe(&h.gdi, &h.pm);
        if let Some(slot) = state.lock().unwrap().get_mut(i) {
            *slot = m;
        }
        on_change();
    }
    handles
}

fn release(handles: &[Handle]) {
    let list: Vec<PHYSICAL_MONITOR> = handles.iter().map(|h| h.pm).collect();
    if !list.is_empty() {
        unsafe {
            let _ = DestroyPhysicalMonitors(&list);
        }
    }
}

fn apply(state: &Mutex<Vec<Monitor>>, handles: &[Handle], gdi: &str, code: u8, value: u32) {
    let Some((i, h)) = handles.iter().enumerate().find(|(_, h)| h.gdi == gdi) else { return };
    // Validate against what the monitor itself reported.
    let allowed = {
        let st = state.lock().unwrap();
        st.get(i).and_then(|m| m.controls.iter().find(|c| c.code == code)).map(|c| {
            if c.continuous {
                Some(value.min(c.max))
            } else {
                c.values.iter().any(|&v| v == value).then_some(value)
            }
        })
    };
    let Some(Some(value)) = allowed else { return };
    let ok = unsafe { SetVCPFeature(h.pm.hPhysicalMonitor, code, value) } != 0;
    std::thread::sleep(Duration::from_millis(60));
    let back = read(&h.pm, code);
    let mut st = state.lock().unwrap();
    if let Some(m) = st.get_mut(i) {
        m.error = (!ok).then(|| "The monitor did not accept the last change.".to_string());
        if let (Some((cur, _)), Some(c)) = (back, m.controls.iter_mut().find(|c| c.code == code)) {
            c.current = cur;
        }
    }
}

fn worker(state: Arc<Mutex<Vec<Monitor>>>, rx: Receiver<Cmd>, on_change: impl Fn()) {
    let mut handles = scan(&state, &on_change);
    while let Ok(cmd) = rx.recv() {
        // Coalesce a burst (slider drags): keep the last value per monitor and code.
        let mut sets: Vec<(String, u8, u32)> = Vec::new();
        let mut rescan = false;
        for c in std::iter::once(cmd).chain(rx.try_iter()) {
            match c {
                Cmd::Set { gdi, code, value } => {
                    sets.retain(|(g, k, _)| !(*g == gdi && *k == code));
                    sets.push((gdi, code, value));
                }
                Cmd::Rescan => rescan = true,
            }
        }
        for (gdi, code, value) in sets {
            apply(&state, &handles, &gdi, code, value);
        }
        if rescan {
            release(&handles);
            handles = scan(&state, &on_change);
        }
        on_change();
    }
    release(&handles);
}

/// For `--dump`: probe every monitor once, synchronously.
pub fn probe_all() -> Vec<Monitor> {
    let state = Mutex::new(Vec::new());
    let handles = scan(&state, &|| {});
    release(&handles);
    state.into_inner().unwrap()
}

/// MCCS names of list values.
pub fn value_name(code: u8, v: u32) -> String {
    let low = v & 0xFF;
    let name = match code {
        INPUT => match low {
            0x01 => "VGA 1",
            0x02 => "VGA 2",
            0x03 => "DVI 1",
            0x04 => "DVI 2",
            0x05 => "Composite 1",
            0x06 => "Composite 2",
            0x07 => "S-Video 1",
            0x08 => "S-Video 2",
            0x09 => "Tuner 1",
            0x0C => "Component 1",
            0x0D => "Component 2",
            0x0F => "DisplayPort 1",
            0x10 => "DisplayPort 2",
            0x11 => "HDMI 1",
            0x12 => "HDMI 2",
            0x13 => "HDMI 3",
            0x1B => "USB-C",
            _ => "",
        },
        0x14 => match low {
            0x01 => "sRGB",
            0x02 => "Native",
            0x03 => "4000 K",
            0x04 => "5000 K",
            0x05 => "6500 K",
            0x06 => "7500 K",
            0x07 => "8200 K",
            0x08 => "9300 K",
            0x09 => "10000 K",
            0x0A => "11500 K",
            0x0B => "User 1",
            0x0C => "User 2",
            0x0D => "User 3",
            _ => "",
        },
        0xDC => match low {
            0x00 => "Standard",
            0x01 => "Productivity",
            0x02 => "Mixed",
            0x03 => "Movie",
            0x04 => "User",
            0x05 => "Games",
            0x06 => "Sports",
            0x07 => "Professional",
            0x08 => "Standard (medium power)",
            0x09 => "Standard (low power)",
            0x0A => "Demonstration",
            0xF0 => "Dynamic contrast",
            _ => "",
        },
        _ => "",
    };
    if name.is_empty() { format!("0x{low:02X}") } else { name.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_parse() {
        let c = parse_caps("(prot(monitor)type(LCD)model(Odyssey G50F)cmds(01 02 03 07 0C E3 F3)vcp(02 04 05 08 10 12 14(05 08 0B) 16 18 1A 52 60( 0F 11 12) AC AE B2 B6 C6 C8 C9 D6(01 04 05) DF)mccs_ver(2.1))");
        assert_eq!(c.model.as_deref(), Some("Odyssey G50F"));
        assert_eq!(c.mccs.as_deref(), Some("2.1"));
        assert_eq!(c.vcp.get(&0x60), Some(&vec![0x0F, 0x11, 0x12]));
        assert_eq!(c.vcp.get(&0x14), Some(&vec![0x05, 0x08, 0x0B]));
        assert!(c.vcp.get(&0x10).is_some_and(|v| v.is_empty()));
        // No spaces between codes.
        let c = parse_caps("vcp(10121460(0F11))");
        assert_eq!(c.vcp.get(&0x60), Some(&vec![0x0F, 0x11]));
        assert!(c.vcp.contains_key(&0x14));
    }
}
