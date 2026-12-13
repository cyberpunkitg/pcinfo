//! The raw SMBIOS tables: what the board calls its connectors. WMI hides part of this (empty
//! DIMM sockets, the raw slot address), so the tables are read directly. No admin needed.
//!
//! Firmware gets these tables wrong often enough that every field is optional here and a
//! truncated table simply ends the list.

use windows::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};

/// PCI (bus, device, function).
pub type Bdf = (u32, u32, u32);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slot {
    /// "PCIEX16(G5)", "M.2_1(SOCKET3)".
    pub name: String,
    /// Some(true) in use, Some(false) free, None when the firmware does not say.
    pub in_use: Option<bool>,
    /// The device in the slot, or the port above it, depending on the firmware.
    pub addr: Option<Bdf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dimm {
    /// "DIMM_A2" or "DIMM 1".
    pub locator: String,
    /// "P0 CHANNEL A".
    pub bank: String,
    /// 0 for an empty socket.
    pub bytes: u64,
    pub maker: String,
    pub part: String,
    pub mt_s: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Port {
    pub name: String,
    /// Reachable from outside the case (the rear panel).
    pub external: bool,
    /// SMBIOS port type: 0x10 USB, 0x1C video, 0x1D audio, 0x1F network, 0x20 SATA.
    pub kind: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Tables {
    pub board: String,
    pub cpu: String,
    pub socket: String,
    pub slots: Vec<Slot>,
    pub dimms: Vec<Dimm>,
    pub ports: Vec<Port>,
    /// Devices soldered to the board: (name, address).
    pub onboard: Vec<(String, Bdf)>,
}

pub fn read() -> Tables {
    let len = unsafe { GetSystemFirmwareTable(RSMB, 0, None) };
    let mut buf = vec![0u8; len as usize];
    if len == 0 || unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut buf)) } != len {
        return Tables::default();
    }
    // RawSMBIOSData: calling method, major, minor, DMI revision, table length; then the tables.
    parse(buf.get(8..).unwrap_or_default())
}

struct Entry<'a> {
    b: &'a [u8],
    strings: Vec<String>,
}

impl Entry<'_> {
    fn u8(&self, o: usize) -> Option<u8> {
        self.b.get(o).copied()
    }
    fn u16(&self, o: usize) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8(o)?, self.u8(o + 1)?]))
    }
    fn u32(&self, o: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.b.get(o..o + 4)?.try_into().ok()?))
    }
    /// The string whose number is stored at `o`; placeholders count as missing.
    fn s(&self, o: usize) -> String {
        let n = self.u8(o).unwrap_or(0) as usize;
        let v = n.checked_sub(1).and_then(|i| self.strings.get(i)).map(|v| v.trim()).unwrap_or_default();
        if ["unknown", "default string", "to be filled by o.e.m.", "not specified", "none"].contains(&v.to_lowercase().as_str()) { String::new() } else { v.to_string() }
    }
    fn bdf(&self, bus: usize, devfn: usize) -> Option<Bdf> {
        let (b, d) = (self.u8(bus)?, self.u8(devfn)?);
        // FF is "no address"; firmware also writes bus 0 with FF for an empty slot.
        (b != 0xFF && d != 0xFF).then_some((b as u32, (d >> 3) as u32, (d & 7) as u32))
    }
}

pub fn parse(mut t: &[u8]) -> Tables {
    let mut out = Tables::default();
    while t.len() >= 4 {
        let len = t[1] as usize;
        if len < 4 || len > t.len() {
            break;
        }
        // Strings follow the fixed part, each ending in 0; an empty one ends the structure.
        let mut strings = Vec::new();
        let mut i = len;
        while i < t.len() && t[i] != 0 {
            let end = t[i..].iter().position(|&c| c == 0).map_or(t.len(), |e| i + e);
            strings.push(String::from_utf8_lossy(&t[i..end]).into_owned());
            i = end + 1;
        }
        // A structure without strings still has two zero bytes.
        let next = if strings.is_empty() { i + 2 } else { i + 1 };
        let e = Entry { b: &t[..len], strings };
        match t[0] {
            2 if out.board.is_empty() => {
                out.board = e.s(5);
            }
            4 if out.cpu.is_empty() => {
                out.socket = e.s(4);
                out.cpu = e.s(0x10);
            }
            8 => {
                let (inside, outside) = (e.s(4), e.s(6));
                let external = !outside.is_empty();
                let name = if external { outside } else { inside };
                if !name.is_empty() {
                    out.ports.push(Port { name, external, kind: e.u8(8).unwrap_or(0) });
                }
            }
            9 => {
                let in_use = match e.u8(7) {
                    Some(3) => Some(false),
                    Some(4) => Some(true),
                    _ => None,
                };
                out.slots.push(Slot { name: e.s(4), in_use, addr: e.bdf(0x0F, 0x10) });
            }
            17 => {
                // Size in MB, or in KB with the top bit set; 0x7FFF = look in the extended field.
                let bytes = match e.u16(0x0C) {
                    None | Some(0) | Some(0xFFFF) => 0,
                    Some(0x7FFF) => (e.u32(0x1C).unwrap_or(0) as u64 & 0x7FFF_FFFF) << 20,
                    Some(v) if v & 0x8000 != 0 => ((v & 0x7FFF) as u64) << 10,
                    Some(v) => (v as u64) << 20,
                };
                let mt_s = e.u16(0x20).filter(|&v| v != 0 && v != 0xFFFF).or_else(|| e.u16(0x15).filter(|&v| v != 0xFFFF)).unwrap_or(0) as u32;
                out.dimms.push(Dimm { locator: e.s(0x10), bank: e.s(0x11), bytes, maker: e.s(0x17), part: e.s(0x1A), mt_s });
            }
            41 => {
                if let Some(a) = e.bdf(9, 10) {
                    out.onboard.push((e.s(4), a));
                }
            }
            127 => break,
            _ => {}
        }
        t = t.get(next..).unwrap_or_default();
    }
    out
}

/// Names for the DIMM sockets in table order: "DIMM_A2" where the board says so, and where it
/// only gives "CHANNEL A" + "DIMM 1", the name printed on the board that this stands for.
pub fn dimm_names(dimms: &[Dimm]) -> Vec<String> {
    let last_num = |s: &str| s.rsplit(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse::<u32>().ok());
    // "DIMM 0" anywhere: the firmware counts from 0, the print on the board from 1.
    let from_zero = dimms.iter().any(|d| last_num(&d.locator) == Some(0));
    dimms
        .iter()
        .map(|d| {
            let bank = d.bank.to_uppercase();
            let channel = bank.find("CHANNEL").and_then(|i| bank[i + 7..].trim_start_matches([' ', '_', '-']).chars().next()).filter(|c| c.is_ascii_alphabetic());
            let generic = d.locator.to_uppercase().strip_prefix("DIMM").is_some_and(|r| r.trim().chars().all(|c| c.is_ascii_digit()));
            match (generic, channel, last_num(&d.locator)) {
                (true, Some(c), Some(n)) => format!("DIMM_{c}{}", n + from_zero as u32),
                _ if d.locator.is_empty() => "DIMM".to_string(),
                _ => d.locator.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(fixed: &[u8], strings: &[&str]) -> Vec<u8> {
        let mut v = fixed.to_vec();
        v[1] = fixed.len() as u8;
        for s in strings {
            v.extend(s.as_bytes());
            v.push(0);
        }
        if strings.is_empty() {
            v.push(0);
        }
        v.push(0);
        v
    }

    #[test]
    fn slots_as_the_x870e_h_reports_them() {
        let mut raw = table(&[9, 0, 0x48, 0, 1, 0xC3, 0x0D, 4, 4, 0, 0, 4, 1, 0, 0, 1, 0], &["PCIEX16(G5)"]);
        raw.extend(table(&[9, 0, 0x4B, 0, 1, 0x17, 0x0A, 3, 4, 3, 0, 4, 1, 0, 0, 0, 0xFF], &["M.2_2(SOCKET3)"]));
        raw.extend(table(&[41, 0, 0x4F, 0, 1, 0x85, 1, 0, 0, 0x0B, 0], &["Reltek 8126 5G LAN"]));
        raw.extend(table(&[127, 0, 0, 0], &[]));
        let t = parse(&raw);
        assert_eq!(t.slots[0], Slot { name: "PCIEX16(G5)".into(), in_use: Some(true), addr: Some((1, 0, 0)) });
        assert_eq!(t.slots[1], Slot { name: "M.2_2(SOCKET3)".into(), in_use: Some(false), addr: None });
        assert_eq!(t.onboard[0].1, (0x0B, 0, 0));
    }

    #[test]
    fn dimm_labels() {
        let d = |bank: &str, loc: &str| Dimm { bank: bank.into(), locator: loc.into(), ..Default::default() };
        let v = [d("P0 CHANNEL A", "DIMM 0"), d("P0 CHANNEL A", "DIMM 1"), d("P0 CHANNEL B", "DIMM 0"), d("P0 CHANNEL B", "DIMM 1")];
        assert_eq!(dimm_names(&v), ["DIMM_A1", "DIMM_A2", "DIMM_B1", "DIMM_B2"]);
        assert_eq!(dimm_names(&[d("BANK 0", "DIMM_A2")]), ["DIMM_A2"]);
        assert_eq!(dimm_names(&[d("BANK 0", "Controller0-ChannelA-DIMM0")]), ["Controller0-ChannelA-DIMM0"]);
    }

    #[test]
    fn broken_tables_do_not_panic() {
        for raw in [&[][..], &[9][..], &[9, 2, 0, 0][..], &[9, 200, 0, 0, 1][..], &[17, 5, 0, 0, 1, b'x'][..], &[9, 4, 0, 0][..]] {
            parse(raw);
        }
        // A slot structure cut before its address.
        let t = parse(&table(&[9, 0, 0, 0, 1, 0, 0, 4], &["SLOT1"]));
        assert_eq!(t.slots[0].addr, None);
    }
}
