//! Recording every sensor to a CSV file, one row per sample (like HWiNFO's logging):
//! `Documents\PC Info reports\sensors-<date>-<time>.csv`. The columns are the sensors present
//! when recording starts; ones that appear later are left out, ones that vanish stay empty.

use super::Sensor;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Mutex;

struct Log {
    path: PathBuf,
    out: BufWriter<std::fs::File>,
    ids: Vec<String>,
    started: std::time::Instant,
    rows: u64,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// A CSV field: quoted when it holds a comma, quote or line break.
fn field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

/// The header row: time columns, then "Group: name [unit]" per sensor.
fn header(sensors: &[Sensor]) -> String {
    let mut h = vec!["Time".to_string(), "Seconds".to_string()];
    h.extend(sensors.iter().map(|s| field(&format!("{}: {} [{}]", s.group, s.name, unit_text(s.unit)))));
    h.join(",")
}

fn unit_text(u: super::Unit) -> &'static str {
    use super::Unit::*;
    match u {
        Bytes => "bytes",
        BytesPerSec => "bytes/s",
        other => other.label(),
    }
}

/// One data row; a sensor that is gone leaves its cell empty.
fn row(ids: &[String], sensors: &[Sensor], time: &str, secs: f64) -> String {
    let mut r = vec![time.to_string(), format!("{secs:.1}")];
    for id in ids {
        r.push(sensors.iter().find(|s| &s.id == id).map(|s| format!("{}", (s.value * 1000.0).round() / 1000.0)).unwrap_or_default());
    }
    r.join(",")
}

/// Starts recording into a new file; returns its path.
pub fn start(sensors: &[Sensor]) -> Result<PathBuf, String> {
    let dir = crate::stress::report::reports_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("sensors-{}.csv", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    let mut out = BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?);
    // A byte order mark so Excel reads the °C signs as UTF-8.
    out.write_all("\u{feff}".as_bytes()).and_then(|_| writeln!(out, "{}", header(sensors))).map_err(|e| e.to_string())?;
    let ids = sensors.iter().map(|s| s.id.clone()).collect();
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(Log { path: path.clone(), out, ids, started: std::time::Instant::now(), rows: 0 });
    Ok(path)
}

/// Stops recording; returns the file and its number of rows.
pub fn stop() -> Option<(PathBuf, u64)> {
    let mut l = LOG.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let _ = l.out.flush();
    Some((l.path, l.rows))
}

/// (file, rows, seconds) while recording.
pub fn status() -> Option<(PathBuf, u64, u64)> {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|l| (l.path.clone(), l.rows, l.started.elapsed().as_secs()))
}

/// Called by the sampler after each sample.
pub fn sample(sensors: &[Sensor]) {
    let mut g = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = g.as_mut() else { return };
    let line = row(&l.ids, sensors, &chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(), l.started.elapsed().as_secs_f64());
    let ok = writeln!(l.out, "{line}").and_then(|_| l.out.flush()).is_ok();
    if ok {
        l.rows += 1;
    } else {
        // Disk full or the file was taken away: stop instead of failing every second.
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;

    #[test]
    fn header_and_rows() {
        let mut a = Sensor::one("cpu.temp", Unit::Celsius, 61.25);
        a.group = "CPU".into();
        a.name = "Temperature".into();
        let mut b = Sensor::one("gpu.x.power", Unit::Watt, 230.0);
        b.group = "GPU, \"9070\"".into();
        b.name = "Power".into();
        let h = header(&[a.clone(), b.clone()]);
        assert_eq!(h, "Time,Seconds,CPU: Temperature [°C],\"GPU, \"\"9070\"\": Power [W]\"");
        let ids = vec!["cpu.temp".to_string(), "gpu.x.power".to_string(), "gone".to_string()];
        assert_eq!(row(&ids, &[a, b], "t", 1.04), "t,1.0,61.25,230,");
    }
}
