//! A GPU's PCI memory windows (BARs), read from the resources Windows assigned to its
//! device node (cfgmgr32, no administrator rights needed). Without Resizable BAR the CPU
//! sees VRAM through a 256 MB window; with it, through a window as large as all of VRAM.
//! This works for any vendor and any Windows version, unlike the D3D12 check.

use crate::model::{Level, fmt_bytes};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    ALLOC_LOG_CONF, BOOT_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle, CM_Get_First_Log_Conf, CM_Get_Next_Res_Des,
    CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Size, CM_LOG_CONF, CM_RESTYPE, CR_SUCCESS, ResType_Mem, ResType_MemLarge,
};

const MB: u64 = 1 << 20;
const GB4: u64 = 1 << 32;

/// One memory window: CPU physical address and size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub base: u64,
    pub len: u64,
}

impl Window {
    /// Placed above 4 GB: possible only with "Above 4G Decoding" on.
    pub fn above_4g(&self) -> bool {
        self.base >= GB4
    }
}

/// Every memory window assigned to the device node, largest first.
pub fn windows(devinst: u32) -> Vec<Window> {
    // The resources in use; BOOT_LOG_CONF holds the firmware's when Windows kept them.
    for conf in [ALLOC_LOG_CONF, BOOT_LOG_CONF] {
        let mut w = read(devinst, conf);
        if !w.is_empty() {
            w.sort_by(|a, b| b.len.cmp(&a.len).then(a.base.cmp(&b.base)));
            w.dedup();
            return w;
        }
    }
    Vec::new()
}

fn read(devinst: u32, conf: CM_LOG_CONF) -> Vec<Window> {
    let mut out = Vec::new();
    unsafe {
        let mut lc = 0usize;
        if CM_Get_First_Log_Conf(Some(&mut lc), devinst, conf) != CR_SUCCESS {
            return out;
        }
        for kind in [ResType_Mem, ResType_MemLarge] {
            let mut cur = lc;
            let mut owned = false;
            loop {
                let mut next = 0usize;
                let r = CM_Get_Next_Res_Des(&mut next, cur, kind, None, 0);
                if owned {
                    let _ = CM_Free_Res_Des_Handle(cur);
                }
                if r != CR_SUCCESS {
                    break;
                }
                cur = next;
                owned = true;
                if let Some(w) = window(cur, kind) {
                    out.push(w);
                }
            }
        }
        let _ = CM_Free_Log_Conf_Handle(lc);
    }
    out
}

/// The header of MEM_DES and MEM_LARGE_DES (same layout, packed): count, type, base, end.
unsafe fn window(rd: usize, _kind: CM_RESTYPE) -> Option<Window> {
    let mut size = 0u32;
    if unsafe { CM_Get_Res_Des_Data_Size(&mut size, rd, 0) } != CR_SUCCESS || size < 24 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { CM_Get_Res_Des_Data(rd, buf.as_mut_ptr().cast(), size, 0) } != CR_SUCCESS {
        return None;
    }
    parse(&buf)
}

fn parse(buf: &[u8]) -> Option<Window> {
    let u64_at = |o: usize| Some(u64::from_le_bytes(buf.get(o..o + 8)?.try_into().ok()?));
    let (base, end) = (u64_at(8)?, u64_at(16)?);
    (end > base).then(|| Window { base, len: end - base + 1 })
}

/// What the windows say about Resizable BAR for a discrete GPU with `vram` bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    /// The window into VRAM (the largest one).
    pub vram_window: Window,
    /// Resizable BAR is in use: the window is larger than the classic 256 MB.
    pub on: bool,
    /// It covers all of VRAM.
    pub full: bool,
}

pub fn verdict(windows: &[Window], vram: u64) -> Option<Verdict> {
    let w = *windows.first()?;
    // The classic window is 256 MB; the others (registers, doorbells) are smaller still.
    let on = w.len > 256 * MB;
    // VRAM as DXGI counts it is a little under the chip size; BARs are powers of two.
    let full = on && vram > 0 && w.len >= vram;
    Some(Verdict { vram_window: w, on, full })
}

impl Verdict {
    /// "16 GB window, all of 16 GB VRAM" and how it rates.
    pub fn text(&self, vram: u64) -> (String, Level) {
        let size = fmt_bytes(self.vram_window.len);
        if self.full {
            (format!("{size} window: CPU sees all {} of VRAM (Resizable BAR on)", fmt_bytes(vram)), Level::Good)
        } else if self.on {
            (format!("{size} window: part of {} VRAM (Resizable BAR on, partial)", fmt_bytes(vram)), Level::Good)
        } else {
            (format!("{size} window (classic size: Resizable BAR off)"), Level::Warn)
        }
    }
}

/// The windows listed for the GPU tab: "16 GB at 0x0000_00F8_0000_0000".
pub fn list_text(windows: &[Window]) -> Vec<String> {
    windows.iter().map(|w| format!("{} at 0x{:X}{}", fmt_bytes(w.len), w.base, if w.above_4g() { " (above 4 GB)" } else { "" })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn des(base: u64, len: u64) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
        b[8..16].copy_from_slice(&base.to_le_bytes());
        b[16..24].copy_from_slice(&(base + len - 1).to_le_bytes());
        b
    }

    #[test]
    fn parses_and_rates_windows() {
        let big = parse(&des(0xF8_0000_0000, 16 << 30)).unwrap();
        assert_eq!(big, Window { base: 0xF8_0000_0000, len: 16 << 30 });
        assert!(big.above_4g());
        let small = parse(&des(0xE000_0000, 256 * MB)).unwrap();
        assert!(!small.above_4g());
        assert!(parse(&[0u8; 10]).is_none());

        let vram = 16 * 1024 * MB - 300 * MB;
        let v = verdict(&[big, small], vram).unwrap();
        assert!(v.on && v.full);
        let v = verdict(&[small, Window { base: 0xFCE0_0000, len: 512 * 1024 }], vram).unwrap();
        assert!(!v.on && !v.full);
        assert_eq!(v.text(vram).1, Level::Warn);
        let part = Window { base: 0x40_0000_0000, len: 8 << 30 };
        let v = verdict(&[part], vram).unwrap();
        assert!(v.on && !v.full);
        assert!(verdict(&[], vram).is_none());
    }

    /// Prints each GPU's windows on this PC.
    #[test]
    #[ignore]
    fn hw_windows_of_each_gpu() {
        for g in crate::hw::gpus() {
            let Some(d) = g.devinst else { continue };
            let w = windows(d);
            println!("{}: {:?} -> {:?}", g.name, list_text(&w), verdict(&w, g.dedicated_vram));
        }
    }
}
