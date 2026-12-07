//! The processor behind one interface: live sensors, the memory timings its memory
//! controller runs, and a register dump for `--hwtest`. AMD Ryzen is read through PawnIO
//! (the AMDFamily17 module for registers, RyzenSMU for the SMU's table); any other CPU
//! says what is not read yet. Load and clocks per core come for every CPU from Windows.

use crate::hw::{self, Vendor};
use crate::model::{Level, Section, Table};
use crate::sensors::Source;

pub trait CpuProvider: Send + Sync {
    /// Where the data comes from, for messages ("PawnIO (AMD)").
    fn library(&self) -> &'static str;

    /// Live sensors with the common names (`cpu.temp`, `cpu.power`...), and notes about
    /// what is missing and why.
    fn sensors(&self) -> (Vec<Box<dyn Source>>, Vec<String>);

    /// The "Timings" section of the Memory tab.
    fn memory_timings(&self) -> Section;

    /// Raw registers and tables, for `--hwtest`.
    fn hwtest(&self) -> String;
}

/// The provider for this machine's CPU.
pub fn get() -> Box<dyn CpuProvider> {
    match hw::cpu_vendor() {
        Vendor::Amd => Box::new(AmdCpu),
        v => Box::new(GenericCpu { vendor: v }),
    }
}

// ---------------------------------------------------------------------------

/// AMD Ryzen 7000 / 9000 (Zen 4, Zen 5): temperatures and package power from the SMN
/// registers and MSRs, voltages and clocks from the SMU's power-management table, DDR5
/// timings from the memory controller (UMC) registers.
pub struct AmdCpu;

impl CpuProvider for AmdCpu {
    fn library(&self) -> &'static str {
        "PawnIO (AMD)"
    }

    fn sensors(&self) -> (Vec<Box<dyn Source>>, Vec<String>) {
        let mut sources: Vec<Box<dyn Source>> = Vec::new();
        let mut notes = Vec::new();
        match crate::sensors::AmdCpuSource::new() {
            Ok(c) => {
                sources.push(Box::new(c));
                // The SMU table needs the same rights; only say why it is missing when the
                // reason is not the one already given.
                match crate::sensors::smu::SmuSource::new(crate::collect::cpu::topology().cores.len()) {
                    Ok(s) => sources.push(Box::new(s)),
                    Err(e) => notes.push(format!("CPU voltages and clocks from the SMU are not shown: {e}.")),
                }
            }
            Err(e) if crate::pawnio::installed() => notes.push(format!("CPU temperature and power: {e}. Restart PC Info as administrator to see them.")),
            Err(_) => notes.push("CPU temperature and power need the free PawnIO driver (pawnio.eu) and PC Info running as administrator.".into()),
        }
        (sources, notes)
    }

    fn memory_timings(&self) -> Section {
        let mut s = Section::new("Timings");
        let ddr5 = crate::pawnio::with_amd(|a| crate::collect::memory::read_ddr5(&|addr| a.smn(addr).ok()));
        match ddr5 {
            Ok(Some(t)) if t.values.first().is_some_and(|v| v.2 > 0) => {
                let ns = |clk: u32| clk as f64 * 2000.0 / t.mt_s;
                s.note("Read from the CPU's memory controller (what the memory runs now), through PawnIO.");
                s.kv("Speed", format!("{:.0} MT/s (memory clock {:.0} MHz)", t.mt_s, t.mt_s / 2.0));
                s.kv("Command rate", if t.cmd2t { "2T" } else { "1T" });
                s.kv("Gear Down Mode", if t.gear_down { "On" } else { "Off" });
                if let Some((fclk, uclk, mclk)) = smu_clocks() {
                    let ratio = if (uclk - mclk).abs() < 1.0 { "UCLK = MCLK, 1:1" } else { "UCLK = MCLK / 2, 1:2" };
                    s.kv("Infinity Fabric (FCLK)", format!("{fclk:.0} MHz"));
                    s.kv("Memory controller (UCLK)", format!("{uclk:.0} MHz ({ratio})"));
                }
                let cl = t.values[0].2;
                s.kv("First-word latency", format!("{:.2} ns (tCL {cl})", ns(cl)));
                let mut table = Table::new(&["Group", "Timing", "Clocks", "Time"]);
                for (g, name, v) in &t.values {
                    let time = if *v > 0 && !name.starts_with("tREFI") {
                        format!("{:.1} ns", ns(*v))
                    } else if *v > 0 {
                        format!("{:.2} µs", ns(*v) / 1000.0)
                    } else {
                        String::new()
                    };
                    table.row(Level::Normal, vec![g.to_string(), name.to_string(), v.to_string(), time]);
                }
                s.table = Some(table);
            }
            Ok(_) => {
                s.note("PawnIO is available but the memory controller did not answer as a DDR5 controller (only AMD Ryzen 7000/9000 with DDR5 is supported).");
            }
            Err(e) => {
                let how = if crate::pawnio::installed() {
                    "Restart PC Info as administrator (button at the top) to read them."
                } else {
                    "They can be read through the free PawnIO driver (pawnio.eu, also installed by FanControl and LibreHardwareMonitor): install it, then run PC Info as administrator."
                };
                s.note(format!("Memory timings (tCL, tRCD, tRP, tRAS...) come from the CPU's memory controller: {e}. {how}"));
            }
        }
        s
    }

    fn hwtest(&self) -> String {
        let r = crate::pawnio::with_amd(|a| {
            let mut o = String::new();
            for umc in [0x50000u32, 0x150000] {
                for off in [0x200u32, 0x204, 0x208, 0x20C, 0x210, 0x214, 0x218, 0x220, 0x224, 0x228, 0x230, 0x260, 0x264, 0x2C0, 0xD6C] {
                    o += &format!("smn {:#08x} = {:?}\n", umc + off, a.smn(umc + off).map(|v| format!("{v:#010x}")));
                }
            }
            for addr in [0x59800u32, 0x59954, 0x59958, 0x59b08, 0x59b0c, 0x59b10] {
                o += &format!("smn {addr:#08x} = {:?}\n", a.smn(addr).map(|v| format!("{v:#010x}")));
            }
            for msr in [0xC0010299u32, 0xC001029B, 0xC0010064, 0xC0010293] {
                o += &format!("msr {msr:#x} = {:?}\n", a.msr(msr).map(|v| format!("{v:#018x}")));
            }
            o += &format!("ddr5: {:?}\n", crate::collect::memory::read_ddr5(&|x| a.smn(x).ok()));
            o
        });
        let mut o = match r {
            Ok(s) => s,
            Err(e) => format!("PawnIO: {e}\n"),
        };
        // The SMU's power-management table: every value with its position, then the sensors
        // PC Info makes of it (for checking a layout against what other tools show).
        let cores = crate::collect::cpu::topology().cores.len();
        match crate::pawnio::with_smu(|s| (s.code_name, s.version, s.table(1024))) {
            Ok((code, version, table)) => {
                o += &format!("smu code name {code}, table version {version:#010x}\n");
                match table {
                    Ok(t) => {
                        if let Some(l) = crate::sensors::smu::layout(version) {
                            let mut rs = Vec::new();
                            crate::sensors::smu::readings(l, &t, cores, &mut rs);
                            for r in rs {
                                o += &format!("smu sensor {} = {} ({})\n", r.name, r.unit.format(r.value), r.id);
                            }
                        } else {
                            o += "smu layout: not known\n";
                        }
                        for (i, v) in t.iter().enumerate() {
                            o += &format!("pm[{i}] = {v}\n");
                        }
                    }
                    Err(e) => o += &format!("smu table: {e}\n"),
                }
            }
            Err(e) => o += &format!("smu: {e}\n"),
        }
        o
    }
}

/// FCLK, UCLK and MCLK (MHz) from the SMU's power-management table, when it can be read.
fn smu_clocks() -> Option<(f64, f64, f64)> {
    let version = crate::pawnio::with_smu(|s| s.version).ok()?;
    let layout = crate::sensors::smu::layout(version)?;
    let t = crate::pawnio::with_smu(|s| s.table(layout.floats)).ok()?.ok()?;
    let mut rs = Vec::new();
    crate::sensors::smu::readings(layout, &t, 0, &mut rs);
    let get = |id: &str| rs.iter().find(|r| r.id == id).map(|r| r.value);
    Some((get("cpu.fclk")?, get("cpu.uclk")?, get("cpu.mclk")?))
}

// ---------------------------------------------------------------------------

/// Any other CPU: nothing beyond what Windows reports (load, clocks, the ACPI thermal
/// zone). Intel is next (PawnIO's IntelMSR module, stage 8 phase 3).
pub struct GenericCpu {
    vendor: Vendor,
}

impl CpuProvider for GenericCpu {
    fn library(&self) -> &'static str {
        "Windows"
    }

    fn sensors(&self) -> (Vec<Box<dyn Source>>, Vec<String>) {
        let note = match self.vendor {
            Vendor::Intel => "CPU temperature and power are read on AMD Ryzen so far; Intel support is planned.",
            _ => "CPU temperature and power are not read on this processor.",
        };
        (Vec::new(), vec![note.into()])
    }

    fn memory_timings(&self) -> Section {
        let mut s = Section::new("Timings");
        s.note(match self.vendor {
            Vendor::Intel => "Reading the timings from the memory controller works on AMD Ryzen 7000 / 9000 so far; Intel support is planned.",
            _ => "Reading the timings from the memory controller works on AMD Ryzen 7000 / 9000 only.",
        });
        s
    }

    fn hwtest(&self) -> String {
        format!("cpu registers: no register dump for {} processors yet\n", self.vendor.label())
    }
}
