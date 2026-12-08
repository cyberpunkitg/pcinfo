//! The processor behind one interface: live sensors, the memory timings its memory
//! controller runs, and a register dump for `--hwtest`. AMD Ryzen is read through PawnIO
//! (the AMDFamily17 module for registers, RyzenSMU for the SMU's table), Intel Core through
//! PawnIO's IntelMSR module; any other CPU says what is not read. Load and clocks per core
//! come for every CPU from Windows.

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

    /// Extra sections for the CPU tab (Intel: turbo clocks and TDP from the registers).
    fn cpu_tab(&self, _topo: &crate::collect::cpu::Topology) -> Vec<Section> {
        Vec::new()
    }
}

/// The provider for this machine's CPU.
pub fn get() -> Box<dyn CpuProvider> {
    match hw::cpu_vendor() {
        Vendor::Amd => Box::new(AmdCpu),
        Vendor::Intel => Box::new(IntelCpu),
        v => Box::new(GenericCpu { vendor: v }),
    }
}

/// What to say when PawnIO cannot be used for the CPU sensors.
fn pawnio_note(e: &str) -> String {
    if crate::pawnio::installed() {
        format!("CPU temperature and power: {e}. Restart PC Info as administrator to see them.")
    } else {
        "CPU temperature and power need the free PawnIO driver (pawnio.eu) and PC Info running as administrator.".into()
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
            Err(e) => notes.push(pawnio_note(&e)),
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

/// Intel Core (2nd generation and newer): each core's temperature, the package temperature,
/// package / cores / graphics power and the requested core voltage, through PawnIO's
/// IntelMSR module ([`crate::sensors::intel`]). Memory timings are not read yet.
pub struct IntelCpu;

/// The MSRs `--hwtest` dumps: the module's read list without the overclocking and voltage
/// regulator mailboxes (0x150, 0x607, 0x608), which hold the last command, not data.
const INTEL_DUMP: [u32; 34] = [
    0x2A, 0x8B, 0xCE, 0xE7, 0xE8, 0x198, 0x19C, 0x1A2, 0x1A4, 0x1AD, 0x1B1, 0x601, 0x606, 0x610, 0x611, 0x613, 0x614, 0x618, 0x619, 0x61B, 0x61C, 0x620, 0x621, 0x638, 0x639, 0x63A, 0x63B, 0x640,
    0x641, 0x642, 0x64D, 0x64F, 0x650, 0x6B1,
];

impl CpuProvider for IntelCpu {
    fn library(&self) -> &'static str {
        "PawnIO (Intel)"
    }

    fn sensors(&self) -> (Vec<Box<dyn Source>>, Vec<String>) {
        // Opened here for the note; the readings come from a thread of their own, because a
        // per-core read moves its thread onto each core in turn.
        match crate::pawnio::with_intel(|_| ()) {
            Ok(()) => {
                let src = crate::sensors::background("sensors-intel-cpu", || crate::sensors::intel::IntelCpuSource::new().ok().map(|s| Box::new(s) as Box<dyn Source>));
                (vec![src], Vec::new())
            }
            Err(e) => (Vec::new(), vec![pawnio_note(&e)]),
        }
    }

    fn memory_timings(&self) -> Section {
        let (family, model) = crate::collect::cpu::family_model();
        if !crate::collect::intel_imc::supported(family, model) {
            let mut s = Section::new("Timings");
            s.note("Reading the timings is supported for Intel Core 12th–14th gen (Alder Lake, Raptor Lake) so far. The speed and the modules above come from Windows.");
            return s;
        }
        let regs = crate::pawnio::with_intel_mchbar(crate::collect::intel_imc::read).and_then(|r| r).map_err(|e| {
            let how = if crate::pawnio::installed() {
                "Run PC Info as administrator to read them"
            } else {
                "They can be read through the free PawnIO driver (pawnio.eu): install it, then run PC Info as administrator"
            };
            format!("{e}. {how}")
        });
        crate::collect::intel_imc::section(regs, crate::collect::memory::configured_mt_s())
    }

    fn cpu_tab(&self, topo: &crate::collect::cpu::Topology) -> Vec<Section> {
        use crate::sensors::intel as i;
        let mut s = Section::new("Turbo and power (from the CPU)");
        let r = crate::pawnio::with_intel(|m| {
            // The turbo table is read on a P-core: on a hybrid CPU each core type has its own.
            let p_thread = topo.performance_threads().first().copied();
            let turbo = match p_thread {
                Some(t) => m.msr_on(t, i::MSR_TURBO_RATIO_LIMIT),
                None => m.msr(i::MSR_TURBO_RATIO_LIMIT),
            };
            (turbo.ok(), m.msr(i::MSR_SECONDARY_TURBO_RATIO_LIMIT).ok(), m.msr(i::MSR_RAPL_POWER_UNIT).ok(), m.msr(i::MSR_PKG_POWER_INFO).ok())
        });
        let (turbo, turbo_e, unit, info) = match r {
            Ok(v) => v,
            Err(e) => {
                s.note(format!("Turbo clocks and TDP come from the CPU's registers: {}", pawnio_note(&e)));
                return vec![s];
            }
        };
        let count = |kind: &str| (0..topo.cores.len()).filter(|&c| topo.kind(c) == Some(kind)).count();
        let (p, e) = if topo.hybrid() { (count("P"), count("E")) } else { (topo.cores.len(), 0) };
        let line = |(top, at_top, all): (f64, usize, f64), cores: usize| {
            let on = match at_top {
                n if n >= cores => "all cores".to_string(),
                1 => "1 core".to_string(),
                n => format!("1–{n} cores"),
            };
            if at_top >= cores { format!("{top:.1} GHz on {on}") } else { format!("{top:.1} GHz on {on}, {all:.1} GHz on all {cores}") }
        };
        let label = if topo.hybrid() { "Max turbo, P-cores" } else { "Max turbo" };
        if let Some(t) = turbo.and_then(|v| i::turbo(v, p)) {
            s.kv_level(label, line(t, p), Level::Normal, Some("The highest clocks the CPU allows itself (its turbo table); temperature and power limits can hold it lower.".into()));
        }
        if e > 0
            && let Some(t) = turbo_e.and_then(|v| i::turbo(v, e))
        {
            s.kv("Max turbo, E-cores", line(t, e));
        }
        if let (Some(u), Some(v)) = (unit, info)
            && let Some(w) = i::tdp(v, i::power_unit(u))
        {
            s.kv_level(
                "TDP (base power)",
                format!("{w:.0} W"),
                Level::Normal,
                Some("Intel's Processor Base Power. A laptop or board can let the CPU draw more for a while (PL2), or hold it lower.".into()),
            );
        }
        if s.rows.is_empty() {
            s.note("The CPU did not report its turbo table or TDP.");
        }
        vec![s]
    }

    fn hwtest(&self) -> String {
        use crate::sensors::intel as i;
        let topo = crate::collect::cpu::topology();
        let mut o = format!("efficiency classes per core: {:?} (hybrid: {})\n", topo.efficiency, topo.hybrid());
        let p0 = topo.performance_threads().first().copied().unwrap_or(0);
        let r = crate::pawnio::with_intel(|a| {
            let mut o = format!("msr reads on logical processor {p0}:\n");
            let read = |m: u32| a.msr_on(p0, m);
            for m in INTEL_DUMP {
                o += &format!("msr {m:#05x} = {:?}\n", read(m).map(|v| format!("{v:#018x}")));
            }
            let (family, model) = crate::collect::cpu::family_model();
            o += &format!("memory controller (IntelMCHBAR), supported model: {}\n", crate::collect::intel_imc::supported(family, model));
            match crate::pawnio::with_intel_mchbar(crate::collect::intel_imc::hwtest) {
                Ok(t) => o += &t,
                Err(e) => o += &format!("mchbar: {e}\n"),
            }
            o += &format!("Windows memory speed: {:?} MT/s\n", crate::collect::memory::configured_mt_s());
            let target = read(i::MSR_TEMPERATURE_TARGET).ok();
            let tj = target.and_then(i::tj_max);
            o += &format!("TjMax: {tj:?}, TCC offset: {:?}\n", target.map(i::tcc_offset));
            let tj = tj.unwrap_or(100.0);
            o += &format!("package temperature: {:?}\n", read(i::IA32_PACKAGE_THERM_STATUS).map(|v| i::package_temp(v, tj)));
            o += &format!("VID: {:?}\n", read(i::IA32_PERF_STATUS).ok().and_then(i::vid));
            if let Ok(u) = read(i::MSR_RAPL_POWER_UNIT) {
                o += &format!("RAPL units: {} J, {} W\n", i::energy_unit(u), i::power_unit(u));
                if let Ok(l) = read(i::MSR_PKG_POWER_LIMIT) {
                    o += &format!("PL1 / PL2 (MSR): {:?}\n", i::power_limits(l, i::power_unit(u)));
                }
            }
            for (n, threads) in topo.cores.iter().enumerate() {
                let Some(&lp) = threads.first() else { continue };
                let therm = a.msr_on(lp, i::IA32_THERM_STATUS);
                let perf = a.msr_on(lp, i::IA32_PERF_STATUS);
                o += &format!(
                    "{} (lp {lp}): therm {:?} = {:?} °C, perf status {:?} = VID {:?}\n",
                    topo.label(n),
                    therm.as_ref().map(|v| format!("{v:#x}")),
                    therm.as_ref().ok().and_then(|&v| i::core_temp(v, tj)),
                    perf.as_ref().map(|v| format!("{v:#x}")),
                    perf.as_ref().ok().and_then(|&v| i::vid(v)),
                );
            }
            o
        });
        match r {
            Ok(s) => o += &s,
            Err(e) => o += &format!("PawnIO: {e}\n"),
        }
        o
    }
}

// ---------------------------------------------------------------------------

/// Any other CPU: nothing beyond what Windows reports (load, clocks, the ACPI thermal zone).
pub struct GenericCpu {
    vendor: Vendor,
}

impl CpuProvider for GenericCpu {
    fn library(&self) -> &'static str {
        "Windows"
    }

    fn sensors(&self) -> (Vec<Box<dyn Source>>, Vec<String>) {
        (Vec::new(), vec!["CPU temperature and power are not read on this processor (AMD Ryzen and Intel Core only).".into()])
    }

    fn memory_timings(&self) -> Section {
        let mut s = Section::new("Timings");
        s.note("Reading the timings from the memory controller works on AMD Ryzen 7000 / 9000 only.");
        s
    }

    fn hwtest(&self) -> String {
        format!("cpu registers: no register dump for {} processors yet\n", self.vendor.label())
    }
}
