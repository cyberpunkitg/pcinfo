//! Display tab: one section per active monitor, merged from Windows (QueryDisplayConfig,
//! DXGI, per-monitor DPI), the monitor's EDID and the GPU vendor's driver (each GPU's
//! provider; AMD: real DisplayPort link, pixel format, FreeSync). DDC/CI controls are drawn
//! by the UI on top of this.

use super::displays_win::{self, WinDisplay};
use super::edid::{self, Edid};
use crate::providers::gpu::DriverDisplay;
use crate::model::{Level, Section};
use std::collections::HashMap;
use windows::Win32::Foundation::LUID;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::core::{BOOL, Interface};

/// The row whose value names the Windows display (`\\.\DISPLAY1`); the UI finds the
/// monitor's DDC/CI controls through it.
pub const OUTPUT_KEY: &str = "Windows display";

struct Monitor {
    primary: bool,
    scale: Option<u32>,
}

/// GDI name → primary flag and scaling (%), from the monitors Windows has.
fn monitors() -> HashMap<String, Monitor> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        list.push(h);
        true.into()
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    let mut out = HashMap::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
        // Per-monitor DPI is only reported to threads that are per-monitor aware.
        let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        for h in list {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(h, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
                continue;
            }
            let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let gdi = String::from_utf16_lossy(&info.szDevice[..end]);
            let (mut x, mut y) = (0u32, 0u32);
            let scale = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y).ok().map(|_| (x * 100 + 48) / 96);
            out.insert(gdi, Monitor { primary: info.monitorInfo.dwFlags & 1 != 0, scale });
        }
        if !old.is_invalid() {
            SetThreadDpiAwarenessContext(old);
        }
    }
    out
}

struct Output {
    bits: u32,
    hdr10_space: bool,
    min_nits: f32,
    max_nits: f32,
    full_frame_nits: f32,
}

/// GDI name → what DXGI reports for the output (Windows' own HDR luminance values).
fn dxgi_outputs() -> HashMap<String, Output> {
    let mut out = HashMap::new();
    let _gfx = crate::win::gfx_lock();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                j += 1;
                let Ok(o6) = o.cast::<IDXGIOutput6>() else { continue };
                let Ok(d) = o6.GetDesc1() else { continue };
                let end = d.DeviceName.iter().position(|&c| c == 0).unwrap_or(d.DeviceName.len());
                out.insert(
                    String::from_utf16_lossy(&d.DeviceName[..end]),
                    Output {
                        bits: d.BitsPerColor,
                        // DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                        hdr10_space: d.ColorSpace.0 == 12,
                        min_nits: d.MinLuminance,
                        max_nits: d.MaxLuminance,
                        full_frame_nits: d.MaxFullFrameLuminance,
                    },
                );
            }
        }
    }
    out
}

/// Windows' "Variable refresh rate" switch (Settings → Display → Graphics), if set.
fn windows_vrr() -> Option<bool> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let s = crate::win::reg_string_in(HKEY_CURRENT_USER, r"Software\Microsoft\DirectX\UserGpuPreferences", "DirectXUserGlobalSettings")?;
    let v = s.split(';').find_map(|kv| kv.strip_prefix("VRROptimizeEnable="))?;
    Some(v.trim() == "1")
}

fn encoding_name(e: i32) -> &'static str {
    match e {
        1 => "YCbCr 4:4:4",
        2 => "YCbCr 4:2:2",
        3 => "YCbCr 4:2:0",
        4 => "Intensity",
        _ => "RGB",
    }
}

fn dp_version(gbps: f64) -> &'static str {
    match gbps {
        g if g >= 10.0 => "DisplayPort 2.1",
        g if g >= 8.0 => "DisplayPort 1.3 / 1.4",
        g if g >= 5.0 => "DisplayPort 1.2",
        _ => "DisplayPort 1.1",
    }
}

fn hz(v: f64) -> String {
    if (v - v.round()).abs() < 0.01 { format!("{v:.0} Hz") } else { format!("{v:.2} Hz") }
}

/// Bits per pixel on the wire for this depth and encoding.
fn bits_per_pixel(bpc: u32, encoding: i32) -> f64 {
    let bpc = if bpc == 0 { 8 } else { bpc } as f64;
    match encoding {
        2 => bpc * 2.0,
        3 => bpc * 1.5,
        _ => bpc * 3.0,
    }
}

/// The driver's facts for a Windows display: the same name on the same GPU, else the same
/// name on any GPU; each entry is used once (two identical monitors).
fn driver_for<'a>(drivers: &'a [(LUID, DriverDisplay)], d: &WinDisplay, used: &mut [bool]) -> Option<&'a DriverDisplay> {
    let same_gpu = |l: &LUID| l.LowPart == d.adapter.LowPart && l.HighPart == d.adapter.HighPart;
    let i = (0..drivers.len())
        .find(|&i| !used[i] && same_gpu(&drivers[i].0) && drivers[i].1.name == d.name)
        .or_else(|| (0..drivers.len()).find(|&i| !used[i] && drivers[i].1.name == d.name))?;
    used[i] = true;
    Some(&drivers[i].1)
}

pub fn collect() -> Vec<Section> {
    let wins = displays_win::displays();
    if wins.is_empty() {
        let mut s = Section::new("Displays");
        s.note("Windows reports no active display.");
        return vec![s];
    }
    let adapters = crate::win::adapters();
    let mons = monitors();
    let outs = dxgi_outputs();
    let drivers: Vec<(LUID, DriverDisplay)> = crate::providers::gpu::all()
        .iter()
        .flat_map(|p| {
            let luid = p.gpu().luid;
            p.displays().into_iter().map(move |x| (luid, x))
        })
        .collect();
    let vrr_setting = windows_vrr();
    let mut used = vec![false; drivers.len()];
    let mut list: Vec<&WinDisplay> = wins.iter().collect();
    // Primary first, then left to right.
    list.sort_by_key(|d| (!mons.get(&d.gdi).is_some_and(|m| m.primary), d.position.0, d.position.1));
    list.into_iter()
        .map(|d| {
            let e = displays_win::edid(&d.device_path).and_then(|raw| edid::parse(&raw).map(|e| (e, raw)));
            let a = driver_for(&drivers, d, &mut used);
            let adapter = adapters.iter().find(|x| x.luid.LowPart == d.adapter.LowPart && x.luid.HighPart == d.adapter.HighPart).map(|x| x.name.as_str());
            monitor_section(d, e.as_ref(), a, adapter, mons.get(&d.gdi), outs.get(&d.gdi), vrr_setting)
        })
        .collect()
}

fn monitor_section(
    d: &WinDisplay,
    e: Option<&(Edid, Vec<u8>)>,
    a: Option<&DriverDisplay>,
    adapter: Option<&str>,
    mon: Option<&Monitor>,
    out: Option<&Output>,
    vrr_setting: Option<bool>,
) -> Section {
    let edid = e.map(|(x, _)| x);
    let title = match (d.name.is_empty(), edid.and_then(|x| x.name.clone())) {
        (false, _) => d.name.clone(),
        (true, Some(n)) => n,
        _ => "Display".into(),
    };
    let mut s = Section::new(title);
    let primary = mon.is_some_and(|m| m.primary);
    s.kv(OUTPUT_KEY, if primary { format!("{} · primary", d.gdi) } else { d.gdi.clone() });
    s.kv("Connected to", match adapter {
        Some(g) => format!("{g} · {}", d.connection),
        None => d.connection.to_string(),
    });

    // Resolution against the panel's native one.
    let native = edid.and_then(|x| x.preferred()).map(|t| (t.h, t.v));
    let (w, h) = d.desktop;
    if w > 0 {
        match native {
            Some((nw, nh)) if (nw, nh) != (w, h) && d.rotation % 180 == 0 => s.kv_level(
                "Resolution",
                format!("{w} × {h} (native {nw} × {nh})"),
                Level::Warn,
                Some("The desktop runs below the panel's native resolution, so the picture is scaled and softer. Settings → Display → Display resolution.".into()),
            ),
            Some(_) => s.kv_level("Resolution", format!("{w} × {h} (native)"), Level::Good, None),
            None => s.kv("Resolution", format!("{w} × {h}")),
        };
    }

    // Refresh rate against the highest one the monitor offers.
    let now_hz = d.signal.as_ref().map(|x| x.v_hz).filter(|&v| v > 0.0).unwrap_or(d.refresh_hz);
    let max_hz = edid.and_then(|x| x.max_refresh());
    match max_hz {
        Some(m) if now_hz > 0.0 && now_hz + 1.5 < m => s.kv_level(
            "Refresh rate",
            format!("{} (monitor goes up to {})", hz(now_hz), hz(m)),
            Level::Warn,
            Some("Windows runs this monitor below its highest refresh rate. Settings → Display → Advanced display → Choose a refresh rate. If the higher rate is missing there, the cable or port may not carry it.".into()),
        ),
        _ if now_hz > 0.0 => s.kv("Refresh rate", hz(now_hz)),
        _ => &mut s,
    };

    let bpc = if d.bits_per_channel > 0 { d.bits_per_channel } else { out.map_or(0, |o| o.bits) };
    let limited = a.and_then(|x| x.pixel_format.as_ref()).filter(|p| p.limited_rgb);
    let mut color = if bpc > 0 { format!("{bpc}-bit {}", encoding_name(d.encoding)) } else { encoding_name(d.encoding).to_string() };
    if limited.is_some() {
        color.push_str(", limited range");
    }
    if let Some(p) = limited.filter(|_| d.connection != "HDMI") {
        s.kv_level(
            "Color",
            color,
            Level::Warn,
            Some(format!("Limited RGB range on a PC monitor turns blacks grey and whites dull. {}", p.fix)),
        );
    } else {
        s.kv("Color", color);
    }
    s.kv(
        "HDR",
        match (d.hdr_supported, d.hdr_enabled) {
            (_, true) => "On".to_string(),
            (true, false) => "Supported, off".to_string(),
            _ => "Not supported".to_string(),
        },
    );

    // VRR summary.
    let drv_vrr = a.and_then(|x| x.vrr.as_ref());
    let (range, range_src) = vrr_range(edid, drv_vrr.is_some_and(|v| v.supported));
    let mut vrr = Vec::new();
    vrr.extend(drv_vrr.map(|v| match (v.supported, v.enabled) {
        (true, true) => format!("{} on", v.name),
        (true, false) => format!("{} supported, off", v.name),
        _ => format!("{} not supported", v.name),
    }));
    if let Some((lo, hi)) = range {
        vrr.push(format!("{lo}–{hi} Hz"));
        if hi >= lo * 2 {
            vrr.push("LFC".into());
        }
    }
    if !vrr.is_empty() {
        let off = drv_vrr.filter(|v| v.supported && !v.enabled);
        let level = if off.is_some() { Level::Warn } else { Level::Normal };
        let hint = off.map(|v| format!("The monitor can do {} but it is off. {}", v.name, v.how_to_enable));
        s.kv_level("Variable refresh rate", vrr.join(" · "), level, hint);
    }
    if let Some(sc) = mon.and_then(|m| m.scale) {
        s.kv("Scaling", format!("{sc} %"));
    }

    let (conn, link) = connection(d, edid, a, bpc);
    if let Some((v, level, hint)) = link {
        // Before the HDR row: keep the connection facts together at the top.
        let at = s.rows.iter().position(|r| r.key == "HDR").unwrap_or(s.rows.len());
        s.rows.insert(at, crate::model::Row { key: "Link".into(), value: v, hint, level });
    }
    s.child(conn);
    s.child(color_hdr(d, edid, a, out, bpc));
    s.child(vrr_section(edid, a, range, range_src, vrr_setting));
    s.child(mode_details(d, a));
    if let Some((x, raw)) = e {
        s.child(edid_section(x));
        let mut r = Section::new("Raw EDID");
        r.collapsed = true;
        for (i, chunk) in raw.chunks(16).enumerate() {
            r.kv(format!("{:04X}", i * 16), chunk.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
        }
        s.child(r);
    } else {
        s.note("Windows has no EDID for this monitor, so model details and limits are missing.");
    }
    s
}

/// Variable refresh rate of one monitor right now, for the game overlay.
#[derive(Clone, Debug)]
pub struct VrrNow {
    /// "FreeSync", "G-SYNC".
    pub name: &'static str,
    pub supported: bool,
    pub enabled: bool,
    /// The refresh range VRR works in (from the EDID), if known.
    pub range: Option<(u32, u32)>,
}

/// VRR of the monitor Windows calls `gdi` (`\\.\DISPLAY1`), as its GPU's driver reports it.
/// None when the driver tells nothing (Intel, Microsoft Basic Display).
pub fn vrr_of(gdi: &str) -> Option<VrrNow> {
    let d = displays_win::displays().into_iter().find(|d| d.gdi.eq_ignore_ascii_case(gdi))?;
    let same = |l: &LUID| l.LowPart == d.adapter.LowPart && l.HighPart == d.adapter.HighPart;
    let p = crate::providers::gpu::all().into_iter().find(|p| same(&p.gpu().luid))?;
    let v = p.displays().into_iter().find(|x| x.name == d.name)?.vrr?;
    let e = displays_win::edid(&d.device_path).and_then(|raw| edid::parse(&raw));
    let (range, _) = vrr_range(e.as_ref(), v.supported);
    Some(VrrNow { name: v.name, supported: v.supported, enabled: v.enabled, range })
}

/// The refresh rate Windows runs the monitor `gdi` (`\\.\DISPLAY1`) at, as the Display tab
/// shows it: the signal's exact rate, else the mode's. For the overlay graph's target line.
pub fn refresh_hz_of(gdi: &str) -> Option<f64> {
    let d = displays_win::displays().into_iter().find(|d| d.gdi.eq_ignore_ascii_case(gdi))?;
    Some(d.signal.as_ref().map(|x| x.v_hz).filter(|&v| v > 0.0).unwrap_or(d.refresh_hz)).filter(|&v| v > 0.0)
}

/// The VRR range and where it comes from.
fn vrr_range(edid: Option<&Edid>, freesync: bool) -> (Option<(u32, u32)>, &'static str) {
    let Some(x) = edid else { return (None, "") };
    if let Some(r) = x.cta.as_ref().and_then(|c| c.freesync) {
        return (Some(r), "AMD FreeSync block in the EDID");
    }
    if let Some(r) = x.cta.as_ref().and_then(|c| c.forum.as_ref()).and_then(|f| f.vrr) {
        return (Some(r), "HDMI 2.1 VRR block in the EDID");
    }
    if let Some(r) = x.displayid_vrr {
        return (Some(r), "DisplayID range block in the EDID");
    }
    // The range-limits descriptor is the VRR window on most adaptive-sync monitors.
    if freesync && let Some(r) = x.range.as_ref().filter(|r| r.v_min > 0 && r.v_max > r.v_min) {
        return (Some((r.v_min, r.v_max)), "EDID range limits");
    }
    (None, "")
}

/// The Connection section and a one-line link summary for the top of the monitor.
fn connection(d: &WinDisplay, edid: Option<&Edid>, a: Option<&DriverDisplay>, bpc: u32) -> (Section, Option<(String, Level, Option<String>)>) {
    let mut s = Section::new("Connection");
    let mut summary = None;
    s.kv("Connector (Windows)", d.connection);
    let need = d.signal.as_ref().filter(|x| x.pixel_rate > 0).map(|x| x.pixel_rate as f64 * bits_per_pixel(bpc, d.encoding) / 1e9);
    let mode = d.signal.as_ref().map(|x| format!("{} × {} at {}, {}-bit {}", x.active.0, x.active.1, hz(x.v_hz), bpc.max(8), encoding_name(d.encoding)));

    if let Some((vendor, link)) = a.and_then(|x| Some((x.vendor, x.dp_link.as_ref()?))) {
        let (name, per_lane, lanes, total) = (link.name, link.gbps_per_lane, link.lanes, link.lanes_total);
        let raw = per_lane * lanes as f64;
        // 8b/10b coding up to HBR3, 128b/132b for UHBR.
        let usable = raw * if per_lane >= 10.0 { 128.0 / 132.0 } else { 0.8 };
        s.kv(format!("Link (from the {vendor} driver)"), format!("{name} × {lanes} lanes, {per_lane} Gbit/s per lane"));
        s.kv_level(
            "Link speed class",
            dp_version(per_lane),
            Level::Normal,
            Some("Which DisplayPort version's top speed the link runs at. Cable, monitor and GPU agree on it when the monitor is plugged in.".into()),
        );
        if let Some(t) = total.filter(|&t| lanes < t) {
            s.kv_level(
                "Lanes",
                format!("{lanes} of {t} active"),
                Level::Warn,
                Some("Fewer lanes than the port has: usually a weak cable or adapter. Try another DisplayPort cable.".into()),
            );
        }
        s.kv("Link capacity", format!("{usable:.1} Gbit/s usable ({raw:.1} raw)"));
        let mut line = format!("{name} × {lanes} ({} speed)", dp_version(per_lane));
        if let (Some(need), Some(mode)) = (need, &mode) {
            if need > usable {
                s.kv_level(
                    "This mode needs",
                    format!("{need:.1} Gbit/s for {mode}: more than the link carries"),
                    Level::Normal,
                    Some("The GPU sends it with Display Stream Compression (DSC), which is visually lossless.".into()),
                );
                line.push_str(", with DSC");
            } else {
                s.kv("This mode needs", format!("{need:.1} Gbit/s for {mode}: {:.0} % of the link, no compression needed", need / usable * 100.0));
                line.push_str(&format!(", {:.0} % used", need / usable * 100.0));
            }
        }
        // A panel that takes more bits than it gets: say whether the link is the reason.
        let panel = edid.and_then(|x| x.bit_depth).map(u32::from);
        if let (Some(pb), Some(sig)) = (panel, d.signal.as_ref().filter(|x| x.pixel_rate > 0))
            && pb > bpc.max(8)
            && d.encoding == 0
        {
            let need_hi = sig.pixel_rate as f64 * pb as f64 * 3.0 / 1e9;
            if need_hi > usable {
                let max_hz = usable * 1e9 / (pb as f64 * 3.0 * sig.total.0 as f64 * sig.total.1 as f64);
                s.kv_level(
                    format!("{pb}-bit color"),
                    format!("would need {need_hi:.1} Gbit/s at {}: more than this link, so the driver sends {}-bit. {pb}-bit fits up to about {max_hz:.0} Hz.", hz(sig.v_hz), bpc.max(8)),
                    Level::Normal,
                    Some("The panel accepts more bits per color than it gets now. Lower the refresh rate in Windows if you want the extra bits (mostly matters for HDR).".into()),
                );
            }
        }
        summary = Some((line, Level::Normal, None));
    } else if d.connection == "HDMI" {
        if let (Some(sig), Some(mode)) = (d.signal.as_ref().filter(|x| x.pixel_rate > 0), &mode) {
            let bpc = bpc.max(8) as f64;
            let tmds = match d.encoding {
                2 => sig.pixel_rate as f64,
                3 => sig.pixel_rate as f64 / 2.0 * bpc / 8.0,
                _ => sig.pixel_rate as f64 * bpc / 8.0,
            } / 1e6;
            let (class, short) = match tmds {
                t if t <= 340.0 => ("within HDMI 1.4 limits (TMDS)", "HDMI 1.4 level"),
                t if t <= 600.0 => ("needs HDMI 2.0 (TMDS with scrambling)", "HDMI 2.0 level"),
                _ => ("needs HDMI 2.1 (FRL)", "HDMI 2.1 FRL"),
            };
            s.kv("Signal", format!("{mode}: {tmds:.1} MHz TMDS clock, {class}"));
            summary = Some((format!("{short}, {tmds:.0} MHz TMDS clock"), Level::Normal, None));
        }
        if let Some(c) = edid.and_then(|x| x.cta.as_ref()) {
            let sink = match (&c.forum, c.hdmi) {
                (Some(f), _) if f.frl.is_some() => {
                    let (l, g) = f.frl.unwrap_or_default();
                    format!("HDMI 2.1: FRL up to {} Gbit/s ({l} × {g})", l * g)
                }
                (Some(f), _) => format!("HDMI 2.0: TMDS up to {} MHz", f.max_tmds_mhz.max(340)),
                (None, Some(Some(m))) => format!("HDMI 1.4: TMDS up to {m} MHz"),
                (None, Some(None)) => "HDMI 1.x".to_string(),
                _ => String::new(),
            };
            s.kv("The display accepts", sink);
        }
    } else if d.connection.starts_with("DisplayPort")
        && let Some(x) = a
    {
        s.note(format!("The {} driver did not report the DisplayPort link for this output.", x.vendor));
    }
    match a.and_then(|x| x.hdcp) {
        Some((true, true)) => s.kv("HDCP", "On"),
        Some((true, false)) => s.kv("HDCP", "Supported, off"),
        Some((false, _)) => s.kv("HDCP", "Not supported"),
        None => &mut s,
    };
    (s, summary)
}

fn color_hdr(d: &WinDisplay, edid: Option<&Edid>, a: Option<&DriverDisplay>, out: Option<&Output>, bpc: u32) -> Section {
    let mut s = Section::new("Color & HDR");
    if bpc > 0 {
        s.kv("Bits per channel (signal)", format!("{bpc}"));
    }
    s.kv("Encoding", encoding_name(d.encoding));
    if let Some(x) = a {
        s.kv_opt(format!("Pixel format ({} driver)", x.vendor), x.pixel_format.as_ref().map(|p| p.name));
        s.kv_opt(format!("Color depth setting ({} driver)", x.vendor), x.color_depth.map(|b| format!("{b} bit")));
    }
    if let Some(b) = edid.and_then(|x| x.bit_depth) {
        s.kv("Panel input depth (EDID)", format!("{b} bits per channel"));
    }
    s.kv(
        "Windows HDR",
        match (d.hdr_supported, d.hdr_enabled, d.color_mode) {
            (_, true, _) => "On",
            (_, _, Some(1)) => "Off, wide color (WCG) on",
            (true, false, _) => "Supported, off (Settings → Display → Use HDR)",
            _ => "Not supported",
        },
    );
    if d.hdr_enabled
        && let Some(n) = d.sdr_white_nits
    {
        s.kv("SDR content brightness", format!("{n:.0} nits"));
    }
    if let Some(c) = edid.and_then(|x| x.cta.as_ref()) {
        let mut formats: Vec<String> = c.hdr.as_ref().map(|h| h.eotfs.iter().filter(|e| **e != "SDR").map(|e| e.to_string()).collect()).unwrap_or_default();
        if c.hdr10plus {
            formats.push("HDR10+".into());
        }
        if c.dolby_vision {
            formats.push("Dolby Vision".into());
        }
        if !formats.is_empty() {
            s.kv("HDR formats (EDID)", formats.join(", "));
        }
        if let Some(h) = &c.hdr {
            let mut lum = Vec::new();
            if let Some(v) = h.max_nits {
                lum.push(format!("peak {v:.0}"));
            }
            if let Some(v) = h.avg_nits {
                lum.push(format!("full-frame {v:.0}"));
            }
            if let Some(v) = h.min_nits {
                lum.push(format!("black {v:.3}"));
            }
            if !lum.is_empty() {
                s.kv("Brightness (EDID, nits)", lum.join(", "));
            }
        }
        if !c.colorimetry.is_empty() {
            s.kv("Wide color formats (EDID)", c.colorimetry.join(", "));
        }
    }
    if let Some(o) = out.filter(|o| o.max_nits > 0.0) {
        // 1499 / 799 / 0.01 are what Windows reports when neither the EDID nor a calibration
        // gives real numbers.
        let placeholder = (o.max_nits - 1499.0).abs() < 1.0 && (o.full_frame_nits - 799.0).abs() < 1.0;
        if placeholder {
            s.kv_level(
                "Brightness Windows uses (nits)",
                "Windows defaults (peak 1499, full-frame 799): the monitor states no real values",
                Level::Normal,
                Some("Games use these numbers for HDR tone mapping. The Windows HDR Calibration app (Microsoft Store) measures your monitor and replaces them.".into()),
            );
        } else {
            s.kv_level(
                "Brightness Windows uses (nits)",
                format!("peak {:.0}, full-frame {:.0}, black {:.3}", o.max_nits, o.full_frame_nits, o.min_nits),
                Level::Normal,
                Some("What games and apps are told about this display for HDR tone mapping: from the EDID, or from the Windows HDR Calibration app if it was run.".into()),
            );
        }
        if o.hdr10_space {
            s.kv("Output color space", "HDR10 (BT.2020, PQ)");
        }
    }
    if let Some(p) = edid.and_then(|x| x.primaries) {
        let tri = [p[0], p[1], p[2]];
        s.kv_level(
            "Color gamut (EDID)",
            format!(
                "sRGB {:.0} %, DCI-P3 {:.0} %, BT.2020 {:.0} %",
                edid::coverage(&tri, &edid::SRGB) * 100.0,
                edid::coverage(&tri, &edid::DCI_P3) * 100.0,
                edid::coverage(&tri, &edid::BT2020) * 100.0
            ),
            Level::Normal,
            Some("Coverage in the CIE 1931 xy diagram, from the primaries the monitor states in its EDID. A colorimeter measures the real panel.".into()),
        );
    }
    s
}

fn vrr_section(edid: Option<&Edid>, a: Option<&DriverDisplay>, range: Option<(u32, u32)>, src: &str, setting: Option<bool>) -> Section {
    let mut s = Section::new("Variable refresh rate");
    if let Some((vendor, v)) = a.and_then(|x| Some((x.vendor, x.vrr.as_ref()?))) {
        let label = format!("{vendor} {}", v.name);
        match (v.supported, v.enabled) {
            (true, true) => s.kv_level(label, "On", Level::Good, None),
            (true, false) => s.kv_level(label, "Supported, off", Level::Warn, Some(v.how_to_enable.into())),
            _ => s.kv(label, "Not supported by this display or connection"),
        };
    }
    if let Some((lo, hi)) = range {
        s.kv_level("Range", format!("{lo}–{hi} Hz"), Level::Normal, Some(format!("From the {src}.")));
        if hi >= lo * 2 {
            s.kv_level(
                "Low framerate compensation",
                format!("Yes: below {lo} fps the driver shows each frame twice or more, so VRR keeps working"),
                Level::Good,
                None,
            );
        } else {
            s.kv_level(
                "Low framerate compensation",
                format!("No: the range is narrower than 2:1, so below {lo} fps the picture tears or stutters"),
                Level::Normal,
                None,
            );
        }
    }
    if let Some(f) = edid.and_then(|x| x.cta.as_ref()).and_then(|c| c.forum.as_ref()) {
        if f.allm {
            s.kv("Auto low latency mode (HDMI ALLM)", "Supported");
        }
    }
    if let Some(on) = setting {
        s.kv_level(
            "Windows variable refresh rate",
            if on { "On" } else { "Off" },
            Level::Normal,
            Some("Settings → Display → Graphics → Variable refresh rate: lets VRR work in DirectX 11 games that do not support it themselves.".into()),
        );
    }
    if s.rows.is_empty() {
        s.note("Not known for this display: PC Info reads FreeSync through the AMD driver; G-Sync (NVIDIA) and Adaptive Sync (Intel) are not read yet.");
    }
    s
}

fn mode_details(d: &WinDisplay, a: Option<&DriverDisplay>) -> Section {
    let mut s = Section::new("Mode details");
    s.collapsed = true;
    if d.desktop.0 > 0 {
        s.kv("Desktop", format!("{} × {} at ({}, {})", d.desktop.0, d.desktop.1, d.position.0, d.position.1));
    }
    if let Some(x) = &d.signal {
        s.kv("Signal", format!("{} × {} active, {} × {} total", x.active.0, x.active.1, x.total.0, x.total.1));
        s.kv("Vertical refresh", format!("{:.3} Hz", x.v_hz));
        s.kv("Horizontal frequency", format!("{:.2} kHz", x.h_khz));
        s.kv("Pixel clock", format!("{:.2} MHz", x.pixel_rate as f64 / 1e6));
    }
    s.kv("Scan", if d.interlaced { "Interlaced" } else { "Progressive" });
    if d.rotation != 0 {
        s.kv("Rotation", format!("{}°", d.rotation));
    }
    if let Some(x) = a {
        for (name, on) in &x.switches {
            s.kv(format!("{} {name}", x.vendor), if *on { "On" } else { "Off" });
        }
    }
    s
}

fn edid_section(x: &Edid) -> Section {
    let mut s = Section::new("Monitor (EDID)");
    s.collapsed = true;
    s.kv("Manufacturer", match edid::vendor(&x.manufacturer) {
        Some(v) => format!("{v} ({})", x.manufacturer),
        None => x.manufacturer.clone(),
    });
    s.kv_opt("Model", x.name.clone());
    s.kv("Product code", format!("0x{:04X}", x.product));
    match (&x.serial, x.serial_num) {
        (Some(sn), _) => s.kv("Serial number", sn.clone()),
        (None, n) if n != 0 && n != 0x0101_0101 => s.kv("Serial number", n.to_string()),
        _ => &mut s,
    };
    s.kv(
        "Made",
        match (x.model_year, x.made) {
            (true, (_, y)) => format!("model year {y}"),
            (false, (0, y)) => y.to_string(),
            (false, (w, y)) => format!("week {w}, {y}"),
        },
    );
    if let Some(inch) = x.diagonal_inches() {
        s.kv("Screen size", format!("{} × {} cm ({inch:.1}″)", x.size_cm.0, x.size_cm.1));
    }
    s.kv("EDID version", format!("{}.{}", x.version.0, x.version.1));
    let mut input = vec![if x.digital { "Digital" } else { "Analog" }.to_string()];
    input.extend(x.interface.map(|i| format!("{i} interface")));
    input.extend(x.bit_depth.map(|b| format!("{b} bits per color")));
    s.kv("Input", input.join(", "));
    if let Some(g) = x.gamma {
        s.kv("Gamma", format!("{g:.2}"));
    }
    if let Some(t) = x.preferred() {
        s.kv("Preferred mode", format!("{} × {} at {} (pixel clock {:.2} MHz)", t.h, t.v, hz(t.hz), t.pixel_khz as f64 / 1000.0));
    }
    let mut modes: Vec<String> = Vec::new();
    for t in &x.timings {
        let m = format!("{} × {} at {}{}", t.h, t.v, hz(t.hz), if t.interlaced { " (interlaced)" } else { "" });
        if !modes.contains(&m) {
            modes.push(m);
        }
    }
    if modes.len() > 1 {
        s.kv("Detailed modes", modes.join("; "));
    }
    if let Some(r) = &x.range {
        s.kv("Range limits", format!("{}–{} Hz vertical, {}–{} kHz horizontal, pixel clock up to {} MHz", r.v_min, r.v_max, r.h_min_khz, r.h_max_khz, r.max_pixel_mhz));
    }
    if !x.extensions.is_empty() {
        s.kv("Extension blocks", x.extensions.join(", "));
    }
    if let Some(c) = &x.cta {
        let mut yc = Vec::new();
        if c.ycbcr444 {
            yc.push("4:4:4");
        }
        if c.ycbcr422 {
            yc.push("4:2:2");
        }
        if c.ycbcr420 {
            yc.push("4:2:0");
        }
        if !yc.is_empty() {
            s.kv("YCbCr", yc.join(", "));
        }
        if !c.audio.is_empty() {
            s.kv("Audio", c.audio.join("; "));
        }
        if let Some(f) = &c.forum {
            let mut feats = Vec::new();
            if f.dsc {
                feats.push("DSC 1.2");
            }
            if f.allm {
                feats.push("ALLM");
            }
            if f.vrr.is_some() {
                feats.push("VRR");
            }
            if !feats.is_empty() {
                s.kv("HDMI 2.1 features", feats.join(", "));
            }
        }
    }
    s
}
