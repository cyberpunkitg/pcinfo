//! EDID parsing: VESA E-EDID 1.3/1.4 base block, the CTA-861 extension (HDMI, HDMI Forum
//! and AMD FreeSync vendor blocks, HDR static metadata, colorimetry, audio) and the
//! DisplayID 1.x dynamic timing range. Only what the Display tab shows.

#[derive(Clone, Debug, Default)]
pub struct Timing {
    pub h: u32,
    pub v: u32,
    pub hz: f64,
    pub pixel_khz: u32,
    pub interlaced: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Range {
    pub v_min: u32,
    pub v_max: u32,
    pub h_min_khz: u32,
    pub h_max_khz: u32,
    pub max_pixel_mhz: u32,
}

#[derive(Clone, Debug, Default)]
pub struct HdmiForum {
    pub max_tmds_mhz: u32,
    /// Fixed Rate Link: (lanes, Gbps per lane); None = TMDS only.
    pub frl: Option<(u32, u32)>,
    pub vrr: Option<(u32, u32)>,
    pub allm: bool,
    pub dsc: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HdrMeta {
    pub eotfs: Vec<&'static str>,
    pub max_nits: Option<f64>,
    pub avg_nits: Option<f64>,
    pub min_nits: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Cta {
    pub ycbcr444: bool,
    pub ycbcr422: bool,
    pub ycbcr420: bool,
    pub audio: Vec<String>,
    /// HDMI 1.x vendor block present, with its max TMDS clock (MHz) when given.
    pub hdmi: Option<Option<u32>>,
    pub forum: Option<HdmiForum>,
    /// AMD vendor block (FreeSync): (min Hz, max Hz).
    pub freesync: Option<(u32, u32)>,
    pub hdr: Option<HdrMeta>,
    pub colorimetry: Vec<&'static str>,
    pub dolby_vision: bool,
    pub hdr10plus: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Edid {
    pub manufacturer: String,
    pub product: u16,
    pub serial_num: u32,
    pub serial: Option<String>,
    pub name: Option<String>,
    /// (week, year); week 0 = unknown, `model_year` = year is the model year.
    pub made: (u8, u16),
    pub model_year: bool,
    pub version: (u8, u8),
    pub digital: bool,
    pub bit_depth: Option<u8>,
    pub interface: Option<&'static str>,
    pub size_cm: (u8, u8),
    pub gamma: Option<f32>,
    /// CIE 1931 xy of red, green, blue and white.
    pub primaries: Option<[(f64, f64); 4]>,
    pub timings: Vec<Timing>,
    pub range: Option<Range>,
    pub extensions: Vec<String>,
    pub cta: Option<Cta>,
    pub displayid_vrr: Option<(u32, u32)>,
}

impl Edid {
    pub fn preferred(&self) -> Option<&Timing> {
        self.timings.first()
    }

    /// Highest refresh rate among the detailed modes. The range limits are only a fallback:
    /// on TVs they describe what the input tolerates, not modes it offers.
    pub fn max_refresh(&self) -> Option<f64> {
        let t = self.timings.iter().filter(|t| !t.interlaced).map(|t| t.hz).fold(0.0, f64::max);
        let v = if t > 0.0 { t } else { self.range.as_ref().map_or(0.0, |r| r.v_max as f64) };
        (v > 0.0).then_some(v)
    }

    pub fn diagonal_inches(&self) -> Option<f64> {
        let (w, h) = (self.size_cm.0 as f64, self.size_cm.1 as f64);
        (w > 0.0 && h > 0.0).then(|| (w * w + h * h).sqrt() / 2.54)
    }
}

fn text(d: &[u8]) -> String {
    let end = d.iter().position(|&c| c == 0x0A || c == 0).unwrap_or(d.len());
    String::from_utf8_lossy(&d[..end]).trim().to_string()
}

fn timing(d: &[u8]) -> Option<Timing> {
    let clock = u16::from_le_bytes([d[0], d[1]]) as u32 * 10; // kHz
    if clock == 0 {
        return None;
    }
    let h = d[2] as u32 | ((d[4] as u32 & 0xF0) << 4);
    let hb = d[3] as u32 | ((d[4] as u32 & 0x0F) << 8);
    let v = d[5] as u32 | ((d[7] as u32 & 0xF0) << 4);
    let vb = d[6] as u32 | ((d[7] as u32 & 0x0F) << 8);
    let total = ((h + hb) * (v + vb)) as f64;
    if h == 0 || v == 0 || total == 0.0 {
        return None;
    }
    Some(Timing { h, v, hz: clock as f64 * 1000.0 / total, pixel_khz: clock, interlaced: d[17] & 0x80 != 0 })
}

pub fn parse(e: &[u8]) -> Option<Edid> {
    if e.len() < 128 || e[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
        return None;
    }
    let mut x = Edid::default();
    let id = u16::from_be_bytes([e[8], e[9]]);
    x.manufacturer = [(id >> 10) & 31, (id >> 5) & 31, id & 31].iter().map(|&c| (b'A' - 1 + c as u8) as char).collect();
    x.product = u16::from_le_bytes([e[10], e[11]]);
    x.serial_num = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
    x.model_year = e[16] == 0xFF;
    x.made = (if x.model_year { 0 } else { e[16] }, 1990 + e[17] as u16);
    x.version = (e[18], e[19]);
    x.digital = e[20] & 0x80 != 0;
    if x.digital && x.version >= (1, 4) {
        x.bit_depth = match (e[20] >> 4) & 7 {
            1 => Some(6),
            2 => Some(8),
            3 => Some(10),
            4 => Some(12),
            5 => Some(14),
            6 => Some(16),
            _ => None,
        };
        x.interface = match e[20] & 0x0F {
            1 => Some("DVI"),
            2 | 3 => Some("HDMI"),
            4 => Some("MDDI"),
            5 => Some("DisplayPort"),
            _ => None,
        };
    }
    x.size_cm = (e[21], e[22]);
    x.gamma = (e[23] != 0xFF).then(|| (e[23] as f32 + 100.0) / 100.0);
    let c = |hi: u8, lo: u8| ((hi as u32) << 2 | lo as u32) as f64 / 1024.0;
    let p = [
        (c(e[27], (e[25] >> 6) & 3), c(e[28], (e[25] >> 4) & 3)),
        (c(e[29], (e[25] >> 2) & 3), c(e[30], e[25] & 3)),
        (c(e[31], (e[26] >> 6) & 3), c(e[32], (e[26] >> 4) & 3)),
        (c(e[33], (e[26] >> 2) & 3), c(e[34], e[26] & 3)),
    ];
    if p.iter().all(|&(a, b)| a > 0.0 && b > 0.0) {
        x.primaries = Some(p);
    }
    for i in 0..4 {
        let d = &e[54 + i * 18..72 + i * 18];
        if d[0] != 0 || d[1] != 0 {
            if let Some(t) = timing(d) {
                x.timings.push(t);
            }
            continue;
        }
        match d[3] {
            0xFC => x.name = Some(text(&d[5..18])).filter(|s| !s.is_empty()),
            0xFF => x.serial = Some(text(&d[5..18])).filter(|s| !s.is_empty()),
            0xFD => {
                let off = d[4];
                let add = |bit: u8| if off & bit != 0 { 255 } else { 0 };
                x.range = Some(Range {
                    v_min: d[5] as u32 + add(1),
                    v_max: d[6] as u32 + add(2),
                    h_min_khz: d[7] as u32 + add(4),
                    h_max_khz: d[8] as u32 + add(8),
                    max_pixel_mhz: d[9] as u32 * 10,
                });
            }
            _ => {}
        }
    }
    let count = e[126] as usize;
    for i in 1..=count {
        let Some(b) = e.get(i * 128..(i + 1) * 128) else { break };
        match b[0] {
            0x02 => {
                x.extensions.push(format!("CTA-861 (revision {})", b[1]));
                x.cta = Some(cta(b, &mut x.timings));
            }
            0x70 => {
                x.extensions.push(format!("DisplayID {}.{}", b[1] >> 4, b[1] & 0x0F));
                if let Some(r) = displayid(b, &mut x.timings) {
                    x.displayid_vrr = Some(r);
                }
            }
            0x10 => x.extensions.push("Video timing block".into()),
            0x40 => x.extensions.push("DI-EXT".into()),
            0xF0 => x.extensions.push("Block map".into()),
            t => x.extensions.push(format!("Unknown (0x{t:02X})")),
        }
    }
    Some(x)
}

fn audio_name(code: u8) -> &'static str {
    match code {
        1 => "LPCM",
        2 => "Dolby Digital (AC-3)",
        3 => "MPEG-1",
        4 => "MP3",
        5 => "MPEG-2",
        6 => "AAC",
        7 => "DTS",
        8 => "ATRAC",
        9 => "DSD",
        10 => "Dolby Digital Plus",
        11 => "DTS-HD",
        12 => "Dolby TrueHD / Atmos (MAT)",
        13 => "DST",
        14 => "WMA Pro",
        _ => "Other",
    }
}

fn cta(b: &[u8], timings: &mut Vec<Timing>) -> Cta {
    let mut c = Cta { ycbcr444: b[3] & 0x20 != 0, ycbcr422: b[3] & 0x10 != 0, ..Default::default() };
    let dtd = (b[2] as usize).min(127);
    let mut i = 4;
    while dtd > 4 && i < dtd {
        let tag = b[i] >> 5;
        let len = (b[i] & 31) as usize;
        let Some(p) = b.get(i + 1..i + 1 + len) else { break };
        i += 1 + len;
        match tag {
            1 => {
                for sad in p.chunks_exact(3) {
                    let code = (sad[0] >> 3) & 15;
                    let ch = (sad[0] & 7) + 1;
                    let khz: Vec<&str> = [(0, "32"), (1, "44.1"), (2, "48"), (3, "88.2"), (4, "96"), (5, "176.4"), (6, "192")]
                        .iter()
                        .filter(|(bit, _)| sad[1] & (1 << bit) != 0)
                        .map(|(_, k)| *k)
                        .collect();
                    let rates = match (khz.first(), khz.last()) {
                        (Some(a), Some(z)) if a != z => format!(", {a}–{z} kHz"),
                        (Some(a), _) => format!(", {a} kHz"),
                        _ => String::new(),
                    };
                    c.audio.push(format!("{} {ch} ch{rates}", audio_name(code)));
                }
            }
            3 if len >= 3 => {
                let oui = p[0] as u32 | (p[1] as u32) << 8 | (p[2] as u32) << 16;
                match oui {
                    0x000C03 => c.hdmi = Some(p.get(6).map(|&v| v as u32 * 5).filter(|&v| v > 0)),
                    0xC45DD8 => {
                        let g = |k: usize| p.get(k).copied().unwrap_or(0);
                        let frl = match g(6) >> 4 {
                            1 => Some((3, 3)),
                            2 => Some((3, 6)),
                            3 => Some((4, 6)),
                            4 => Some((4, 8)),
                            5 => Some((4, 10)),
                            6 => Some((4, 12)),
                            _ => None,
                        };
                        let vrr_min = (g(8) & 0x3F) as u32;
                        let vrr_max = ((g(8) as u32 & 0xC0) << 2) | g(9) as u32;
                        c.forum = Some(HdmiForum {
                            max_tmds_mhz: g(4) as u32 * 5,
                            frl,
                            vrr: (vrr_min > 0 && vrr_max > vrr_min).then_some((vrr_min, vrr_max)),
                            allm: g(7) & 0x02 != 0,
                            dsc: g(10) & 0x80 != 0,
                        });
                    }
                    // AMD's FreeSync block; the layout is AMD's own (what edid-decode documents).
                    0x00001A if len >= 7 => {
                        let (lo, hi) = (p[5] as u32, p[6] as u32);
                        if lo > 0 && hi > lo {
                            c.freesync = Some((lo, hi));
                        }
                    }
                    _ => {}
                }
            }
            7 if !p.is_empty() => match p[0] {
                1 if len >= 4 => {
                    let oui = p[1] as u32 | (p[2] as u32) << 8 | (p[3] as u32) << 16;
                    match oui {
                        0x00D046 => c.dolby_vision = true,
                        0x90848B => c.hdr10plus = true,
                        _ => {}
                    }
                }
                5 if len >= 3 => {
                    for (bit, name) in [(5, "BT.2020 YCC (constant luminance)"), (6, "BT.2020 YCbCr"), (7, "BT.2020 RGB"), (4, "opRGB")] {
                        if p[1] & (1 << bit) != 0 {
                            c.colorimetry.push(name);
                        }
                    }
                    if p[2] & 0x80 != 0 {
                        c.colorimetry.push("DCI-P3");
                    }
                }
                6 if len >= 3 => {
                    let mut h = HdrMeta::default();
                    for (bit, name) in [(0, "SDR"), (1, "HDR (gamma)"), (2, "HDR10 (PQ)"), (3, "HLG")] {
                        if p[1] & (1 << bit) != 0 {
                            h.eotfs.push(name);
                        }
                    }
                    let lum = |cv: u8| 50.0 * 2f64.powf(cv as f64 / 32.0);
                    if let Some(&v) = p.get(3).filter(|&&v| v > 0) {
                        h.max_nits = Some(lum(v));
                    }
                    if let Some(&v) = p.get(4).filter(|&&v| v > 0) {
                        h.avg_nits = Some(lum(v));
                    }
                    if let (Some(max), Some(&v)) = (h.max_nits, p.get(5)) {
                        h.min_nits = Some(max * (v as f64 / 255.0).powi(2) / 100.0);
                    }
                    c.hdr = Some(h);
                }
                14 | 15 => c.ycbcr420 = true,
                _ => {}
            },
            _ => {}
        }
    }
    if dtd >= 4 {
        let mut k = dtd;
        while k + 18 <= 127 {
            match timing(&b[k..k + 18]) {
                Some(t) => timings.push(t),
                None => break,
            }
            k += 18;
        }
    }
    c
}

/// DisplayID 1.x: Type I timings and the dynamic video timing range (VRR limits).
fn displayid(b: &[u8], timings: &mut Vec<Timing>) -> Option<(u32, u32)> {
    let end = (5 + b[2] as usize).min(127);
    let mut i = 5;
    let mut vrr = None;
    while i + 3 <= end {
        let (tag, rev, len) = (b[i], b[i + 1], b[i + 2] as usize);
        let Some(p) = b.get(i + 3..i + 3 + len) else { break };
        match tag {
            // Type I (DisplayID 1.x, clock in 10 kHz) and Type VII (2.x, clock in kHz) timings,
            // 20 bytes each, same layout otherwise.
            0x03 | 0x22 => {
                let unit_khz = if tag == 0x03 { 10 } else { 1 };
                for t in p.chunks_exact(20) {
                    let khz = ((t[0] as u32 | (t[1] as u32) << 8 | (t[2] as u32) << 16) + 1) * unit_khz;
                    let h = u16::from_le_bytes([t[4], t[5]]) as u32 + 1;
                    let hb = u16::from_le_bytes([t[6], t[7]]) as u32 + 1;
                    let v = u16::from_le_bytes([t[12], t[13]]) as u32 + 1;
                    let vb = u16::from_le_bytes([t[14], t[15]]) as u32 + 1;
                    let total = ((h + hb) * (v + vb)) as f64;
                    if total > 0.0 {
                        timings.push(Timing { h, v, hz: khz as f64 * 1000.0 / total, pixel_khz: khz, interlaced: t[3] & 0x10 != 0 });
                    }
                }
            }
            // Dynamic video timing range limits (what amdgpu reads for FreeSync on DisplayID).
            0x25 if len >= 9 => {
                let min = p[6] as u32;
                let max = if rev & 7 != 0 { p[7] as u32 + ((p[8] as u32 & 3) << 8) } else { p[7] as u32 };
                if min > 0 && max > min {
                    vrr = Some((min, max));
                }
            }
            _ => {}
        }
        i += 3 + len;
    }
    vrr
}

// ---------------------------------------------------------------------------
// Gamut coverage from the primaries (CIE 1931 xy area, the way spec sheets often quote it).

pub const SRGB: [(f64, f64); 3] = [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)];
pub const DCI_P3: [(f64, f64); 3] = [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)];
pub const BT2020: [(f64, f64); 3] = [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)];

fn area(poly: &[(f64, f64)]) -> f64 {
    let n = poly.len();
    (0..n).map(|i| poly[i].0 * poly[(i + 1) % n].1 - poly[(i + 1) % n].0 * poly[i].1).sum::<f64>() / 2.0
}

fn ccw(mut t: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    if area(&t) < 0.0 {
        t.reverse();
    }
    t
}

/// Share of `reference` covered by `panel` (both triangles), 0..1.
pub fn coverage(panel: &[(f64, f64); 3], reference: &[(f64, f64); 3]) -> f64 {
    let clip = ccw(reference.to_vec());
    let mut out = ccw(panel.to_vec());
    for i in 0..clip.len() {
        let (a, b) = (clip[i], clip[(i + 1) % clip.len()]);
        let inside = |p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0;
        let cross = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let (ex, ey) = (b.0 - a.0, b.1 - a.1);
            let t = (ex * (p.1 - a.1) - ey * (p.0 - a.0)) / (ey * dx - ex * dy);
            (p.0 + t * dx, p.1 + t * dy)
        };
        let input = std::mem::take(&mut out);
        for j in 0..input.len() {
            let (p, q) = (input[j], input[(j + 1) % input.len()]);
            match (inside(p), inside(q)) {
                (true, true) => out.push(q),
                (true, false) => out.push(cross(p, q)),
                (false, true) => {
                    out.push(cross(p, q));
                    out.push(q);
                }
                (false, false) => {}
            }
        }
        if out.is_empty() {
            return 0.0;
        }
    }
    (area(&out) / area(&clip)).clamp(0.0, 1.0)
}

/// Well-known PNP manufacturer ids.
pub fn vendor(id: &str) -> Option<&'static str> {
    Some(match id {
        "SAM" | "SEC" => "Samsung",
        "PHL" => "Philips",
        "DEL" => "Dell",
        "GSM" => "LG",
        "AUS" => "ASUS",
        "ACR" | "ACI" => "Acer",
        "BNQ" => "BenQ",
        "AOC" => "AOC",
        "MSI" | "MSG" => "MSI",
        "HWP" | "HPN" => "HP",
        "LEN" => "Lenovo",
        "VSC" => "ViewSonic",
        "GBT" => "Gigabyte",
        "SNY" => "Sony",
        "SHP" => "Sharp",
        "NEC" => "NEC",
        "EIZ" | "ENC" => "EIZO",
        "IVM" => "iiyama",
        "AOU" | "AUO" => "AU Optronics",
        "BOE" => "BOE",
        "CMN" => "Innolux",
        "TCL" => "TCL",
        "HIS" | "HSN" | "HEC" => "Hisense",
        "VIZ" => "Vizio",
        "XMI" => "Xiaomi",
        "KOS" => "KOORUI",
        "PNP" | "MSF" => "Microsoft",
        "APP" => "Apple",
        "RTK" => "Realtek",
        "TOS" => "Toshiba",
        "PAN" | "MEI" => "Panasonic",
        "HKC" => "HKC",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_of_itself_is_full() {
        assert!((coverage(&SRGB, &SRGB) - 1.0).abs() < 1e-9);
        // sRGB covers roughly 74% of DCI-P3 in xy.
        let c = coverage(&SRGB, &DCI_P3);
        assert!(c > 0.70 && c < 0.78, "{c}");
    }
}
