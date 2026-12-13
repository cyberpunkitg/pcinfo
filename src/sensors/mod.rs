//! Live sensors: a background sampler fills a shared [`Store`] the UI reads.
//!
//! Every data source implements [`Source`]: Windows performance counters, drive
//! temperatures, memory status, AMD GPUs (ADLX), NVIDIA GPUs (NVML), AMD CPUs (PawnIO,
//! SMU table). All GPU sources use the same sensor names, `gpu.<adapter name>.<key>`.

pub mod alerts;
pub mod csvlog;
pub mod intel;
mod nvidia;
mod pdh;
pub mod limiter;
pub mod ping;
pub mod records;
pub mod smu;
pub mod spd;
pub mod superio;
pub mod wifi;
mod sources;

pub(crate) use nvidia::NvidiaSource;
pub(crate) use sources::{AdlxSource, AmdCpuSource, background};

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HISTORY_SECS: f64 = 600.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Unit {
    Percent,
    MHz,
    Celsius,
    Bytes,
    BytesPerSec,
    Watt,
    Rpm,
    Millivolt,
    Volt,
    Ampere,
    Microsecond,
    Millisecond,
    Dbm,
    Mbps,
}

impl Unit {
    pub fn label(self) -> &'static str {
        match self {
            Unit::Percent => "%",
            Unit::MHz => "MHz",
            Unit::Celsius => "°C",
            Unit::Bytes => "Memory",
            Unit::BytesPerSec => "Throughput",
            Unit::Watt => "W",
            Unit::Rpm => "RPM",
            Unit::Millivolt => "mV",
            Unit::Volt => "V",
            Unit::Ampere => "A",
            Unit::Microsecond => "µs",
            Unit::Millisecond => "ms",
            Unit::Dbm => "dBm",
            Unit::Mbps => "Mbit/s",
        }
    }

    pub fn format(self, v: f64) -> String {
        match self {
            Unit::Percent => format!("{v:.1} %"),
            Unit::MHz => format!("{v:.0} MHz"),
            Unit::Celsius => format!("{v:.1} °C"),
            Unit::Bytes => crate::model::fmt_bytes(v.max(0.0) as u64),
            Unit::BytesPerSec => format!("{}/s", crate::model::fmt_bytes(v.max(0.0) as u64)),
            Unit::Watt => format!("{v:.1} W"),
            Unit::Rpm => format!("{v:.0} RPM"),
            Unit::Millivolt => format!("{v:.0} mV"),
            Unit::Volt => format!("{v:.3} V"),
            Unit::Ampere => format!("{v:.1} A"),
            Unit::Microsecond => format!("{v:.0} µs"),
            Unit::Millisecond => format!("{v:.1} ms"),
            Unit::Dbm => format!("{v:.0} dBm"),
            Unit::Mbps => format!("{v:.0} Mbit/s"),
        }
    }
}

/// One reading produced by a source during a sample.
#[derive(Clone)]
pub struct Reading {
    pub id: String,
    pub group: String,
    pub name: String,
    pub unit: Unit,
    pub value: f64,
}

pub trait Source {
    fn sample(&mut self, out: &mut Vec<Reading>);
}

#[derive(Clone)]
pub struct Sensor {
    pub id: String,
    pub group: String,
    pub name: String,
    pub unit: Unit,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    sum: f64,
    n: u64,
    /// (seconds since start, value)
    pub history: VecDeque<[f64; 2]>,
    /// Time of the last reading, to drop sensors that disappear.
    pub last_t: f64,
}

impl Sensor {
    pub fn avg(&self) -> f64 {
        if self.n == 0 { 0.0 } else { self.sum / self.n as f64 }
    }

    /// A sensor with one reading, for tests elsewhere in the crate.
    #[cfg(test)]
    pub fn one(id: &str, unit: Unit, value: f64) -> Sensor {
        Sensor { id: id.into(), group: String::new(), name: id.into(), unit, value, min: value, max: value, sum: value, n: 1, history: VecDeque::new(), last_t: 0.0 }
    }
}

pub struct Store {
    pub sensors: Vec<Sensor>,
    index: HashMap<String, usize>,
    pub t0: Instant,
    pub interval: Duration,
    /// Notes about data that is not available, shown above the table.
    pub notes: Vec<String>,
    /// Copy of `sensors` made after each sample. The UI takes this (an `Arc` clone) every
    /// frame instead of copying ten minutes of history per sensor.
    pub snapshot: Arc<Vec<Sensor>>,
    /// Time of the latest sample. Charts end there, so they move one step per sample and do
    /// not creep with every mouse move in between.
    pub last_sample: f64,
}

impl Store {
    fn new() -> Self {
        Store {
            sensors: Vec::new(),
            index: HashMap::new(),
            t0: Instant::now(),
            interval: Duration::from_millis(1000),
            notes: Vec::new(),
            snapshot: Arc::new(Vec::new()),
            last_sample: 0.0,
        }
    }

    pub fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn push(&mut self, r: Reading, t: f64) {
        if !r.value.is_finite() {
            return;
        }
        let i = match self.index.get(&r.id) {
            Some(&i) => i,
            None => {
                self.sensors.push(Sensor {
                    id: r.id.clone(),
                    group: r.group,
                    name: r.name,
                    unit: r.unit,
                    value: r.value,
                    min: r.value,
                    max: r.value,
                    sum: 0.0,
                    n: 0,
                    history: VecDeque::new(),
                    last_t: t,
                });
                self.index.insert(r.id, self.sensors.len() - 1);
                self.sensors.len() - 1
            }
        };
        let s = &mut self.sensors[i];
        s.value = r.value;
        s.min = s.min.min(r.value);
        s.max = s.max.max(r.value);
        s.sum += r.value;
        s.n += 1;
        s.last_t = t;
        s.history.push_back([t, r.value]);
        while s.history.front().is_some_and(|p| t - p[0] > HISTORY_SECS) {
            s.history.pop_front();
        }
    }

    pub fn reset_stats(&mut self) {
        for s in &mut self.sensors {
            s.min = s.value;
            s.max = s.value;
            s.sum = 0.0;
            s.n = 0;
        }
        self.snapshot = Arc::new(self.sensors.clone());
    }

}

pub type Shared = Arc<Mutex<Store>>;

/// Starts the sampler thread. `on_sample` is called after each sample (UI repaint).
pub fn start(on_sample: impl Fn() + Send + 'static) -> Shared {
    let store = Arc::new(Mutex::new(Store::new()));
    let shared = store.clone();
    std::thread::Builder::new()
        .name("sensors".into())
        .spawn(move || {
            let (mut sources, notes) = sources::create();
            shared.lock().unwrap().notes = notes;
            let mut buf = Vec::new();
            loop {
                let started = Instant::now();
                buf.clear();
                for s in sources.iter_mut() {
                    s.sample(&mut buf);
                }
                let interval = {
                    let mut st = shared.lock().unwrap();
                    let t = st.now();
                    for r in buf.drain(..) {
                        st.push(r, t);
                    }
                    st.last_sample = t;
                    st.snapshot = Arc::new(st.sensors.clone());
                    csvlog::sample(&st.sensors);
                    alerts::check(&st.sensors, t);
                    records::sample(&st.sensors);
                    st.interval
                };
                on_sample();
                std::thread::sleep(interval.saturating_sub(started.elapsed()));
            }
        })
        .expect("spawn sensor thread");
    store
}
