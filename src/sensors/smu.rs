//! Sensors from the AMD SMU's power-management table (through PawnIO's RyzenSMU module):
//! core voltage and per-core voltage, clock, power and temperature, the Infinity Fabric,
//! memory controller and memory clocks, PPT/TDC/EDC against their limits, SoC rails.
//!
//! The table is an array of floats whose layout changes with the SMU firmware; each known
//! layout version is listed below with the positions of its values. The positions are
//! facts about AMD's firmware, as documented by LibreHardwareMonitor (MPL-2.0) and
//! ZenStates-Core (GPL-3.0) and checked against real readings; no code of theirs is used.

use super::{Reading, Source, Unit};

/// One value: (position in the table, sensor id, name, unit).
type Entry = (usize, &'static str, &'static str, Unit);

pub struct Layout {
    pub version: u32,
    /// Floats in the table.
    pub floats: usize,
    entries: &'static [Entry],
    /// Positions of core 0's (power, voltage, temperature, clock in GHz); core n is +n.
    cores: Option<(usize, usize, usize, usize)>,
}

// Granite Ridge (Ryzen 9000). Both table sizes share the first part: the SVI3 rail block
// at 48 (per rail: VID, measured voltage, current, power, VRM temperature; rails VDD, SOC,
// MISC), the clocks at 71/75/79 and the CLDO rails at 259/261/269. The small table
// (0x724 bytes) is for one-CCD parts and has 8 slots per per-core block, the large one
// (0x994) has 16. Checked on a Ryzen 7 9850X3D (table 0x00620105).

/// The small table (0x00620105, 0x00621102). PPT is at 2/3 here (0/1 read 0).
const GRANITE_RIDGE_SMALL: &[Entry] = &[
    (49, "cpu.vcore", "CPU core voltage (VDDCR_VDD)", Unit::Volt),
    (54, "cpu.vsoc", "SoC voltage (VDDCR_SOC)", Unit::Volt),
    (59, "cpu.vddmisc", "VDD_MISC voltage", Unit::Volt),
    (259, "cpu.vddg_iod", "VDDG IOD voltage", Unit::Volt),
    (261, "cpu.vddg_ccd", "VDDG CCD voltage", Unit::Volt),
    (269, "cpu.vddp", "VDDP voltage", Unit::Volt),
    (71, "cpu.fclk", "Infinity Fabric clock (FCLK)", Unit::MHz),
    (75, "cpu.uclk", "Memory controller clock (UCLK)", Unit::MHz),
    (79, "cpu.mclk", "Memory clock (MCLK)", Unit::MHz),
    (3, "cpu.ppt", "Package power (PPT)", Unit::Watt),
    (2, "cpu.ppt.limit", "PPT limit", Unit::Watt),
    (9, "cpu.tdc", "Current (TDC)", Unit::Ampere),
    (8, "cpu.tdc.limit", "TDC limit", Unit::Ampere),
    (51, "cpu.edc", "Peak current (EDC)", Unit::Ampere),
    (63, "cpu.edc.limit", "EDC limit", Unit::Ampere),
    (21, "cpu.soc.power", "SoC power", Unit::Watt),
    (55, "cpu.soc.current", "SoC current", Unit::Ampere),
    (52, "cpu.vrm.temp", "Voltage regulator temperature (VDD)", Unit::Celsius),
    (10, "cpu.temp.limit", "Temperature limit", Unit::Celsius),
];

/// The large table (0x00620205, 0x00621202).
const GRANITE_RIDGE: &[Entry] = &[
    (49, "cpu.vcore", "CPU core voltage (VDDCR_VDD)", Unit::Volt),
    (54, "cpu.vsoc", "SoC voltage (VDDCR_SOC)", Unit::Volt),
    (59, "cpu.vddmisc", "VDD_MISC voltage", Unit::Volt),
    (259, "cpu.vddg_iod", "VDDG IOD voltage", Unit::Volt),
    (261, "cpu.vddg_ccd", "VDDG CCD voltage", Unit::Volt),
    (269, "cpu.vddp", "VDDP voltage", Unit::Volt),
    (71, "cpu.fclk", "Infinity Fabric clock (FCLK)", Unit::MHz),
    (75, "cpu.uclk", "Memory controller clock (UCLK)", Unit::MHz),
    (79, "cpu.mclk", "Memory clock (MCLK)", Unit::MHz),
    (1, "cpu.ppt", "Package power (PPT)", Unit::Watt),
    (0, "cpu.ppt.limit", "PPT limit", Unit::Watt),
    (9, "cpu.tdc", "Current (TDC)", Unit::Ampere),
    (8, "cpu.tdc.limit", "TDC limit", Unit::Ampere),
    (51, "cpu.edc", "Peak current (EDC)", Unit::Ampere),
    (63, "cpu.edc.limit", "EDC limit", Unit::Ampere),
    (21, "cpu.soc.power", "SoC power", Unit::Watt),
    (55, "cpu.soc.current", "SoC current", Unit::Ampere),
    (52, "cpu.vrm.temp", "Voltage regulator temperature (VDD)", Unit::Celsius),
    (10, "cpu.temp.limit", "Temperature limit", Unit::Celsius),
    (595, "cpu.temp.l3.ccd0", "L3 cache temperature (CCD 1)", Unit::Celsius),
    (596, "cpu.temp.l3.ccd1", "L3 cache temperature (CCD 2)", Unit::Celsius),
];

const RAPHAEL: &[Entry] = &[
    (47, "cpu.vcore", "CPU core voltage (VDDCR_VDD)", Unit::Volt),
    (52, "cpu.vsoc", "SoC voltage (VDDCR_SOC)", Unit::Volt),
    (57, "cpu.vddmisc", "VDD_MISC voltage", Unit::Volt),
    (70, "cpu.fclk", "Infinity Fabric clock (FCLK)", Unit::MHz),
    (74, "cpu.uclk", "Memory controller clock (UCLK)", Unit::MHz),
    (78, "cpu.mclk", "Memory clock (MCLK)", Unit::MHz),
    (3, "cpu.ppt", "Package power (PPT)", Unit::Watt),
    (48, "cpu.tdc", "Current (TDC)", Unit::Ampere),
    (49, "cpu.edc", "Peak current (EDC)", Unit::Ampere),
    (21, "cpu.soc.power", "SoC power", Unit::Watt),
    (211, "cpu.temp.iod", "IOD hotspot temperature", Unit::Celsius),
    (539, "cpu.temp.l3.ccd0", "L3 cache temperature (CCD 1)", Unit::Celsius),
    (540, "cpu.temp.l3.ccd1", "L3 cache temperature (CCD 2)", Unit::Celsius),
];

pub const LAYOUTS: [Layout; 5] = [
    Layout { version: 0x0062_0105, floats: 0x724 / 4, entries: GRANITE_RIDGE_SMALL, cores: Some((301, 309, 317, 325)) },
    Layout { version: 0x0062_1102, floats: 0x724 / 4, entries: GRANITE_RIDGE_SMALL, cores: Some((301, 309, 317, 325)) },
    Layout { version: 0x0062_0205, floats: 0x994 / 4, entries: GRANITE_RIDGE, cores: Some((301, 317, 333, 349)) },
    Layout { version: 0x0062_1202, floats: 0x994 / 4, entries: GRANITE_RIDGE, cores: Some((301, 317, 333, 349)) },
    Layout { version: 0x0054_0004, floats: 0x948 / 4, entries: RAPHAEL, cores: None },
];

pub fn layout(version: u32) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.version == version)
}

/// Plausible ranges, so a wrong layout (or a value the firmware leaves at 0) shows nothing
/// rather than nonsense.
fn plausible(unit: Unit, v: f32) -> bool {
    v.is_finite()
        && v != 0.0
        && match unit {
            Unit::Volt => (0.2..=2.0).contains(&v),
            Unit::MHz => (100.0..=10_000.0).contains(&v),
            Unit::Watt => (0.0..=2_000.0).contains(&v),
            Unit::Ampere => (0.0..=2_000.0).contains(&v),
            Unit::Celsius => (1.0..=150.0).contains(&v),
            _ => true,
        }
}

pub struct SmuSource {
    layout: &'static Layout,
    cores: usize,
}

impl SmuSource {
    /// Ok when the table can be read and its layout is known; the error says why not.
    pub fn new(cores: usize) -> Result<SmuSource, String> {
        let version = crate::pawnio::with_smu(|s| s.version)?;
        let layout = layout(version).ok_or_else(|| format!("its table layout {version:#010x} is not known to this version of PC Info"))?;
        crate::pawnio::with_smu(|s| s.table(layout.floats))??;
        Ok(SmuSource { layout, cores })
    }
}

/// The readings of one table with `layout`, for a CPU with `cores` cores.
pub fn readings(layout: &Layout, t: &[f32], cores: usize, out: &mut Vec<Reading>) {
    let r = |id: String, name: String, unit: Unit, v: f32| Reading { id, group: "CPU".into(), name, unit, value: v as f64 };
    for &(i, id, name, unit) in layout.entries {
        if let Some(&v) = t.get(i)
            && plausible(unit, v)
        {
            out.push(r(id.into(), name.into(), unit, v));
        }
    }
    if let Some((power, volt, temp, clock)) = layout.cores {
        for c in 0..cores {
            let get = |base: usize| t.get(base + c).copied();
            // A core that is asleep reads 0: leave it out.
            if let Some(v) = get(volt).filter(|v| plausible(Unit::Volt, *v)) {
                out.push(r(format!("cpu.core{c}.voltage"), format!("Core {c} voltage"), Unit::Volt, v));
            }
            if let Some(v) = get(power).filter(|v| plausible(Unit::Watt, *v)) {
                out.push(r(format!("cpu.core{c}.power"), format!("Core {c} power"), Unit::Watt, v));
            }
            if let Some(v) = get(temp).filter(|v| plausible(Unit::Celsius, *v)) {
                out.push(r(format!("cpu.core{c}.temp"), format!("Core {c} temperature"), Unit::Celsius, v));
            }
            if let Some(v) = get(clock).map(|g| g * 1000.0).filter(|v| plausible(Unit::MHz, *v)) {
                out.push(r(format!("cpu.core{c}.clock.smu"), format!("Core {c} clock (SMU)"), Unit::MHz, v));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn granite_ridge_small_table() {
        // Values from a Ryzen 7 9850X3D at idle (table 0x00620105).
        let mut t = vec![0f32; 457];
        for (i, v) in [(2, 162.0), (3, 35.49), (8, 120.0), (9, 7.673), (49, 1.159), (54, 1.188), (71, 2000.0), (75, 2800.0), (79, 2800.0), (301, 2.551), (309, 1.117), (317, 33.11), (325, 5.053), (316, 0.8376)] {
            t[i] = v;
        }
        let l = layout(0x0062_0105).unwrap();
        assert_eq!(l.floats, 457);
        let mut rs = Vec::new();
        readings(l, &t, 8, &mut rs);
        let get = |id: &str| rs.iter().find(|r| r.id == id).map(|r| r.value);
        assert!((get("cpu.vcore").unwrap() - 1.159).abs() < 1e-3);
        assert_eq!(get("cpu.fclk"), Some(2000.0));
        assert!((get("cpu.ppt").unwrap() - 35.49).abs() < 1e-3);
        assert!((get("cpu.core0.voltage").unwrap() - 1.117).abs() < 1e-3);
        assert!((get("cpu.core7.voltage").unwrap() - 0.8376).abs() < 1e-3);
        assert!((get("cpu.core0.clock.smu").unwrap() - 5053.0).abs() < 0.5);
        // Positions that read 0 (a value the firmware leaves out) give no sensor.
        assert_eq!(get("cpu.soc.power"), None);
    }
}

impl Source for SmuSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        if let Ok(Ok(t)) = crate::pawnio::with_smu(|s| s.table(self.layout.floats)) {
            readings(self.layout, &t, self.cores, out);
        }
    }
}
