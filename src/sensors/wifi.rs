//! Wi-Fi link quality through the WLAN API: signal quality (%), signal strength (dBm),
//! link rates and the channel of each connected wireless adapter. The network name and the
//! router's address are not read (Windows asks for location access for those).

use super::{Reading, Source, Unit};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub adapter: String,
    /// 0-100, Windows' own scale.
    pub quality: u32,
    pub rssi: Option<i32>,
    pub rx_mbps: f64,
    pub tx_mbps: f64,
    pub channel: Option<u32>,
    pub standard: &'static str,
}

/// The Wi-Fi generation from the PHY type.
pub fn standard(phy: i32) -> &'static str {
    match phy {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "Wi-Fi 4 (802.11n)",
        8 => "Wi-Fi 5 (802.11ac)",
        9 => "802.11ad",
        10 => "Wi-Fi 6 / 6E (802.11ax)",
        11 => "Wi-Fi 7 (802.11be)",
        _ => "unknown",
    }
}

/// The band from the channel (6 GHz channels reuse low numbers: told apart by the standard).
pub fn band(channel: u32, standard: &str) -> &'static str {
    match channel {
        1..=14 if !standard.contains("6E") && !standard.contains("Wi-Fi 7") => "2.4 GHz",
        32..=177 => "5 GHz",
        _ => "2.4 or 6 GHz",
    }
}

struct Client(HANDLE);

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}

fn client() -> Option<Client> {
    let (mut ver, mut h) = (0u32, HANDLE::default());
    (unsafe { WlanOpenHandle(2, None, &mut ver, &mut h) } == 0).then_some(Client(h))
}

/// One query; the data is copied out and freed.
unsafe fn query<T: Copy>(c: &Client, guid: &windows::core::GUID, op: WLAN_INTF_OPCODE) -> Option<T> {
    let (mut size, mut p) = (0u32, std::ptr::null_mut());
    if unsafe { WlanQueryInterface(c.0, guid, op, None, &mut size, &mut p, None) } != 0 || p.is_null() {
        return None;
    }
    let v = (size as usize >= size_of::<T>()).then(|| unsafe { *(p as *const T) });
    unsafe { WlanFreeMemory(p) };
    v
}

/// Every connected Wi-Fi adapter's link right now (empty without Wi-Fi or the WLAN service).
pub fn links() -> Vec<Link> {
    let Some(c) = client() else { return Vec::new() };
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    if unsafe { WlanEnumInterfaces(c.0, None, &mut list) } != 0 || list.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    unsafe {
        let n = (*list).dwNumberOfItems as usize;
        let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
        for i in items.iter().filter(|i| i.isState == wlan_interface_state_connected) {
            let Some(conn) = query::<WLAN_CONNECTION_ATTRIBUTES>(&c, &i.InterfaceGuid, wlan_intf_opcode_current_connection) else { continue };
            let a = conn.wlanAssociationAttributes;
            let name = String::from_utf16_lossy(&i.strInterfaceDescription);
            let std_ = standard(a.dot11PhyType.0);
            out.push(Link {
                adapter: name.trim_end_matches('\0').to_string(),
                quality: a.wlanSignalQuality,
                rssi: query::<i32>(&c, &i.InterfaceGuid, wlan_intf_opcode_rssi).filter(|r| (-120..0).contains(r)),
                rx_mbps: a.ulRxRate as f64 / 1000.0,
                tx_mbps: a.ulTxRate as f64 / 1000.0,
                channel: query::<u32>(&c, &i.InterfaceGuid, wlan_intf_opcode_channel_number).filter(|&ch| ch > 0),
                standard: std_,
            });
        }
        WlanFreeMemory(list as *const _);
    }
    out
}

/// How a signal strength feels: above -60 dBm is good, below -75 dBm drops and lag.
pub fn rssi_text(dbm: i32) -> &'static str {
    match dbm {
        -60.. => "good",
        -70..=-61 => "fair",
        -80..=-71 => "weak: expect lag spikes",
        _ => "very weak",
    }
}

pub struct WifiSource;

impl Source for WifiSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        for (n, l) in links().into_iter().enumerate() {
            let r = |k: &str, name: &str, unit: Unit, value: f64| Reading { id: format!("net.wifi{n}.{k}"), group: format!("Wi-Fi: {}", l.adapter), name: name.into(), unit, value };
            out.push(r("quality", "Signal quality", Unit::Percent, l.quality as f64));
            if let Some(d) = l.rssi {
                out.push(r("rssi", "Signal strength", Unit::Dbm, d as f64));
            }
            out.push(r("rx", "Link rate (receive)", Unit::Mbps, l.rx_mbps));
            out.push(r("tx", "Link rate (send)", Unit::Mbps, l.tx_mbps));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(standard(11), "Wi-Fi 7 (802.11be)");
        assert_eq!(band(6, "Wi-Fi 5 (802.11ac)"), "2.4 GHz");
        assert_eq!(band(36, "Wi-Fi 6 / 6E (802.11ax)"), "5 GHz");
        assert_eq!(band(5, "Wi-Fi 7 (802.11be)"), "2.4 or 6 GHz");
        assert_eq!(rssi_text(-55), "good");
        assert_eq!(rssi_text(-78), "weak: expect lag spikes");
    }

    #[test]
    #[ignore]
    fn hw_links() {
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let l = links();
            println!("{} ms", t.elapsed().as_millis());
            println!("{l:#?}");
        }
    }
}
