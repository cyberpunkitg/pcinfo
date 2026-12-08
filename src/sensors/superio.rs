//! Motherboard sensors from the Nuvoton Super I/O chip's hardware monitor
//! ([`crate::pawnio::Lpc`]): fan speeds, the voltages whose scaling is fixed inside the
//! chip (and +12V / +5V on ASUS boards, whose dividers are the same on every model), and
//! the temperature inputs. Register facts (NCT6779-family layout) from Nuvoton's
//! datasheets as documented by the Linux nct6775 driver; no code from it.
//!
//! - Fans: 0x4C0 + 2n, 16-bit RPM, high byte first.
//! - Voltages: 0x480 + n, 8 mV per step (16 mV on the inputs with an internal half divider).
//! - Temperatures: 0x490 SYSTIN, 0x491 CPUTIN, 0x492-0x496 AUXTIN0-4, whole °C, signed.

use super::{Reading, Source, Unit};

const FANS: usize = 9;
/// (register, name, volts per step); ASUS-only entries have the board divider folded in.
const VOLTS: [(u16, &str, f64); 5] = [(0x480, "CPU core (Vcore)", 0.008), (0x482, "AVCC", 0.016), (0x483, "+3.3V", 0.016), (0x487, "+3.3V standby", 0.016), (0x488, "CMOS battery", 0.016)];
const VOLTS_ASUS: [(u16, &str, f64); 2] = [(0x481, "+12V", 0.008 * 12.0), (0x484, "+5V", 0.008 * 5.0)];
const TEMPS: [(u16, &str); 7] = [(0x490, "System (SYSTIN)"), (0x491, "CPU socket (CPUTIN)"), (0x492, "AUXTIN0"), (0x493, "AUXTIN1"), (0x494, "AUXTIN2"), (0x495, "AUXTIN3"), (0x496, "AUXTIN4")];

pub struct SuperIoSource {
    regs: Vec<u16>,
    asus: bool,
    /// Fan channels that have turned at least once (a stopped fan then shows 0 RPM).
    seen: [bool; FANS],
}

impl SuperIoSource {
    pub fn new() -> Option<SuperIoSource> {
        crate::pawnio::with_lpc(|_| ()).ok()?;
        let asus = crate::win::reg_string(r"HARDWARE\DESCRIPTION\System\BIOS", "BaseBoardManufacturer").is_some_and(|m| m.to_uppercase().contains("ASUS"));
        let mut regs: Vec<u16> = (0..FANS as u16).flat_map(|n| [0x4C0 + 2 * n, 0x4C1 + 2 * n]).collect();
        regs.extend(VOLTS.iter().map(|v| v.0));
        if asus {
            regs.extend(VOLTS_ASUS.iter().map(|v| v.0));
        }
        regs.extend(TEMPS.iter().map(|t| t.0));
        Some(SuperIoSource { regs, asus, seen: [false; FANS] })
    }
}

/// RPM from the two fan bytes; None when the channel reads as absent.
pub fn rpm(hi: u8, lo: u8) -> Option<f64> {
    let v = ((hi as u16) << 8) | lo as u16;
    (v < 0x3000).then_some(v as f64)
}

impl Source for SuperIoSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        let Ok(Ok(v)) = crate::pawnio::with_lpc(|l| l.read(&self.regs)) else { return };
        let r = |id: String, name: String, unit: Unit, value: f64| Reading { id, group: "Motherboard".into(), name, unit, value };
        let mut i = 0;
        for n in 0..FANS {
            let (hi, lo) = (v[i], v[i + 1]);
            i += 2;
            if let Some(rpm) = rpm(hi, lo) {
                self.seen[n] |= rpm > 0.0;
                if self.seen[n] {
                    out.push(r(format!("board.fan{}", n + 1), format!("Fan {} (chip channel)", n + 1), Unit::Rpm, rpm));
                }
            }
        }
        let volts = VOLTS.iter().chain(if self.asus { VOLTS_ASUS.iter() } else { [].iter() });
        for (k, (reg, name, step)) in volts.enumerate() {
            let raw = v[i + k];
            // 0 = input not monitored (e.g. the battery while the PC is on).
            if raw != 0 && raw != 0xFF {
                out.push(r(format!("board.volt.{reg:x}"), name.to_string(), Unit::Volt, raw as f64 * step));
            }
        }
        i += VOLTS.len() + if self.asus { VOLTS_ASUS.len() } else { 0 };
        for (k, (reg, name)) in TEMPS.iter().enumerate() {
            let t = v[i + k] as i8 as f64;
            // Unconnected inputs read as -128 / 127 or nonsense; a bus collision too.
            if (5.0..=110.0).contains(&t) {
                out.push(r(format!("board.temp.{reg:x}"), format!("{name}"), Unit::Celsius, t));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_bytes() {
        assert_eq!(rpm(0x04, 0x15), Some(1045.0));
        assert_eq!(rpm(0x00, 0x00), Some(0.0));
        assert_eq!(rpm(0xFF, 0xFF), None);
    }
}
