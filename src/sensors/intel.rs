//! Intel CPU temperatures, power and voltage through PawnIO's IntelMSR module (made by the
//! Intel CPU provider, [`crate::providers::cpu`]). The registers are Intel's documented
//! architectural and model-specific MSRs (Intel SDM volume 4):
//! - each core's temperature: IA32_THERM_STATUS (0x19C), how far below TjMax the core is,
//!   read on that core (the thread moves there for the read);
//! - the package temperature: IA32_PACKAGE_THERM_STATUS (0x1B1);
//! - TjMax: MSR_TEMPERATURE_TARGET (0x1A2);
//! - power: the RAPL energy counters (package 0x611, cores 0x639, graphics 0x641, DRAM 0x619)
//!   in the units of MSR_RAPL_POWER_UNIT (0x606). The platform counter (PSys, 0x64D) is left
//!   out: on an i5-12450H laptop it read 2.8 W while the CPU package alone drew 4.1 W, so it
//!   is not the whole platform there (laptop makers calibrate it, or not);
//! - the core voltage the CPU asks its regulator for (VID): IA32_PERF_STATUS (0x198). It is
//!   a request, not a measurement (AMD's SVI3 telemetry is measured).

use super::{Reading, Source, Unit};
use crate::collect::cpu::Topology;
use std::time::Instant;

pub const IA32_PERF_STATUS: u32 = 0x198;
pub const IA32_THERM_STATUS: u32 = 0x19C;
pub const MSR_TEMPERATURE_TARGET: u32 = 0x1A2;
pub const IA32_PACKAGE_THERM_STATUS: u32 = 0x1B1;
pub const MSR_RAPL_POWER_UNIT: u32 = 0x606;
pub const MSR_PKG_POWER_LIMIT: u32 = 0x610;
pub const MSR_PKG_ENERGY_STATUS: u32 = 0x611;
pub const MSR_DRAM_ENERGY_STATUS: u32 = 0x619;
pub const MSR_PP0_ENERGY_STATUS: u32 = 0x639;
pub const MSR_PP1_ENERGY_STATUS: u32 = 0x641;

/// TjMax (°C) from MSR_TEMPERATURE_TARGET bits 23:16; None if it reads as nonsense (then
/// 100 °C, the usual value, is assumed by the caller).
pub fn tj_max(v: u64) -> Option<f64> {
    let t = (v >> 16) & 0xFF;
    (60..=130).contains(&t).then_some(t as f64)
}

/// The TCC activation offset (°C) from MSR_TEMPERATURE_TARGET bits 29:24: the CPU starts
/// slowing down this far below TjMax (an i5-12450H laptop: 5, so at 95 °C). 0 where the
/// CPU has no such field.
pub fn tcc_offset(v: u64) -> f64 {
    ((v >> 24) & 0x3F) as f64
}

/// A core's temperature from IA32_THERM_STATUS: TjMax minus the digital readout (bits
/// 22:16), if the reading-valid bit (31) is set.
pub fn core_temp(v: u64, tj_max: f64) -> Option<f64> {
    (v & (1 << 31) != 0).then(|| tj_max - ((v >> 16) & 0x7F) as f64)
}

/// The package temperature from IA32_PACKAGE_THERM_STATUS (bits 22:16 below TjMax; this
/// register has no valid bit).
pub fn package_temp(v: u64, tj_max: f64) -> f64 {
    tj_max - ((v >> 16) & 0x7F) as f64
}

/// The requested core voltage (V) from IA32_PERF_STATUS bits 47:32, in 1/8192 V (Sandy
/// Bridge and newer); None outside 0.2-2 V (older CPUs keep other data there).
pub fn vid(v: u64) -> Option<f64> {
    let volts = ((v >> 32) & 0xFFFF) as f64 / 8192.0;
    (0.2..2.0).contains(&volts).then_some(volts)
}

/// Turbo ratio limits: byte n is the highest multiplier with n + 1 cores busy (P-cores, or
/// every core on a CPU without E-cores); the E-cores have the same layout in 0x650.
pub const MSR_TURBO_RATIO_LIMIT: u32 = 0x1AD;
pub const MSR_SECONDARY_TURBO_RATIO_LIMIT: u32 = 0x650;
/// Thermal design power (Intel's "Processor Base Power") at bits 14:0, in RAPL power units.
pub const MSR_PKG_POWER_INFO: u32 = 0x614;

/// Turbo clocks (GHz, 100 MHz bus) from a turbo ratio MSR for a group of `cores`: the
/// highest, how many cores may run it, and the clock with all of them busy.
pub fn turbo(v: u64, cores: usize) -> Option<(f64, usize, f64)> {
    let cores = cores.clamp(1, 8);
    let ratio = |n: usize| ((v >> (8 * n)) & 0xFF) as u32;
    let top = ratio(0);
    if !(8..=80).contains(&top) {
        return None;
    }
    let at_top = (0..cores).take_while(|&n| ratio(n) == top).count();
    let all = match ratio(cores - 1) {
        0 => top,
        r => r,
    };
    Some((top as f64 / 10.0, at_top, all as f64 / 10.0))
}

/// TDP (W) from MSR_PKG_POWER_INFO.
pub fn tdp(v: u64, unit: f64) -> Option<f64> {
    let w = (v & 0x7FFF) as f64 * unit;
    (1.0..=1000.0).contains(&w).then_some(w)
}

/// Joules per count of the RAPL energy counters (MSR_RAPL_POWER_UNIT bits 12:8).
pub fn energy_unit(v: u64) -> f64 {
    1.0 / (1u64 << ((v >> 8) & 0x1F)) as f64
}

/// Watts per count of the RAPL power limits (MSR_RAPL_POWER_UNIT bits 3:0).
pub fn power_unit(v: u64) -> f64 {
    1.0 / (1u64 << (v & 0xF)) as f64
}

/// PL1 and PL2 (W) from MSR_PKG_POWER_LIMIT: 15-bit limits at bits 14:0 and 46:32, each with
/// an enable bit (15, 47). A laptop's firmware can set lower limits elsewhere (MMIO), and
/// the lower one applies.
pub fn power_limits(v: u64, unit: f64) -> (Option<f64>, Option<f64>) {
    let pl = |shift: u32| ((v >> (shift + 15)) & 1 == 1).then(|| ((v >> shift) & 0x7FFF) as f64 * unit);
    (pl(0), pl(32))
}

/// One RAPL energy counter turned into watts.
struct Energy {
    msr: u32,
    id: &'static str,
    label: &'static str,
    last: Option<(u32, Instant)>,
    /// The counter has moved at least once (unsupported domains read a fixed 0).
    moved: bool,
}

const DOMAINS: [(u32, &str, &str); 4] = [
    (MSR_PKG_ENERGY_STATUS, "cpu.power", "CPU package power"),
    (MSR_PP0_ENERGY_STATUS, "cpu.power.cores", "Cores power (IA)"),
    (MSR_PP1_ENERGY_STATUS, "cpu.power.gt", "Integrated graphics power (GT)"),
    (MSR_DRAM_ENERGY_STATUS, "cpu.power.dram", "Memory power (DRAM)"),
];

pub struct IntelCpuSource {
    topo: Topology,
    tj_max: f64,
    /// TCC activation offset: the CPU throttles at `tj_max - offset`.
    offset: f64,
    unit: f64,
    energy: Vec<Energy>,
}

fn r(id: impl Into<String>, name: impl Into<String>, unit: Unit, value: f64) -> Reading {
    Reading { id: id.into(), group: "CPU".into(), name: name.into(), unit, value }
}

impl IntelCpuSource {
    /// Fails if PawnIO or the module cannot be used (not administrator, not installed).
    pub fn new() -> Result<Self, String> {
        let topo = crate::collect::cpu::topology();
        crate::pawnio::with_intel(|a| {
            let target = a.msr(MSR_TEMPERATURE_TARGET).ok();
            let tj_max = target.and_then(tj_max).unwrap_or(100.0);
            let offset = target.map_or(0.0, tcc_offset);
            let unit = a.msr(MSR_RAPL_POWER_UNIT).map(energy_unit).unwrap_or(1.0 / 16384.0);
            // Domains the CPU does not have fail to read; leave them out.
            let energy = DOMAINS
                .iter()
                .filter(|(msr, _, _)| a.msr(*msr).is_ok())
                .map(|&(msr, id, label)| Energy { msr, id, label, last: None, moved: msr == MSR_PKG_ENERGY_STATUS })
                .collect();
            IntelCpuSource { topo, tj_max, offset, unit, energy }
        })
    }
}

impl Source for IntelCpuSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        let _ = crate::pawnio::with_intel(|a| {
            // Each core's temperature, read on that core (its first thread).
            let mut hottest: Option<f64> = None;
            for (n, threads) in self.topo.cores.iter().enumerate() {
                let Some(&lp) = threads.first() else { continue };
                if let Some(t) = a.msr_on(lp, IA32_THERM_STATUS).ok().and_then(|v| core_temp(v, self.tj_max)) {
                    out.push(r(format!("cpu.core{n}.temp"), format!("{} temperature", self.topo.label(n)), Unit::Celsius, t));
                    hottest = Some(hottest.map_or(t, |h| h.max(t)));
                }
            }
            // The package sensor is the one limits and charts use; the hottest core if
            // the CPU has none (before Sandy Bridge).
            match a.msr(IA32_PACKAGE_THERM_STATUS) {
                Ok(v) => out.push(r("cpu.temp", "CPU package temperature", Unit::Celsius, package_temp(v, self.tj_max))),
                Err(_) => {
                    if let Some(h) = hottest {
                        out.push(r("cpu.temp", "CPU temperature (hottest core)", Unit::Celsius, h));
                    }
                }
            }
            if let Some(h) = hottest {
                out.push(r("cpu.temp.cores", "Hottest core", Unit::Celsius, h));
            }
            // Where the CPU starts slowing down: TjMax less the offset the maker set.
            let label = if self.offset > 0.0 { format!("Throttle temperature (TjMax {:.0} − {:.0})", self.tj_max, self.offset) } else { "Throttle temperature (TjMax)".to_string() };
            out.push(r("cpu.temp.limit", label, Unit::Celsius, self.tj_max - self.offset));
            // The voltage of the first performance core (core 0 on Intel).
            let p0 = self.topo.performance_threads().first().copied().unwrap_or(0);
            if let Some(v) = a.msr_on(p0, IA32_PERF_STATUS).ok().and_then(vid) {
                out.push(r("cpu.vcore", "Core voltage (VID, requested)", Unit::Volt, v));
            }
            // Power from the 32-bit energy counters (they wrap).
            let now = Instant::now();
            for e in &mut self.energy {
                let Ok(v) = a.msr(e.msr) else { continue };
                let v = v as u32;
                if let Some((prev, t)) = e.last {
                    let dt = now.duration_since(t).as_secs_f64();
                    e.moved |= v != prev;
                    if dt > 0.05 && e.moved {
                        out.push(r(e.id, e.label, Unit::Watt, v.wrapping_sub(prev) as f64 * self.unit / dt));
                    }
                }
                e.last = Some((v, now));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turbo_and_tdp_of_the_laptop() {
        // i5-12450H (4 P + 4 E): P 4.4 GHz on 1–2 cores, 4.1 on all four; E 3.3; TDP 45 W.
        assert_eq!(turbo(0x2929292929292c2c, 4), Some((4.4, 2, 4.1)));
        assert_eq!(turbo(0x2121212121212121, 4), Some((3.3, 4, 3.3)));
        assert_eq!(tdp(0x168, power_unit(0x000a0e03)), Some(45.0));
        assert_eq!(turbo(0, 4), None);
    }

    #[test]
    fn decoding() {
        // TjMax 100 °C in bits 23:16.
        assert_eq!(tj_max(0x0064_0000), Some(100.0));
        assert_eq!(tj_max(0), None);
        // The i5-12450H laptop: locked, offset 5, TjMax 100.
        assert_eq!(tj_max(0x8564_0000), Some(100.0));
        assert_eq!(tcc_offset(0x8564_0000), 5.0);
        // Its readings: core 0 0x88350a82 → 47 °C, package 0x88340a82 → 48 °C.
        assert_eq!(core_temp(0x8835_0a82, 100.0), Some(47.0));
        assert_eq!(package_temp(0x8834_0a82, 100.0), 48.0);
        // Valid, 38 °C below TjMax.
        assert_eq!(core_temp(0x8826_0000, 100.0), Some(62.0));
        assert_eq!(core_temp(0x0826_0000, 100.0), None);
        assert_eq!(package_temp(0x0026_0000, 100.0), 62.0);
        // 0x1999 / 8192 = 0.8 V.
        assert!((vid(0x1999_0000_0000).unwrap() - 0.8).abs() < 0.001);
        assert_eq!(vid(0), None);
        // The usual RAPL units: 1/8 W, 1/16384 J (0x000A0E03).
        assert_eq!(energy_unit(0x000A_0E03), 1.0 / 16384.0);
        assert_eq!(power_unit(0x000A_0E03), 0.125);
        // PL1 45 W (360 × 1/8) enabled, PL2 95 W (760 × 1/8) enabled.
        let v = (1u64 << 47) | (760u64 << 32) | (1 << 15) | 360;
        assert_eq!(power_limits(v, 0.125), (Some(45.0), Some(95.0)));
        assert_eq!(power_limits(360, 0.125), (None, None));
    }
}
