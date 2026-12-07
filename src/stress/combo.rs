//! Runs made of several tests at once (Power, Combined) and the no-load Monitoring run.

use super::cpu::{CpuSettings, DataSet, Load, Mode, Threads};
use super::gpu3d::{Gpu3dSettings, GpuLoad};
use super::linpack::LinpackSettings;
use super::{Part, Run};
use crate::collect::cpu::Topology;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum PowerCpu {
    /// The CPU test at its hottest: Extreme, small data set, steady, all threads.
    Burn,
    Linpack,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PowerSettings {
    pub cpu: PowerCpu,
    /// The 3D part (its load is always Steady here).
    pub gpu: Gpu3dSettings,
}

impl Default for PowerSettings {
    fn default() -> Self {
        PowerSettings { cpu: PowerCpu::Burn, gpu: Gpu3dSettings::default() }
    }
}

pub fn power_parts(s: &PowerSettings, topo: &Topology) -> Vec<Part> {
    let cpu = match s.cpu {
        PowerCpu::Burn => super::cpu::part("CPU", &CpuSettings { data: DataSet::Small, mode: Mode::Extreme, load: Load::Steady, threads: Threads::Auto, ..CpuSettings::cpu() }, topo),
        PowerCpu::Linpack => super::linpack::part(&LinpackSettings::default(), topo),
    };
    vec![cpu, super::gpu3d::part(&Gpu3dSettings { load: GpuLoad::Steady, ..s.gpu.clone() })]
}

/// No load: the run only watches the sensors and the limits.
pub fn monitor_part() -> Part {
    Part {
        name: "Monitoring".into(),
        workers: Vec::new(),
        body: Box::new(|run: &Run, _| {
            run.set_status("No load: watching the sensors and the limits");
            while !run.stopped() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum CpuChoice {
    None,
    Cpu,
    CpuRam,
    Linpack,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    High,
}

impl Priority {
    pub const ALL: [Priority; 4] = [Priority::Idle, Priority::BelowNormal, Priority::Normal, Priority::High];
    pub fn label(self) -> &'static str {
        match self {
            Priority::Idle => "Low",
            Priority::BelowNormal => "Below normal",
            Priority::Normal => "Normal",
            Priority::High => "High",
        }
    }
}

/// Sets this process's priority class (all its threads, the window included).
pub fn set_priority(p: Priority) {
    use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, SetPriorityClass};
    let class = match p {
        Priority::Idle => IDLE_PRIORITY_CLASS,
        Priority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        Priority::Normal => NORMAL_PRIORITY_CLASS,
        Priority::High => HIGH_PRIORITY_CLASS,
    };
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), class);
    }
}

/// Which tests a Combined run includes; each uses the settings of its own page.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CombinedSettings {
    pub cpu: CpuChoice,
    pub memory: bool,
    pub gpu3d: bool,
    pub vram: bool,
    pub storage: bool,
    pub priority: Priority,
}

impl Default for CombinedSettings {
    fn default() -> Self {
        CombinedSettings { cpu: CpuChoice::Cpu, memory: false, gpu3d: true, vram: false, storage: false, priority: Priority::Normal }
    }
}

impl CombinedSettings {
    pub fn is_empty(&self) -> bool {
        self.cpu == CpuChoice::None && !self.memory && !self.gpu3d && !self.vram && !self.storage
    }
}

/// The settings of every test page, for building a Combined run.
pub struct Pages<'a> {
    pub cpu: &'a CpuSettings,
    pub cpu_ram: &'a CpuSettings,
    pub linpack: &'a LinpackSettings,
    pub memory: &'a super::memory::MemSettings,
    pub gpu3d: &'a Gpu3dSettings,
    pub vram: &'a super::vram::VramSettings,
    pub storage: &'a super::storage::StorageSettings,
}

pub fn combined_parts(c: &CombinedSettings, p: &Pages, topo: &Topology) -> Vec<Part> {
    let mut parts = Vec::new();
    match c.cpu {
        CpuChoice::None => {}
        CpuChoice::Cpu => parts.push(super::cpu::part("CPU", p.cpu, topo)),
        CpuChoice::CpuRam => parts.push(super::cpu::part("CPU + RAM", p.cpu_ram, topo)),
        CpuChoice::Linpack => parts.push(super::linpack::part(p.linpack, topo)),
    }
    if c.memory {
        let mut m = p.memory.clone();
        // Linpack and CPU + RAM take a good share of the free RAM themselves; running out
        // of memory would end the program, so the memory test takes less next to them.
        if matches!(c.cpu, CpuChoice::CpuRam | CpuChoice::Linpack) {
            m.by_percent = true;
            m.percent = m.percent.min(35);
        }
        parts.push(super::memory::part(&m, topo));
    }
    if c.gpu3d {
        parts.push(super::gpu3d::part(p.gpu3d));
    }
    if c.vram {
        let mut v = p.vram.clone();
        // The 3D test needs some video memory too.
        if c.gpu3d && v.by_percent {
            v.percent = v.percent.min(60);
        }
        parts.push(super::vram::part(&v));
    }
    if c.storage {
        parts.push(super::storage::part(p.storage));
    }
    parts
}
