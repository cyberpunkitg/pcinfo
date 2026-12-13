//! The motherboard as a map: every connector with its place, what is plugged in and how it
//! runs. [`layout`] says where the connectors are (a JSON file for known boards, otherwise
//! generated from SMBIOS), [`topology`] finds the devices and ties them to connectors, and
//! [`watch`] does that again when something is plugged in or out.

pub mod layout;
pub mod topology;
pub mod watch;

use serde::{Deserialize, Serialize};

/// A device the board view can point at, in the terms the other tabs use to show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceId {
    Cpu,
    Chipset,
    /// The adapter's name, as in its sensors (`gpu.<name>.temp`).
    Gpu(String),
    /// Windows' physical drive number.
    Drive(u32),
    /// The module's slot as the Memory tab writes it ("P0 CHANNEL A / DIMM 1").
    Dimm(String),
    Usb { controller: String, port: String, ids: String },
    Monitor(String),
    /// Super I/O fan channel, from 1.
    Fan(u8),
    /// Any other PCI device: its name and address.
    Pci { name: String, bdf: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Used,
    Empty,
    /// The hardware gives no way to tell (power plugs, unassigned fan headers).
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Upstream {
    Cpu,
    Chipset,
}

impl Upstream {
    pub fn label(self) -> &'static str {
        match self {
            Upstream::Cpu => "CPU",
            Upstream::Chipset => "chipset",
        }
    }
}

/// One connector. The first part is the layout file's; the rest is filled in while running.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Element {
    /// As printed on the board.
    pub name: String,
    /// What SMBIOS calls it, when that differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smbios: Option<String>,
    /// Top left corner and size, as shares of the board's width and height.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// What the connector can do ("PCIe 5.0 x4, 2280").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<Upstream>,
    /// The connector that loses lanes when this one is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shares_lanes_with: Option<String>,
    /// What the user said is plugged in here, where no firmware table tells:
    /// "fan:2", "sata:12:00.0/1", "usb:0F:00.0/10".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,

    #[serde(skip)]
    pub status: Status,
    #[serde(skip)]
    pub device: Option<DeviceId>,
    /// The device's name.
    #[serde(skip)]
    pub what: String,
    /// Link speed or mode.
    #[serde(skip)]
    pub link: String,
    /// Where the lanes come from, as the PCIe tree shows it (the spec's word otherwise).
    #[serde(skip)]
    pub via: Option<Upstream>,
    #[serde(skip)]
    pub warning: Option<String>,
}

impl Element {
    pub fn new(name: impl Into<String>, [x, y, w, h]: [f32; 4]) -> Element {
        Element { name: name.into(), x, y, w, h, ..Default::default() }
    }

    /// Where its lanes come from: measured, or by the board's specification.
    pub fn source(&self) -> Option<Upstream> {
        self.via.or(self.upstream)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Cpu,
    Dimm,
    Pcie,
    M2,
    Sata,
    Chipset,
    Rear,
    Fan,
    Power,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BoardLayout {
    /// The layout is for boards whose SMBIOS product name contains this.
    pub product: String,
    /// Width over height (ATX: 244 / 305 mm).
    #[serde(default = "atx")]
    pub aspect: f32,
    pub cpu_socket: Element,
    #[serde(default)]
    pub dimm_slots: Vec<Element>,
    #[serde(default)]
    pub pcie_slots: Vec<Element>,
    #[serde(default)]
    pub m2_slots: Vec<Element>,
    #[serde(default)]
    pub sata_ports: Vec<Element>,
    pub chipset: Element,
    #[serde(default)]
    pub rear_io: Vec<Element>,
    #[serde(default)]
    pub fan_headers: Vec<Element>,
    #[serde(default)]
    pub power_connectors: Vec<Element>,
}

pub fn atx() -> f32 {
    0.8
}

impl BoardLayout {
    /// Every connector with its group, in the order of the information table.
    pub fn elements(&self) -> impl Iterator<Item = (Group, &Element)> {
        std::iter::once((Group::Cpu, &self.cpu_socket))
            .chain(self.dimm_slots.iter().map(|e| (Group::Dimm, e)))
            .chain(self.pcie_slots.iter().map(|e| (Group::Pcie, e)))
            .chain(self.m2_slots.iter().map(|e| (Group::M2, e)))
            .chain(self.sata_ports.iter().map(|e| (Group::Sata, e)))
            .chain(std::iter::once((Group::Chipset, &self.chipset)))
            .chain(self.rear_io.iter().map(|e| (Group::Rear, e)))
            .chain(self.fan_headers.iter().map(|e| (Group::Fan, e)))
            .chain(self.power_connectors.iter().map(|e| (Group::Power, e)))
    }

    /// The same, in the same order, to change them.
    pub fn elements_mut(&mut self) -> impl Iterator<Item = (Group, &mut Element)> {
        std::iter::once((Group::Cpu, &mut self.cpu_socket))
            .chain(self.dimm_slots.iter_mut().map(|e| (Group::Dimm, e)))
            .chain(self.pcie_slots.iter_mut().map(|e| (Group::Pcie, e)))
            .chain(self.m2_slots.iter_mut().map(|e| (Group::M2, e)))
            .chain(self.sata_ports.iter_mut().map(|e| (Group::Sata, e)))
            .chain(std::iter::once((Group::Chipset, &mut self.chipset)))
            .chain(self.rear_io.iter_mut().map(|e| (Group::Rear, e)))
            .chain(self.fan_headers.iter_mut().map(|e| (Group::Fan, e)))
            .chain(self.power_connectors.iter_mut().map(|e| (Group::Power, e)))
    }

    pub fn find(&self, name: &str) -> Option<&Element> {
        self.elements().map(|(_, e)| e).find(|e| e.name == name)
    }
}
