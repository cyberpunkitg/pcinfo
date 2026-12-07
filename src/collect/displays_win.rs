//! Active displays as Windows sees them (QueryDisplayConfig): monitor name,
//! connection, modes, refresh rate, HDR (advanced color), bits per channel and the
//! monitor's device path (for its EDID). Shared by the GPU and Display tabs.

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_SUCCESS, LUID};

#[derive(Clone, Debug, Default)]
pub struct Signal {
    pub pixel_rate: u64,
    pub active: (u32, u32),
    pub total: (u32, u32),
    pub v_hz: f64,
    pub h_khz: f64,
}

#[derive(Clone, Debug, Default)]
pub struct WinDisplay {
    pub adapter: LUID,
    pub name: String,
    pub connection: &'static str,
    pub refresh_hz: f64,
    pub hdr_supported: bool,
    pub hdr_enabled: bool,
    pub bits_per_channel: u32,
    /// GDI name of the source, `\\.\DISPLAY1`.
    pub gdi: String,
    /// `\\?\DISPLAY#SAM73F4#5&...#{e6f07b5f-...}`: leads to the EDID in the registry.
    pub device_path: String,
    pub desktop: (u32, u32),
    pub position: (i32, i32),
    pub signal: Option<Signal>,
    /// 0 RGB, 1 YCbCr 4:4:4, 2 YCbCr 4:2:2, 3 YCbCr 4:2:0.
    pub encoding: i32,
    /// Windows 11 24H2+: 0 SDR, 1 WCG (wide color), 2 HDR.
    pub color_mode: Option<i32>,
    pub wide_color_supported: bool,
    /// Brightness of SDR content while HDR is on, in nits.
    pub sdr_white_nits: Option<f64>,
    /// Degrees clockwise.
    pub rotation: u32,
    pub interlaced: bool,
}

pub fn output_tech(v: i32) -> &'static str {
    match v {
        0 => "VGA",
        1 => "S-Video",
        2 => "Composite",
        3 => "Component",
        4 => "DVI",
        5 => "HDMI",
        6 => "LVDS",
        8 => "D-Jpn",
        9 => "SDI",
        10 => "DisplayPort",
        11 => "DisplayPort (embedded)",
        12 => "UDI",
        13 => "UDI (embedded)",
        14 => "SDTV dongle",
        15 => "Miracast",
        16 => "Indirect (wired)",
        17 => "Indirect (virtual)",
        18 => "DisplayPort over USB tunnel",
        i32::MIN => "Internal",
        _ => "Other",
    }
}

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2` (Windows 11 24H2), not in windows-rs yet.
#[repr(C)]
#[derive(Default)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_color_channel: u32,
    active_color_mode: i32,
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

fn rational(r: DISPLAYCONFIG_RATIONAL) -> f64 {
    if r.Denominator == 0 { 0.0 } else { r.Numerator as f64 / r.Denominator as f64 }
}

pub fn displays() -> Vec<WinDisplay> {
    let mut out = Vec::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) != ERROR_SUCCESS {
            return out;
        }
        paths.truncate(np as usize);
        modes.truncate(nm as usize);
        for p in &paths {
            let t = &p.targetInfo;
            let mut d = WinDisplay { adapter: t.adapterId, connection: output_tech(t.outputTechnology.0), ..Default::default() };

            let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            name.header.adapterId = t.adapterId;
            name.header.id = t.id;
            if DisplayConfigGetDeviceInfo(&mut name.header) == 0 {
                d.name = wide(&name.monitorFriendlyDeviceName);
                d.device_path = wide(&name.monitorDevicePath);
            }

            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) == 0 {
                d.gdi = wide(&src.viewGdiDeviceName);
            }

            d.refresh_hz = rational(t.refreshRate);
            d.rotation = match t.rotation.0 {
                2 => 90,
                3 => 180,
                4 => 270,
                _ => 0,
            };
            d.interlaced = t.scanLineOrdering.0 == 2 || t.scanLineOrdering.0 == 3;

            let src_idx = p.sourceInfo.Anonymous.modeInfoIdx as usize;
            if let Some(m) = modes.get(src_idx).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE) {
                let sm = m.Anonymous.sourceMode;
                d.desktop = (sm.width, sm.height);
                d.position = (sm.position.x, sm.position.y);
            }
            let tgt_idx = t.Anonymous.modeInfoIdx as usize;
            if let Some(m) = modes.get(tgt_idx).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET) {
                let v = m.Anonymous.targetMode.targetVideoSignalInfo;
                // vSyncFreq is often rounded (180/1); pixel clock over total pixels is exact.
                let total = v.totalSize.cx as f64 * v.totalSize.cy as f64;
                let exact = if total > 0.0 && v.pixelRate > 0 { v.pixelRate as f64 / total } else { rational(v.vSyncFreq) };
                d.signal = Some(Signal {
                    pixel_rate: v.pixelRate,
                    active: (v.activeSize.cx, v.activeSize.cy),
                    total: (v.totalSize.cx, v.totalSize.cy),
                    v_hz: exact,
                    h_khz: rational(v.hSyncFreq) / 1000.0,
                });
            }

            let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
            color.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
            color.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
            color.header.adapterId = t.adapterId;
            color.header.id = t.id;
            if DisplayConfigGetDeviceInfo(&mut color.header) == 0 {
                let v = color.Anonymous.value;
                d.hdr_supported = v & 1 != 0;
                d.hdr_enabled = v & 2 != 0;
                d.bits_per_channel = color.bitsPerColorChannel;
                d.encoding = color.colorEncoding.0;
            }
            let mut c2 = AdvancedColorInfo2::default();
            c2.header.r#type = DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
            c2.header.size = size_of::<AdvancedColorInfo2>() as u32;
            c2.header.adapterId = t.adapterId;
            c2.header.id = t.id;
            if DisplayConfigGetDeviceInfo(&mut c2.header) == 0 {
                // Bits: 0 advanced color supported, 4 HDR supported, 5 HDR user-enabled,
                // 6 wide color supported.
                d.color_mode = Some(c2.active_color_mode);
                d.hdr_supported = c2.value & (1 << 4) != 0;
                d.hdr_enabled = c2.active_color_mode == 2;
                d.wide_color_supported = c2.value & (1 << 6) != 0;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            white.header.size = size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
            white.header.adapterId = t.adapterId;
            white.header.id = t.id;
            if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                d.sdr_white_nits = Some(white.SDRWhiteLevel as f64 * 80.0 / 1000.0);
            }
            out.push(d);
        }
    }
    out
}

/// The monitor's EDID from the registry, found through its device path.
pub fn edid(device_path: &str) -> Option<Vec<u8>> {
    // \\?\DISPLAY#SAM73F4#5&2a5b2b1&0&UID4352#{guid}
    let mut parts = device_path.split('#');
    parts.next()?;
    let (model, inst) = (parts.next()?, parts.next()?);
    crate::win::reg_binary(&format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{model}\{inst}\Device Parameters"), "EDID")
}
