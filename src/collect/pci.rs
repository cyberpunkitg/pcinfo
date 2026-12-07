//! PCI device tree through the Configuration Manager API (no admin needed):
//! names, class codes, PCIe link speed/width (current and max) and parents.

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, HSTRING, PCWSTR};

const PCI_FMTID: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const fn pci_key(pid: u32) -> DEVPROPKEY {
    DEVPROPKEY { fmtid: PCI_FMTID, pid }
}
const KEY_BASE_CLASS: DEVPROPKEY = pci_key(3);
const KEY_SUB_CLASS: DEVPROPKEY = pci_key(4);
const KEY_CUR_SPEED: DEVPROPKEY = pci_key(9);
const KEY_CUR_WIDTH: DEVPROPKEY = pci_key(10);
const KEY_MAX_SPEED: DEVPROPKEY = pci_key(11);
const KEY_MAX_WIDTH: DEVPROPKEY = pci_key(12);

const CR_SUCCESS: u32 = 0;
const FILTER_ENUMERATOR_PRESENT: u32 = 0x1 | 0x100; // CM_GETIDLIST_FILTER_ENUMERATOR | _PRESENT

#[derive(Clone, Debug, Default)]
pub struct PciDevice {
    pub instance_id: String,
    pub devinst: u32,
    pub name: String,
    pub vendor: u16,
    pub device: u16,
    pub subsys: u32,
    pub base_class: u8,
    pub sub_class: u8,
    /// PCI bus, device and function numbers.
    pub addr: Option<(u32, u32, u32)>,
    pub location: String,
    pub driver_version: String,
    pub cur_speed: u32,
    pub cur_width: u32,
    pub max_speed: u32,
    pub max_width: u32,
    pub parent: Option<usize>,
    /// Friendly name of the first child (e.g. the disk model behind an NVMe controller).
    pub child_name: Option<String>,
}

impl PciDevice {
    pub fn is_bridge(&self) -> bool {
        self.base_class == 0x06 && self.sub_class == 0x04
    }
    pub fn has_link(&self) -> bool {
        self.max_width > 0
    }
    /// Root ports hang off the ACPI root complex, so they have no PCI parent.
    pub fn is_root_port(&self) -> bool {
        self.is_bridge() && self.parent.is_none()
    }
    /// "00:01.2" style address, or Windows' location text when the numbers are unknown.
    pub fn bdf(&self) -> String {
        match self.addr {
            Some((b, d, f)) => format!("{b:02X}:{d:02X}.{f:X}"),
            None => self.location.clone(),
        }
    }
    pub fn kind(&self) -> &'static str {
        match (self.base_class, self.sub_class) {
            (0x01, 0x08) => "NVMe SSD",
            (0x01, 0x06) => "SATA controller",
            (0x01, _) => "Storage controller",
            (0x02, _) => "Network",
            (0x03, _) => "Graphics",
            (0x04, 0x03) => "Audio",
            (0x04, _) => "Multimedia",
            (0x06, 0x00) => "Host bridge",
            (0x06, 0x01) => "ISA bridge",
            (0x06, 0x04) => "PCI bridge",
            (0x06, _) => "Bridge",
            (0x0C, 0x03) => "USB controller",
            (0x0C, 0x05) => "SMBus",
            (0x0D, _) => "Wireless",
            (0x10, _) => "Encryption",
            (0x11, _) => "Signal processing",
            (0x13, _) => "Non-essential",
            _ => "Other",
        }
    }
}

/// "Gen 4 x8" style text for a link.
pub fn link_text(speed: u32, width: u32) -> String {
    if width == 0 {
        return "—".into();
    }
    let gts = match speed {
        1 => "2.5 GT/s",
        2 => "5 GT/s",
        3 => "8 GT/s",
        4 => "16 GT/s",
        5 => "32 GT/s",
        6 => "64 GT/s",
        _ => "?",
    };
    format!("PCIe {}.0 x{width} ({gts})", speed.max(1))
}

pub fn prop_raw(devinst: u32, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    let mut ty = DEVPROPTYPE(0);
    let mut size = 0u32;
    unsafe {
        let _ = CM_Get_DevNode_PropertyW(devinst, key, &mut ty, None, &mut size, 0);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if CM_Get_DevNode_PropertyW(devinst, key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0).0 != CR_SUCCESS {
            return None;
        }
        buf.truncate(size as usize);
        Some(buf)
    }
}

pub fn prop_string(devinst: u32, key: &DEVPROPKEY) -> Option<String> {
    let b = prop_raw(devinst, key)?;
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    let s = String::from_utf16_lossy(&w[..end]);
    (!s.is_empty()).then_some(s)
}

fn prop_multi(devinst: u32, key: &DEVPROPKEY) -> Vec<String> {
    let Some(b) = prop_raw(devinst, key) else { return Vec::new() };
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|&c| c == 0).filter(|p| !p.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Base and sub class from a "PCI\CC_0600" compatible ID, for devices whose class
/// properties are missing (host bridges).
fn class_from_ids(ids: &[String]) -> Option<(u8, u8)> {
    ids.iter().find_map(|id| {
        let i = id.find("CC_")? + 3;
        let hex = id.get(i..i + 4)?;
        let v = u16::from_str_radix(hex, 16).ok()?;
        Some(((v >> 8) as u8, v as u8))
    })
}

pub fn prop_u32(devinst: u32, key: &DEVPROPKEY) -> Option<u32> {
    let b = prop_raw(devinst, key)?;
    match b.len() {
        1 => Some(b[0] as u32),
        2 => Some(u16::from_le_bytes([b[0], b[1]]) as u32),
        n if n >= 4 => Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        _ => None,
    }
}

fn hex_after(id: &str, tag: &str) -> Option<u32> {
    let i = id.find(tag)? + tag.len();
    let hex: String = id[i..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    u32::from_str_radix(&hex, 16).ok()
}

pub fn enumerate() -> Vec<PciDevice> {
    let filter = HSTRING::from("PCI");
    let mut len = 0u32;
    let mut ids: Vec<String> = Vec::new();
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, &filter, FILTER_ENUMERATOR_PRESENT).0 != CR_SUCCESS || len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(&filter, &mut buf, FILTER_ENUMERATOR_PRESENT).0 != CR_SUCCESS {
            return Vec::new();
        }
        for part in buf.split(|&c| c == 0) {
            if !part.is_empty() {
                ids.push(String::from_utf16_lossy(part));
            }
        }
    }
    let mut devs: Vec<PciDevice> = Vec::new();
    for id in ids {
        let mut inst = 0u32;
        let hid = HSTRING::from(id.as_str());
        if unsafe { CM_Locate_DevNodeW(&mut inst, PCWSTR(hid.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) }.0 != CR_SUCCESS {
            continue;
        }
        let name = prop_string(inst, &DEVPKEY_Device_FriendlyName)
            .or_else(|| prop_string(inst, &DEVPKEY_Device_DeviceDesc))
            .unwrap_or_else(|| id.clone());
        let mut child = 0u32;
        let child_name = (unsafe { CM_Get_Child(&mut child, inst, 0) }.0 == CR_SUCCESS)
            .then(|| prop_string(child, &DEVPKEY_Device_FriendlyName))
            .flatten();
        let class = match (prop_u32(inst, &KEY_BASE_CLASS), prop_u32(inst, &KEY_SUB_CLASS)) {
            (Some(b), Some(s)) => (b as u8, s as u8),
            _ => class_from_ids(&prop_multi(inst, &DEVPKEY_Device_CompatibleIds)).unwrap_or((0xFF, 0xFF)),
        };
        let addr = match (prop_u32(inst, &DEVPKEY_Device_BusNumber), prop_u32(inst, &DEVPKEY_Device_Address)) {
            (Some(bus), Some(a)) => Some((bus, a >> 16, a & 0xFFFF)),
            _ => None,
        };
        devs.push(PciDevice {
            vendor: hex_after(&id, "VEN_").unwrap_or(0) as u16,
            device: hex_after(&id, "DEV_").unwrap_or(0) as u16,
            subsys: hex_after(&id, "SUBSYS_").unwrap_or(0),
            base_class: class.0,
            sub_class: class.1,
            addr,
            location: prop_string(inst, &DEVPKEY_Device_LocationInfo).unwrap_or_default(),
            driver_version: prop_string(inst, &DEVPKEY_Device_DriverVersion).unwrap_or_default(),
            cur_speed: prop_u32(inst, &KEY_CUR_SPEED).unwrap_or(0),
            cur_width: prop_u32(inst, &KEY_CUR_WIDTH).unwrap_or(0),
            max_speed: prop_u32(inst, &KEY_MAX_SPEED).unwrap_or(0),
            max_width: prop_u32(inst, &KEY_MAX_WIDTH).unwrap_or(0),
            instance_id: id,
            devinst: inst,
            name,
            parent: None,
            child_name,
        });
    }
    // Link parents (only PCI parents; root ports hang off the ACPI root complex).
    let by_inst: std::collections::HashMap<u32, usize> = devs.iter().enumerate().map(|(i, d)| (d.devinst, i)).collect();
    for d in devs.iter_mut() {
        let mut p = 0u32;
        if unsafe { CM_Get_Parent(&mut p, d.devinst, 0) }.0 == CR_SUCCESS {
            d.parent = by_inst.get(&p).copied();
        }
    }
    devs
}

/// A display adapter on the PCI bus, found quickly (only the Display device class is listed,
/// not the whole bus as in [`enumerate`]).
#[derive(Clone, Debug)]
pub struct DisplayNode {
    pub devinst: u32,
    pub vendor: u16,
    pub device: u16,
    /// (bus, device, function)
    pub addr: Option<(u32, u32, u32)>,
}

pub fn display_nodes() -> Vec<DisplayNode> {
    // CM_GETIDLIST_FILTER_CLASS | _PRESENT, with the Display class GUID.
    const FILTER_CLASS_PRESENT: u32 = 0x200 | 0x100;
    let filter = HSTRING::from("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let mut len = 0u32;
    let mut out = Vec::new();
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, &filter, FILTER_CLASS_PRESENT).0 != CR_SUCCESS || len == 0 {
            return out;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(&filter, &mut buf, FILTER_CLASS_PRESENT).0 != CR_SUCCESS {
            return out;
        }
        for part in buf.split(|&c| c == 0).filter(|p| !p.is_empty()) {
            let id = String::from_utf16_lossy(part);
            if !id.to_ascii_uppercase().starts_with("PCI\\") {
                continue;
            }
            let mut inst = 0u32;
            let hid = HSTRING::from(id.as_str());
            if CM_Locate_DevNodeW(&mut inst, PCWSTR(hid.as_ptr()), CM_LOCATE_DEVNODE_NORMAL).0 != CR_SUCCESS {
                continue;
            }
            let addr = match (prop_u32(inst, &DEVPKEY_Device_BusNumber), prop_u32(inst, &DEVPKEY_Device_Address)) {
                (Some(bus), Some(a)) => Some((bus, a >> 16, a & 0xFFFF)),
                _ => None,
            };
            out.push(DisplayNode {
                devinst: inst,
                vendor: hex_after(&id, "VEN_").unwrap_or(0) as u16,
                device: hex_after(&id, "DEV_").unwrap_or(0) as u16,
                addr,
            });
        }
    }
    out
}

/// Ancestors from the device up to the root port (nearest first).
pub fn ancestors(devs: &[PciDevice], idx: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut cur = devs[idx].parent;
    while let Some(p) = cur {
        if out.contains(&p) {
            break;
        }
        out.push(p);
        cur = devs[p].parent;
    }
    out
}

/// The top of a card or chip that has its own PCIe switch in front of the device:
/// AMD RDNA graphics cards (and some NVIDIA ones), USB4 controllers. Windows reports link
/// speed/width only for endpoints, so behind such a switch the endpoint shows the
/// internal link, and the card's real link to the board is not visible here.
/// Walks bridges of the device's own vendor, but never into the root port, and not at all
/// when the platform has the same vendor (AMD chipset devices sit behind AMD switches).
pub fn card_top(devs: &[PciDevice], idx: usize) -> usize {
    let up = ancestors(devs, idx);
    let vendor = devs[idx].vendor;
    if up.last().is_some_and(|&r| devs[r].vendor == vendor) {
        return idx;
    }
    let mut top = idx;
    for a in up {
        if devs[a].vendor == vendor && devs[a].is_bridge() && !devs[a].is_root_port() {
            top = a;
        } else {
            break;
        }
    }
    top
}

/// True when the device sits behind a switch on its own card and so reports only that
/// internal link.
pub fn behind_card_switch(devs: &[PciDevice], idx: usize) -> bool {
    let top = card_top(devs, idx);
    top != idx && !devs[top].has_link()
}

/// Bridges between the device (or its card's upstream port) and the root port, nearest first.
/// One bridge = a CPU root port; more = behind a switch, usually the chipset.
pub fn upstream_path(devs: &[PciDevice], idx: usize) -> Vec<usize> {
    ancestors(devs, card_top(devs, idx))
}

pub fn root_port(devs: &[PciDevice], idx: usize) -> Option<usize> {
    ancestors(devs, idx).last().copied().filter(|&r| devs[r].is_root_port())
}

pub fn via_chipset(devs: &[PciDevice], idx: usize) -> Option<bool> {
    let path = upstream_path(devs, idx);
    if path.is_empty() {
        return None;
    }
    Some(path.len() > 1)
}

/// Devices behind the other root ports of the same lane group as `root`. On AMD and Intel
/// desktop CPUs the ports that share one PCI device number on bus 0 (00:01.1, 00:01.2, ...)
/// are pieces of one block of CPU lanes: when the board bifurcates the x16 slot for M.2
/// slots, the SSDs show up on the sibling ports.
pub fn lane_group_neighbours(devs: &[PciDevice], root: usize) -> Vec<usize> {
    let Some((bus, dev, func)) = devs[root].addr else { return Vec::new() };
    let siblings: Vec<usize> = devs
        .iter()
        .enumerate()
        .filter(|(i, d)| *i != root && d.is_root_port() && d.addr.is_some_and(|(b, dv, f)| b == bus && dv == dev && f != func))
        .map(|(i, _)| i)
        .collect();
    devs.iter()
        .enumerate()
        .filter(|(i, d)| !d.is_bridge() && root_port(devs, *i).is_some_and(|r| siblings.contains(&r)))
        .map(|(i, _)| i)
        .collect()
}
