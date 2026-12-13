//! PCIe tab: link mode of every device, with hints about shared lanes.

use super::pci::{self, PciDevice, link_text};
use crate::model::{Level, Section};

pub fn collect() -> Vec<Section> {
    let devs = pci::enumerate();
    if devs.is_empty() {
        let mut s = Section::new("PCIe");
        s.note("Could not enumerate PCI devices.");
        return vec![s];
    }
    let mut out = Vec::new();
    let gpus: Vec<usize> = devs.iter().enumerate().filter(|(_, d)| d.base_class == 0x03).map(|(i, _)| i).collect();
    let providers = if gpus.is_empty() { Vec::new() } else { crate::providers::gpu::all() };
    for &g in &gpus {
        // The real link as the vendor reports it (Windows sees only the switch inside RDNA cards).
        let vendor = providers.iter().find(|p| p.gpu().devinst == Some(devs[g].devinst)).and_then(|p| p.pcie_link());
        out.push(gpu_bus_section(&devs, g, vendor, format!("Graphics card link: {}", devs[g].name)));
    }

    let order: [(&str, fn(&PciDevice) -> bool); 6] = [
        ("NVMe drives", |d| d.base_class == 0x01 && d.sub_class == 0x08),
        ("Other storage controllers", |d| d.base_class == 0x01 && d.sub_class != 0x08),
        ("Network", |d| d.base_class == 0x02 || d.base_class == 0x0D),
        ("USB controllers", |d| d.base_class == 0x0C && d.sub_class == 0x03),
        ("Audio", |d| d.base_class == 0x04),
        ("Other devices", |d| !matches!(d.base_class, 0x01 | 0x02 | 0x03 | 0x04 | 0x06 | 0x0D) && !(d.base_class == 0x0C && d.sub_class == 0x03)),
    ];
    for (title, pred) in order {
        let mut s = Section::new(title);
        for (i, d) in devs.iter().enumerate().filter(|(_, d)| pred(d)) {
            s.child(device_section(&devs, i, d.base_class != 0x01));
        }
        if !s.children.is_empty() {
            out.push(s);
        }
    }
    let mut bridges = Section::new("Bridges and root ports");
    bridges.collapsed = true;
    for (i, _) in devs.iter().enumerate().filter(|(_, d)| d.base_class == 0x06) {
        bridges.child(device_section(&devs, i, true));
    }
    out.push(bridges);
    out
}

fn device_title(d: &PciDevice) -> String {
    match &d.child_name {
        // The drive model says more than "Standard NVM Express Controller".
        Some(c) if d.base_class == 0x01 && d.sub_class == 0x08 => c.clone(),
        Some(c) if d.base_class == 0x01 => format!("{c} ({})", d.name),
        _ => d.name.clone(),
    }
}

fn device_section(devs: &[PciDevice], i: usize, collapsed: bool) -> Section {
    let d = &devs[i];
    let mut s = Section::new(device_title(d));
    s.collapsed = collapsed;
    s.kv("Type", d.kind());
    s.kv("IDs", format!("{:04X}:{:04X} (subsystem {:08X})", d.vendor, d.device, d.subsys));
    if d.has_link() {
        if pci::behind_card_switch(devs, i) {
            s.kv_level(
                "Internal link",
                link_text(d.cur_speed, d.cur_width),
                Level::Normal,
                Some(
                    "This device sits behind a PCIe switch built into its own card or chip. Windows reports only \
                     that internal link; the link to the motherboard is not visible here."
                        .into(),
                ),
            );
        } else {
            let narrow = d.cur_width > 0 && d.cur_width < d.max_width;
            // In a laptop every device is soldered on: fewer lanes is the board's design.
            let level = if narrow && !super::is_laptop() { Level::Warn } else { Level::Normal };
            s.kv_level(
                "Link now",
                link_text(d.cur_speed, d.cur_width),
                level,
                narrow.then(|| {
                    if level == Level::Warn {
                        format!("Uses x{} of the x{} it supports.", d.cur_width, d.max_width)
                    } else {
                        format!("Uses x{} of the x{} it supports, as the laptop's board wires it.", d.cur_width, d.max_width)
                    }
                }),
            );
            s.kv("Link max", link_text(d.max_speed, d.max_width));
        }
    }
    if let Some(c) = pci::via_chipset(devs, i) {
        s.kv("Connected to", if c { "Chipset (shares the chipset's uplink to the CPU)" } else { "CPU directly" });
    }
    if let Some(r) = pci::root_port(devs, i) {
        s.kv("Root port", devs[r].bdf());
    }
    s.kv("Address", d.bdf());
    s.kv("Driver version", d.driver_version.clone());
    s
}

/// The card's link to the motherboard, used by the PCIe tab and the GPU tab.
/// `vendor_link` is the (generation, lanes) the GPU driver reports, needed for cards with
/// a built-in PCIe switch, whose slot link Windows does not expose.
pub fn gpu_bus_section(devs: &[PciDevice], g: usize, vendor_link: Option<(u32, u32)>, title: impl Into<String>) -> Section {
    bus_section(devs, g, vendor_link, title, &crate::board::topology::own_lanes(devs))
}

/// `own_lanes`: devices known to sit in slots that do not share lanes with the card.
fn bus_section(devs: &[PciDevice], g: usize, vendor_link: Option<(u32, u32)>, title: impl Into<String>, own_lanes: &[usize]) -> Section {
    let gpu = &devs[g];
    let top = pci::card_top(devs, g);
    let has_switch = top != g;
    let mut s = Section::new(title);

    // Link to the board: the card's upstream port if Windows filled it, the endpoint when
    // there is no switch, otherwise the driver's value.
    let (now, max, from_driver) = if devs[top].has_link() {
        (Some((devs[top].cur_speed, devs[top].cur_width)), Some((devs[top].max_speed, devs[top].max_width)), false)
    } else if let Some(v) = vendor_link {
        // The internal link is built as wide and fast as the card's edge connector.
        (Some(v), gpu.has_link().then_some((gpu.max_speed, gpu.max_width)), true)
    } else {
        (None, None, false)
    };

    let Some((speed, width)) = now else {
        if has_switch && gpu.has_link() {
            s.note(
                "This card has a PCIe switch built in. Windows reports only the link between the GPU and that switch, \
                 not the link to the slot, and the graphics driver did not report it either.",
            );
            s.kv("Inside the card", link_text(gpu.cur_speed, gpu.cur_width));
        } else {
            s.note("This GPU reports no PCIe link (integrated graphics or virtual adapter).");
        }
        return s;
    };
    let width_short = max.is_some_and(|(_, w)| width < w);
    let speed_short = max.is_some_and(|(sp, _)| speed < sp);
    // A laptop GPU sits on the main board: its lane count is the maker's design, not a
    // seating problem (an RTX 3050 Laptop GPU on 8 of its 16 lanes is common).
    let laptop_wiring = width_short && super::is_laptop();
    s.kv_level(
        "Link now",
        link_text(speed, width),
        if width_short && !laptop_wiring { Level::Warn } else { Level::Normal },
        from_driver.then(|| "Reported by the AMD driver. The card's own PCIe switch hides this link from Windows.".to_string()),
    );
    if let Some((sp, w)) = max {
        s.kv("Card supports", link_text(sp, w));
    }
    if has_switch && gpu.has_link() {
        s.kv_level(
            "Inside the card",
            link_text(gpu.cur_speed, gpu.cur_width),
            Level::Normal,
            Some("Between the GPU chip and the card's built-in PCIe switch. Not the slot link.".into()),
        );
    }
    if let Some(c) = pci::via_chipset(devs, g) {
        s.kv("Connected to", if c { "Chipset" } else { "CPU directly" });
    }
    let root = pci::root_port(devs, g);
    if let Some(r) = root {
        s.kv("Root port", devs[r].bdf());
    }

    // A neighbouring root port alone proves nothing: a card on all 16 lanes leaves none to share.
    let mut neighbours = root.filter(|_| width < 16).map(|r| pci::lane_group_neighbours(devs, r)).unwrap_or_default();
    neighbours.retain(|n| !own_lanes.contains(n));
    for &n in &neighbours {
        let d = &devs[n];
        let port = pci::root_port(devs, n).map(|r| devs[r].bdf()).unwrap_or_default();
        s.kv_level(
            "Shares slot lanes with",
            if d.has_link() {
                format!("{} ({}, {}, root port {port})", device_title(d), d.kind(), link_text(d.cur_speed, d.cur_width))
            } else {
                format!("{} ({}, root port {port})", device_title(d), d.kind())
            },
            if width_short { Level::Warn } else { Level::Normal },
            None,
        );
    }

    if laptop_wiring {
        s.kv_level(
            format!("Why x{width}"),
            "The laptop wires the GPU this way",
            Level::Normal,
            Some(format!(
                "In a laptop the GPU is soldered to the main board, which connects only {width} of its lanes. This is the \
                 maker's design and not a fault; nothing can change it. The cost in games is small: PCIe {speed}.0 x{width} \
                 moves as much data as PCIe {}.0 x{}.",
                speed.saturating_sub(1).max(1),
                width * 2
            )),
        );
    } else if width_short {
        let full = max.map_or(16, |(_, w)| w);
        let ports: Vec<String> = root.into_iter().chain(neighbours.iter().filter_map(|&n| pci::root_port(devs, n))).map(|r| devs[r].bdf()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let why = if !neighbours.is_empty() {
            format!(
                "Root ports {} are one block of {full} CPU lanes. The board split it: the graphics slot gets x{width}, \
                 the devices above get the rest. This is how the board wires its M.2 slots, not a fault. Moving the SSD(s) \
                 to M.2 slots that do not share lanes with the graphics slot (the board manual lists them) gives the card \
                 x{full} back. In games the loss is usually a few percent: PCIe {speed}.0 x{width} has the bandwidth of PCIe {}.0 x{full}.",
                ports.join(", "),
                speed.saturating_sub(1).max(1)
            )
        } else {
            "The card trained below its width and no other device uses the slot's lanes. Reseat the card, check a riser \
             cable if there is one, and the slot's PCIe mode in BIOS."
                .to_string()
        };
        s.kv_level(format!("Why x{width}"), if neighbours.is_empty() { "Card trained narrower than it can" } else { "Slot lanes are shared with M.2 / other devices" }, Level::Warn, Some(why));
    }
    if speed_short {
        s.kv_level(
            "Link speed",
            format!("PCIe {speed}.0 now, the card can do {}.0", max.map_or(speed, |(sp, _)| sp)),
            Level::Normal,
            Some(
                "GPUs lower the PCIe speed when idle to save power. Check again while a game runs; if it stays lower \
                 under load, check the slot's PCIe mode in BIOS (Auto / Gen5) and any riser cable."
                    .into(),
            ),
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_shares_the_slot_lanes() {
        let dev = |addr, class: (u8, u8), parent, name: &str| PciDevice { addr: Some(addr), base_class: class.0, sub_class: class.1, parent, name: name.into(), ..Default::default() };
        let mut devs = vec![
            dev((0, 1, 1), (6, 4), None, "root 1"),
            dev((1, 0, 0), (3, 0), Some(0), "Card"),
            dev((0, 1, 2), (6, 4), None, "root 2"),
            dev((4, 0, 0), (1, 8), Some(2), "SSD A"),
            dev((0, 1, 3), (6, 4), None, "root 3"),
            dev((5, 0, 0), (1, 8), Some(4), "SSD B"),
        ];
        (devs[1].max_width, devs[1].max_speed, devs[1].cur_speed) = (16, 5, 5);
        let mut shares = |width, own: &[usize]| {
            devs[1].cur_width = width;
            bus_section(&devs, 1, None, "", own).rows.iter().filter(|r| r.key == "Shares slot lanes with").map(|r| r.value[..5].to_string()).collect::<Vec<_>>()
        };
        assert!(shares(16, &[]).is_empty());
        assert_eq!(shares(8, &[]), ["SSD A", "SSD B"]);
        assert_eq!(shares(8, &[3]), ["SSD B"]);
    }
}
