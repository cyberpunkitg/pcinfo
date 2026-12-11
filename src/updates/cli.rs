//! `pcinfo --check-updates [--json]`: one check now (the daily cache is not used), printed to the console.

use super::{Report, Status};
use std::fmt::Write;

/// Runs the check and prints it. Returns the process exit code.
pub fn run(args: &[String]) -> i32 {
    let report = super::check_all(&super::system_info());
    if args.iter().any(|a| a == "--json") {
        println!("{}", render_json(&report));
    } else {
        println!("{}", render_text(&report));
    }
    0
}

/// The whole report as JSON.
pub fn render_json(r: &Report) -> String {
    serde_json::to_string_pretty(r).unwrap_or_default()
}

/// Plain text for the console.
pub fn render_text(r: &Report) -> String {
    let mut out = String::new();
    let time = chrono::DateTime::from_timestamp(r.checked_at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "unknown time".to_string());
    let _ = writeln!(out, "PC Info update check, {time}");
    let _ = writeln!(out);
    for p in &r.providers {
        if p.beta {
            let _ = writeln!(out, "{} (beta)", p.name);
        } else {
            let _ = writeln!(out, "{}", p.name);
        }
        if let Some(e) = p.error.as_deref() {
            let _ = writeln!(out, "  could not check: {e}");
            continue;
        }
        if p.items.is_empty() {
            let _ = writeln!(out, "  nothing found");
            continue;
        }
        for i in &p.items {
            match i.status {
                Status::Available => {
                    let current = i.current.as_deref().unwrap_or("?");
                    let latest = i.latest.as_deref().unwrap_or("?");
                    let _ = write!(out, "  [update] {}: {} -> {}", i.component, current, latest);
                    if let Some(d) = i.date.as_deref() {
                        let _ = write!(out, "  ({d})");
                    }
                    if let Some(s) = i.severity.as_deref() {
                        let _ = write!(out, "  [{s}]");
                    }
                    let _ = writeln!(out);
                    if let Some(u) = i.url.as_deref() {
                        let _ = writeln!(out, "           {u}");
                    }
                }
                Status::UpToDate => {
                    let current = i.current.as_deref().unwrap_or("?");
                    let _ = writeln!(out, "  [ok] {}: {} (up to date)", i.component, current);
                }
                Status::Unknown => {
                    let latest = i.latest.as_deref().unwrap_or("?");
                    let _ = writeln!(out, "  [?] {}: latest {}", i.component, latest);
                }
            }
            if let Some(n) = i.note.as_deref() {
                let _ = writeln!(out, "           {n}");
            }
        }
    }
    let _ = writeln!(out);
    let n = r.providers.iter().flat_map(|p| &p.items).filter(|i| i.status == Status::Available).count();
    let m = r.providers.iter().filter(|p| p.error.is_some()).count();
    let _ = writeln!(out, "{n} update(s) available, {m} source(s) could not check.");
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Kind, ProviderReport, UpdateItem};
    use super::{Report, render_json, render_text};

    fn report() -> Report {
        Report {
            checked_at: 0,
            providers: vec![
                ProviderReport {
                    name: "Windows Update".into(),
                    beta: false,
                    items: vec![UpdateItem {
                        component: "Realtek Audio".into(),
                        kind: Kind::Driver,
                        current: None,
                        latest: Some("6.0.9".into()),
                        date: Some("2026-11-01".into()),
                        severity: None,
                        url: Some("ms-settings:windowsupdate-optionalupdates".into()),
                        source: "Windows Update".into(),
                        status: super::super::Status::Available,
                        note: None,
                    }],
                    error: None,
                },
                ProviderReport { name: "NVIDIA".into(), beta: true, items: vec![], error: Some("timeout".into()) },
            ],
        }
    }

    #[test]
    fn text_shows_the_finds() {
        let t = render_text(&report());
        assert!(t.contains("Windows Update"));
        assert!(t.contains("[update] Realtek Audio: ? -> 6.0.9  (2026-11-01)"));
        assert!(t.contains("NVIDIA (beta)"));
        assert!(t.contains("could not check: timeout"));
        assert!(t.contains("1 update(s) available, 1 source(s) could not check."));
    }

    #[test]
    fn json_has_the_component() {
        assert!(render_json(&report()).contains("\"Realtek Audio\""));
    }
}
