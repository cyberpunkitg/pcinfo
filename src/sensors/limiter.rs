//! "What holds performance back right now", from the sensors already read: the CPU's
//! power and current limits (PPT, TDC, EDC from the SMU table) and temperature limit, the
//! GPU's power limit and temperature, and which of the two waits for the other.

use super::Sensor;
use super::alerts::matches;

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    /// Short key for counting ("gpu-bound", "cpu-ppt"...).
    pub kind: &'static str,
    pub text: String,
    /// A limit that costs speed (yellow), not just the normal "the GPU is busy".
    pub warn: bool,
}

fn v(snap: &[Sensor], id: &str) -> Option<f64> {
    snap.iter().find(|s| s.id == id).map(|s| s.value)
}

fn max<'a>(snap: &'a [Sensor], pattern: &str) -> Option<(f64, &'a str)> {
    snap.iter().filter(|s| matches(pattern, &s.id)).map(|s| (s.value, s.id.as_str())).max_by(|a, b| a.0.total_cmp(&b.0))
}

/// The busiest GPU's group name and usage.
fn gpu(snap: &[Sensor]) -> Option<(&str, f64)> {
    let (u, id) = max(snap, "gpu.*.usage")?;
    Some((&id[4..id.len() - ".usage".len()], u))
}

pub fn verdict(snap: &[Sensor]) -> Option<Verdict> {
    let mk = |kind, text: String, warn| Some(Verdict { kind, text, warn });
    // CPU limits: at 95 % of a limit the SMU is already holding the clocks back.
    for (key, kind, what) in [("ppt", "cpu-ppt", "CPU power limit (PPT)"), ("tdc", "cpu-tdc", "CPU current limit (TDC)"), ("edc", "cpu-edc", "CPU peak current limit (EDC)")] {
        if let (Some(now), Some(lim)) = (v(snap, &format!("cpu.{key}")), v(snap, &format!("cpu.{key}.limit")))
            && lim > 0.0
            && now >= lim * 0.95
        {
            return mk(kind, format!("{what}: {now:.0} of {lim:.0}"), true);
        }
    }
    if let (Some(t), Some(lim)) = (v(snap, "cpu.temp"), v(snap, "cpu.temp.limit"))
        && lim > 0.0
        && t >= lim - 2.0
    {
        return mk("cpu-temp", format!("CPU temperature limit: {t:.0} of {lim:.0} °C"), true);
    }
    let (g, usage) = gpu(snap)?;
    let gv = |k: &str| v(snap, &format!("gpu.{g}.{k}"));
    if let (Some(p), Some(lim)) = (gv("tbp"), gv("powerlimit"))
        && lim > 0.0
        && p >= lim * 0.97
        && usage >= 80.0
    {
        return mk("gpu-power", format!("GPU power limit: {p:.0} of {lim:.0} W"), true);
    }
    if let Some(h) = gv("hotspot").filter(|&h| h >= 100.0) {
        return mk("gpu-temp", format!("GPU hotspot {h:.0} °C: near its temperature limit"), true);
    }
    if let Some(t) = gv("temp").filter(|&t| t >= 87.0 && gv("hotspot").is_none()) {
        return mk("gpu-temp", format!("GPU temperature {t:.0} °C: near its limit"), true);
    }
    if usage >= 95.0 {
        return mk("gpu-bound", format!("GPU-bound: GPU {usage:.0} % busy (normal in games)"), false);
    }
    let thread = max(snap, "cpu.load.*").map(|t| t.0);
    if usage < 85.0
        && let Some(t) = thread.filter(|&t| t >= 90.0)
    {
        return mk("cpu-bound", format!("CPU-bound: GPU {usage:.0} %, busiest CPU thread {t:.0} %"), true);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;

    fn s(id: &str, value: f64) -> Sensor {
        Sensor::one(id, Unit::Percent, value)
    }

    #[test]
    fn verdicts() {
        let g = |u: f64| vec![s("gpu.RX.usage", u), s("cpu.load.3", 40.0)];
        assert_eq!(verdict(&g(99.0)).unwrap().kind, "gpu-bound");
        assert!(verdict(&g(50.0)).is_none());
        let mut cpu = g(60.0);
        cpu.push(s("cpu.load.5", 97.0));
        assert_eq!(verdict(&cpu).unwrap().kind, "cpu-bound");
        let mut ppt = g(99.0);
        ppt.extend([s("cpu.ppt", 118.0), s("cpu.ppt.limit", 120.0)]);
        assert_eq!(verdict(&ppt).unwrap().kind, "cpu-ppt");
        let mut nv = g(99.0);
        nv.extend([s("gpu.RX.tbp", 219.0), s("gpu.RX.powerlimit", 220.0)]);
        assert_eq!(verdict(&nv).unwrap().kind, "gpu-power");
        let mut hot = g(99.0);
        hot.push(s("gpu.RX.hotspot", 104.0));
        assert_eq!(verdict(&hot).unwrap().kind, "gpu-temp");
    }
}
