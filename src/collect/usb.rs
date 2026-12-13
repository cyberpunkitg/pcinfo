//! Peripherals tab: the USB tree (controller → hub → device) with the speed each device
//! really runs at, the power it asks for and its driver; Bluetooth devices with battery
//! level where Windows has it. Reads the hubs the way Microsoft's USBView does (no admin).

use super::pci::{prop_raw, prop_string};
use crate::model::{Level, Section, Table};
use std::collections::HashMap;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Devices::Usb::{
    GUID_DEVINTERFACE_USB_HUB, IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, IOCTL_USB_GET_NODE_CONNECTION_DRIVERKEY_NAME,
    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, IOCTL_USB_GET_NODE_INFORMATION,
};
use windows::Win32::Foundation::{CloseHandle, DEVPROPKEY, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{GUID, HSTRING, PCWSTR};

const CR_SUCCESS: u32 = 0;
/// CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT.
const FILTER_ENUMERATOR_PRESENT: u32 = 0x1 | 0x100;

/// A present device node.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub driver_key: String,
    pub problem: Option<u32>,
}

fn utf16z(b: &[u16]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..end])
}

pub(crate) fn locate(id: &str) -> Option<u32> {
    let mut inst = 0u32;
    let h = HSTRING::from(id);
    (unsafe { CM_Locate_DevNodeW(&mut inst, PCWSTR(h.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) }.0 == CR_SUCCESS).then_some(inst)
}

fn device_id(inst: u32) -> String {
    let mut buf = [0u16; 512];
    unsafe {
        let _ = CM_Get_Device_IDW(inst, &mut buf, 0);
    }
    utf16z(&buf)
}

/// The name a device reports for itself (its USB product string) when Windows has it,
/// otherwise the Device Manager name.
pub fn device_name(inst: u32) -> String {
    let generic = |s: &String| {
        let l = s.to_lowercase();
        l.contains("composite device") || l == "usb input device" || l.starts_with("generic usb") || l.starts_with("usb device")
    };
    let friendly = prop_string(inst, &DEVPKEY_Device_FriendlyName).or_else(|| prop_string(inst, &DEVPKEY_Device_DeviceDesc));
    let reported = prop_string(inst, &DEVPKEY_Device_BusReportedDeviceDesc);
    match (friendly, reported) {
        (Some(f), Some(r)) if generic(&f) && !r.trim().is_empty() => r.trim().to_string(),
        (Some(f), _) => f,
        (None, Some(r)) => r,
        _ => "Unknown device".into(),
    }
}

/// Where a USB port is, from the board's ACPI tables (`_PLD`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    Front,
    Rear,
    /// Reachable by the user, but the firmware does not say on which side.
    Outside,
    /// On the board itself (Bluetooth, LED controller), not a socket.
    Internal,
    #[default]
    Unknown,
}

impl Place {
    pub fn label(self) -> &'static str {
        match self {
            Place::Front => "front",
            Place::Rear => "rear",
            Place::Outside => "external port",
            Place::Internal => "on the board",
            Place::Unknown => "",
        }
    }

    /// `_PLD` buffer: bit 64 "user visible", bits 67-69 the panel (4 front, 5 back). Many
    /// boards leave the panel at 0 ("top") for every port, which says nothing.
    pub fn from_pld(b: &[u8]) -> Place {
        let Some(&v) = b.get(8) else { return Place::Unknown };
        match (v & 1 != 0, v >> 3 & 7) {
            (false, _) => Place::Internal,
            (true, 4) => Place::Front,
            (true, 5) => Place::Rear,
            _ => Place::Outside,
        }
    }
}

fn problem(inst: u32) -> Option<u32> {
    let mut status = CM_DEVNODE_STATUS_FLAGS(0);
    let mut prob = CM_PROB(0);
    let ok = unsafe { CM_Get_DevNode_Status(&mut status, &mut prob, inst, 0) }.0 == CR_SUCCESS;
    (ok && status.0 & DN_HAS_PROBLEM.0 != 0).then_some(prob.0)
}

fn node(inst: u32) -> Node {
    Node {
        id: device_id(inst),
        name: device_name(inst),
        driver_key: prop_string(inst, &DEVPKEY_Device_Driver).unwrap_or_default(),
        problem: problem(inst),
    }
}

/// Present device instance IDs from one enumerator ("USB", "BTHENUM"...).
pub fn ids(enumerator: &str) -> Vec<String> {
    let filter = HSTRING::from(enumerator);
    let mut len = 0u32;
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, &filter, FILTER_ENUMERATOR_PRESENT).0 != CR_SUCCESS || len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(&filter, &mut buf, FILTER_ENUMERATOR_PRESENT).0 != CR_SUCCESS {
            return Vec::new();
        }
        buf.split(|&c| c == 0).filter(|p| !p.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// Device interface paths of a class, with the instance ID each belongs to.
pub(crate) fn interfaces(class: &GUID) -> Vec<(String, String)> {
    let mut len = 0u32;
    let mut out = Vec::new();
    unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut len, class, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT).0 != CR_SUCCESS || len == 0 {
            return out;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(class, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT).0 != CR_SUCCESS {
            return out;
        }
        for p in buf.split(|&c| c == 0).filter(|p| !p.is_empty()) {
            let path = String::from_utf16_lossy(p);
            let hp = HSTRING::from(path.as_str());
            let mut ty = DEVPROPTYPE(0);
            let mut b = [0u16; 512];
            let mut size = (b.len() * 2) as u32;
            if CM_Get_Device_Interface_PropertyW(PCWSTR(hp.as_ptr()), &DEVPKEY_Device_InstanceId, &mut ty, Some(b.as_mut_ptr().cast()), &mut size, 0).0 == CR_SUCCESS {
                out.push((path, utf16z(&b)));
            }
        }
    }
    out
}

/// What a hub port reports about the device on it.
#[derive(Clone, Debug, Default)]
pub struct Port {
    pub connected: bool,
    pub speed: u8,
    pub is_hub: bool,
    pub bcd_usb: u16,
    pub vid: u16,
    pub pid: u16,
    pub super_speed: bool,
    pub super_capable: bool,
    pub super_plus: bool,
    pub super_plus_capable: bool,
    pub max_power_ma: Option<u32>,
    pub driver_key: String,
}

struct Hub(HANDLE);

impl Drop for Hub {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Hub {
    fn open(path: &str) -> Option<Hub> {
        let h = unsafe { CreateFileW(&HSTRING::from(path), GENERIC_WRITE.0, FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()?;
        Some(Hub(h))
    }

    /// `in_len` bytes of `buf` go in (`usize::MAX` = all of it); the answer comes back in `buf`.
    fn ioctl(&self, code: u32, buf: &mut [u8], in_len: usize) -> Option<usize> {
        let in_len = in_len.min(buf.len());
        let mut ret = 0u32;
        unsafe { DeviceIoControl(self.0, code, Some(buf.as_ptr().cast()), in_len as u32, Some(buf.as_mut_ptr().cast()), buf.len() as u32, Some(&mut ret), None) }
            .ok()
            .map(|_| ret as usize)
    }

    fn ports(&self) -> u32 {
        let mut b = [0u8; 128];
        // USB_NODE_INFORMATION: NodeType (4 bytes), then the hub descriptor; bNumberOfPorts at 6.
        match self.ioctl(IOCTL_USB_GET_NODE_INFORMATION, &mut b, usize::MAX) {
            Some(n) if n >= 7 => b[6] as u32,
            _ => 0,
        }
    }

    fn port(&self, index: u32) -> Port {
        let mut p = Port::default();
        // USB_NODE_CONNECTION_INFORMATION_EX (packed): index 0..4, device descriptor 4..22,
        // config 22, speed 23, is-hub 24, address 25..27, open pipes 27..31, status 31..35.
        let mut b = vec![0u8; 512];
        b[..4].copy_from_slice(&index.to_le_bytes());
        if self.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &mut b, usize::MAX).is_none() {
            return p;
        }
        let u16at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        p.connected = u32::from_le_bytes([b[31], b[32], b[33], b[34]]) == 1;
        if !p.connected {
            return p;
        }
        p.bcd_usb = u16at(6);
        p.vid = u16at(12);
        p.pid = u16at(14);
        p.speed = b[23];
        p.is_hub = b[24] != 0;
        // V2: which protocols the port and device support and run at.
        let mut v = [0u8; 16];
        v[..4].copy_from_slice(&index.to_le_bytes());
        v[4..8].copy_from_slice(&16u32.to_le_bytes());
        v[8..12].copy_from_slice(&7u32.to_le_bytes()); // USB 1.1, 2.0 and 3.x
        if self.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, &mut v, 16).is_some() {
            let f = u32::from_le_bytes([v[12], v[13], v[14], v[15]]);
            p.super_speed = f & 1 != 0;
            p.super_capable = f & 2 != 0;
            p.super_plus = f & 4 != 0;
            p.super_plus_capable = f & 8 != 0;
        }
        // Driver key, to find the device node.
        let mut d = vec![0u8; 1024];
        d[..4].copy_from_slice(&index.to_le_bytes());
        if let Some(n) = self.ioctl(IOCTL_USB_GET_NODE_CONNECTION_DRIVERKEY_NAME, &mut d, usize::MAX)
            && n > 8
        {
            let w: Vec<u16> = d[8..n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            p.driver_key = utf16z(&w);
        }
        // Configuration descriptor: bMaxPower (2 mA units, 8 mA at SuperSpeed).
        let mut r = vec![0u8; 12 + 9];
        r[..4].copy_from_slice(&index.to_le_bytes());
        r[4] = 0x80; // device-to-host, standard, device
        r[5] = 6; // GET_DESCRIPTOR
        r[6..8].copy_from_slice(&0x0200u16.to_le_bytes()); // configuration descriptor 0
        r[10..12].copy_from_slice(&9u16.to_le_bytes());
        if let Some(n) = self.ioctl(IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, &mut r, usize::MAX)
            && n >= 12 + 9
            && r[13] == 2
        {
            let unit = if p.super_speed { 8 } else { 2 };
            p.max_power_ma = Some(r[12 + 8] as u32 * unit);
        }
        p
    }
}

fn speed_text(p: &Port) -> String {
    if p.super_plus {
        return "USB 3.2 Gen 2 (10 Gbit/s or more)".into();
    }
    if p.super_speed || p.speed == 3 {
        return "USB 3.x (5 Gbit/s)".into();
    }
    match p.speed {
        0 => "USB 1.x Low Speed (1.5 Mbit/s)".into(),
        1 => "USB 1.x Full Speed (12 Mbit/s)".into(),
        2 => "USB 2.0 (480 Mbit/s)".into(),
        _ => String::new(),
    }
}

/// A device on a USB port, with what hangs below it when it is a hub.
#[derive(Clone, Debug, Default)]
pub struct Device {
    /// "10", or "3.1" behind the hub on port 3.
    pub port: String,
    pub name: String,
    pub speed: String,
    pub is_hub: bool,
    pub max_power_ma: Option<u32>,
    pub vid: u16,
    pub pid: u16,
    pub place: Place,
    /// Why it is not fine: a Device Manager problem or a SuperSpeed device at USB 2.0.
    pub trouble: Option<String>,
    /// Supports USB 3 but runs at USB 2.0.
    slow: bool,
    pub children: Vec<Device>,
}

impl Device {
    pub fn ids(&self) -> String {
        format!("{:04X}:{:04X}", self.vid, self.pid)
    }
}

/// A USB host controller and the devices on its root hub.
#[derive(Clone, Debug, Default)]
pub struct Controller {
    pub name: String,
    /// The controller's device node (a PCI device).
    pub devinst: Option<u32>,
    pub devices: Vec<Device>,
}

struct Ctx {
    by_driver: HashMap<String, Node>,
    hub_paths: HashMap<String, String>,
}

/// The devices on one hub, recursing into hubs below it.
fn hub_devices(ctx: &Ctx, path: &str, prefix: &str) -> Vec<Device> {
    let Some(hub) = Hub::open(path) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 1..=hub.ports() {
        let p = hub.port(i);
        if !p.connected {
            continue;
        }
        let port = if prefix.is_empty() { i.to_string() } else { format!("{prefix}.{i}") };
        let node = ctx.by_driver.get(&p.driver_key.to_uppercase());
        let slow = p.super_capable && !p.super_speed && !p.is_hub;
        let trouble = if slow { Some("Runs at USB 2.0 but supports USB 3".to_string()) } else { node.and_then(|n| n.problem).map(|pr| format!("Problem (code {pr})")) };
        let children = match node.filter(|_| p.is_hub).and_then(|n| ctx.hub_paths.get(&n.id.to_uppercase())) {
            Some(child) => hub_devices(ctx, child, &port),
            None => Vec::new(),
        };
        out.push(Device {
            name: node.map(|n| n.name.clone()).unwrap_or_else(|| format!("Device {:04X}:{:04X}", p.vid, p.pid)),
            speed: speed_text(&p),
            is_hub: p.is_hub,
            max_power_ma: p.max_power_ma,
            vid: p.vid,
            pid: p.pid,
            place: node.and_then(|n| locate(&n.id)).and_then(|d| prop_raw(d, &DEVPKEY_Device_PhysicalDeviceLocation)).map(|b| Place::from_pld(&b)).unwrap_or_default(),
            trouble,
            slow,
            children,
            port,
        });
    }
    out
}

/// Every USB host controller with its devices.
pub fn tree() -> Vec<Controller> {
    // Every present USB device node, by driver key (what a hub port reports).
    let mut by_driver = HashMap::new();
    for id in ids("USB") {
        if let Some(inst) = locate(&id) {
            let n = node(inst);
            if !n.driver_key.is_empty() {
                by_driver.insert(n.driver_key.to_uppercase(), n);
            }
        }
    }
    let hubs = interfaces(&GUID_DEVINTERFACE_USB_HUB);
    let hub_paths: HashMap<String, String> = hubs.iter().map(|(p, id)| (id.to_uppercase(), p.clone())).collect();
    let ctx = Ctx { by_driver, hub_paths };

    // Root hubs: hubs whose parent is not a USB device (it is the PCI host controller).
    let mut roots: Vec<(String, String, Option<u32>)> = Vec::new();
    for (path, id) in &hubs {
        if !id.to_uppercase().starts_with("USB\\ROOT_HUB") {
            continue;
        }
        let Some(inst) = locate(id) else { continue };
        let mut parent = 0u32;
        let parent = (unsafe { CM_Get_Parent(&mut parent, inst, 0) }.0 == CR_SUCCESS).then_some(parent);
        roots.push((parent.map_or("USB controller".into(), device_name), path.clone(), parent));
    }
    roots.sort();
    roots.into_iter().map(|(name, path, devinst)| Controller { name, devinst, devices: hub_devices(&ctx, &path, "") }).collect()
}

/// Table rows for devices and what is below them, indented by depth.
fn rows(devices: &[Device], depth: usize, t: &mut Table, notes: &mut Vec<String>) {
    for d in devices {
        if d.slow {
            notes.push(format!("{} (port {}) supports USB 3 but runs at USB 2.0 speed: plug it into a USB 3 port (blue/red/teal) with a USB 3 cable, without a USB 2 hub in between.", d.name, d.port));
        }
        let indent = "    ".repeat(depth);
        t.row(
            if d.trouble.is_some() { Level::Warn } else { Level::Normal },
            vec![
                d.port.clone(),
                if d.is_hub { format!("{indent}{} (hub)", d.name) } else { format!("{indent}{}", d.name) },
                d.speed.clone(),
                d.max_power_ma.map(|m| format!("{m} mA")).unwrap_or_default(),
                d.ids(),
                d.trouble.clone().unwrap_or_else(|| "OK".into()),
            ],
        );
        rows(&d.children, depth + 1, t, notes);
    }
}

pub fn collect() -> Vec<Section> {
    let mut out = Vec::new();
    let mut all_notes = Vec::new();
    let tree = tree();
    for c in &tree {
        let mut t = Table::new(&["Port", "Device", "Speed", "Power asked", "VID:PID", "Status"]);
        rows(&c.devices, 0, &mut t, &mut all_notes);
        let mut s = Section::new(c.name.clone());
        if t.rows.is_empty() {
            s.collapsed = true;
            s.note("Nothing connected.");
        } else {
            s.table = Some(t);
        }
        out.push(s);
    }
    if tree.is_empty() {
        let mut s = Section::new("USB");
        s.note("No USB host controller found.");
        out.push(s);
    }
    let mut head = Section::new("USB devices");
    head.note("Each USB controller with the devices on it, hubs indented. \"Power asked\" is what the device requests from the port (USB 2.0 ports give up to 500 mA, USB 3 ports 900 mA).");
    for n in all_notes {
        head.kv_level("Check", n, Level::Warn, None);
    }
    out.insert(0, head);
    out.push(bluetooth());
    out
}

/// Battery level some Bluetooth devices report (headsets, controllers, mice).
const KEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };

fn bluetooth() -> Section {
    let mut s = Section::new("Bluetooth devices");
    // Each device shows up once per profile ("... Hands-Free AG", "... Avrcp Transport"):
    // merged into the shortest name they start with, keeping any battery level.
    let mut list: Vec<(String, Option<u8>, String)> = Vec::new();
    for enumerator in ["BTHENUM", "BTHLE", "BTHLEDEVICE"] {
        for id in ids(enumerator) {
            let Some(inst) = locate(&id) else { continue };
            let name = device_name(inst);
            let l = name.to_lowercase();
            if l.contains("service") || l.contains("attribute") || l.contains("enumerator") || l == "generic access profile" || l.contains("xinput compatible") {
                continue;
            }
            let battery = prop_raw(inst, &KEY_BT_BATTERY).and_then(|b| b.first().copied()).filter(|&v| v <= 100);
            let st = problem(inst).map(|p| format!("Problem (code {p})")).unwrap_or_else(|| "OK".into());
            list.push((name, battery, st));
        }
    }
    list.sort_by_key(|e| e.0.len());
    let mut merged: Vec<(String, Option<u8>, String)> = Vec::new();
    for (name, battery, st) in list {
        if let Some(m) = merged.iter_mut().find(|m| name == m.0 || name.starts_with(&format!("{} ", m.0))) {
            m.1 = m.1.or(battery);
            if st != "OK" {
                m.2 = st;
            }
        } else {
            merged.push((name, battery, st));
        }
    }
    merged.sort();
    let mut t = Table::new(&["Device", "Battery", "Status"]);
    for (name, battery, st) in merged {
        let level = if battery.is_some_and(|b| b <= 15) { Level::Warn } else { Level::Normal };
        t.row(level, vec![name, battery.map(|b| format!("{b}%")).unwrap_or_default(), st]);
    }
    if t.rows.is_empty() {
        s.note("No paired Bluetooth devices are present.");
    } else {
        s.note("Battery level is shown where the device reports it to Windows. Wired and USB-dongle headsets (HyperX and the like) report it only to their maker's app.");
        s.table = Some(t);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::Place;

    #[test]
    fn port_places() {
        let pld = |b8: u8| [0x82, 0, 0, 0, 0, 0, 0, 0, b8, 0, 0, 0x11, 0, 0, 0, 0];
        assert_eq!(Place::from_pld(&pld(0x01)), Place::Outside); // panel "top": ASUS X870E-H
        assert_eq!(Place::from_pld(&pld(0x00)), Place::Internal);
        assert_eq!(Place::from_pld(&pld(0x21)), Place::Front);
        assert_eq!(Place::from_pld(&pld(0x29)), Place::Rear);
        assert_eq!(Place::from_pld(&[]), Place::Unknown);
    }
}
