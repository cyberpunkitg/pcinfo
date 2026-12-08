//! Memory timings from the memory controller of Intel Core 12th–14th gen (Alder Lake,
//! Raptor Lake), read through PawnIO's IntelMCHBAR module (read-only).
//!
//! The register layout (offsets in the MCHBAR window and bit fields) is the one Intel
//! documents in the 12th Gen Core datasheet, volume 2, as also used by memtest86+
//! (`system/imc/x86/intel_adl.c`); only those facts are used here, no code.
//!
//! Two memory controllers (MC0 at 0x0, MC1 at 0x10000); the timings are read from the
//! first one that has memory.

use crate::model::{Level, Section, Table};

const MC1: u32 = 0x10000;
/// MAD_INTER_CHANNEL: bits 2:0 the DRAM type.
const IC_DECODE: u32 = 0xD800;
/// MAD_DIMM_CH0: DIMM sizes at bits 6:0 and 22:16.
const CH0_DIMM: u32 = 0xD80C;
/// TC_PRE (64-bit): tRP 7:0, tRAS 50:42, tRCD 58:51.
const TC_PRE: u32 = 0xE000;
/// TC_ODT: tCL at 22:16.
const TC_ODT: u32 = 0xE070;
/// SA_PERF_STATUS: memory clock ratio at 9:2.
const SA_PERF: u32 = 0x5918;
/// MC_BIOS_DATA: gear at 13:12, reference clock flag at 11:8 (0: 133.33 MHz steps).
const MC_BIOS: u32 = 0x5E04;
/// Base clock in kHz.
const BCLK: u32 = 0x5F60;

/// CPUs with this memory controller layout (family 6 models).
pub fn supported(family: u32, model: u32) -> bool {
    family == 6 && matches!(model, 0x97 | 0x9A | 0xB7 | 0xBA | 0xBF)
}

#[derive(Debug, PartialEq)]
pub struct Timings {
    pub ddr: &'static str,
    pub tcl: u32,
    pub trcd: u32,
    pub trp: u32,
    pub tras: u32,
    /// Data rate from the controller's clock registers (MT/s), if they made sense.
    pub mt_s: Option<f64>,
    /// Both controllers have memory (dual channel / 128-bit).
    pub both: bool,
}

/// Registers read for [`decode`]: (offset, value), the 64-bit TC_PRE as two dwords.
pub struct Regs {
    pub dimm0: u32,
    pub dimm1: u32,
    pub ic: u32,
    pub tc_pre: u64,
    pub tc_odt: u32,
    pub sa_perf: u32,
    pub mc_bios: u32,
    pub bclk: u32,
}

fn has_memory(dimm: u32) -> bool {
    dimm != u32::MAX && ((dimm >> 16) & 0x7F) + (dimm & 0x7F) > 0
}

/// Which controller to read (0 or [`MC1`]), from both MAD_DIMM_CH0 registers.
pub fn controller(dimm0: u32, dimm1: u32) -> u32 {
    if has_memory(dimm0) || !has_memory(dimm1) { 0 } else { MC1 }
}

pub fn decode(r: &Regs) -> Option<Timings> {
    let tcl = (r.tc_odt >> 16) & 0x7F;
    let trp = (r.tc_pre & 0xFF) as u32;
    let tras = ((r.tc_pre >> 42) & 0x1FF) as u32;
    let trcd = ((r.tc_pre >> 51) & 0xFF) as u32;
    if tcl == 0 || trp == 0 || tras == 0 || trcd == 0 {
        return None;
    }
    let ddr = match r.ic & 7 {
        0 => "DDR4",
        1 | 2 => "DDR5",
        3 => "LPDDR5",
        _ => "LPDDR4",
    };
    let bclk = r.bclk as f64 / 1000.0;
    let mut clock = ((r.sa_perf >> 2) & 0xFF) as f64 * if (90.0..=110.0).contains(&bclk) { bclk } else { 100.0 };
    clock *= (1u32 << ((r.mc_bios >> 12) & 3)) as f64;
    if r.mc_bios & 0xF00 == 0 {
        clock *= 133.34 / 100.0;
    }
    let mt_s = (clock * 2.0 >= 1600.0 && clock * 2.0 <= 12000.0).then_some(clock * 2.0);
    Some(Timings { ddr, tcl, trcd, trp, tras, mt_s, both: has_memory(r.dimm0) && has_memory(r.dimm1) })
}

/// Reads the registers through PawnIO.
pub fn read(m: &crate::pawnio::IntelMchbar) -> Result<Regs, String> {
    let dimm0 = m.dword(CH0_DIMM)?;
    let dimm1 = m.dword(MC1 + CH0_DIMM)?;
    let off = controller(dimm0, dimm1);
    Ok(Regs {
        dimm0,
        dimm1,
        ic: m.dword(off + IC_DECODE)?,
        tc_pre: m.qword(off + TC_PRE)?,
        tc_odt: m.dword(off + TC_ODT)?,
        sa_perf: m.dword(SA_PERF)?,
        mc_bios: m.dword(MC_BIOS)?,
        bclk: m.dword(BCLK)?,
    })
}

/// The "Timings" section. `windows_mt_s` is the speed Windows reports, used when the
/// controller's clock registers do not agree with it.
pub fn section(r: Result<Regs, String>, windows_mt_s: Option<f64>) -> Section {
    let mut s = Section::new("Timings");
    let regs = match r {
        Ok(r) => r,
        Err(e) => {
            s.note(format!("Memory timings come from the CPU's memory controller: {e}."));
            return s;
        }
    };
    let Some(t) = decode(&regs) else {
        s.note("The memory controller did not report its timings (the registers read as empty).");
        return s;
    };
    let mt_s = match (t.mt_s, windows_mt_s) {
        (Some(c), Some(w)) if (c - w).abs() / w < 0.1 => Some(c),
        (_, Some(w)) => Some(w),
        (c, None) => c,
    };
    s.note("Read from the CPU's memory controller (what the memory runs now), through PawnIO.");
    if let Some(m) = mt_s {
        s.kv("Speed", format!("{} {m:.0} MT/s (memory clock {:.0} MHz)", t.ddr, m / 2.0));
    } else {
        s.kv("Type", t.ddr);
    }
    s.kv("Primary timings", format!("{}-{}-{}-{}", t.tcl, t.trcd, t.trp, t.tras));
    let ns = |clk: u32| mt_s.map(|m| clk as f64 * 2000.0 / m);
    if let Some(n) = ns(t.tcl) {
        s.kv("First-word latency", format!("{n:.2} ns (tCL {})", t.tcl));
    }
    let mut table = Table::new(&["Timing", "Clocks", "Time"]);
    for (name, v) in [("tCL (CAS latency)", t.tcl), ("tRCD", t.trcd), ("tRP", t.trp), ("tRAS", t.tras)] {
        table.row(Level::Normal, vec![name.to_string(), v.to_string(), ns(v).map_or(String::new(), |n| format!("{n:.1} ns"))]);
    }
    s.table = Some(table);
    s
}

/// Raw registers and the decoded result, for `--hwtest`.
pub fn hwtest(m: &crate::pawnio::IntelMchbar) -> String {
    let mut o = String::new();
    for (name, off) in [
        ("MC0 MAD_INTER_CHANNEL", IC_DECODE),
        ("MC0 MAD_DIMM_CH0", CH0_DIMM),
        ("MC1 MAD_INTER_CHANNEL", MC1 + IC_DECODE),
        ("MC1 MAD_DIMM_CH0", MC1 + CH0_DIMM),
        ("MC0 TC_PRE lo", TC_PRE),
        ("MC0 TC_PRE hi", TC_PRE + 4),
        ("MC0 TC_ODT", TC_ODT),
        ("MC1 TC_PRE lo", MC1 + TC_PRE),
        ("MC1 TC_PRE hi", MC1 + TC_PRE + 4),
        ("MC1 TC_ODT", MC1 + TC_ODT),
        ("SA_PERF_STATUS", SA_PERF),
        ("MC_BIOS_DATA", MC_BIOS),
        ("BCLK kHz", BCLK),
    ] {
        o += &format!("mchbar {off:#07x} {name} = {:?}\n", m.dword(off).map(|v| format!("{v:#010x}")));
    }
    // The first part of the timing block, for later decoding of more timings.
    for off in (TC_PRE..TC_PRE + 0x100).step_by(4) {
        if let Ok(v) = m.dword(off) {
            o += &format!("mchbar {off:#07x} = {v:#010x}\n");
        }
    }
    o += &format!("decoded: {:?}\n", read(m).ok().as_ref().and_then(decode));
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs(tcl: u32, trcd: u64, trp: u64, tras: u64, ratio: u32, gear: u32) -> Regs {
        Regs {
            dimm0: 0x0010_0010,
            dimm1: 0x0010_0010,
            ic: 0,
            tc_pre: trp | (tras << 42) | (trcd << 51),
            tc_odt: tcl << 16,
            sa_perf: ratio << 2,
            mc_bios: (gear << 12) | 0x100,
            bclk: 100_000,
        }
    }

    #[test]
    fn decodes_ddr4_3200() {
        // DDR4-3200 22-22-22-52: memory clock 1600 MHz = ratio 16 × 100 MHz.
        let t = decode(&regs(22, 22, 22, 52, 16, 0)).unwrap();
        assert_eq!((t.ddr, t.tcl, t.trcd, t.trp, t.tras), ("DDR4", 22, 22, 22, 52));
        assert_eq!(t.mt_s, Some(3200.0));
        assert!(t.both);
    }

    #[test]
    fn empty_registers_are_not_timings() {
        assert_eq!(decode(&regs(0, 0, 0, 0, 0, 0)), None);
        assert_eq!(controller(u32::MAX, 0x10), MC1);
        assert_eq!(controller(0x10, 0x10), 0);
    }
}
