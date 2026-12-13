//! Where the connectors are. A known board has a JSON file: the user's own copy in
//! `%LOCALAPPDATA%\pcinfo\layouts` (written by "Edit layout") comes first, then `layouts`
//! next to the program, then the files built into it. Any other board gets a drawing made
//! from its SMBIOS tables.

use super::{BoardLayout, Element, atx};
use crate::collect::smbios::{Slot, Tables};
use std::path::PathBuf;

const BUILTIN: [&str; 1] = [include_str!("../../layouts/rog_strix_x870e_h_gaming_wifi7.json")];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// Generated from SMBIOS.
    #[default]
    Auto,
    /// Came with the program.
    Builtin,
    /// Edited on this PC.
    User,
}

fn user_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("layouts"))
}

fn read_dir(dir: Option<PathBuf>) -> Vec<BoardLayout> {
    let Some(files) = dir.and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .filter_map(|f| match std::fs::read_to_string(f.path()).map_err(|e| e.to_string()).and_then(|t| parse(&t)) {
            Ok(l) => Some(l),
            Err(e) => {
                eprintln!("layout {}: {e}", f.path().display());
                None
            }
        })
        .collect()
}

fn parse(text: &str) -> Result<BoardLayout, String> {
    let mut l: BoardLayout = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if !(0.3..=3.0).contains(&l.aspect) {
        l.aspect = atx();
    }
    for (_, e) in l.elements_mut() {
        let fix = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { lo };
        (e.w, e.h) = (fix(e.w, 0.01, 1.0), fix(e.h, 0.01, 1.0));
        (e.x, e.y) = (fix(e.x, 0.0, 1.0 - e.w), fix(e.y, 0.0, 1.0 - e.h));
    }
    Ok(l)
}

/// The most specific layout for this product name ("X870E-H GAMING WIFI7" before "X870E-H").
fn pick(list: Vec<BoardLayout>, product: &str) -> Option<BoardLayout> {
    let up = product.to_uppercase();
    list.into_iter().filter(|l| !l.product.trim().is_empty() && up.contains(&l.product.trim().to_uppercase())).max_by_key(|l| l.product.len())
}

pub fn load(product: &str) -> Option<(BoardLayout, Source)> {
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("layouts")));
    let user = pick(read_dir(user_dir()), product).map(|l| (l, Source::User));
    user.or_else(|| pick(read_dir(beside), product).or_else(|| builtin(product)).map(|l| (l, Source::Builtin)))
}

fn builtin(product: &str) -> Option<BoardLayout> {
    pick(BUILTIN.iter().filter_map(|t| parse(t).ok()).collect(), product)
}

fn file_name(product: &str) -> String {
    let s: String = product.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("{}.json", s.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_"))
}

/// Saves the user's copy of a layout and says where.
pub fn save(l: &BoardLayout) -> Result<PathBuf, String> {
    save_in(user_dir().ok_or("LOCALAPPDATA is not set")?, l)
}

fn save_in(dir: PathBuf, l: &BoardLayout) -> Result<PathBuf, String> {
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut l = l.clone();
    for (_, e) in l.elements_mut() {
        let round = |v: f32| (v as f64 * 1000.0).round() as f32 / 1000.0;
        (e.x, e.y, e.w, e.h) = (round(e.x), round(e.y), round(e.w), round(e.h));
    }
    let path = dir.join(file_name(&l.product));
    let text = serde_json::to_string_pretty(&l).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Deletes the user's copy, so the original layout is used again.
pub fn reset(l: &BoardLayout) -> Result<(), String> {
    let path = user_dir().ok_or("LOCALAPPDATA is not set")?.join(file_name(&l.product));
    std::fs::remove_file(path).map_err(|e| e.to_string())
}

pub fn is_m2(name: &str) -> bool {
    let u = name.to_uppercase();
    u.contains("M.2") || u.contains("M2_") || u.starts_with("M2")
}

pub fn is_fan(name: &str) -> bool {
    let u = name.to_uppercase();
    u.contains("FAN") || u.contains("PUMP") || u == "CPU_OPT"
}

/// "M.2_1(SOCKET3)" → "M.2_1": the rest is not printed on the board.
fn plain(name: &str) -> &str {
    name.split("(SOCKET").next().unwrap_or(name)
}

/// A drawing for a board nobody described: the usual ATX places, filled with the connector
/// names SMBIOS gives.
pub fn auto(t: &Tables, slots: &[Slot], dimms: &[String]) -> BoardLayout {
    let mut l = BoardLayout {
        product: t.board.clone(),
        aspect: atx(),
        cpu_socket: Element::new(if t.socket.is_empty() { "CPU" } else { &t.socket }, [0.33, 0.13, 0.25, 0.2]),
        chipset: Element::new("Chipset", [0.73, 0.64, 0.17, 0.13]),
        ..Default::default()
    };
    // DIMM sockets stand to the right of the CPU.
    let n = dimms.len().max(1) as f32;
    let step = (0.27 / n).min(0.06);
    for (i, name) in dimms.iter().enumerate() {
        l.dimm_slots.push(Element::new(name, [0.65 + i as f32 * step, 0.05, step * 0.7, 0.37]));
    }
    // PCIe and M.2 in the order of the table, M.2 and PCIe taking turns from the CPU down.
    let (m2, pcie): (Vec<&Slot>, Vec<&Slot>) = slots.iter().partition(|s| is_m2(&s.name));
    let rows = m2.len() + pcie.len();
    let pitch = (0.5 / rows.max(1) as f32).min(0.085);
    let (mut m2, mut pcie) = (m2.into_iter(), pcie.into_iter());
    let mut y = 0.46;
    loop {
        let pair = (m2.next(), pcie.next());
        if pair == (None, None) {
            break;
        }
        if let Some(s) = pair.0 {
            l.m2_slots.push(Element::new(plain(&s.name), [0.2, y, 0.36, pitch * 0.66]));
            y += pitch;
        }
        if let Some(s) = pair.1 {
            l.pcie_slots.push(Element::new(&s.name, [0.06, y, 0.62, pitch * 0.66]));
            y += pitch;
        }
    }
    // SMBIOS lists some slots a second time as ports.
    let is_slot = |name: &str| slots.iter().any(|s| s.name == name);
    let sata: Vec<&str> = t.ports.iter().filter(|p| !p.external && (p.kind == 0x20 || p.name.to_uppercase().contains("SATA"))).map(|p| p.name.as_str()).collect();
    let pitch = (0.18 / sata.len().max(1) as f32).min(0.045);
    for (i, name) in sata.iter().enumerate() {
        l.sata_ports.push(Element::new(*name, [0.86, 0.79 + i as f32 * pitch, 0.12, pitch * 0.8]));
    }
    let rear: Vec<&str> = t.ports.iter().filter(|p| p.external && matches!(p.kind, 0x10 | 0x1C | 0x1D | 0x1F) && !is_slot(&p.name)).map(|p| p.name.as_str()).collect();
    let pitch = (0.4 / rear.len().max(1) as f32).min(0.06);
    for (i, name) in rear.iter().enumerate() {
        l.rear_io.push(Element::new(*name, [0.0, 0.03 + i as f32 * pitch, 0.15, pitch * 0.84]));
    }
    // Fan headers: along the top edge, then down the right one.
    for (i, p) in t.ports.iter().filter(|p| !p.external && is_fan(&p.name)).enumerate() {
        let at = if i < 3 { [0.33 + i as f32 * 0.105, 0.015, 0.095, 0.028] } else { [0.895, 0.46 + (i - 3) as f32 * 0.036, 0.1, 0.028] };
        l.fan_headers.push(Element::new(&p.name, at));
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::smbios::Port;

    #[test]
    fn built_in_layouts_are_valid() {
        for t in BUILTIN {
            let l = parse(t).unwrap();
            let names: Vec<&str> = l.elements().map(|(_, e)| e.name.as_str()).collect();
            for (i, n) in names.iter().enumerate() {
                assert!(!names[..i].contains(n), "{n} twice in {}", l.product);
            }
            for (_, e) in l.elements() {
                assert!(e.x + e.w <= 1.001 && e.y + e.h <= 1.001, "{} is off the board", e.name);
                assert!(e.shares_lanes_with.as_ref().is_none_or(|n| l.find(n).is_some()), "{} shares with nothing", e.name);
            }
        }
    }

    #[test]
    fn saved_layout_comes_back() {
        let dir = std::env::temp_dir().join(format!("pcinfo-layout-test-{}", std::process::id()));
        let mut l = builtin("ROG STRIX X870E-H GAMING WIFI7").unwrap();
        l.m2_slots[0].x = 0.1234567;
        l.fan_headers[0].bind = Some("fan:2".into());
        let file = save_in(dir.clone(), &l).unwrap();
        // A broken file beside it does not get in the way.
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        let back = pick(read_dir(Some(dir.clone())), "ROG STRIX X870E-H GAMING WIFI7").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(file.file_name().unwrap(), "rog_strix_x870e_h_gaming_wifi7.json");
        assert_eq!(back.m2_slots[0].x, 0.123);
        assert_eq!(back.fan_headers[0].bind.as_deref(), Some("fan:2"));
        assert_eq!(back.m2_slots[1].shares_lanes_with.as_deref(), Some("PCIEX16(G5)"));
        assert_eq!(back.elements().count(), l.elements().count());
    }

    #[test]
    fn auto_layout_stays_on_the_board() {
        let slot = |n: &str| Slot { name: n.into(), ..Default::default() };
        let port = |n: &str, external, kind| Port { name: n.into(), external, kind };
        let mut t = Tables::default();
        for i in 0..12 {
            t.ports.push(port(&format!("CHA_FAN{i}"), false, 0xFF));
            t.ports.push(port(&format!("SATA6G_{i}"), false, 0x20));
            t.ports.push(port(&format!("USB_{i}"), true, 0x10));
        }
        let slots: Vec<Slot> = (0..5).flat_map(|i| [slot(&format!("M.2_{i}")), slot(&format!("PCIEX16_{i}"))]).collect();
        let l = auto(&t, &slots, &["A1".into(), "A2".into(), "B1".into(), "B2".into()]);
        assert_eq!((l.m2_slots.len(), l.pcie_slots.len(), l.fan_headers.len(), l.sata_ports.len(), l.rear_io.len()), (5, 5, 12, 12, 12));
        for (_, e) in l.elements() {
            assert!(e.x >= 0.0 && e.y >= 0.0 && e.x + e.w <= 1.0 && e.y + e.h <= 1.0, "{e:?}");
        }
        // Nothing known at all: still a board with a CPU and a chipset.
        assert_eq!(auto(&Tables::default(), &[], &[]).elements().count(), 2);
    }

    #[test]
    fn layout_choice_and_names() {
        let l = |p: &str| BoardLayout { product: p.into(), ..Default::default() };
        let got = pick(vec![l("X870E-H GAMING"), l("ROG STRIX X870E-H GAMING WIFI7"), l("B650"), l("")], "ROG STRIX X870E-H GAMING WIFI7").unwrap();
        assert_eq!(got.product, "ROG STRIX X870E-H GAMING WIFI7");
        assert!(pick(vec![l(""), l("B650")], "X570").is_none());
        assert_eq!(file_name("ROG STRIX X870E-H GAMING WIFI7"), "rog_strix_x870e_h_gaming_wifi7.json");
        assert_eq!(file_name("..\\..\\evil"), "evil.json");
    }
}
