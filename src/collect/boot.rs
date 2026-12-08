//! How long Windows takes to start, from Windows' own boot measurements
//! (Microsoft-Windows-Diagnostics-Performance/Operational: event 100 per boot, events
//! 101-110 for whatever made a boot slower than it should be), and the programs set to
//! start with Windows (WMI Win32_StartupCommand). The boot log needs administrator rights.

use super::evtlog;
use super::wmi_util as w;
use crate::model::{Level, Section, Table};
use chrono::Local;

const CHANNEL: &str = "Microsoft-Windows-Diagnostics-Performance/Operational";

fn secs(ms: u64) -> String {
    format!("{:.1} s", ms as f64 / 1000.0)
}

/// What kind of thing an event 101-110 blames.
fn kind(id: u32) -> &'static str {
    match id {
        101 => "program",
        102 => "driver",
        103 => "service",
        104 => "cache",
        105 => "system",
        106 => "background optimization",
        107 => "application",
        108 => "foreground program",
        109 => "device",
        110 => "session",
        _ => "other",
    }
}

pub fn section(admin: bool) -> Section {
    let mut s = Section::new("Windows startup");
    let boots = evtlog::query(CHANNEL, "*[System[EventID=100]]", true, 20);
    if boots.is_empty() {
        s.note(if admin {
            "Windows has not recorded any boot measurements (the Diagnostics-Performance log is empty or turned off)."
        } else {
            "Boot times come from a Windows log that needs administrator rights: restart PC Info as administrator."
        });
    }
    if let Some(last) = boots.first() {
        let total = last.get_u64("BootTime").unwrap_or(0);
        let main = last.get_u64("MainPathBootTime").unwrap_or(0);
        let post = last.get_u64("BootPostBootTime").unwrap_or(0);
        let lvl = match total {
            0..=40_000 => Level::Normal,
            40_001..=90_000 => Level::Warn,
            _ => Level::Bad,
        };
        s.kv_level(
            "Last startup",
            format!("{} ({} to the desktop, then {} until the PC was idle)", secs(total), secs(main), secs(post)),
            lvl,
            Some("Measured by Windows from the start of the kernel (after the BIOS) until the desktop has settled. Fast startup and hibernation make it shorter; many startup programs make the part after the desktop longer.".into()),
        );
        s.kv("Measured on", last.time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string());
        if boots.len() >= 3 {
            let all: Vec<u64> = boots.iter().filter_map(|b| b.get_u64("BootTime")).collect();
            let avg = all.iter().sum::<u64>() / all.len() as u64;
            let (min, max) = (*all.iter().min().unwrap_or(&0), *all.iter().max().unwrap_or(&0));
            s.kv("Last startups", format!("{} on average over {} (fastest {}, slowest {})", secs(avg), all.len(), secs(min), secs(max)));
        }
    }
    // What slowed startups down in the last 30 days, by name.
    let since = (chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let slow = evtlog::query(CHANNEL, &format!("*[System[EventID>=101 and EventID<=110 and TimeCreated[@SystemTime>='{since}']]]"), true, 300);
    let mut by: Vec<(String, &'static str, u32, u64, u64)> = Vec::new();
    for e in &slow {
        let name = e.get("FriendlyName").or(e.get("Name")).unwrap_or("?").to_string();
        let delay = e.get_u64("DegradationTime").unwrap_or(0);
        let total = e.get_u64("TotalTime").unwrap_or(0);
        match by.iter_mut().find(|b| b.0 == name) {
            Some(b) => {
                b.2 += 1;
                b.3 = b.3.max(delay);
                b.4 = b.4.max(total);
            }
            None => by.push((name, kind(e.id), 1, delay, total)),
        }
    }
    if !by.is_empty() {
        by.sort_by_key(|b| std::cmp::Reverse(b.3));
        let mut c = Section::new(format!("Slowed the startup (last 30 days): {}", by.len()));
        c.note("Windows records anything that takes clearly longer than it should while the PC starts. Delay = time over the expected.");
        let mut t = Table::new(&["Name", "Kind", "Times", "Longest delay", "Longest total"]);
        for (name, k, n, delay, total) in by.into_iter().take(20) {
            let lvl = if delay >= 5000 { Level::Warn } else { Level::Normal };
            t.row(lvl, vec![name, k.into(), n.to_string(), secs(delay), secs(total)]);
        }
        c.table = Some(t);
        s.child(c);
    }
    // Programs started with Windows (Run keys and Startup folders).
    if let Some(con) = w::connect("ROOT\\CIMV2") {
        let list = w::query(&con, "SELECT Caption, Command, Location, User FROM Win32_StartupCommand");
        if !list.is_empty() {
            let mut c = Section::new(format!("Programs that start with Windows ({})", list.len()));
            c.note("From the Run keys and Startup folders (Task Manager › Startup apps can turn them off; ones turned off there may still be listed). Scheduled tasks and services are not included.");
            c.collapsed = true;
            let mut t = Table::new(&["Name", "Where", "Command"]);
            for o in list {
                let loc = w::s(&o, "Location").unwrap_or_default();
                let place = if loc.contains("HKU") || loc.contains("HKCU") || loc.to_lowercase().contains("startup") && !loc.to_lowercase().contains("common") { "this user" } else { "all users" };
                t.row(Level::Normal, vec![w::s(&o, "Caption").unwrap_or_default(), place.into(), w::s(&o, "Command").unwrap_or_default()]);
            }
            c.table = Some(t);
            s.child(c);
        }
    }
    s
}
