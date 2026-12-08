//! DDR5 memory module temperatures from the SPD hub on each module (JEDEC SPD5118), read
//! over the AMD chipset's SMBus ([`crate::pawnio::Smbus`], read transactions only).
//!
//! The hubs answer at SMBus addresses 0x50-0x57 (one per slot). Registers used, all in the
//! hub's volatile register space (address bit 7 = 0, no page switching):
//! - MR0/MR1 = 0x51, 0x18: the device type "SPD5118", checked before anything else is read;
//! - MR26 bit 0: the temperature sensor is turned off;
//! - MR49/MR50: the temperature, bits 12:2 as a signed number of 0.25 °C steps.
//!
//! Needs PawnIO and administrator rights; nothing is ever written to the bus.

use super::{Reading, Source, Unit};

const TYPE_MSB: u8 = 0x00;
const TYPE_LSB: u8 = 0x01;
const TS_CONFIG: u8 = 0x1A;
const TEMP: u8 = 0x31;

/// °C from the MR49/MR50 word (MR49 in the low byte).
pub fn temp_from_reg(reg: u16) -> f64 {
    let v = ((reg >> 2) & 0x7FF) as i32;
    // 11 bits, two's complement.
    let v = if v & 0x400 != 0 { v - 0x800 } else { v };
    v as f64 * 0.25
}

/// SPD hub addresses that answer as SPD5118 with the sensor on.
pub fn find() -> Result<Vec<u8>, String> {
    crate::pawnio::with_smbus(|bus| {
        (0x50u8..=0x57)
            .filter(|&a| {
                bus.read_byte(a, TYPE_MSB) == Ok(0x51)
                    && bus.read_byte(a, TYPE_LSB) == Ok(0x18)
                    && bus.read_byte(a, TS_CONFIG).is_ok_and(|c| c & 1 == 0)
            })
            .collect()
    })
}

/// Temperatures (address, °C) of the given hubs; a failed read is left out.
pub fn temps(hubs: &[u8]) -> Vec<(u8, f64)> {
    crate::pawnio::with_smbus(|bus| hubs.iter().filter_map(|&a| bus.read_word(a, TEMP).ok().map(|w| (a, temp_from_reg(w)))).collect()).unwrap_or_default()
}

pub struct SpdSource {
    hubs: Vec<u8>,
}

impl SpdSource {
    /// None when no DDR5 hub answers (DDR4, an Intel chipset, no PawnIO or no admin rights).
    pub fn new() -> Option<SpdSource> {
        let hubs = find().ok()?;
        (!hubs.is_empty()).then_some(SpdSource { hubs })
    }
}

impl Source for SpdSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        for (a, t) in temps(&self.hubs) {
            // A hub that answers with nonsense (bus collision) is skipped this time.
            if (-20.0..=125.0).contains(&t) {
                out.push(Reading {
                    id: format!("mem.dimm{:x}.temp", a),
                    group: "Memory".into(),
                    name: format!("Module {} temperature (SPD 0x{a:02X})", a - 0x50 + 1),
                    unit: Unit::Celsius,
                    value: t,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding() {
        // 0.25 °C steps from bit 2; 42.5 °C = 170 steps.
        assert_eq!(temp_from_reg(170 << 2), 42.5);
        assert_eq!(temp_from_reg(0), 0.0);
        // -1 °C = -4 steps in 11 bits.
        assert_eq!(temp_from_reg(((0x800 - 4) as u16) << 2), -1.0);
        // Bits 0-1 and 13-15 are ignored.
        assert_eq!(temp_from_reg((170 << 2) | 0b11 | 0xE000), 42.5);
    }

    /// Prints the hubs and their temperatures (administrator, PawnIO).
    #[test]
    #[ignore]
    fn hw_dimm_temps() {
        let hubs = find();
        println!("hubs: {hubs:?}");
        if let Ok(h) = hubs {
            println!("temps: {:?}", temps(&h));
        }
    }
}
