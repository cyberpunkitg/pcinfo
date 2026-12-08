//! A fan curve run by PC Info itself, for GPUs whose driver only takes a fixed fan speed
//! (NVIDIA through NVML). Once a second it reads the GPU temperature and sets the speed
//! from the curve: up at once, down by at most 2 % a second so the fans do not pump.
//!
//! Safety: whenever the curve stops (preset reset, PC Info exits, the temperature cannot be
//! read, the driver refuses a speed three times) the fans go back to the driver's automatic
//! control. If PC Info is killed outright the last speed stays until the driver resets at
//! the next restart; the GPU still slows itself down if it gets too hot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub type Curve = Vec<(i32, i32)>;

/// The GPU end of a curve.
pub trait FanDevice: Send + 'static {
    fn temp(&self) -> Option<u32>;
    /// A speed in % for every fan; None = the driver's automatic control.
    fn set(&self, pct: Option<u32>) -> Result<(), String>;
    /// Asleep (a laptop GPU): nothing to cool, and asking would wake it.
    fn asleep(&self) -> bool {
        false
    }
}

struct Job {
    gpu: String,
    curve: Curve,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
/// The last reason a curve stopped by itself, per GPU.
static ERRORS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Fan speed in % at `t` °C: straight lines between the points, flat outside them.
pub fn speed_at(curve: &[(i32, i32)], t: f64) -> f64 {
    let Some(&(t0, s0)) = curve.first() else { return 100.0 };
    if t <= t0 as f64 {
        return s0 as f64;
    }
    for w in curve.windows(2) {
        let ((ta, sa), (tb, sb)) = (w[0], w[1]);
        if t <= tb as f64 {
            if tb == ta {
                return sb as f64;
            }
            return sa as f64 + (sb - sa) as f64 * (t - ta as f64) / (tb - ta) as f64;
        }
    }
    curve.last().map_or(100.0, |p| p.1 as f64)
}

/// Next speed from the current one: up at once, down by at most 2 % per step.
pub fn next_speed(current: Option<u32>, target: f64, (lo, hi): (i32, i32)) -> u32 {
    let target = target.round().clamp(lo as f64, hi as f64) as u32;
    match current {
        Some(c) if target < c => target.max(c.saturating_sub(2)),
        _ => target,
    }
}

/// Starts (or replaces) the curve for `gpu`.
pub fn start(gpu: &str, dev: Box<dyn FanDevice>, curve: Curve, range: (i32, i32)) {
    stop(gpu);
    ERRORS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, _)| g != gpu);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let (name, c) = (gpu.to_string(), curve.clone());
    let thread = std::thread::Builder::new().name("fan-curve".into()).spawn(move || run(&name, dev, &c, range, flag)).ok();
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).push(Job { gpu: gpu.to_string(), curve, stop, thread });
}

fn run(gpu: &str, dev: Box<dyn FanDevice>, curve: &[(i32, i32)], range: (i32, i32), stop: Arc<AtomicBool>) {
    let mut current: Option<u32> = None;
    let mut no_temp = 0;
    let mut failures = 0;
    let mut since_set = 0u32;
    let fail = |why: String| {
        ERRORS.lock().unwrap_or_else(|e| e.into_inner()).push((gpu.to_string(), why));
    };
    while !stop.load(Ordering::Relaxed) {
        if !dev.asleep() {
            match dev.temp() {
                Some(t) => {
                    no_temp = 0;
                    let next = next_speed(current, speed_at(curve, t as f64), range);
                    // Set again now and then too, in case another program changed it.
                    if current != Some(next) || since_set >= 30 {
                        match dev.set(Some(next)) {
                            Ok(()) => {
                                current = Some(next);
                                failures = 0;
                                since_set = 0;
                            }
                            Err(e) => {
                                failures += 1;
                                if failures >= 3 {
                                    fail(format!("the driver refused the fan speed ({e}); fans are back on automatic"));
                                    break;
                                }
                            }
                        }
                    }
                }
                None => {
                    no_temp += 1;
                    if no_temp >= 5 {
                        fail("the GPU temperature could not be read; fans are back on automatic".into());
                        break;
                    }
                }
            }
        }
        since_set += 1;
        // One second, checking for stop often so exiting is quick.
        for _ in 0..10 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = dev.set(None);
    // Stopped by itself: take its own entry off the list (stop() already did otherwise).
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).retain(|j| !Arc::ptr_eq(&j.stop, &stop));
}

/// Stops the curve for `gpu` (fans back to automatic); true if one was running.
pub fn stop(gpu: &str) -> bool {
    let job = {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let i = jobs.iter().position(|j| j.gpu == gpu);
        i.map(|i| jobs.remove(i))
    };
    let Some(mut j) = job else { return false };
    j.stop.store(true, Ordering::Relaxed);
    if let Some(t) = j.thread.take() {
        let _ = t.join();
    }
    true
}

/// The curve running for `gpu`, if any.
pub fn running(gpu: &str) -> Option<Curve> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|j| j.gpu == gpu && !j.stop.load(Ordering::Relaxed)).map(|j| j.curve.clone())
}

/// Why the curve for `gpu` stopped by itself, if it did.
pub fn error(gpu: &str) -> Option<String> {
    ERRORS.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().find(|(g, _)| g == gpu).map(|(_, e)| e.clone())
}

/// Stops every curve (PC Info is exiting): all fans back to automatic.
pub fn stop_all() {
    let names: Vec<String> = match JOBS.try_lock() {
        Ok(j) => j.iter().map(|j| j.gpu.clone()).collect(),
        Err(_) => return,
    };
    for n in names {
        stop(&n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn curve_and_steps() {
        let c = vec![(30, 30), (60, 50), (80, 100)];
        assert_eq!(speed_at(&c, 20.0), 30.0);
        assert_eq!(speed_at(&c, 45.0), 40.0);
        assert_eq!(speed_at(&c, 70.0), 75.0);
        assert_eq!(speed_at(&c, 95.0), 100.0);
        assert_eq!(speed_at(&[], 50.0), 100.0);
        // Up at once, down 2 % a step, inside the driver's range.
        assert_eq!(next_speed(Some(40), 75.0, (30, 100)), 75);
        assert_eq!(next_speed(Some(75), 40.0, (30, 100)), 73);
        assert_eq!(next_speed(None, 10.0, (30, 100)), 30);
        assert_eq!(next_speed(Some(31), 10.0, (30, 100)), 30);
    }

    struct Fake {
        temp: Arc<AtomicU32>,
        set: Arc<Mutex<Vec<Option<u32>>>>,
        refuse: bool,
    }

    impl FanDevice for Fake {
        fn temp(&self) -> Option<u32> {
            let t = self.temp.load(Ordering::Relaxed);
            (t > 0).then_some(t)
        }
        fn set(&self, pct: Option<u32>) -> Result<(), String> {
            self.set.lock().unwrap().push(pct);
            if self.refuse && pct.is_some() { Err("not supported (3)".into()) } else { Ok(()) }
        }
    }

    /// Runs, follows the temperature, and always ends on automatic.
    #[test]
    fn runs_and_hands_back() {
        let temp = Arc::new(AtomicU32::new(70));
        let set = Arc::new(Mutex::new(Vec::new()));
        start("test-a", Box::new(Fake { temp: temp.clone(), set: set.clone(), refuse: false }), vec![(30, 30), (80, 100)], (30, 100));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(running("test-a").map(|c| c.len()), Some(2));
        assert!(stop("test-a"));
        assert!(running("test-a").is_none());
        let s = set.lock().unwrap().clone();
        assert_eq!(s.first(), Some(&Some(86)));
        assert_eq!(s.last(), Some(&None));

        // A driver that refuses: three tries, then automatic and a reason.
        let set = Arc::new(Mutex::new(Vec::new()));
        start("test-b", Box::new(Fake { temp, set: set.clone(), refuse: true }), vec![(30, 30)], (30, 100));
        std::thread::sleep(Duration::from_millis(3500));
        assert!(running("test-b").is_none());
        assert!(error("test-b").is_some_and(|e| e.contains("refused")));
        assert_eq!(set.lock().unwrap().last(), Some(&None));
    }
}
