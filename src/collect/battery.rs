//! Laptop batteries through the Windows battery driver (`IOCTL_BATTERY_*`, no
//! administrator rights): design and full-charge capacity (wear), cycle count, chemistry,
//! and live charge, charge/discharge rate and voltage.

use crate::model::{Level, Section};
use windows::Win32::Devices::DeviceAndDriverInstallation::GUID_DEVCLASS_BATTERY;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::*;
use windows::core::HSTRING;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub name: String,
    pub maker: String,
    pub chemistry: String,
    /// mWh.
    pub design: Option<u32>,
    pub full: Option<u32>,
    pub cycles: Option<u32>,
    pub on_ac: bool,
    pub charging: bool,
    pub discharging: bool,
    /// mWh now.
    pub capacity: Option<u32>,
    pub voltage_mv: Option<u32>,
    /// mW: positive while charging, negative while discharging.
    pub rate_mw: Option<i32>,
}

impl Battery {
    /// Charge in % of the full-charge capacity.
    pub fn charge_pct(&self) -> Option<f64> {
        Some(self.capacity? as f64 / self.full.filter(|f| *f > 0)? as f64 * 100.0)
    }
    /// Capacity left of the design capacity, in % (100 = like new).
    pub fn health_pct(&self) -> Option<f64> {
        Some(self.full? as f64 / self.design.filter(|d| *d > 0)? as f64 * 100.0)
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

unsafe fn ioctl<I, O: Default>(h: HANDLE, code: u32, input: &I) -> Option<O> {
    let mut out = O::default();
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            code,
            Some(input as *const I as *const _),
            size_of::<I>() as u32,
            Some(&mut out as *mut O as *mut _),
            size_of::<O>() as u32,
            Some(&mut got),
            None,
        )
        .ok()?;
    }
    Some(out)
}

unsafe fn text(h: HANDLE, tag: u32, level: BATTERY_QUERY_INFORMATION_LEVEL) -> String {
    let q = BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: level, AtRate: 0 };
    let mut buf = [0u16; 128];
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&q as *const _ as *const _),
            size_of_val(&q) as u32,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 2) as u32,
            Some(&mut got),
            None,
        )
    }
    .is_ok();
    if !ok {
        return String::new();
    }
    let n = (got as usize / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').trim().to_string()
}

fn known(v: u32) -> Option<u32> {
    (v != BATTERY_UNKNOWN_CAPACITY && v > 0).then_some(v)
}

fn read(path: &str) -> Option<Battery> {
    unsafe {
        let h = CreateFileW(
            &HSTRING::from(path),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        let h = Handle(h);
        // The tag names the battery now in the slot; 0 ms = do not wait for one.
        let tag: u32 = ioctl(h.0, IOCTL_BATTERY_QUERY_TAG, &0u32)?;
        if tag == 0 {
            return None;
        }
        let q = BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: BatteryInformation, AtRate: 0 };
        let info: BATTERY_INFORMATION = ioctl(h.0, IOCTL_BATTERY_QUERY_INFORMATION, &q)?;
        let ws = BATTERY_WAIT_STATUS { BatteryTag: tag, ..Default::default() };
        let st: Option<BATTERY_STATUS> = ioctl(h.0, IOCTL_BATTERY_QUERY_STATUS, &ws);
        let chem = String::from_utf8_lossy(&info.Chemistry).trim_matches(char::from(0)).trim().to_string();
        let mut b = Battery {
            name: text(h.0, tag, BatteryDeviceName),
            maker: text(h.0, tag, BatteryManufactureName),
            chemistry: chemistry_name(&chem),
            // Capacities in relative units (not mWh) are left out.
            design: known(info.DesignedCapacity).filter(|_| info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0),
            full: known(info.FullChargedCapacity).filter(|_| info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0),
            cycles: (info.CycleCount > 0).then_some(info.CycleCount),
            ..Default::default()
        };
        if let Some(s) = st {
            b.on_ac = s.PowerState & BATTERY_POWER_ON_LINE != 0;
            b.charging = s.PowerState & BATTERY_CHARGING != 0;
            b.discharging = s.PowerState & BATTERY_DISCHARGING != 0;
            b.capacity = (s.Capacity != BATTERY_UNKNOWN_CAPACITY).then_some(s.Capacity);
            b.voltage_mv = known(s.Voltage);
            b.rate_mw = (s.Rate as u32 != BATTERY_UNKNOWN_RATE).then_some(s.Rate);
        }
        Some(b)
    }
}

fn chemistry_name(c: &str) -> String {
    match c.to_ascii_uppercase().as_str() {
        "LION" | "LI-I" => "Lithium-ion".into(),
        "LIP" | "LIPO" => "Lithium polymer".into(),
        "NIMH" => "Nickel-metal hydride".into(),
        "NICD" => "Nickel-cadmium".into(),
        "PBAC" => "Lead-acid".into(),
        "" => String::new(),
        other => other.into(),
    }
}

/// Every battery in the PC (none on a desktop).
pub fn all() -> Vec<Battery> {
    super::usb::interfaces(&GUID_DEVCLASS_BATTERY).into_iter().filter_map(|(path, _)| read(&path)).collect()
}

fn wh(mwh: u32) -> String {
    format!("{:.1} Wh", mwh as f64 / 1000.0)
}

/// The Overview's battery section, or None on a desktop.
pub fn section() -> Option<Section> {
    let list = all();
    if list.is_empty() {
        return None;
    }
    let mut s = Section::new("Battery");
    for (i, b) in list.iter().enumerate() {
        let pre = if list.len() > 1 { format!("Battery {}: ", i + 1) } else { String::new() };
        let name = [b.maker.as_str(), b.name.as_str()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(" ");
        if !name.is_empty() {
            s.kv(format!("{pre}Model"), name);
        }
        if !b.chemistry.is_empty() {
            s.kv(format!("{pre}Chemistry"), b.chemistry.clone());
        }
        if let Some(d) = b.design {
            s.kv(format!("{pre}Design capacity"), wh(d));
        }
        if let Some(f) = b.full {
            s.kv(format!("{pre}Full charge capacity"), wh(f));
        }
        if let Some(h) = b.health_pct() {
            let level = if h < 60.0 {
                Level::Bad
            } else if h < 80.0 {
                Level::Warn
            } else {
                Level::Good
            };
            s.kv_level(
                format!("{pre}Health"),
                format!("{h:.0} % of design (wear {:.0} %)", (100.0 - h).max(0.0)),
                level,
                (h < 80.0).then(|| "Below 80 % a battery noticeably holds less; replacing it brings the runtime back.".into()),
            );
        }
        if let Some(c) = b.cycles {
            s.kv(format!("{pre}Charge cycles"), c.to_string());
        }
        let state = if b.charging {
            "Charging"
        } else if b.discharging {
            "On battery"
        } else if b.on_ac {
            "Plugged in, not charging"
        } else {
            "Idle"
        };
        let mut now = state.to_string();
        if let Some(p) = b.charge_pct() {
            now += &format!(", {p:.0} %");
        }
        if let Some(r) = b.rate_mw.filter(|r| *r != 0) {
            now += &format!(", {:.1} W", r.abs() as f64 / 1000.0);
        }
        s.kv(format!("{pre}Now"), now);
        if let Some(v) = b.voltage_mv {
            s.kv(format!("{pre}Voltage"), format!("{:.2} V", v as f64 / 1000.0));
        }
    }
    Some(s)
}

/// Live battery sensors: charge, rate (W, negative while discharging), voltage.
pub struct BatterySource;

impl crate::sensors::Source for BatterySource {
    fn sample(&mut self, out: &mut Vec<crate::sensors::Reading>) {
        use crate::sensors::{Reading, Unit};
        for (i, b) in all().iter().enumerate() {
            let r = |key: &str, name: &str, unit: Unit, value: f64| Reading {
                id: format!("battery.{i}.{key}"),
                group: "Battery".into(),
                name: name.into(),
                unit,
                value,
            };
            if let Some(p) = b.charge_pct() {
                out.push(r("charge", "Charge", Unit::Percent, p));
            }
            if let Some(rate) = b.rate_mw {
                out.push(r("rate", "Charge (+) / discharge (−) rate", Unit::Watt, rate as f64 / 1000.0));
            }
            if let Some(v) = b.voltage_mv {
                out.push(r("voltage", "Voltage", Unit::Volt, v as f64 / 1000.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_and_charge() {
        let b = Battery { design: Some(60_000), full: Some(48_000), capacity: Some(24_000), ..Default::default() };
        assert_eq!(b.health_pct(), Some(80.0));
        assert_eq!(b.charge_pct(), Some(50.0));
        assert_eq!(Battery::default().health_pct(), None);
        assert_eq!(chemistry_name("LIon"), "Lithium-ion");
    }

    /// Prints this PC's batteries (none on a desktop).
    #[test]
    #[ignore]
    fn hw_batteries() {
        println!("{:?}", all());
    }
}
