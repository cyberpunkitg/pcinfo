//! Network latency: an ICMP echo ("ping") once a second to the default gateway (the
//! router: shows Wi-Fi or cable trouble inside the home) and, when the user turns it on,
//! to an internet host (1.1.1.1 by default). Each gives the round trip in ms, the jitter
//! (how much it varies) and the packet loss over the last minute: what games feel as lag
//! and rubber-banding. The packets carry 32 bytes of zeros and nothing about the user.
//! Settings in `%LOCALAPPDATA%\pcinfo\ping.json`.

use super::{Reading, Source, Unit};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;
use windows::Win32::NetworkManagement::IpHelper::{GetBestRoute, ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, MIB_IPFORWARDROW};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub internet: bool,
    pub host: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { internet: false, host: "1.1.1.1".into() }
    }
}

const FILE: &str = "ping.json";
static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

pub fn settings() -> Settings {
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| crate::tuning::store::read_json(FILE).unwrap_or_default()).clone()
}

pub fn set_settings(s: Settings) {
    let _ = crate::tuning::store::write_json(FILE, &s);
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
}

/// "1.2.3.4" as IcmpSendEcho wants it (network byte order in memory).
pub fn parse_ipv4(s: &str) -> Option<u32> {
    let ip: std::net::Ipv4Addr = s.trim().parse().ok()?;
    Some(u32::from_ne_bytes(ip.octets()))
}

fn ipv4_text(a: u32) -> String {
    std::net::Ipv4Addr::from(a.to_ne_bytes()).to_string()
}

/// The default gateway: the next hop of the best route to the internet.
fn gateway() -> Option<u32> {
    let mut row = MIB_IPFORWARDROW::default();
    let ok = unsafe { GetBestRoute(parse_ipv4("1.1.1.1")?, None, &mut row) } == 0;
    (ok && row.dwForwardNextHop != 0).then_some(row.dwForwardNextHop)
}

/// One echo: round trip in ms, or None when no reply came within `timeout_ms`.
fn ping(addr: u32, timeout_ms: u32) -> Option<f64> {
    unsafe {
        let h = IcmpCreateFile().ok()?;
        let data = [0u8; 32];
        let mut reply = vec![0u8; size_of::<ICMP_ECHO_REPLY>() + data.len() + 8];
        let t = Instant::now();
        let n = IcmpSendEcho(h, addr, data.as_ptr().cast(), data.len() as u16, None, reply.as_mut_ptr().cast(), reply.len() as u32, timeout_ms);
        let elapsed = t.elapsed().as_secs_f64() * 1000.0;
        let _ = IcmpCloseHandle(h);
        if n == 0 {
            return None;
        }
        let r = &*(reply.as_ptr() as *const ICMP_ECHO_REPLY);
        // IP_SUCCESS; the clock around the call gives sub-millisecond times on a LAN.
        (r.Status == 0).then(|| if r.RoundTripTime >= 2 { r.RoundTripTime as f64 } else { elapsed })
    }
}

/// The last minute of one target: round trips (None = lost).
#[derive(Default)]
pub struct Track {
    last: VecDeque<Option<f64>>,
}

impl Track {
    pub fn push(&mut self, v: Option<f64>) {
        self.last.push_back(v);
        while self.last.len() > 60 {
            self.last.pop_front();
        }
    }
    /// Lost packets in %.
    pub fn loss(&self) -> f64 {
        if self.last.is_empty() { 0.0 } else { self.last.iter().filter(|v| v.is_none()).count() as f64 / self.last.len() as f64 * 100.0 }
    }
    /// Jitter: the mean difference between consecutive replies, in ms.
    pub fn jitter(&self) -> Option<f64> {
        let v: Vec<f64> = self.last.iter().flatten().copied().collect();
        (v.len() >= 2).then(|| v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1) as f64)
    }
}

pub struct PingSource {
    gateway: Option<u32>,
    found_at: Instant,
    gw: Track,
    net: Track,
    net_host: String,
}

impl PingSource {
    pub fn new() -> PingSource {
        PingSource { gateway: gateway(), found_at: Instant::now(), gw: Track::default(), net: Track::default(), net_host: String::new() }
    }
}

fn push(out: &mut Vec<Reading>, key: &str, name: String, rtt: Option<f64>, t: &Track) {
    let r = |id: String, name: String, unit: Unit, v: f64| Reading { id, group: "Network latency".into(), name, unit, value: v };
    if let Some(ms) = rtt {
        out.push(r(format!("net.ping.{key}"), format!("Ping {name}"), Unit::Millisecond, ms));
    }
    if let Some(j) = t.jitter() {
        out.push(r(format!("net.jitter.{key}"), format!("Jitter {name}"), Unit::Millisecond, j));
    }
    out.push(r(format!("net.loss.{key}"), format!("Packet loss {name} (last minute)"), Unit::Percent, t.loss()));
}

impl Source for PingSource {
    fn sample(&mut self, out: &mut Vec<Reading>) {
        // The network may change (Wi-Fi to cable, VPN): look for the gateway again now and then.
        if self.gateway.is_none() || self.found_at.elapsed().as_secs() > 60 {
            self.gateway = gateway();
            self.found_at = Instant::now();
        }
        if let Some(g) = self.gateway {
            let rtt = ping(g, 500);
            self.gw.push(rtt);
            push(out, "gateway", format!("router ({})", ipv4_text(g)), rtt, &self.gw);
        }
        let s = settings();
        if s.internet
            && let Some(a) = parse_ipv4(&s.host)
        {
            if s.host != self.net_host {
                self.net = Track::default();
                self.net_host = s.host.clone();
            }
            let rtt = ping(a, 1000);
            self.net.push(rtt);
            push(out, "internet", format!("internet ({})", s.host.trim()), rtt, &self.net);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_and_jitter() {
        let mut t = Track::default();
        for v in [Some(10.0), Some(14.0), None, Some(12.0)] {
            t.push(v);
        }
        assert_eq!(t.loss(), 25.0);
        assert_eq!(t.jitter(), Some(3.0));
        assert_eq!(parse_ipv4("1.1.1.1"), Some(0x0101_0101));
        assert_eq!(parse_ipv4("x"), None);
        assert_eq!(ipv4_text(parse_ipv4("192.168.1.1").unwrap()), "192.168.1.1");
    }

    /// Pings this PC's router once.
    #[test]
    #[ignore]
    fn hw_gateway() {
        let g = gateway();
        println!("gateway {:?} -> {:?} ms", g.map(ipv4_text), g.and_then(|g| ping(g, 500)));
    }
}
