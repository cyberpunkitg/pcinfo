//! After a run: a recorder samples the key sensors for the whole run (the sensor store
//! keeps only 10 minutes), then writes an HTML report with charts, adds the run to the
//! history, and, if the user asked for it, marks the applied GPU tuning preset stable
//! after a long enough clean GPU run.

use super::{Outcome, Run};
use crate::export::esc;
use crate::sensors::{Sensor, Shared, Unit};
use std::fmt::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A GPU run must last this long, without errors, before it can mark a preset stable.
pub const CONFIRM_SECS: f64 = 600.0;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RunRecord {
    /// Local time the run started, "YYYY-MM-DD HH:MM".
    pub when: String,
    pub test: String,
    pub plan: Option<String>,
    /// The duration chosen for the run (0: no limit).
    pub minutes: u32,
    pub secs: f64,
    /// Passed / Stopped / Failed / Limit.
    pub outcome: String,
    pub why: String,
    pub errors: u64,
    /// (sensor, highest value) for the key sensors.
    pub peaks: Vec<(String, String)>,
    /// The GPU tuning preset applied during the run.
    pub gpu_preset: Option<String>,
    /// The HTML report.
    pub report: Option<String>,
    /// What happened afterwards (preset marked stable...).
    pub notes: Vec<String>,
    /// Thermal resistance of the CPU / GPU cooling in this run (see `stress::cooling`).
    pub cooling: Option<super::cooling::Cooling>,
}

pub struct Meta {
    pub test: String,
    pub plan: Option<String>,
    /// The run loads the GPU (it can confirm a GPU preset).
    pub gpu_test: bool,
    /// Mark the applied GPU preset stable after a clean run of CONFIRM_SECS or more.
    pub auto_confirm: bool,
    /// Write the HTML report (the run goes into the history either way).
    pub save: bool,
}

struct Series {
    name: &'static str,
    unit: Unit,
    get: fn(&[Sensor]) -> Option<f64>,
}

fn by_id(snap: &[Sensor], id: &str) -> Option<f64> {
    snap.iter().find(|s| s.id == id).map(|s| s.value)
}

/// A sensor of the GPU the tests run on.
fn gpu(snap: &[Sensor], suffix: &str) -> Option<f64> {
    super::gpu::sensor_max(snap, suffix)
}

const SERIES: [Series; 11] = [
    Series { name: "CPU temperature", unit: Unit::Celsius, get: |s| by_id(s, "cpu.temp") },
    Series { name: "CPU power", unit: Unit::Watt, get: |s| by_id(s, "cpu.power") },
    Series { name: "CPU core voltage", unit: Unit::Volt, get: |s| by_id(s, "cpu.vcore") },
    Series { name: "CPU load", unit: Unit::Percent, get: |s| by_id(s, "cpu.load") },
    Series { name: "CPU clock (fastest core)", unit: Unit::MHz, get: |s| by_id(s, "cpu.clock.max") },
    Series { name: "GPU temperature", unit: Unit::Celsius, get: |s| gpu(s, ".temp") },
    Series { name: "GPU hotspot", unit: Unit::Celsius, get: |s| gpu(s, ".hotspot") },
    Series { name: "VRAM temperature", unit: Unit::Celsius, get: |s| gpu(s, ".memtemp") },
    Series { name: "GPU power", unit: Unit::Watt, get: |s| gpu(s, ".tbp").or_else(|| gpu(s, ".power")) },
    Series { name: "GPU load", unit: Unit::Percent, get: |s| gpu(s, ".usage") },
    Series { name: "GPU clock", unit: Unit::MHz, get: |s| gpu(s, ".clock") },
];

/// Watches `run` until it is done, then writes the report and the history entry. The
/// returned slot gets the record when that is finished.
pub fn watch(run: Arc<Run>, sensors: Shared, meta: Meta) -> Arc<Mutex<Option<RunRecord>>> {
    let slot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    let _ = std::thread::Builder::new().name("stress-report".into()).spawn(move || {
        let rec = record(&run, &sensors, &meta);
        *out.lock().unwrap() = Some(rec);
    });
    slot
}

/// The same, on the calling thread (test plans).
pub fn record(run: &Run, sensors: &Shared, meta: &Meta) -> RunRecord {
    let started = chrono::Local::now() - chrono::Duration::milliseconds((run.secs() * 1000.0) as i64);
    let preset_at_start = crate::tuning::store::state();
    // Reads the GPU list on a thread of its own: known by the time the report is written.
    let _ = super::gpu::gpus();
    let mut data: Vec<Vec<[f64; 2]>> = vec![Vec::new(); SERIES.len()];
    // Case air (motherboard SYSTIN), for the cooling figure.
    let mut air: Vec<[f64; 2]> = Vec::new();
    let mut step = 1.0f64;
    let mut next = 0.0f64;
    while !run.done.load(Ordering::Relaxed) {
        let t = run.secs();
        if t >= next {
            let snap = sensors.lock().unwrap().snapshot.clone();
            for (k, s) in SERIES.iter().enumerate() {
                if let Some(v) = (s.get)(&snap) {
                    data[k].push([t, v]);
                }
            }
            if let Some(v) = by_id(&snap, "board.temp.490") {
                air.push([t, v]);
            }
            next = t + step;
            // Keep at most ~2000 points per series: halve them and sample half as often.
            if data.iter().any(|d| d.len() > 2000) {
                for d in &mut data {
                    *d = d.iter().step_by(2).copied().collect();
                }
                air = air.iter().step_by(2).copied().collect();
                step *= 2.0;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let (outcome, why, secs) = run.outcome();
    let mut rec = RunRecord {
        when: started.format("%Y-%m-%d %H:%M").to_string(),
        test: meta.test.clone(),
        plan: meta.plan.clone(),
        minutes: run.duration.map_or(0, |d| (d.as_secs() / 60) as u32),
        secs,
        outcome: format!("{outcome:?}"),
        why,
        errors: run.error_count(),
        peaks: SERIES.iter().zip(&data).filter(|(_, d)| !d.is_empty()).map(|(s, d)| (s.name.to_string(), s.unit.format(d.iter().map(|p| p[1]).fold(f64::MIN, f64::max)))).collect(),
        gpu_preset: preset_at_start.as_ref().map(|s| format!("{}{}", s.preset, if s.confirmed { "" } else { " (not confirmed)" })),
        report: None,
        notes: Vec::new(),
        cooling: {
            let s = |name: &str| SERIES.iter().position(|x| x.name == name).map_or(&[][..], |i| &data[i][..]);
            let hot = if s("GPU hotspot").is_empty() { s("GPU temperature") } else { s("GPU hotspot") };
            let c = super::cooling::Cooling {
                cpu: super::cooling::fit(s("CPU temperature"), s("CPU power"), &air, secs),
                gpu: super::cooling::fit(hot, s("GPU power"), &air, secs),
            };
            (c.cpu.is_some() || c.gpu.is_some()).then_some(c)
        },
    };
    // Mark the GPU preset stable: a clean GPU run, long enough, on the preset that was
    // applied (and unconfirmed) when it started and still is.
    if meta.auto_confirm
        && meta.gpu_test
        && outcome == Outcome::Passed
        && secs >= CONFIRM_SECS
        && let Some(st) = &preset_at_start
        && !st.confirmed
        && crate::tuning::store::state().as_ref() == Some(st)
        && tested_gpu_is(&st.gpu)
    {
        match crate::tuning::store::confirm() {
            Ok(()) => rec.notes.push(format!("GPU preset \"{}\" marked stable after this run", st.preset)),
            Err(e) => rec.notes.push(format!("Could not mark the GPU preset stable: {e}")),
        }
    }
    if meta.save {
        let html = html(run, &rec, &data);
        let dir = reports_dir();
        let path = dir.join(format!("Stress {} {}.html", started.format("%Y-%m-%d %H-%M-%S"), meta.test.replace(['/', '\\', ':'], "-")));
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&path, html).is_ok() {
            rec.report = Some(path.display().to_string());
        }
    }
    add_to_history(&rec);
    rec
}

/// The tests ran on the GPU named `gpu` (a preset's GPU, as its driver names it): the
/// only GPU, or the chosen one with that name. A clean run on another GPU says nothing about
/// the preset.
fn tested_gpu_is(gpu: &str) -> bool {
    super::gpu::gpus().len() <= 1 || super::gpu::test_gpu().is_some_and(|g| g.name.eq_ignore_ascii_case(gpu.trim()))
}

/// Where the HTML reports go: `Documents\PC Info reports`.
pub fn reports_dir() -> std::path::PathBuf {
    crate::export::documents().join("PC Info reports")
}

fn history_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("stress-history.json"))
}

pub fn history() -> Vec<RunRecord> {
    history_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

static HISTORY_LOCK: Mutex<()> = Mutex::new(());

fn add_to_history(rec: &RunRecord) {
    let _g = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = history_path() else { return };
    let mut h = history();
    h.push(rec.clone());
    let n = h.len();
    if n > 300 {
        h.drain(..n - 300);
    }
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string_pretty(&h).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

pub fn clear_history() {
    let _g = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = history_path() {
        let _ = std::fs::remove_file(p);
    }
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A line chart as inline SVG.
fn svg(name: &str, unit: Unit, d: &[[f64; 2]], secs: f64) -> String {
    let (w, h, pad) = (760.0, 170.0, 34.0);
    let lo = d.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
    let hi = d.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
    let (lo, hi) = if unit == Unit::Percent { (0.0, 100.0) } else { let m = ((hi - lo) * 0.1).max(1.0); ((lo - m).max(0.0), hi + m) };
    let x = |t: f64| pad + (w - pad - 8.0) * (t / secs.max(1.0));
    let y = |v: f64| 8.0 + (h - 8.0 - 22.0) * (1.0 - (v - lo) / (hi - lo).max(1e-9));
    let pts: String = d.iter().map(|p| format!("{:.1},{:.1} ", x(p[0]), y(p[1]))).collect();
    let mut s = String::new();
    let _ = write!(
        s,
        "<figure><figcaption>{}</figcaption><svg viewBox=\"0 0 {w} {h}\" width=\"{w}\" height=\"{h}\" style=\"background:#15181d;border-radius:4px\">\
         <line x1=\"{pad}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#444\"/>\
         <text x=\"4\" y=\"16\" fill=\"#aaa\" font-size=\"11\">{}</text><text x=\"4\" y=\"{:.1}\" fill=\"#aaa\" font-size=\"11\">{}</text>\
         <text x=\"{pad}\" y=\"{:.1}\" fill=\"#aaa\" font-size=\"11\">0:00:00</text><text x=\"{:.1}\" y=\"{:.1}\" fill=\"#aaa\" font-size=\"11\" text-anchor=\"end\">{}</text>\
         <polyline fill=\"none\" stroke=\"#5aa0f0\" stroke-width=\"1.5\" points=\"{pts}\"/></svg></figure>",
        esc(name),
        h - 22.0,
        w - 8.0,
        h - 22.0,
        esc(&unit.format(hi)),
        h - 26.0,
        esc(&unit.format(lo)),
        h - 6.0,
        w - 8.0,
        h - 6.0,
        hms(secs)
    );
    s
}

fn html(run: &Run, rec: &RunRecord, data: &[Vec<[f64; 2]>]) -> String {
    let host = std::env::var("COMPUTERNAME").unwrap_or_default();
    let cpu = crate::win::reg_string(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").map(|s| s.trim().to_string()).unwrap_or_default();
    let gpu = super::gpu::test_gpu().map(|g| g.name).unwrap_or_default();
    let color = match rec.outcome.as_str() {
        "Passed" => "#3c9a5f",
        "Failed" => "#c04040",
        "Limit" => "#c8902a",
        _ => "#777",
    };
    let mut o = String::new();
    let _ = write!(
        o,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{} stress test {}</title><style>{}\
         figure{{display:inline-block;margin:10px 14px 4px 0;vertical-align:top}}figcaption{{color:#ccc;margin-bottom:4px}}.badge{{display:inline-block;padding:4px 10px;border-radius:4px;color:#fff;font-weight:bold}}</style></head><body>",
        esc(&rec.test),
        esc(&rec.when),
        crate::export::STYLE
    );
    let _ = write!(o, "<header><h1>{} stress test</h1><p>{} · {} · {} · {} · PC Info {}</p></header><main>", esc(&rec.test), esc(&host), esc(&cpu), esc(&gpu), esc(&rec.when), env!("CARGO_PKG_VERSION"));
    let _ = write!(o, "<p><span class=\"badge\" style=\"background:{color}\">{}</span> &nbsp; {} · lasted {} · {} errors</p>", esc(&rec.outcome), esc(&rec.why), hms(rec.secs), rec.errors);
    if let Some(p) = &rec.plan {
        let _ = write!(o, "<p>Part of the test plan \"{}\".</p>", esc(p));
    }
    if let Some(p) = &rec.gpu_preset {
        let _ = write!(o, "<p>GPU tuning preset: {}</p>", esc(p));
    }
    for n in &rec.notes {
        let _ = write!(o, "<p><b>{}</b></p>", esc(n));
    }
    o.push_str("<h2>Sensors during the run</h2><table class=\"grid\"><tr><th>Sensor</th><th>Min</th><th>Average</th><th>Max</th></tr>");
    for (s, d) in SERIES.iter().zip(data).filter(|(_, d)| !d.is_empty()) {
        let vals = d.iter().map(|p| p[1]);
        let (lo, hi) = (vals.clone().fold(f64::MAX, f64::min), vals.clone().fold(f64::MIN, f64::max));
        let avg = vals.sum::<f64>() / d.len() as f64;
        let _ = write!(o, "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", s.name, esc(&s.unit.format(lo)), esc(&s.unit.format(avg)), esc(&s.unit.format(hi)));
    }
    o.push_str("</table>");
    for (s, d) in SERIES.iter().zip(data).filter(|(_, d)| d.len() > 1) {
        o.push_str(&svg(s.name, s.unit, d, rec.secs));
    }
    let errors = run.errors();
    let _ = write!(o, "<h2>Errors ({})</h2>", rec.errors);
    if errors.is_empty() {
        o.push_str("<p>None.</p>");
    } else {
        o.push_str("<table class=\"grid\"><tr><th>Time</th><th>Where</th><th>What</th></tr>");
        for e in errors.iter().take(500) {
            let _ = write!(o, "<tr><td>{}</td><td>{}</td><td>{}</td></tr>", hms(e.secs), esc(&e.source), esc(&e.detail));
        }
        o.push_str("</table>");
    }
    o.push_str("<h2>Workers</h2><table class=\"grid\"><tr><th>Worker</th><th>Checked passes</th><th>Errors</th></tr>");
    for w in run.workers.iter().filter(|w| !w.label().is_empty()) {
        let _ = write!(o, "<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&w.label()), w.passes.load(Ordering::Relaxed), w.errors.load(Ordering::Relaxed));
    }
    o.push_str("</table><h2>Log</h2><pre>");
    for (t, line) in run.log() {
        let _ = writeln!(o, "{}  {}", hms(t), esc(&line));
    }
    o.push_str("</pre></main></body></html>");
    o
}
