//! A short system description to paste into Reddit, Discord or a forum when someone asks
//! "what's your PC?": the parts, the drivers and BIOS that matter for troubleshooting, and
//! the monitors. Built from the collected tabs; the computer's name and serial numbers are
//! left out.

use crate::model::Section;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// A Markdown table (Reddit, GitHub, most forums).
    Markdown,
    /// Plain lines in a code block (Discord keeps the alignment).
    Discord,
}

fn find<'a>(list: &'a [Section], title: &str) -> Option<&'a Section> {
    list.iter().find(|s| s.title == title)
}

fn row<'a>(s: &'a Section, key: &str) -> Option<&'a str> {
    s.rows.iter().find(|r| r.key == key).map(|r| r.value.as_str())
}

/// (part, description) lines from the Overview and Display tabs.
pub fn lines(overview: &[Section], display: &[Section]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| {
        if !v.trim().is_empty() {
            out.push((k.to_string(), v));
        }
    };
    if let Some(c) = find(overview, "CPU") {
        put("CPU", row(c, "Name").unwrap_or_default().to_string());
    }
    if let Some(g) = find(overview, "Graphics") {
        for c in &g.children {
            let driver = row(c, "Driver version").map(|d| format!(" · driver {d}")).unwrap_or_default();
            let mem = row(c, "Dedicated memory").filter(|_| row(c, "Type") == Some("Discrete")).map(|m| format!(" {m}")).unwrap_or_default();
            put("GPU", format!("{}{mem}{driver}", c.title));
        }
    }
    if let Some(m) = find(overview, "Memory") {
        let kit = m.rows.iter().find(|r| r.key.contains("DIMM") || r.key.contains("Slot")).and_then(|r| r.value.split(", ").last()).map(|p| format!(" · {p}")).unwrap_or_default();
        put("RAM", format!("{} @ {}{kit}", row(m, "Installed").unwrap_or("?"), row(m, "Speed").unwrap_or("?")));
    }
    if let Some(b) = find(overview, "Motherboard") {
        let bios = row(b, "BIOS version").map(|v| format!(" · BIOS {v}{}", row(b, "BIOS date").map(|d| format!(" ({d})")).unwrap_or_default())).unwrap_or_default();
        put("Motherboard", format!("{} {}{bios}", row(b, "Manufacturer").unwrap_or_default().replace(" COMPUTER INC.", "").replace("ASUSTeK", "ASUS"), row(b, "Model").unwrap_or_default()));
    }
    if let Some(d) = find(overview, "Drives") {
        for r in &d.rows {
            put("Storage", r.value.clone());
        }
    }
    for s in display {
        if let Some(res) = row(s, "Resolution") {
            let hz = row(s, "Refresh rate").and_then(|h| h.trim_end_matches(" Hz").trim().parse::<f64>().ok()).map(|h| format!(" @ {:.0} Hz", h.round())).unwrap_or_default();
            let vrr = row(s, "Variable refresh rate").filter(|v| v.contains(" on")).map(|v| format!(" · {}", v.split(" · ").next().unwrap_or(v))).unwrap_or_default();
            put("Monitor", format!("{} {}{hz}{vrr}", s.title, res.replace(" (native)", "")));
        }
    }
    if let Some(sys) = find(overview, "System") {
        put("OS", format!("{} build {}", row(sys, "Operating system").unwrap_or_default(), row(sys, "Build").unwrap_or_default()));
    }
    out
}

pub fn text(overview: &[Section], display: &[Section], f: Format) -> String {
    let l = lines(overview, display);
    match f {
        Format::Markdown => {
            let mut s = String::from("| Part | Model |\n|---|---|\n");
            for (k, v) in &l {
                s += &format!("| {k} | {} |\n", v.replace('|', "/"));
            }
            s + "\n*Made with PC Info*\n"
        }
        Format::Discord => {
            let w = l.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
            let mut s = String::from("```\n");
            for (k, v) in &l {
                s += &format!("{k:<w$}  {v}\n");
            }
            s + "```"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This PC's card in both formats.
    #[test]
    #[ignore]
    fn hw_card() {
        let (o, d) = (crate::collect::overview::collect(), crate::collect::display::collect());
        println!("{}
{}", text(&o, &d, Format::Markdown), text(&o, &d, Format::Discord));
    }

    #[test]
    fn card() {
        let mut cpu = Section::new("CPU");
        cpu.kv("Name", "AMD Ryzen 7 9850X3D");
        let mut sys = Section::new("System");
        sys.kv("Computer name", "SECRET-PC");
        sys.kv("Operating system", "Windows 11 Pro");
        sys.kv("Build", "26300");
        let mut mon = Section::new("Odyssey G50F");
        mon.kv("Resolution", "2560 × 1440 (native)");
        mon.kv("Refresh rate", "179.95 Hz");
        mon.kv("Variable refresh rate", "FreeSync on · 48–180 Hz");
        let md = text(&[cpu.clone(), sys.clone()], &[mon.clone()], Format::Markdown);
        assert!(md.contains("| CPU | AMD Ryzen 7 9850X3D |"));
        assert!(md.contains("| Monitor | Odyssey G50F 2560 × 1440 @ 180 Hz · FreeSync on |"), "{md}");
        assert!(!md.contains("SECRET"));
        let dc = text(&[cpu], &[mon], Format::Discord);
        assert!(dc.starts_with("```\nCPU      AMD"), "{dc}");
    }
}
