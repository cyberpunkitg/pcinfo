//! Is the cooling getting worse? Every stress run long enough to warm up gives a thermal
//! resistance: how many degrees the chip runs above the air in the case per watt it
//! burns, (temperature − case air) / power, over the second half of the run. The same
//! test months later at a clearly higher figure means dust in the cooler, dried-out
//! thermal paste, a slower pump or a fan curve that changed. The case air comes from the
//! motherboard's SYSTIN sensor (Super I/O); without it the raw °C per W is compared.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    pub temp: f64,
    pub power: f64,
    pub air: Option<f64>,
    /// °C per W above the case air (or above 0 °C without it).
    pub k: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cooling {
    pub cpu: Option<Fit>,
    pub gpu: Option<Fit>,
}

/// Runs shorter than this have not warmed the cooler through.
const MIN_SECS: f64 = 240.0;
/// Below this the chip is not loaded enough for a meaningful figure.
const MIN_W: f64 = 40.0;

fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// The fit from (time, value) series over the second half of the run.
pub fn fit(temp: &[[f64; 2]], power: &[[f64; 2]], air: &[[f64; 2]], secs: f64) -> Option<Fit> {
    if secs < MIN_SECS {
        return None;
    }
    let half = |d: &[[f64; 2]]| d.iter().filter(|p| p[0] >= secs / 2.0).map(|p| p[1]).collect::<Vec<f64>>();
    let (t, p) = (mean(&half(temp))?, mean(&half(power))?);
    if p < MIN_W {
        return None;
    }
    let a = mean(&half(air));
    Some(Fit { temp: t, power: p, air: a, k: (t - a.unwrap_or(0.0)) / p })
}

/// The latest run of each test against the median of that test's first three runs that
/// had a fit: "+18 % worse" when the cooling now holds the chip clearly hotter per watt.
pub fn trend(hist: &[super::report::RunRecord]) -> Vec<(String, f64, String)> {
    let mut out = Vec::new();
    let mut tests: Vec<&str> = hist.iter().map(|r| r.test.as_str()).collect();
    tests.dedup();
    tests.sort();
    tests.dedup();
    for test in tests {
        for (which, get) in [("CPU", (|c: &Cooling| c.cpu.clone()) as fn(&Cooling) -> Option<Fit>), ("GPU", |c: &Cooling| c.gpu.clone())] {
            let fits: Vec<(String, Fit)> = hist.iter().filter(|r| r.test == test).filter_map(|r| Some((r.when.clone(), get(r.cooling.as_ref()?)?))).collect();
            if fits.len() < 2 {
                continue;
            }
            // Compare like with like: both with the case air, or both without.
            let last = &fits[fits.len() - 1];
            let mut base: Vec<f64> = fits[..fits.len() - 1].iter().filter(|f| f.1.air.is_some() == last.1.air.is_some()).take(3).map(|f| f.1.k).collect();
            if base.is_empty() {
                continue;
            }
            base.sort_by(f64::total_cmp);
            let b = base[base.len() / 2];
            let change = (last.1.k / b - 1.0) * 100.0;
            let detail = format!(
                "{which} in \"{test}\": {:.3} °C/W on {} vs {:.3} at first ({:.0} °C at {:.0} W{})",
                last.1.k,
                last.0,
                b,
                last.1.temp,
                last.1.power,
                last.1.air.map_or(String::new(), |a| format!(", case air {a:.0} °C"))
            );
            out.push((format!("{which} · {test}"), change, detail));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_uses_the_second_half() {
        let s = |v0: f64, v1: f64| (0..600).map(|t| [t as f64, if t < 300 { v0 } else { v1 }]).collect::<Vec<_>>();
        let f = fit(&s(50.0, 80.0), &s(100.0, 120.0), &s(25.0, 26.0), 600.0).unwrap();
        assert!((f.k - (80.0 - 26.0) / 120.0).abs() < 1e-9);
        assert!(fit(&s(50.0, 80.0), &s(100.0, 120.0), &[], 100.0).is_none());
        assert!(fit(&s(30.0, 31.0), &s(10.0, 12.0), &[], 600.0).is_none());
    }

    #[test]
    fn trend_against_the_first_runs() {
        use super::super::report::RunRecord;
        let run = |when: &str, k: f64| RunRecord {
            when: when.into(),
            test: "CPU".into(),
            cooling: Some(Cooling { cpu: Some(Fit { temp: 80.0, power: 120.0, air: Some(25.0), k }), gpu: None }),
            ..Default::default()
        };
        let t = trend(&[run("1", 0.40), run("2", 0.42), run("3", 0.41), run("4", 0.50)]);
        assert_eq!(t.len(), 1);
        assert!((t[0].1 - (0.50 / 0.41 - 1.0) * 100.0).abs() < 1e-6);
    }
}
