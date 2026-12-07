//! Report export: every information tab plus a snapshot of the sensors, as one
//! self-contained HTML page (to read or send) and as JSON (for tools), saved to
//! `Documents\PC Info reports\`.

use crate::model::{Level, Section};
use crate::sensors::Sensor;
use std::fmt::Write;
use std::path::PathBuf;

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn level_class(l: Level) -> &'static str {
    match l {
        Level::Normal => "",
        Level::Good => "good",
        Level::Warn => "warn",
        Level::Bad => "bad",
    }
}

fn section_html(out: &mut String, s: &Section, depth: usize) {
    let h = (depth + 2).min(6);
    let _ = write!(out, "<section><h{h}>{}</h{h}>", esc(&s.title));
    if let Some(n) = &s.note {
        let _ = write!(out, "<p class=\"note\">{}</p>", esc(n).replace('\n', "<br>"));
    }
    if !s.rows.is_empty() {
        out.push_str("<table class=\"kv\">");
        for r in &s.rows {
            let hint = r.hint.as_deref().map(|h| format!("<div class=\"hint\">{}</div>", esc(h))).unwrap_or_default();
            let _ = write!(out, "<tr class=\"{}\"><th>{}</th><td>{}{hint}</td></tr>", level_class(r.level), esc(&r.key), esc(&r.value));
        }
        out.push_str("</table>");
    }
    if let Some(t) = &s.table
        && !t.rows.is_empty()
    {
        out.push_str("<table class=\"grid\"><tr>");
        for c in &t.columns {
            let _ = write!(out, "<th>{}</th>", esc(c));
        }
        out.push_str("</tr>");
        for r in &t.rows {
            let _ = write!(out, "<tr class=\"{}\">", level_class(r.level));
            for c in &r.cells {
                let _ = write!(out, "<td>{}</td>", esc(c));
            }
            out.push_str("</tr>");
        }
        out.push_str("</table>");
    }
    for c in &s.children {
        section_html(out, c, depth + 1);
    }
    out.push_str("</section>");
}

pub const STYLE: &str = r#"
body{font:14px/1.45 "Segoe UI",system-ui,sans-serif;margin:0;background:#16181c;color:#d8dbe0}
header{padding:20px 32px;background:#1f2228;border-bottom:1px solid #2e323a}
header h1{margin:0;font-size:24px} header p{margin:4px 0 0;color:#8b919c}
nav{padding:10px 32px;background:#1b1d22;border-bottom:1px solid #2e323a;position:sticky;top:0}
nav a{color:#7fb4ff;margin-right:14px;text-decoration:none} nav a:hover{text-decoration:underline}
main{padding:8px 32px 40px;max-width:1300px}
h2{margin:28px 0 6px;padding-bottom:4px;border-bottom:2px solid #3a6fd8;font-size:21px}
h3{margin:18px 0 4px;font-size:17px} h4,h5,h6{margin:12px 0 4px;font-size:15px;color:#b9bec7}
section section{margin-left:12px}
.note{color:#8b919c;font-style:italic;margin:2px 0 6px}
table{border-collapse:collapse;margin:4px 0 8px}
.kv th{text-align:left;font-weight:normal;color:#9aa0aa;padding:2px 24px 2px 0;vertical-align:top;white-space:nowrap}
.kv td{padding:2px 0}
.grid th{text-align:left;color:#9aa0aa;font-weight:600;padding:3px 12px 3px 0;border-bottom:1px solid #2e323a}
.grid td{padding:3px 12px 3px 0;border-bottom:1px solid #22252b;vertical-align:top}
.hint{color:#7d838d;font-size:12px}
tr.warn td{color:#f0b429} tr.bad td{color:#ff6b6b} tr.good td{color:#5ccf86}
"#;

/// Builds the HTML page. `tabs` holds each tab's name and sections.
pub fn html(tabs: &[(&str, Vec<Section>)], sensors: &[Sensor]) -> String {
    let now = chrono::Local::now();
    let host = std::env::var("COMPUTERNAME").unwrap_or_default();
    let mut out = String::new();
    let _ = write!(
        out,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>PC Info report {}</title><style>{STYLE}</style></head><body>",
        now.format("%Y-%m-%d %H:%M")
    );
    let _ = write!(out, "<header><h1>PC Info report</h1><p>{} · {} · PC Info {}</p></header><nav>", esc(&host), now.format("%Y-%m-%d %H:%M"), env!("CARGO_PKG_VERSION"));
    for (i, (name, _)) in tabs.iter().enumerate() {
        let _ = write!(out, "<a href=\"#t{i}\">{}</a>", esc(name));
    }
    if !sensors.is_empty() {
        out.push_str("<a href=\"#sensors\">Sensors</a>");
    }
    out.push_str("</nav><main>");
    for (i, (name, sections)) in tabs.iter().enumerate() {
        let _ = write!(out, "<h2 id=\"t{i}\">{}</h2>", esc(name));
        for s in sections {
            section_html(&mut out, s, 1);
        }
    }
    if !sensors.is_empty() {
        out.push_str("<h2 id=\"sensors\">Sensors (snapshot)</h2><table class=\"grid\"><tr><th>Group</th><th>Sensor</th><th>Now</th><th>Min</th><th>Max</th><th>Average</th></tr>");
        let mut list: Vec<&Sensor> = sensors.iter().collect();
        list.sort_by(|a, b| (a.group.as_str(), a.name.as_str()).cmp(&(b.group.as_str(), b.name.as_str())));
        for s in list {
            let f = |v: f64| esc(&s.unit.format(v));
            let _ = write!(out, "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&s.group), esc(&s.name), f(s.value), f(s.min), f(s.max), f(s.avg()));
        }
        out.push_str("</table>");
    }
    out.push_str("</main></body></html>");
    out
}

pub fn json(tabs: &[(&str, Vec<Section>)], sensors: &[Sensor]) -> String {
    let mut map = serde_json::Map::new();
    map.insert("created".into(), chrono::Local::now().to_rfc3339().into());
    map.insert("pcinfo_version".into(), env!("CARGO_PKG_VERSION").into());
    let mut t = serde_json::Map::new();
    for (name, sections) in tabs {
        t.insert(name.to_string(), serde_json::to_value(sections).unwrap_or_default());
    }
    map.insert("tabs".into(), t.into());
    let s: Vec<serde_json::Value> = sensors
        .iter()
        .map(|s| serde_json::json!({"group": s.group, "name": s.name, "value": s.value, "min": s.min, "max": s.max, "avg": s.avg(), "text": s.unit.format(s.value)}))
        .collect();
    map.insert("sensors".into(), s.into());
    serde_json::to_string_pretty(&serde_json::Value::Object(map)).unwrap_or_default()
}

pub fn documents() -> PathBuf {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Documents, "Documents")
}

/// The Desktop folder where it really is: OneDrive often moves it out of the profile
/// (`C:\Users\<name>\OneDrive\Desktop`), so `%USERPROFILE%\Desktop` may not exist.
pub fn desktop() -> PathBuf {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Desktop, "Desktop")
}

/// A Windows known folder; `fallback` under the user profile if Windows does not say.
fn known_folder(id: &windows::core::GUID, fallback: &str) -> PathBuf {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
    }
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())).join(fallback)
}

/// Writes both files; returns the HTML file's path.
pub fn save(tabs: &[(&str, Vec<Section>)], sensors: &[Sensor]) -> Result<PathBuf, String> {
    let dir = documents().join("PC Info reports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = format!("PC Info {}", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"));
    let html_path = dir.join(format!("{stem}.html"));
    std::fs::write(&html_path, html(tabs, sensors)).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{stem}.json")), json(tabs, sensors)).map_err(|e| e.to_string())?;
    Ok(html_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escapes_and_nests() {
        let mut s = Section::new("A <b>");
        s.kv("Key", "1 & 2");
        let mut c = Section::new("Child");
        c.kv_level("Warn", "x", Level::Warn, None);
        s.child(c);
        let h = html(&[("Tab", vec![s])], &[]);
        assert!(h.contains("A &lt;b&gt;") && h.contains("1 &amp; 2") && h.contains("class=\"warn\""));
    }
}
