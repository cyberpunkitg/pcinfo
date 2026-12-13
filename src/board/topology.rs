//! What is plugged in where. Slots come from SMBIOS Type 9 and are matched to the PCI tree
//! by address; memory from Type 17; drives by the controller they hang off; USB from the
//! hub tree; monitors from DisplayConfig. A device that fits no connector goes to
//! [`Topology::unassigned`], so nothing that was found is lost.
//!
//! Runs on the watcher's thread, once at start and after a device change; live values come
//! from the sensors.

use super::layout::{self, Source};
use super::{BoardLayout, DeviceId, Element, Status, Upstream};
use crate::collect::pci::{self, PciDevice};
use crate::collect::smbios::{self, Bdf, Slot, Tables};
use crate::collect::{disk_ioctl, displays_win, pcie, usb};
use crate::model::{Level, fmt_bytes, fmt_bytes_dec};
use std::collections::HashMap;
use std::sync::Mutex;
use windows::Win32::Devices::DeviceAndDriverInstallation::CM_Get_Parent;
use windows::Win32::Devices::Properties::{DEVPKEY_Device_FriendlyName, DEVPKEY_Device_LocationInfo, DEVPKEY_Device_LocationPaths};
use windows::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;

/// A device without a connector.
#[derive(Clone, Debug)]
pub struct Loose {
    pub id: DeviceId,
    pub name: String,
    pub detail: String,
    /// Writing this into an element's `bind` puts the device there.
    pub key: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Monitor {
    pub name: String,
    pub gpu: String,
    /// "DisplayPort", "HDMI".
    pub output: &'static str,
    pub mode: String,
}

#[derive(Clone, Debug)]
pub struct UsbBranch {
    pub controller: usb::Controller,
    pub bdf: String,
    pub via: Option<Upstream>,
}

#[derive(Clone, Debug, Default)]
pub struct Topology {
    pub layout: BoardLayout,
    pub source: Source,
    pub product: String,
    pub usb: Vec<UsbBranch>,
    pub monitors: Vec<Monitor>,
    pub unassigned: Vec<Loose>,
}

/// A drive and the controller it hangs off.
struct Disk {
    number: u32,
    name: String,
    size: u64,
    /// Index of the controller in the PCI list.
    ctl: usize,
    /// Port on an AHCI controller.
    port: Option<u32>,
}

/// The port number from "...#ATA(C01T00L00)", or from "Bus Number 1, Target Id 0, LUN 0"
/// (Windows' AHCI driver reports its port as the bus).
fn ata_port(path: &str, location: &str) -> Option<u32> {
    let digits = |s: &str| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok();
    let after = |s: &str, tag: &str| s.find(tag).and_then(|i| digits(&s[i + tag.len()..]));
    after(path, "ATA(C").or_else(|| after(location, "Bus Number "))
}

fn disks(devs: &[PciDevice]) -> Vec<Disk> {
    let mut out = Vec::new();
    for (path, id) in usb::interfaces(&GUID_DEVINTERFACE_DISK) {
        let Some(inst) = usb::locate(&id) else { continue };
        // Up to the PCI controller. USB drives end at a USB controller and are in the USB
        // tree already; a virtual disk has no controller at all.
        let (mut cur, mut ctl) = (inst, None);
        for _ in 0..12 {
            let mut up = 0u32;
            if unsafe { CM_Get_Parent(&mut up, cur, 0) }.0 != 0 {
                break;
            }
            cur = up;
            if let Some(i) = devs.iter().position(|d| d.devinst == cur) {
                ctl = Some(i);
                break;
            }
        }
        let Some(ctl) = ctl.filter(|&i| devs[i].base_class == 0x01) else { continue };
        let drive = disk_ioctl::Drive::open_path(&path, false).ok();
        let Some(number) = drive.as_ref().and_then(|d| d.number()) else { continue };
        let text = |key| pci::prop_string(inst, key).unwrap_or_default();
        out.push(Disk {
            number,
            name: text(&DEVPKEY_Device_FriendlyName),
            size: drive.and_then(|d| d.size()).unwrap_or(0),
            ctl,
            port: ata_port(&text(&DEVPKEY_Device_LocationPaths), &text(&DEVPKEY_Device_LocationInfo)),
        });
    }
    out.sort_by_key(|d| d.number);
    out
}

/// The devices in the slot at `addr`. Firmware gives either the device's own address or
/// that of the port above it.
fn in_slot(devs: &[PciDevice], addr: Bdf) -> Vec<usize> {
    let Some(i) = devs.iter().position(|d| d.addr == Some(addr)) else { return Vec::new() };
    if !devs[i].is_bridge() {
        return vec![i];
    }
    (0..devs.len()).filter(|&d| !devs[d].is_bridge() && pci::ancestors(devs, d).contains(&i)).collect()
}

/// What a slot is known for, when the card has several functions (graphics before its audio).
fn rank(d: &PciDevice) -> u8 {
    match (d.base_class, d.sub_class) {
        (0x03, _) => 0,
        (0x01, 0x08) => 1,
        (0x01, _) => 2,
        (0x02 | 0x0D, _) => 3,
        (0x04, 0x00 | 0x80) => 4,
        (0x0C, _) => 5,
        _ => 6,
    }
}

fn is_nvme(d: &PciDevice) -> bool {
    d.base_class == 0x01 && d.sub_class == 0x08
}

/// Devices a person plugs in or looks for; the rest of the PCI tree is the chipset's plumbing.
fn notable(d: &PciDevice) -> bool {
    !d.is_bridge() && rank(d) <= 4 && (d.base_class != 0x01 || is_nvme(d))
}

fn via(devs: &[PciDevice], i: usize) -> Option<Upstream> {
    pci::via_chipset(devs, i).map(|c| if c { Upstream::Chipset } else { Upstream::Cpu })
}

/// "PCIe 5.0 x16 (32 GT/s)" → "PCIe 5.0 x16".
fn short(link: &str) -> String {
    link.split(" (").next().unwrap_or_default().to_string()
}

fn join<const N: usize>(parts: [String; N], sep: &str) -> String {
    parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(sep)
}

struct GpuInfo {
    name: String,
    link: String,
    /// Why it runs with fewer lanes than it has, from the PCIe tab's own check.
    why: Option<String>,
    integrated: bool,
}

/// (generation, lanes) by device instance ID.
type Links = HashMap<String, Option<(u32, u32)>>;

/// The slot link each graphics driver reports. Asked once: the question can wake a sleeping
/// laptop GPU, and the lane count does not change while Windows runs.
fn vendor_links(devs: &[PciDevice], fresh: bool) -> Links {
    static CACHE: Mutex<Option<Links>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let gpus: Vec<&PciDevice> = devs.iter().filter(|d| d.base_class == 0x03).collect();
    if let Some(known) = cache.as_ref().filter(|c| !fresh && gpus.iter().all(|g| c.contains_key(&g.instance_id))) {
        return known.clone();
    }
    let providers = crate::providers::gpu::all();
    let map: Links =
        gpus.iter().map(|g| (g.instance_id.clone(), providers.iter().find(|p| p.gpu().devinst == Some(g.devinst)).and_then(|p| p.pcie_link()))).collect();
    *cache = Some(map.clone());
    map
}

fn gpu_infos(devs: &[PciDevice], gpus: &[crate::hw::Gpu], fresh: bool) -> HashMap<usize, GpuInfo> {
    let links = vendor_links(devs, fresh);
    let mut out = HashMap::new();
    for (i, d) in devs.iter().enumerate().filter(|(_, d)| d.base_class == 0x03) {
        let hw = gpus.iter().find(|g| g.devinst == Some(d.devinst));
        let s = pcie::gpu_bus_section(devs, i, links.get(&d.instance_id).copied().flatten(), "");
        let link = s.rows.iter().find(|r| r.key == "Link now").map(|r| short(&r.value)).unwrap_or_default();
        let why = s
            .rows
            .iter()
            .find(|r| r.key.starts_with("Why x") && r.level == Level::Warn)
            .map(|r| format!("{}: {}. {}", r.key, r.value, r.hint.as_deref().unwrap_or_default()));
        out.insert(i, GpuInfo { name: hw.map_or(d.name.clone(), |g| g.name.trim().to_string()), link, why, integrated: hw.is_some_and(|g| g.integrated) });
    }
    out
}

/// Network adapters by description: whether the cable is in (or Wi-Fi is connected), and the speed.
fn net_links() -> HashMap<String, (bool, u64)> {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2};
    let mut out = HashMap::new();
    unsafe {
        let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut t).0 != 0 || t.is_null() {
            return out;
        }
        let rows = std::slice::from_raw_parts(std::ptr::addr_of!((*t).Table).cast::<MIB_IF_ROW2>(), (*t).NumEntries as usize);
        for r in rows {
            let end = r.Description.iter().position(|&c| c == 0).unwrap_or(r.Description.len());
            // IfOperStatusUp = 1.
            out.insert(String::from_utf16_lossy(&r.Description[..end]), (r.OperStatus.0 == 1, r.ReceiveLinkSpeed));
        }
        FreeMibTable(t.cast());
    }
    out
}

fn net_text(up: Option<&(bool, u64)>) -> String {
    match up {
        Some((true, bps)) if *bps > 0 && *bps < 1_000_000_000_000 => {
            if *bps >= 1_000_000_000 { format!("connected, {} Gbit/s", (*bps as f64 / 1e8).round() / 10.0) } else { format!("connected, {} Mbit/s", bps / 1_000_000) }
        }
        Some((true, _)) => "connected".into(),
        Some((false, _)) => "not connected".into(),
        None => String::new(),
    }
}

/// "M.2_1(SOCKET3)" is the layout's "M.2_1".
fn same_slot(e: &Element, smbios: &str) -> bool {
    let n = e.smbios.as_deref().unwrap_or(&e.name).to_uppercase();
    let s = smbios.to_uppercase();
    s == n || s.strip_prefix(&n).is_some_and(|rest| rest.trim_start().starts_with('('))
}

/// Everything the matching needs, gathered once.
struct Found<'a> {
    devs: &'a [PciDevice],
    disks: Vec<Disk>,
    gpus: HashMap<usize, GpuInfo>,
    net: HashMap<String, (bool, u64)>,
}

impl Found<'_> {
    fn disk_name(&self, d: &Disk) -> String {
        if d.size > 0 { format!("{} ({})", d.name, fmt_bytes_dec(d.size)) } else { d.name.clone() }
    }

    fn discrete(&self, i: usize) -> bool {
        self.gpus.get(&i).is_some_and(|g| !g.integrated)
    }

    /// Who the device is, its name and its link.
    fn describe(&self, i: usize) -> (DeviceId, String, String) {
        let d = &self.devs[i];
        let link = if d.has_link() { short(&pci::link_text(d.cur_speed, d.cur_width)) } else { String::new() };
        if let Some(g) = self.gpus.get(&i) {
            return (DeviceId::Gpu(g.name.clone()), g.name.clone(), g.link.clone());
        }
        if let Some(k) = self.disks.iter().find(|k| k.ctl == i && is_nvme(d)) {
            return (DeviceId::Drive(k.number), self.disk_name(k), link);
        }
        let state = if matches!(d.base_class, 0x02 | 0x0D) { net_text(self.net.get(&d.name)) } else { String::new() };
        (DeviceId::Pci { name: d.name.clone(), bdf: d.bdf() }, d.name.clone(), join([link, state], ", "))
    }

    fn fill(&self, e: &mut Element, i: usize) {
        let (id, what, link) = self.describe(i);
        e.status = Status::Used;
        e.warning = self.gpus.get(&i).and_then(|g| g.why.clone());
        e.via = via(self.devs, i);
        (e.device, e.what, e.link) = (Some(id), what, link);
    }
}

/// Puts the PCI devices into the layout's slots. Returns the PCI devices that got a place.
/// Devices in slots that have lanes of their own, by the layout of this board. Empty when the
/// layout does not say which slots share lanes.
pub fn own_lanes(devs: &[PciDevice]) -> Vec<usize> {
    let t = smbios::read();
    layout::load(&t.board).map(|(l, _)| own_lanes_by(&l, &t.slots, devs)).unwrap_or_default()
}

fn own_lanes_by(l: &BoardLayout, slots: &[Slot], devs: &[PciDevice]) -> Vec<usize> {
    if l.elements().all(|(_, e)| e.shares_lanes_with.is_none()) {
        return Vec::new();
    }
    let own = |s: &&Slot| l.m2_slots.iter().chain(&l.pcie_slots).any(|e| same_slot(e, &s.name) && e.shares_lanes_with.is_none());
    slots.iter().filter(own).filter_map(|s| s.addr).flat_map(|a| in_slot(devs, a)).collect()
}

fn place_slots(l: &mut BoardLayout, slots: &[Slot], f: &Found) -> Vec<usize> {
    let mut used: Vec<usize> = Vec::new();
    for s in slots {
        let Some(e) = l.pcie_slots.iter_mut().chain(&mut l.m2_slots).chain(&mut l.rear_io).find(|e| e.device.is_none() && same_slot(e, &s.name)) else { continue };
        let mut here: Vec<usize> = s.addr.map(|a| in_slot(f.devs, a)).unwrap_or_default().into_iter().filter(|i| !used.contains(i)).collect();
        here.sort_by_key(|&i| rank(&f.devs[i]));
        if let Some(&first) = here.first() {
            f.fill(e, first);
            used.extend(here);
        } else {
            e.status = match s.in_use {
                Some(true) => Status::Used,
                Some(false) => Status::Empty,
                None => Status::Unknown,
            };
            if e.status == Status::Used {
                e.what = "In use (device not identified)".into();
            }
        }
    }
    if slots.is_empty() {
        // No slot table: the graphics card goes to the first slot with the same lanes, and an
        // SSD to an M.2 slot only when that leaves no choice.
        for i in 0..f.devs.len() {
            let Some(up) = via(f.devs, i) else { continue };
            let fits = |e: &Element| e.device.is_none() && e.upstream.is_none_or(|u| u == up);
            if f.discrete(i) {
                if let Some(e) = l.pcie_slots.iter_mut().find(|e| fits(e)) {
                    f.fill(e, i);
                    used.push(i);
                }
            } else if is_nvme(&f.devs[i]) {
                let ssds = (0..f.devs.len()).filter(|&k| is_nvme(&f.devs[k]) && via(f.devs, k) == Some(up)).count();
                let mut free = l.m2_slots.iter_mut().filter(|e| fits(e));
                if let (Some(e), None, 1) = (free.next(), free.next(), ssds) {
                    f.fill(e, i);
                    used.push(i);
                }
            }
        }
    }
    used
}

fn place_dimms(l: &mut BoardLayout, t: &Tables, names: &[String], loose: &mut Vec<Loose>) {
    for (d, name) in t.dimms.iter().zip(names) {
        // As the Memory tab writes the slot.
        let row = join([d.bank.clone(), d.locator.clone()], " / ");
        let what = join([fmt_bytes(d.bytes).replace(".0 ", " "), d.maker.clone(), d.part.clone()], " ");
        let link = if d.mt_s > 0 { format!("{} MT/s", d.mt_s) } else { String::new() };
        match l.dimm_slots.iter_mut().find(|e| e.status == Status::Unknown && e.name.eq_ignore_ascii_case(name)) {
            Some(e) if d.bytes > 0 => {
                e.status = Status::Used;
                e.via = Some(Upstream::Cpu);
                (e.device, e.what, e.link) = (Some(DeviceId::Dimm(row)), what, link);
            }
            Some(e) => e.status = Status::Empty,
            None if d.bytes > 0 => loose.push(Loose { id: DeviceId::Dimm(row), name: what, detail: name.clone(), key: None }),
            None => {}
        }
    }
}

fn place_sata(l: &mut BoardLayout, f: &Found, loose: &mut Vec<Loose>) {
    let ahci = f.devs.iter().filter(|d| d.base_class == 0x01 && d.sub_class == 0x06).count();
    let mut lost = false;
    for d in f.disks.iter().filter(|d| !is_nvme(&f.devs[d.ctl])) {
        let bdf = f.devs[d.ctl].bdf();
        let key = format!("sata:{bdf}/{}", d.port.map_or("?".into(), |p| p.to_string()));
        let bound = l.sata_ports.iter().position(|e| e.bind.as_ref() == Some(&key));
        // With one controller its ports are the board's, in order. With two, which is which
        // is not written anywhere.
        let spot = bound.or_else(|| d.port.map(|p| p as usize).filter(|&p| ahci == 1 && l.sata_ports.get(p).is_some_and(|e| e.bind.is_none())));
        match spot.and_then(|i| l.sata_ports.get_mut(i)) {
            Some(e) => {
                e.status = Status::Used;
                e.via = via(f.devs, d.ctl);
                (e.device, e.what, e.link) = (Some(DeviceId::Drive(d.number)), f.disk_name(d), "SATA".into());
            }
            None => {
                lost = true;
                let port = d.port.map(|p| format!(", port {p}")).unwrap_or_default();
                loose.push(Loose { id: DeviceId::Drive(d.number), name: f.disk_name(d), detail: format!("SATA controller {bdf}{port}"), key: Some(key) });
            }
        }
    }
    // A free port is only certain while every drive has its place.
    for e in l.sata_ports.iter_mut().filter(|e| e.device.is_none()) {
        e.status = if lost { Status::Unknown } else { Status::Empty };
    }
}

/// How a layout names a USB port of this PC in `bind`.
pub fn usb_key(bdf: &str, port: &str) -> String {
    format!("usb:{bdf}/{port}")
}

fn place_rear(l: &mut BoardLayout, t: &Tables, f: &Found, usb: &[UsbBranch], monitors: &[Monitor], used: &mut Vec<usize>) {
    let onboard_gpu = |m: &&Monitor| f.gpus.values().any(|g| g.integrated && g.name == m.gpu);
    for e in &mut l.rear_io {
        let up = e.name.to_uppercase();
        if let Some(bind) = e.bind.clone().filter(|b| b.starts_with("usb:")) {
            e.status = Status::Empty;
            for b in usb {
                if let Some(d) = b.controller.devices.iter().find(|d| usb_key(&b.bdf, &d.port) == bind) {
                    e.status = Status::Used;
                    e.via = b.via;
                    (e.device, e.what, e.link) = (Some(DeviceId::Usb { controller: b.controller.name.clone(), port: d.port.clone(), ids: d.ids() }), d.name.clone(), d.speed.clone());
                }
            }
        } else if up.contains("HDMI") {
            // The board's own outputs belong to the processor's graphics.
            match monitors.iter().filter(onboard_gpu).find(|m| m.output == "HDMI") {
                Some(m) => {
                    e.status = Status::Used;
                    (e.device, e.what, e.link) = (Some(DeviceId::Monitor(m.name.clone())), m.name.clone(), m.mode.clone());
                }
                None => e.status = Status::Empty,
            }
        } else if up.contains("LAN") && !up.contains("WLAN") {
            let listed = t.onboard.iter().filter_map(|(_, a)| f.devs.iter().position(|d| d.addr == Some(*a)));
            let i = listed.chain(0..f.devs.len()).find(|&i| f.devs[i].base_class == 0x02 && f.devs[i].sub_class == 0x00 && !used.contains(&i));
            if let Some(i) = i {
                f.fill(e, i);
                used.push(i);
                // The chip is always there; the socket is used when the cable is in.
                e.status = match f.net.get(&f.devs[i].name) {
                    Some((true, _)) => Status::Used,
                    Some((false, _)) => Status::Empty,
                    None => Status::Unknown,
                };
            }
        }
    }
}

fn monitors(gpus: &[crate::hw::Gpu]) -> Vec<Monitor> {
    displays_win::displays()
        .into_iter()
        .map(|d| {
            let gpu = gpus.iter().find(|g| g.luid.LowPart == d.adapter.LowPart && g.luid.HighPart == d.adapter.HighPart);
            Monitor {
                // "Display" is the Display tab's title for a monitor without a name.
                name: if d.name.is_empty() { "Display".into() } else { d.name },
                gpu: gpu.map(|g| g.name.trim().to_string()).unwrap_or_default(),
                output: d.connection,
                mode: format!("{} × {}, {:.0} Hz", d.desktop.0, d.desktop.1, d.refresh_hz),
            }
        })
        .collect()
}

/// Finds everything and puts it on the board. `fresh` asks the graphics drivers again.
pub fn collect(fresh: bool) -> Topology {
    let t = smbios::read();
    let devs = pci::enumerate();
    let gpus = crate::hw::gpus();
    let found = Found { disks: disks(&devs), gpus: gpu_infos(&devs, &gpus, fresh), net: net_links(), devs: &devs };
    let names = smbios::dimm_names(&t.dimms);

    let (mut l, source, slots) = match layout::load(&t.board) {
        Some((l, source)) => (l, source, t.slots.clone()),
        None => {
            // Without a slot table, a slot is drawn for each graphics card and NVMe drive,
            // named after its root port.
            let slots = if t.slots.is_empty() {
                (0..devs.len())
                    .filter(|&i| found.discrete(i) || is_nvme(&devs[i]))
                    .map(|i| {
                        let port = pci::root_port(&devs, i).map_or(devs[i].bdf(), |r| devs[r].bdf());
                        Slot { name: format!("{} ({port})", if is_nvme(&devs[i]) { "M.2" } else { "PCIe" }), in_use: Some(true), addr: devs[i].addr }
                    })
                    .collect()
            } else {
                t.slots.clone()
            };
            (layout::auto(&t, &slots, &names), Source::Auto, slots)
        }
    };

    let usb: Vec<UsbBranch> = usb::tree()
        .into_iter()
        .filter(|c| !c.devices.is_empty())
        .map(|controller| {
            let i = devs.iter().position(|d| Some(d.devinst) == controller.devinst);
            UsbBranch { bdf: i.map(|i| devs[i].bdf()).unwrap_or_default(), via: i.and_then(|i| via(&devs, i)), controller }
        })
        .collect();
    let monitors = monitors(&gpus);

    let mut loose = Vec::new();
    let mut used = place_slots(&mut l, &slots, &found);
    place_dimms(&mut l, &t, &names, &mut loose);
    place_sata(&mut l, &found, &mut loose);
    place_rear(&mut l, &t, &found, &usb, &monitors, &mut used);
    for i in (0..devs.len()).filter(|i| notable(&devs[*i]) && !used.contains(i) && !(found.gpus.contains_key(i) && !found.discrete(*i))) {
        let (id, name, link) = found.describe(i);
        let up = via(&devs, i).map(|u| format!("via {}", u.label())).unwrap_or_default();
        loose.push(Loose { id, name, detail: join([link, up, devs[i].bdf()], ", "), key: None });
    }

    l.cpu_socket.status = Status::Used;
    l.cpu_socket.device = Some(DeviceId::Cpu);
    l.cpu_socket.what = if t.cpu.is_empty() { "Processor".into() } else { cpu_name(&t.cpu) };
    l.chipset.status = Status::Used;
    l.chipset.device = Some(DeviceId::Chipset);
    l.chipset.what = crate::collect::board::chipset_from_model(&t.board).unwrap_or("Chipset").into();
    warn_shared(&mut l);
    Topology { layout: l, source, product: t.board, usb, monitors, unassigned: loose }
}

/// "AMD Ryzen 7 9850X3D 8-Core Processor" → "AMD Ryzen 7 9850X3D".
fn cpu_name(full: &str) -> String {
    full.split_whitespace().take_while(|w| !w.ends_with("-Core") && *w != "Processor" && *w != "with" && *w != "CPU").collect::<Vec<_>>().join(" ")
}

/// Both ends of a shared lane group in use: the card has lost half of its lanes.
fn warn_shared(l: &mut BoardLayout) {
    let pairs: Vec<(String, String)> = l.elements().filter(|(_, e)| e.status == Status::Used).filter_map(|(_, e)| Some((e.name.clone(), e.shares_lanes_with.clone()?))).collect();
    for (a, b) in pairs {
        if l.find(&b).is_none_or(|e| e.status != Status::Used) {
            continue;
        }
        for (_, e) in l.elements_mut().filter(|(_, e)| e.name == a || e.name == b) {
            // The PCIe tab's explanation, when the card really runs narrower, says more.
            e.warning.get_or_insert_with(|| format!("{a} shares its lanes with {b}: with both in use, {b} runs at x8."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(addr: Bdf, class: (u8, u8), parent: Option<usize>, name: &str) -> PciDevice {
        PciDevice { addr: Some(addr), base_class: class.0, sub_class: class.1, parent, name: name.into(), max_width: 4, cur_width: 4, cur_speed: 4, max_speed: 4, ..Default::default() }
    }

    /// Root ports 00:01.1 (card behind its own switch) and 00:01.2 (SSD).
    fn tree() -> Vec<PciDevice> {
        let mut v = vec![
            dev((0, 1, 1), (6, 4), None, "root 1"),
            dev((1, 0, 0), (6, 4), Some(0), "card switch"),
            dev((3, 0, 0), (3, 0), Some(1), "Card"),
            dev((3, 0, 1), (4, 3), Some(1), "Card audio"),
            dev((0, 1, 2), (6, 4), None, "root 2"),
            dev((4, 0, 0), (1, 8), Some(4), "SSD"),
        ];
        (v[1].vendor, v[2].vendor, v[3].vendor) = (0x1002, 0x1002, 0x1002);
        v
    }

    fn found(devs: &[PciDevice]) -> Found<'_> {
        let gpus = HashMap::from([(2, GpuInfo { name: "Card".into(), link: "PCIe 5.0 x16".into(), why: None, integrated: false })]);
        Found { devs, disks: vec![Disk { number: 0, name: "SSD".into(), size: 0, ctl: 5, port: None }], gpus, net: HashMap::new() }
    }

    fn board() -> BoardLayout {
        let e = |n: &str| Element::new(n, [0.0, 0.0, 0.1, 0.1]);
        BoardLayout { pcie_slots: vec![e("PCIEX16(G5)")], m2_slots: vec![Element { shares_lanes_with: Some("PCIEX16(G5)".into()), ..e("M.2_1") }, e("M.2_2")], ..Default::default() }
    }

    #[test]
    fn slots_match_by_address() {
        let devs = tree();
        let slots = [
            Slot { name: "PCIEX16(G5)".into(), in_use: Some(true), addr: Some((1, 0, 0)) },
            Slot { name: "M.2_1(SOCKET3)".into(), in_use: Some(true), addr: Some((0, 1, 2)) },
            Slot { name: "M.2_2(SOCKET3)".into(), in_use: Some(false), addr: None },
        ];
        let mut l = board();
        let used = place_slots(&mut l, &slots, &found(&devs));
        assert_eq!(used, [2, 3, 5]);
        assert_eq!(l.pcie_slots[0].device, Some(DeviceId::Gpu("Card".into())));
        assert_eq!(l.m2_slots[0].device, Some(DeviceId::Drive(0)));
        assert_eq!(l.m2_slots[0].source(), Some(Upstream::Cpu));
        assert_eq!(l.m2_slots[1].status, Status::Empty);
        warn_shared(&mut l);
        assert!(l.pcie_slots[0].warning.is_some() && l.m2_slots[0].warning.is_some() && l.m2_slots[1].warning.is_none());
    }

    #[test]
    fn lanes_by_layout() {
        let devs = tree();
        let slot = |name: &str| [Slot { name: name.into(), in_use: Some(true), addr: Some((0, 1, 2)) }];
        // In this board's layout M.2_1 takes lanes from the card, M.2_2 has its own.
        assert!(!own_lanes_by(&board(), &slot("M.2_1(SOCKET3)"), &devs).contains(&5));
        assert!(own_lanes_by(&board(), &slot("M.2_2(SOCKET3)"), &devs).contains(&5));
        let mut l = board();
        l.m2_slots[0].shares_lanes_with = None;
        assert!(own_lanes_by(&l, &slot("M.2_2(SOCKET3)"), &devs).is_empty(), "the layout says nothing about lanes");
    }

    #[test]
    fn wrong_or_missing_slot_table() {
        let devs = tree();
        // An address nobody has: the slot is in use, the device stays unassigned.
        let mut l = board();
        let used = place_slots(&mut l, &[Slot { name: "PCIEX16(G5)".into(), in_use: Some(true), addr: Some((9, 0, 0)) }], &found(&devs));
        assert!(used.is_empty() && l.pcie_slots[0].status == Status::Used && l.pcie_slots[0].device.is_none());
        // No table: the card has one slot to go to; the SSD has two, so it is not guessed.
        let mut l = board();
        assert_eq!(place_slots(&mut l, &[], &found(&devs)), [2]);
        l.m2_slots.pop();
        l.pcie_slots[0].device = None;
        assert_eq!(place_slots(&mut l, &[], &found(&devs)), [2, 5]);
    }

    #[test]
    fn sata_drives() {
        let mut devs = tree();
        devs.push(dev((8, 0, 0), (1, 6), Some(4), "AHCI"));
        let ports = || BoardLayout { sata_ports: (1..=2).map(|i| Element::new(format!("SATA_{i}"), [0.0; 4])).collect(), ..Default::default() };
        let disk = |ctl| Disk { number: 7, name: "HDD".into(), size: 0, ctl, port: Some(1) };
        let mut f = found(&devs);
        f.disks.push(disk(6));
        let (mut l, mut loose) = (ports(), Vec::new());
        place_sata(&mut l, &f, &mut loose);
        assert!(loose.is_empty() && l.sata_ports[0].status == Status::Empty && l.sata_ports[1].device == Some(DeviceId::Drive(7)));
        // A second controller: not guessed, until the user says which port it is.
        devs.push(dev((9, 0, 0), (1, 6), Some(4), "AHCI 2"));
        let mut f = found(&devs);
        f.disks.push(disk(7));
        let mut l = ports();
        place_sata(&mut l, &f, &mut loose);
        assert!(loose.len() == 1 && l.sata_ports[0].status == Status::Unknown);
        let mut l = ports();
        l.sata_ports[0].bind = loose.pop().unwrap().key;
        place_sata(&mut l, &f, &mut loose);
        assert!(loose.is_empty() && l.sata_ports[0].device == Some(DeviceId::Drive(7)));
    }

    #[test]
    fn ata_ports() {
        assert_eq!(ata_port("PCIROOT(0)#PCI(1700)#ATA(C03T00L00)", ""), Some(3));
        assert_eq!(ata_port("", "Bus Number 2, Target Id 0, LUN 0"), Some(2));
        assert_eq!(ata_port("PCIROOT(0)#PCI(0102)#NVME(P00T00L00)", ""), None);
    }

    #[test]
    fn names() {
        let e = |n: &str| Element::new(n, [0.0; 4]);
        assert!(same_slot(&e("M.2_1"), "M.2_1(SOCKET3)"));
        assert!(same_slot(&e("PCIEX16(G5)"), "PCIEX16(G5)"));
        assert!(!same_slot(&e("M.2_1"), "M.2_10(SOCKET3)"));
        assert!(same_slot(&Element { smbios: Some("M.2(WIFI)".into()), ..e("WIFI 7") }, "M.2(WIFI)"));
        assert_eq!(cpu_name("AMD Ryzen 7 9850X3D 8-Core Processor"), "AMD Ryzen 7 9850X3D");
        assert_eq!(cpu_name("12th Gen Intel(R) Core(TM) i5-12450H"), "12th Gen Intel(R) Core(TM) i5-12450H");
    }
}
