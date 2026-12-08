//! Network & Audio tab: network adapters with their links and addresses, the Wi-Fi
//! connection (band, signal, rates) and the audio devices with the format Windows mixes to.

use super::wmi_util::{self as w, Obj};
use crate::model::{Level, Section, Table};

pub fn collect() -> Vec<Section> {
    let mut out = network();
    out.extend(wifi());
    out.extend(audio());
    out
}

// ---------------------------------------------------------------------------------------------
// Network

/// The Wi-Fi connection now: standard, band, channel, signal and link rates.
fn wifi() -> Option<Section> {
    use crate::sensors::wifi;
    let links = wifi::links();
    if links.is_empty() {
        return None;
    }
    let mut s = Section::new("Wi-Fi connection");
    for l in links {
        let mut c = Section::new(l.adapter.clone());
        c.kv("Standard", l.standard);
        if let Some(ch) = l.channel {
            c.kv("Channel", format!("{ch} ({})", wifi::band(ch, l.standard)));
        }
        c.kv("Signal quality", format!("{} %", l.quality));
        if let Some(d) = l.rssi {
            let lvl = if d < -70 { Level::Warn } else { Level::Normal };
            c.kv_level(
                "Signal strength",
                format!("{d} dBm ({})", wifi::rssi_text(d)),
                lvl,
                Some("Above -60 dBm is good for games; below -70 dBm the link slows down and retries packets, which shows up as ping spikes. A cable, the 5 / 6 GHz band or the router closer helps.".into()),
            );
        }
        c.kv("Link rate", format!("{:.0} Mbit/s receive, {:.0} Mbit/s send", l.rx_mbps, l.tx_mbps));
        s.child(c);
    }
    Some(s)
}

fn bps(v: u64) -> String {
    match v {
        0 => String::new(),
        v if v >= 1_000_000_000 => format!("{:.1} Gbit/s", v as f64 / 1e9).replace(".0 ", " "),
        v if v >= 1_000_000 => format!("{} Mbit/s", v / 1_000_000),
        v => format!("{} kbit/s", v / 1000),
    }
}

fn mac(s: &str) -> String {
    let s: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if s.len() != 12 {
        return s;
    }
    s.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join(":")
}

fn network() -> Vec<Section> {
    let Some(std) = w::connect("ROOT\\StandardCimv2") else {
        let mut s = Section::new("Network");
        s.note("Could not connect to WMI (ROOT\\StandardCimv2).");
        return vec![s];
    };
    let adapters = w::query(
        &std,
        "SELECT Name, InterfaceDescription, InterfaceIndex, MediaConnectState, ReceiveLinkSpeed, TransmitLinkSpeed, PermanentAddress, \
         HardwareInterface, Virtual, NdisPhysicalMedium, InterfaceGuid, MtuSize, DriverVersionString, DriverDate, DriverProvider FROM MSFT_NetAdapter",
    );
    let ips = w::query(&std, "SELECT InterfaceIndex, IPAddress, AddressFamily, PrefixLength FROM MSFT_NetIPAddress");
    let advanced = w::query(&std, "SELECT Name, DisplayName, DisplayValue FROM MSFT_NetAdapterAdvancedPropertySettingData");
    let configs = w::connect("ROOT\\CIMV2")
        .map(|c| w::query(&c, "SELECT InterfaceIndex, DefaultIPGateway, DNSServerSearchOrder, DHCPEnabled FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled = True"))
        .unwrap_or_default();
    let wifi = wlan::connections();

    let mut list: Vec<&Obj> = adapters.iter().collect();
    // Physical first, connected first.
    list.sort_by_key(|a| (w::s(a, "HardwareInterface").as_deref() != Some("Yes"), w::u64v(a, "MediaConnectState") != Some(1), w::s(a, "Name")));
    let mut physical = Section::new("Network adapters");
    let mut virt = Section::new("Virtual adapters (VPN, Hyper-V, WSL...)");
    virt.collapsed = true;
    for a in list {
        let name = w::s(a, "Name").unwrap_or_default();
        let desc = w::s(a, "InterfaceDescription").unwrap_or_default();
        let idx = w::u64v(a, "InterfaceIndex");
        let connected = w::u64v(a, "MediaConnectState") == Some(1);
        let hw = w::s(a, "HardwareInterface").as_deref() == Some("Yes");
        let medium = w::u64v(a, "NdisPhysicalMedium").unwrap_or(0);
        let kind = match medium {
            9 => "Wi-Fi",
            10 => "Bluetooth",
            14 => "Ethernet",
            0 if hw => "Ethernet",
            _ => "",
        };
        let title = if desc.is_empty() { name.clone() } else { format!("{desc} ({name})") };
        let mut s = Section::new(title);
        s.kv_level("Status", if connected { "Connected" } else { "Not connected" }, Level::Normal, None);
        s.kv_opt("Type", (!kind.is_empty()).then_some(kind));
        if connected {
            let rx = w::u64v(a, "ReceiveLinkSpeed").unwrap_or(0);
            let tx = w::u64v(a, "TransmitLinkSpeed").unwrap_or(0);
            let speed = if rx == tx || tx == 0 { bps(rx) } else { format!("{} down / {} up", bps(rx), bps(tx)) };
            let warn = kind == "Ethernet" && rx > 0 && rx < 1_000_000_000;
            s.kv_level(
                "Link speed",
                speed,
                if warn { Level::Warn } else { Level::Normal },
                warn.then(|| "The cable link is slower than 1 Gbit/s: usually a damaged cable, a 4-wire cable or an old switch port.".to_string()),
            );
        }
        // Wi-Fi details.
        let guid = w::s(a, "InterfaceGuid").unwrap_or_default().trim_matches(['{', '}']).to_lowercase();
        if let Some(wf) = wifi.iter().find(|wf| wf.guid == guid) {
            if !wf.hidden {
                s.kv("Network (SSID)", &wf.ssid);
                s.kv_opt("Standard", wf.standard());
            }
            match (wf.freq_mhz, wf.channel) {
                (Some(f), ch) => {
                    let band = if f >= 5925 { "6 GHz" } else if f >= 4900 { "5 GHz" } else { "2.4 GHz" };
                    let ch = ch.map(|c| format!(", channel {c}")).unwrap_or_default();
                    s.kv("Band", format!("{band} ({f} MHz{ch})"));
                }
                (None, Some(c)) => {
                    // 6 GHz channels are 1, 5, 9... (4n+1), which overlap the other bands' numbers.
                    let band = match c {
                        _ if c % 4 == 1 => "",
                        1..=14 => "2.4 GHz, ",
                        32..=177 => "5 GHz, ",
                        _ => "",
                    };
                    s.kv("Band", format!("{band}channel {c}"));
                }
                _ => {}
            }
            // Signal: Windows' quality percentage, or estimated from RSSI (-100 dBm = 0 %, -50 dBm = 100 %).
            let quality = wf.quality.or(wf.rssi.map(|r| ((r + 100) * 2).clamp(0, 100) as u32));
            if let Some(q) = quality {
                let rssi = wf.rssi.map(|r| format!(", {r} dBm")).unwrap_or_default();
                let weak = q < 50;
                s.kv_level(
                    "Signal",
                    format!("{q}%{rssi}"),
                    if weak { Level::Warn } else { Level::Normal },
                    weak.then(|| "Weak signal: expect lag spikes in games. Move closer to the router or use 5/6 GHz with a clear line of sight.".to_string()),
                );
            }
            if wf.hidden {
                s.kv_level(
                    "Network name, standard, access point",
                    "Hidden by Windows",
                    Level::Normal,
                    Some("Windows 11 gives the Wi-Fi network name and details only to apps with location access. PC Info does not ask for it (that would pop up a location prompt). To see them, turn on Settings › Privacy & security › Location › \"Location services\" and \"Let desktop apps access your location\", then press Refresh.".into()),
                );
            } else {
                s.kv("Link rate", format!("{} Mbit/s receive, {} Mbit/s send", wf.rx_kbps / 1000, wf.tx_kbps / 1000));
                s.kv_opt("Security", wf.security.clone());
                s.kv("Access point (BSSID)", mac(&wf.bssid));
            }
        }
        s.kv_opt("MAC address", w::s(a, "PermanentAddress").map(|m| mac(&m)));
        if let Some(i) = idx {
            let mut v4 = vec![];
            let mut v6 = vec![];
            for ip in ips.iter().filter(|o| w::u64v(o, "InterfaceIndex") == Some(i)) {
                let addr = w::s(ip, "IPAddress").unwrap_or_default();
                let p = w::u64v(ip, "PrefixLength").map(|p| format!("/{p}")).unwrap_or_default();
                match w::u64v(ip, "AddressFamily") {
                    Some(2) => v4.push(format!("{addr}{p}")),
                    Some(23) if !addr.starts_with("fe80") => v6.push(format!("{addr}{p}")),
                    _ => {}
                }
            }
            if !v4.is_empty() {
                s.kv("IPv4", v4.join(", "));
            }
            if !v6.is_empty() {
                s.kv("IPv6", v6.join(", "));
            }
            if let Some(c) = configs.iter().find(|c| w::u64v(c, "InterfaceIndex") == Some(i)) {
                s.kv_opt("Gateway", w::s(c, "DefaultIPGateway"));
                s.kv_opt("DNS servers", w::s(c, "DNSServerSearchOrder"));
                s.kv_opt("DHCP", w::s(c, "DHCPEnabled").map(|v| if v == "Yes" { "On" } else { "Off (static address)" }));
            }
        }
        s.kv_opt("MTU", w::u64v(a, "MtuSize").filter(|&m| m > 0 && m < 100_000).map(|m| m.to_string()));
        let drv = [w::s(a, "DriverProvider"), w::s(a, "DriverVersionString"), w::s(a, "DriverDate").map(|d| super::os::cim_date(&d))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
        s.kv("Driver", drv);
        // Advanced driver settings (Energy Efficient Ethernet, interrupt moderation...).
        if hw {
            let mut adv = Section::new("Driver settings");
            adv.collapsed = true;
            let mut t = Table::new(&["Setting", "Value"]);
            let mut items: Vec<(String, String)> = advanced
                .iter()
                .filter(|o| w::s(o, "Name").as_deref() == Some(name.as_str()))
                .filter_map(|o| Some((w::s(o, "DisplayName")?, w::s(o, "DisplayValue").unwrap_or_default())))
                .collect();
            items.sort();
            for (k, v) in items {
                let kl = k.to_lowercase();
                let power_saving = !kl.contains("max")
                    && (["energy efficient", "energy-efficient", "green ethernet", "power saving"].iter().any(|x| kl.contains(x)) || kl == "eee" || kl == "advanced eee");
                let on = !["disabled", "off", "выкл", "отключ"].iter().any(|x| v.to_lowercase().contains(x));
                let level = if power_saving && on { Level::Warn } else { Level::Normal };
                t.row(level, vec![k, v]);
            }
            if !t.rows.is_empty() {
                adv.note("Power-saving features (Energy Efficient Ethernet, Green Ethernet) are marked: they can add latency spikes or drop the link; turning them off is a common fix.");
                adv.table = Some(t);
                s.child(adv);
            }
        }
        if hw { physical.child(s) } else { virt.child(s) };
    }
    if physical.children.is_empty() {
        physical.note("No physical network adapter found.");
    }
    vec![physical, virt]
}

mod wlan {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::WiFi::*;

    pub struct Wifi {
        /// Interface GUID, lowercase without braces.
        pub guid: String,
        /// Windows withheld the connection details (no location access).
        pub hidden: bool,
        pub ssid: String,
        pub bssid: String,
        pub phy: i32,
        pub quality: Option<u32>,
        pub rssi: Option<i32>,
        pub rx_kbps: u32,
        pub tx_kbps: u32,
        pub freq_mhz: Option<u32>,
        pub channel: Option<u32>,
        pub security: Option<String>,
    }

    impl Wifi {
        pub fn standard(&self) -> Option<String> {
            Some(
                match self.phy {
                    4 => "802.11a",
                    5 => "802.11b",
                    6 => "802.11g",
                    7 => "Wi-Fi 4 (802.11n)",
                    8 => "Wi-Fi 5 (802.11ac)",
                    10 => "Wi-Fi 6/6E (802.11ax)",
                    11 => "Wi-Fi 7 (802.11be)",
                    _ => return None,
                }
                .to_string(),
            )
        }
    }

    fn auth(a: i32) -> Option<String> {
        Some(
            match a {
                1 => "Open",
                2 => "Shared key (WEP)",
                3 | 4 => "WPA",
                6 | 7 => "WPA2",
                8 => "WPA3-Enterprise",
                9 | 10 => "WPA3-Personal",
                11 => "OWE",
                _ => return None,
            }
            .to_string(),
        )
    }

    /// One u32/i32 answer from WlanQueryInterface.
    unsafe fn query_u32(h: HANDLE, guid: &windows::core::GUID, op: WLAN_INTF_OPCODE) -> Option<u32> {
        let mut size = 0u32;
        let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe {
            if WlanQueryInterface(h, guid, op, None, &mut size, &mut data, None) != 0 || data.is_null() {
                return None;
            }
            let v = *(data as *const u32);
            WlanFreeMemory(data);
            Some(v)
        }
    }

    /// Whether Windows lets desktop apps use location: Settings › Privacy & security ›
    /// Location, both "Location services" and "Let desktop apps access your location".
    fn location_allowed() -> bool {
        use windows::Win32::System::Registry::HKEY_CURRENT_USER;
        let base = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location";
        let allow = |k: &str| crate::win::reg_string_in(HKEY_CURRENT_USER, k, "Value").is_some_and(|v| v == "Allow");
        allow(base) && allow(&format!(r"{base}\NonPackaged"))
    }

    /// Connected Wi-Fi interfaces. Since Windows 11 24H2 the connection details (SSID, access
    /// point, standard, rates) need location access for desktop apps; without it only the
    /// channel and signal strength are given and `hidden` is set. While location is off the
    /// details are not even asked for: asking makes Windows pop up a location prompt.
    pub fn connections() -> Vec<Wifi> {
        let mut out = Vec::new();
        let ask_details = location_allowed();
        unsafe {
            let mut ver = 0u32;
            let mut h = HANDLE::default();
            if WlanOpenHandle(2, None, &mut ver, &mut h) != 0 {
                return out;
            }
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(h, None, &mut list) == 0 && !list.is_null() {
                let n = (*list).dwNumberOfItems as usize;
                let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
                for it in items {
                    if it.isState != wlan_interface_state_connected {
                        continue;
                    }
                    let guid = it.InterfaceGuid;
                    let mut wf = Wifi {
                        guid: format!("{:?}", guid).trim_matches(['{', '}']).to_lowercase(),
                        hidden: true,
                        ssid: String::new(),
                        bssid: String::new(),
                        phy: 0,
                        quality: None,
                        rssi: query_u32(h, &guid, wlan_intf_opcode_rssi).map(|v| v as i32),
                        rx_kbps: 0,
                        tx_kbps: 0,
                        freq_mhz: None,
                        channel: query_u32(h, &guid, wlan_intf_opcode_channel_number),
                        security: None,
                    };
                    let mut size = 0u32;
                    let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
                    if ask_details && WlanQueryInterface(h, &guid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) == 0 && !data.is_null() {
                        let ca = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                        let aa = &ca.wlanAssociationAttributes;
                        let ssid_len = (aa.dot11Ssid.uSSIDLength as usize).min(32);
                        wf.hidden = false;
                        wf.ssid = String::from_utf8_lossy(&aa.dot11Ssid.ucSSID[..ssid_len]).into_owned();
                        wf.bssid = aa.dot11Bssid.iter().map(|b| format!("{b:02x}")).collect();
                        wf.phy = aa.dot11PhyType.0;
                        wf.quality = Some(aa.wlanSignalQuality);
                        wf.rx_kbps = aa.ulRxRate;
                        wf.tx_kbps = aa.ulTxRate;
                        wf.security = auth(ca.wlanSecurityAttributes.dot11AuthAlgorithm.0);
                        let bssid = aa.dot11Bssid;
                        let ssid = aa.dot11Ssid;
                        let bss_type = aa.dot11BssType;
                        WlanFreeMemory(data);
                        // Frequency and RSSI from the scan list entry of our access point.
                        let mut bss: *mut WLAN_BSS_LIST = std::ptr::null_mut();
                        if WlanGetNetworkBssList(h, &guid, Some(&ssid), bss_type, true, None, &mut bss) == 0 && !bss.is_null() {
                            let n = (*bss).dwNumberOfItems as usize;
                            let entries = std::slice::from_raw_parts((*bss).wlanBssEntries.as_ptr(), n);
                            if let Some(e) = entries.iter().find(|e| e.dot11Bssid == bssid) {
                                wf.freq_mhz = Some(e.ulChCenterFrequency / 1000);
                                wf.rssi = wf.rssi.or(Some(e.lRssi));
                            }
                            WlanFreeMemory(bss as _);
                        }
                    }
                    out.push(wf);
                }
                WlanFreeMemory(list as _);
            }
            WlanCloseHandle(h, None);
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Audio

fn audio() -> Vec<Section> {
    let mut out = Vec::new();
    for (flow, title) in [(endpoints::Flow::Output, "Audio outputs"), (endpoints::Flow::Input, "Audio inputs")] {
        let mut s = Section::new(title);
        match endpoints::list(flow) {
            Ok(list) if !list.is_empty() => {
                let mut t = Table::new(&["Device", "Format", "Default"]);
                for d in list {
                    t.row(Level::Normal, vec![d.name, d.format.unwrap_or_default(), if d.default { "Yes".into() } else { String::new() }]);
                }
                s.table = Some(t);
            }
            Ok(_) => {
                s.note("No active device.");
            }
            Err(e) => {
                s.note(format!("Could not list audio devices: {e}"));
            }
        }
        out.push(s);
    }
    if let Some(o) = out.first_mut() {
        o.note("The format is the one Windows mixes all sound to (Sound settings › device › Format). Games and players are resampled to it unless they use exclusive mode.");
    }
    // Sound hardware (controllers).
    if let Some(con) = w::connect("ROOT\\CIMV2") {
        let mut s = Section::new("Sound hardware");
        let mut t = Table::new(&["Device", "Maker", "Status"]);
        for o in w::query(&con, "SELECT Name, Manufacturer, Status FROM Win32_SoundDevice") {
            let st = w::s(&o, "Status").unwrap_or_default();
            let level = if st.is_empty() || st == "OK" { Level::Normal } else { Level::Warn };
            t.row(level, vec![w::s(&o, "Name").unwrap_or_default(), w::s(&o, "Manufacturer").unwrap_or_default(), st]);
        }
        if !t.rows.is_empty() {
            s.table = Some(t);
            out.push(s);
        }
    }
    out
}

mod endpoints {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::core::GUID;

    #[derive(Clone, Copy)]
    pub enum Flow {
        Output,
        Input,
    }

    pub struct Endpoint {
        pub name: String,
        pub format: Option<String>,
        pub default: bool,
    }

    const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
    const DEVICE_FORMAT: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xf19f064d_082c_4e27_bc73_6882a1bb8e4c), pid: 0 };
    const FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    /// WAVEFORMATEX(TENSIBLE) bytes → "24-bit, 48.0 kHz, 2 channels".
    pub fn describe(b: &[u8]) -> Option<String> {
        if b.len() < 16 {
            return None;
        }
        let u16at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let tag = u16at(0);
        let ch = u16at(2);
        let rate = u32at(4);
        let mut bits = u16at(14);
        let mut float = tag == 3;
        if tag == 0xFFFE && b.len() >= 40 {
            let valid = u16at(18);
            if valid > 0 {
                bits = valid;
            }
            let sub = GUID::from_values(u32at(24), u16at(28), u16at(30), b[32..40].try_into().ok()?);
            float = sub == FLOAT;
        }
        let kind = if float { format!("{bits}-bit float") } else { format!("{bits}-bit") };
        let chans = match ch {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            n => format!("{n} channels"),
        };
        Some(format!("{kind}, {:.1} kHz, {chans}", rate as f64 / 1000.0))
    }

    pub fn list(flow: Flow) -> Result<Vec<Endpoint>, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
            let df = match flow {
                Flow::Output => eRender,
                Flow::Input => eCapture,
            };
            let default_id = en.GetDefaultAudioEndpoint(df, eConsole).ok().and_then(|d| d.GetId().ok()).map(|p| {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                s
            });
            let col = en.EnumAudioEndpoints(df, DEVICE_STATE_ACTIVE).map_err(|e| e.to_string())?;
            let n = col.GetCount().map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for i in 0..n {
                let Ok(dev) = col.Item(i) else { continue };
                let id = dev.GetId().ok().map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as _));
                    s
                });
                let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
                let name = store
                    .GetValue(&FRIENDLY_NAME)
                    .ok()
                    .and_then(|v| PropVariantToStringAlloc(&v).ok())
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as _));
                        s
                    })
                    .unwrap_or_else(|| "Audio device".into());
                // The device format is a VT_BLOB holding a WAVEFORMATEX(TENSIBLE).
                let format = store.GetValue(&DEVICE_FORMAT).ok().and_then(|mut v| {
                    let inner = &v.Anonymous.Anonymous;
                    let r = (inner.vt == VT_BLOB && !inner.Anonymous.blob.pBlobData.is_null()).then(|| {
                        let b = &inner.Anonymous.blob;
                        describe(std::slice::from_raw_parts(b.pBlobData, b.cbSize as usize))
                    });
                    let _ = PropVariantClear(&mut v);
                    r.flatten()
                });
                out.push(Endpoint { name, format, default: id.is_some() && id == default_id });
            }
            out.sort_by(|a, b| b.default.cmp(&a.default).then(a.name.cmp(&b.name)));
            Ok(out)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn formats() {
            // WAVEFORMATEXTENSIBLE: PCM, 2 ch, 48 kHz, 24 valid bits in 32.
            let mut b = vec![0u8; 40];
            b[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
            b[2..4].copy_from_slice(&2u16.to_le_bytes());
            b[4..8].copy_from_slice(&48000u32.to_le_bytes());
            b[14..16].copy_from_slice(&32u16.to_le_bytes());
            b[18..20].copy_from_slice(&24u16.to_le_bytes());
            b[24..28].copy_from_slice(&1u32.to_le_bytes());
            b[28..30].copy_from_slice(&0u16.to_le_bytes());
            b[30..32].copy_from_slice(&0x10u16.to_le_bytes());
            b[32..40].copy_from_slice(&[0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
            assert_eq!(super::describe(&b).as_deref(), Some("24-bit, 48.0 kHz, stereo"));
        }
    }
}
