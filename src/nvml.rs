//! NVIDIA GPUs through NVML, the NVIDIA Management Library that ships with every NVIDIA
//! driver (`nvml.dll`). The functions are declared here from NVIDIA's public NVML API
//! reference and looked up when the DLL is loaded, the same way as PawnIO: nothing of
//! NVIDIA's is built into PC Info, and without an NVIDIA driver nothing happens.
//!
//! Everything here reads, except the three tuning setters (power limit, core and memory
//! clock offsets) that only the Tuning tab calls, after the user confirmed a preset
//! ([`crate::providers::nvidia_gpu`]'s tuner). NVML has no hotspot or memory temperature for
//! GeForce cards and no core voltage, so those stay empty on NVIDIA.
//!
//! Laptops with switchable graphics (Optimus) let the NVIDIA GPU sleep (PCI power state
//! D3) while nothing uses it, and any NVML call about the GPU wakes it up again. So the
//! power state is read first from Windows ([`crate::hw::power_state`]), which does not touch the GPU,
//! and NVML is started and asked only while the GPU is awake (D0).

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, LoadLibraryW};
use windows::core::{HSTRING, PCSTR};

type Ret = u32;
type Dev = *mut c_void;

const SUCCESS: Ret = 0;

/// `nvmlPciInfo_t` as `nvmlDeviceGetPciInfo_v3` fills it.
#[repr(C)]
struct PciInfo {
    bus_id_legacy: [c_char; 16],
    domain: u32,
    bus: u32,
    device: u32,
    /// (device id << 16) | vendor id
    pci_device_id: u32,
    pci_subsystem_id: u32,
    bus_id: [c_char; 32],
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

/// Every NVML function used, looked up by name; a missing one (older driver) is None and
/// its value is simply not shown.
macro_rules! api {
    ($($field:ident = $name:literal ($($arg:ty),*);)*) => {
        #[allow(dead_code)]
        struct Api { $($field: Option<unsafe extern "C" fn($($arg),*) -> Ret>,)* }
        impl Api {
            unsafe fn load(lib: HMODULE) -> Api {
                unsafe {
                    Api { $($field: GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr())).map(|f| std::mem::transmute(f)),)* }
                }
            }
        }
    };
}

api! {
    init = "nvmlInit_v2"();
    count = "nvmlDeviceGetCount_v2"(*mut u32);
    handle = "nvmlDeviceGetHandleByIndex_v2"(u32, *mut Dev);
    name = "nvmlDeviceGetName"(Dev, *mut c_char, u32);
    pci = "nvmlDeviceGetPciInfo_v3"(Dev, *mut PciInfo);
    temp = "nvmlDeviceGetTemperature"(Dev, u32, *mut u32);
    temp_threshold = "nvmlDeviceGetTemperatureThreshold"(Dev, u32, *mut u32);
    power = "nvmlDeviceGetPowerUsage"(Dev, *mut u32);
    power_limit = "nvmlDeviceGetEnforcedPowerLimit"(Dev, *mut u32);
    power_default = "nvmlDeviceGetPowerManagementDefaultLimit"(Dev, *mut u32);
    power_range = "nvmlDeviceGetPowerManagementLimitConstraints"(Dev, *mut u32, *mut u32);
    clock = "nvmlDeviceGetClockInfo"(Dev, u32, *mut u32);
    max_clock = "nvmlDeviceGetMaxClockInfo"(Dev, u32, *mut u32);
    fan = "nvmlDeviceGetFanSpeed"(Dev, *mut u32);
    util = "nvmlDeviceGetUtilizationRates"(Dev, *mut Utilization);
    memory = "nvmlDeviceGetMemoryInfo"(Dev, *mut Memory);
    // nvmlBAR1Memory_t has the same layout as nvmlMemory_t: total, free, used.
    bar1 = "nvmlDeviceGetBAR1MemoryInfo"(Dev, *mut Memory);
    pcie_gen = "nvmlDeviceGetCurrPcieLinkGeneration"(Dev, *mut u32);
    pcie_width = "nvmlDeviceGetCurrPcieLinkWidth"(Dev, *mut u32);
    pcie_max_gen = "nvmlDeviceGetMaxPcieLinkGeneration"(Dev, *mut u32);
    pcie_max_width = "nvmlDeviceGetMaxPcieLinkWidth"(Dev, *mut u32);
    vbios = "nvmlDeviceGetVbiosVersion"(Dev, *mut c_char, u32);
    driver = "nvmlSystemGetDriverVersion"(*mut c_char, u32);
    pstate = "nvmlDeviceGetPerformanceState"(Dev, *mut u32);
    reasons = "nvmlDeviceGetCurrentClocksThrottleReasons"(Dev, *mut u64);
    cuda = "nvmlDeviceGetCudaComputeCapability"(Dev, *mut i32, *mut i32);
    arch = "nvmlDeviceGetArchitecture"(Dev, *mut u32);
    bus_width = "nvmlDeviceGetMemoryBusWidth"(Dev, *mut u32);
    cores = "nvmlDeviceGetNumGpuCores"(Dev, *mut u32);
    // Tuning (the setters need administrator rights; none of it survives a restart).
    power_get = "nvmlDeviceGetPowerManagementLimit"(Dev, *mut u32);
    power_set = "nvmlDeviceSetPowerManagementLimit"(Dev, u32);
    gpc_offset = "nvmlDeviceGetGpcClkVfOffset"(Dev, *mut i32);
    gpc_range = "nvmlDeviceGetGpcClkMinMaxVfOffset"(Dev, *mut i32, *mut i32);
    gpc_set = "nvmlDeviceSetGpcClkVfOffset"(Dev, i32);
    mem_offset = "nvmlDeviceGetMemClkVfOffset"(Dev, *mut i32);
    mem_range = "nvmlDeviceGetMemClkMinMaxVfOffset"(Dev, *mut i32, *mut i32);
    mem_set = "nvmlDeviceSetMemClkVfOffset"(Dev, i32);
    // The newer pair (driver 555+): offset and its range per clock and performance state.
    offsets_get = "nvmlDeviceGetClockOffsets"(Dev, *mut ClockOffset);
    offsets_set = "nvmlDeviceSetClockOffsets"(Dev, *mut ClockOffset);
    // Highest core clock (Volta+): the GPU stays inside [min, max]. Reset = no limit.
    lock = "nvmlDeviceSetGpuLockedClocks"(Dev, u32, u32);
    unlock = "nvmlDeviceResetGpuLockedClocks"(Dev);
    mem_clocks = "nvmlDeviceGetSupportedMemoryClocks"(Dev, *mut u32, *mut u32);
    gfx_clocks = "nvmlDeviceGetSupportedGraphicsClocks"(Dev, u32, *mut u32, *mut u32);
    // Fans: speed in % per fan; "default" hands them back to the driver's automatic control.
    fans = "nvmlDeviceGetNumFans"(Dev, *mut u32);
    fan_range = "nvmlDeviceGetMinMaxFanSpeed"(Dev, *mut u32, *mut u32);
    fan_set = "nvmlDeviceSetFanSpeed_v2"(Dev, u32, u32);
    fan_auto = "nvmlDeviceSetDefaultFanSpeed_v2"(Dev, u32);
    fan_policy = "nvmlDeviceGetFanControlPolicy_v2"(Dev, u32, *mut u32);
}

/// `NVML_CLOCK_LIMIT_ID_RANGE_START`: as the lower bound of a locked range, "the lowest clock".
const CLOCK_LIMIT_RANGE_START: u32 = 0xFFFF_FF00;
/// `NVML_FAN_POLICY_MANUAL`
const FAN_POLICY_MANUAL: u32 = 1;

/// `nvmlClockOffset_v1_t`.
#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
struct ClockOffset {
    version: u32,
    clock: u32,
    pstate: u32,
    offset: i32,
    min: i32,
    max: i32,
}

impl ClockOffset {
    /// `nvmlClockOffset_v1`: NVML_STRUCT_VERSION(ClockOffset, 1), for P0 (full speed).
    fn new(clock: u32, offset: i32) -> ClockOffset {
        ClockOffset { version: size_of::<ClockOffset>() as u32 | (1 << 24), clock, pstate: 0, offset, ..Default::default() }
    }
}

/// What NVML lets you tune on one GPU, read fresh. None where the GPU, the driver or the
/// laptop's firmware does not allow it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TuneCaps {
    /// Power limit in mW: (min, max, default, current).
    pub power: Option<(u32, u32, u32, u32)>,
    /// Core clock offset in MHz: (min, max, current).
    pub core: Option<(i32, i32, i32)>,
    /// Memory clock offset in MHz: (min, max, current).
    pub mem: Option<(i32, i32, i32)>,
    /// Highest core clock in MHz: (lowest allowed, highest = no limit).
    pub clock_range: Option<(i32, i32)>,
    /// Fans: count and speed range in %.
    pub fans: Option<(u32, i32, i32)>,
    /// Some fan is under manual control now (by PC Info or another program).
    pub fans_manual: bool,
    /// The offsets go through the newer `nvmlDeviceGet/SetClockOffsets` (the older
    /// per-clock functions did not report a range).
    pub core_new_api: bool,
    pub mem_new_api: bool,
    /// Why a value is missing: what the driver answered, for the tab and hwtest.
    pub why: Vec<String>,
}

/// Clock domains of `nvmlDeviceGetClockInfo`.
const CLOCK_GRAPHICS: u32 = 0;
const CLOCK_MEM: u32 = 2;
/// `NVML_TEMPERATURE_GPU`
const TEMP_GPU: u32 = 0;
/// `NVML_TEMPERATURE_THRESHOLD_SHUTDOWN` / `_SLOWDOWN`
const THRESHOLD_SHUTDOWN: u32 = 0;
const THRESHOLD_SLOWDOWN: u32 = 1;

pub struct Nvml {
    api: Api,
    error_string: Option<unsafe extern "C" fn(Ret) -> *const c_char>,
}

/// One NVIDIA GPU as NVML sees it.
#[derive(Clone)]
pub struct Gpu {
    dev: Dev,
    pub name: String,
    /// PCI (domain, bus, device).
    pub bus: (u32, u32, u32),
    pub vendor_id: u32,
    pub device_id: u32,
}

// NVML device handles stay valid for the life of the process and NVML is thread-safe.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

/// Live values; None where the GPU or driver does not report one.
#[derive(Default, Debug, Clone)]
pub struct Metrics {
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub mem_clock_mhz: Option<f64>,
    pub usage_pct: Option<f64>,
    pub mem_usage_pct: Option<f64>,
    pub fan_pct: Option<f64>,
    pub vram_used: Option<f64>,
    pub vram_total: Option<f64>,
    pub pstate: Option<u32>,
    pub reasons: Option<u64>,
}

fn load_dll() -> Option<HMODULE> {
    unsafe {
        // Current drivers put nvml.dll in System32; older ones only in NVSMI.
        LoadLibraryExW(&HSTRING::from("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok().or_else(|| {
            let base = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
            LoadLibraryW(&HSTRING::from(format!(r"{base}\NVIDIA Corporation\NVSMI\nvml.dll"))).ok()
        })
    }
}

/// Whether the NVIDIA driver's nvml.dll is there (loads it, does not start NVML).
pub fn installed() -> bool {
    load_dll().is_some()
}

/// NVML, started on first use. **Starting NVML can wake a sleeping laptop GPU**: call this
/// only after [`crate::hw::power_state`] said the GPU is awake.
pub fn get() -> Result<&'static Nvml, String> {
    static NVML: OnceLock<Result<Nvml, String>> = OnceLock::new();
    NVML.get_or_init(|| {
        let lib = load_dll().ok_or("the NVIDIA driver's nvml.dll was not found")?;
        let api = unsafe { Api::load(lib) };
        let error_string = unsafe { GetProcAddress(lib, PCSTR(c"nvmlErrorString".as_ptr().cast())).map(|f| std::mem::transmute(f)) };
        let n = Nvml { api, error_string };
        let init = n.api.init.ok_or("nvml.dll has no nvmlInit_v2")?;
        let r = unsafe { init() };
        if r != SUCCESS {
            return Err(format!("NVML did not start: {}", n.error(r)));
        }
        Ok(n)
    })
    .as_ref()
    .map_err(|e| e.clone())
}

fn text(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().trim().to_string()
}

impl Nvml {
    fn error(&self, r: Ret) -> String {
        match self.error_string {
            Some(f) => {
                let p = unsafe { f(r) };
                if p.is_null() { format!("error {r}") } else { format!("{} (error {r})", unsafe { CStr::from_ptr(p) }.to_string_lossy()) }
            }
            None => format!("error {r}"),
        }
    }

    /// Calls an NVML getter with one output value; None when the function is missing or
    /// the GPU does not support it.
    fn one<T: Default>(&self, f: Option<unsafe extern "C" fn(Dev, *mut T) -> Ret>, d: Dev) -> Option<T> {
        let mut v = T::default();
        (unsafe { f?(d, &mut v) } == SUCCESS).then_some(v)
    }

    fn string(&self, f: Option<unsafe extern "C" fn(Dev, *mut c_char, u32) -> Ret>, d: Dev) -> Option<String> {
        let mut buf = [0 as c_char; 96];
        (unsafe { f?(d, buf.as_mut_ptr(), buf.len() as u32) } == SUCCESS).then(|| text(&buf)).filter(|s| !s.is_empty())
    }

    fn clock(&self, f: Option<unsafe extern "C" fn(Dev, u32, *mut u32) -> Ret>, d: Dev, domain: u32) -> Option<u32> {
        let mut v = 0;
        (unsafe { f?(d, domain, &mut v) } == SUCCESS).then_some(v)
    }

    pub fn gpus(&self) -> Vec<Gpu> {
        let mut n = 0u32;
        let Some(count) = self.api.count else { return Vec::new() };
        if unsafe { count(&mut n) } != SUCCESS {
            return Vec::new();
        }
        (0..n)
            .filter_map(|i| {
                let mut dev: Dev = std::ptr::null_mut();
                if unsafe { self.api.handle?(i, &mut dev) } != SUCCESS {
                    return None;
                }
                let mut pci = PciInfo { bus_id_legacy: [0; 16], domain: 0, bus: 0, device: 0, pci_device_id: 0, pci_subsystem_id: 0, bus_id: [0; 32] };
                let ok = self.api.pci.is_some_and(|f| unsafe { f(dev, &mut pci) } == SUCCESS);
                Some(Gpu {
                    dev,
                    name: self.string(self.api.name, dev).unwrap_or_else(|| "NVIDIA GPU".into()),
                    bus: if ok { (pci.domain, pci.bus, pci.device) } else { (0, u32::MAX, 0) },
                    vendor_id: pci.pci_device_id & 0xFFFF,
                    device_id: pci.pci_device_id >> 16,
                })
            })
            .collect()
    }

    pub fn metrics(&self, g: &Gpu) -> Metrics {
        let d = g.dev;
        let a = &self.api;
        let mut m = Metrics::default();
        let mut t = 0u32;
        if a.temp.is_some_and(|f| unsafe { f(d, TEMP_GPU, &mut t) } == SUCCESS) {
            m.temp_c = Some(t as f64);
        }
        m.power_w = self.one(a.power, d).map(|mw: u32| mw as f64 / 1000.0);
        m.power_limit_w = self.one(a.power_limit, d).map(|mw: u32| mw as f64 / 1000.0);
        m.clock_mhz = self.clock(a.clock, d, CLOCK_GRAPHICS).map(f64::from);
        m.mem_clock_mhz = self.clock(a.clock, d, CLOCK_MEM).map(f64::from);
        if let Some(u) = self.one(a.util, d) {
            m.usage_pct = Some(u.gpu as f64);
            m.mem_usage_pct = Some(u.memory as f64);
        }
        m.fan_pct = self.one(a.fan, d).map(f64::from);
        if let Some(mem) = self.one(a.memory, d) {
            m.vram_used = Some(mem.used as f64);
            m.vram_total = Some(mem.total as f64);
        }
        m.pstate = self.one(a.pstate, d).filter(|p: &u32| *p <= 15);
        m.reasons = self.one(a.reasons, d);
        m
    }

    /// Fixed facts about the GPU for the GPU tab: (label, value).
    pub fn details(&self, g: &Gpu) -> Vec<(String, String)> {
        let d = g.dev;
        let a = &self.api;
        let mut out: Vec<(String, String)> = Vec::new();
        let mut put = |k: &str, v: Option<String>| {
            if let Some(v) = v {
                out.push((k.to_string(), v));
            }
        };
        let mut drv = [0 as c_char; 80];
        put("NVIDIA driver", a.driver.and_then(|f| (unsafe { f(drv.as_mut_ptr(), drv.len() as u32) } == SUCCESS).then(|| text(&drv))));
        put("Video BIOS", self.string(a.vbios, d));
        let arch = self.one(a.arch, d).and_then(architecture);
        let mut major = 0i32;
        let mut minor = 0i32;
        let cc = a.cuda.and_then(|f| (unsafe { f(d, &mut major, &mut minor) } == SUCCESS).then(|| format!("{major}.{minor}")));
        put(
            "Architecture",
            match (arch, cc) {
                (Some(a), Some(c)) => Some(format!("{a} (CUDA compute capability {c})")),
                (Some(a), None) => Some(a.to_string()),
                (None, Some(c)) => Some(format!("CUDA compute capability {c}")),
                _ => None,
            },
        );
        put("CUDA cores", self.one(a.cores, d).filter(|c: &u32| *c > 0).map(|c| c.to_string()));
        put("Memory bus", self.one(a.bus_width, d).filter(|w: &u32| *w > 0).map(|w| format!("{w}-bit")));
        put("Video memory (NVML)", self.one(a.memory, d).map(|m: Memory| crate::model::fmt_bytes(m.total)));
        put(
            "BAR1 (CPU window into VRAM)",
            self.one(a.bar1, d).filter(|b: &Memory| b.total > 0).map(|b: Memory| {
                let mut t = crate::model::fmt_bytes(b.total);
                t += if b.total > 256 << 20 { ": Resizable BAR on" } else { ": Resizable BAR off" };
                t
            }),
        );
        put("Max core clock", self.clock(a.max_clock, d, CLOCK_GRAPHICS).filter(|c| *c > 0).map(|c| format!("{c} MHz")));
        put("Max memory clock", self.clock(a.max_clock, d, CLOCK_MEM).filter(|c| *c > 0).map(|c| format!("{c} MHz")));
        let limit = self.one(a.power_limit, d).map(|mw: u32| mw / 1000);
        let default = self.one(a.power_default, d).map(|mw: u32| mw / 1000);
        let (mut lo, mut hi) = (0u32, 0u32);
        let range = a.power_range.and_then(|f| (unsafe { f(d, &mut lo, &mut hi) } == SUCCESS && hi > 0).then(|| (lo / 1000, hi / 1000)));
        put(
            "Power limit",
            limit.map(|l| {
                let mut s = format!("{l} W");
                if let Some(df) = default.filter(|df| *df != l) {
                    s += &format!(" (default {df} W)");
                }
                if let Some((lo, hi)) = range.filter(|(lo, hi)| lo != hi) {
                    s += &format!(", adjustable {lo}–{hi} W");
                }
                s
            }),
        );
        let threshold = |kind: u32| {
            let mut t = 0u32;
            a.temp_threshold.and_then(|f| (unsafe { f(d, kind, &mut t) } == SUCCESS && t > 0).then_some(t))
        };
        put("Slows down at", threshold(THRESHOLD_SLOWDOWN).map(|t| format!("{t} °C")));
        put("Shuts down at", threshold(THRESHOLD_SHUTDOWN).map(|t| format!("{t} °C")));
        let link = |g: Option<u32>, w: Option<u32>| match (g, w) {
            (Some(g), Some(w)) if g > 0 && w > 0 => Some(format!("PCIe {g}.0 x{w}")),
            _ => None,
        };
        put("PCIe link (NVML)", link(self.one(a.pcie_gen, d), self.one(a.pcie_width, d)));
        put("PCIe link max (NVML)", link(self.one(a.pcie_max_gen, d), self.one(a.pcie_max_width, d)));
        out
    }
}

impl Nvml {
    pub fn tune_caps(&self, g: &Gpu) -> TuneCaps {
        let d = g.dev;
        let a = &self.api;
        let mut why = Vec::new();
        // Older functions: range, current, setter present. Each failure noted with the code.
        let mut old = |what: &str,
                       rf: Option<unsafe extern "C" fn(Dev, *mut i32, *mut i32) -> Ret>,
                       cur: Option<unsafe extern "C" fn(Dev, *mut i32) -> Ret>,
                       set: bool|
         -> Option<(i32, i32, i32)> {
            let Some(rf) = rf else {
                why.push(format!("{what} range: missing in this driver"));
                return None;
            };
            let (mut lo, mut hi) = (0i32, 0i32);
            let r = unsafe { rf(d, &mut lo, &mut hi) };
            if r != SUCCESS || hi <= lo {
                why.push(format!("{what} range: {} ({lo}..{hi})", self.code(r)));
                return None;
            }
            if !set {
                why.push(format!("{what}: setter missing"));
                return None;
            }
            let mut c = 0i32;
            let r = cur.map_or(Ret::MAX, |f| unsafe { f(d, &mut c) });
            if r != SUCCESS {
                why.push(format!("{what} now: {}", self.code(r)));
                return None;
            }
            Some((lo, hi, c))
        };
        let core_old = old("core offset", a.gpc_range, a.gpc_offset, a.gpc_set.is_some());
        let mem_old = old("memory offset", a.mem_range, a.mem_offset, a.mem_set.is_some());
        // Newer function: one call gives the offset and its range.
        let mut new = |what: &str, clock: u32| -> Option<(i32, i32, i32)> {
            let f = a.offsets_get?;
            a.offsets_set?;
            let mut o = ClockOffset::new(clock, 0);
            let r = unsafe { f(d, &mut o) };
            if r != SUCCESS || o.max <= o.min {
                why.push(format!("{what} (ClockOffsets): {} ({}..{})", self.code(r), o.min, o.max));
                return None;
            }
            Some((o.min, o.max, o.offset))
        };
        let core_new = if core_old.is_none() { new("core offset", CLOCK_GRAPHICS) } else { None };
        let mem_new = if mem_old.is_none() { new("memory offset", CLOCK_MEM) } else { None };
        let (mut lo, mut hi) = (0u32, 0u32);
        let constraints = a.power_range.and_then(|f| (unsafe { f(d, &mut lo, &mut hi) } == SUCCESS && hi > lo).then_some((lo, hi)));
        let power = match (constraints, self.one(a.power_default, d), self.one(a.power_get, d), a.power_set.is_some()) {
            (Some((lo, hi)), Some(def), Some(cur), true) if def > 0 => Some((lo, hi, def, cur)),
            _ => None,
        };
        if let Some((_, hi, def, _)) = power
            && hi <= def
        {
            why.push(format!("power limit: the card's maximum is its default ({} W), it can only be lowered", def / 1000));
        }
        // Highest core clock: from the lowest clock the GPU offers up to its top clock.
        let top = self.clock(a.max_clock, d, CLOCK_GRAPHICS).filter(|c| *c > 0);
        let clock_range = match (top, a.lock.is_some() && a.unlock.is_some()) {
            (Some(top), true) => Some((self.lowest_clock(d).unwrap_or(300).min(top) as i32, top as i32)),
            (None, true) => {
                why.push("max core clock: the driver does not report the top clock".into());
                None
            }
            _ => {
                why.push("max core clock: missing in this driver".into());
                None
            }
        };
        let fans = match (self.one(a.fans, d), a.fan_set.is_some() && a.fan_auto.is_some()) {
            (Some(n), true) if n > 0 => {
                let (mut lo, mut hi) = (0u32, 0u32);
                let r = a.fan_range.map_or(Ret::MAX, |f| unsafe { f(d, &mut lo, &mut hi) });
                if r == SUCCESS && hi > lo && hi <= 100 {
                    Some((n, lo as i32, hi as i32))
                } else {
                    // Speeds the driver did not bound: 30–100 %, never below what keeps air moving.
                    why.push(format!("fan speed range: {}, using 30–100 %", self.code(r)));
                    Some((n, 30, 100))
                }
            }
            (Some(_), true) => {
                why.push("fans: none the driver controls".into());
                None
            }
            (None, _) => {
                why.push("fans: count not reported".into());
                None
            }
            _ => {
                why.push("fans: setters missing in this driver".into());
                None
            }
        };
        let fans_manual = fans.is_some_and(|(n, _, _)| {
            (0..n).any(|i| {
                let mut p = 0u32;
                a.fan_policy.is_some_and(|f| unsafe { f(d, i, &mut p) } == SUCCESS && p == FAN_POLICY_MANUAL)
            })
        });
        TuneCaps {
            power,
            clock_range,
            fans,
            fans_manual,
            core: core_old.or(core_new),
            mem: mem_old.or(mem_new),
            core_new_api: core_new.is_some(),
            mem_new_api: mem_new.is_some(),
            why,
        }
    }

    fn check(&self, what: &str, r: Ret) -> Result<(), String> {
        match r {
            SUCCESS => Ok(()),
            4 => Err(format!("{what}: no permission (PC Info has to run as administrator)")),
            3 => Err(format!("{what}: not supported on this GPU or driver")),
            r => Err(format!("{what}: {}", self.error(r))),
        }
    }

    /// Sets the power limit (mW, within [`TuneCaps::power`]).
    pub fn set_power_limit(&self, g: &Gpu, mw: u32) -> Result<(), String> {
        let f = self.api.power_set.ok_or("power limit: missing in this driver's NVML")?;
        self.check("power limit", unsafe { f(g.dev, mw) })
    }

    /// The lowest core clock the GPU offers (at its lowest memory clock's list).
    fn lowest_clock(&self, d: Dev) -> Option<u32> {
        let list = |f: &dyn Fn(*mut u32, *mut u32) -> Ret| -> Vec<u32> {
            let mut buf = [0u32; 256];
            let mut n = buf.len() as u32;
            if f(&mut n, buf.as_mut_ptr()) != SUCCESS {
                return Vec::new();
            }
            buf[..(n as usize).min(buf.len())].to_vec()
        };
        let (mf, gf) = (self.api.mem_clocks?, self.api.gfx_clocks?);
        let mems = list(&|n, b| unsafe { mf(d, n, b) });
        let mem = *mems.iter().max()?;
        list(&|n, b| unsafe { gf(d, mem, n, b) }).into_iter().filter(|c| *c > 0).min()
    }

    /// Keeps the core clock inside (lowest, highest) MHz; None takes the limit away. A
    /// driver that refuses the lowest clock as the lower bound gets "lowest of the range".
    pub fn set_max_clock(&self, g: &Gpu, range: Option<(u32, u32)>) -> Result<(), String> {
        match range {
            Some((lo, hi)) => {
                let f = self.api.lock.ok_or("max core clock: missing in this driver's NVML")?;
                let r = unsafe { f(g.dev, lo, hi) };
                if r == 2 {
                    // NVML_ERROR_INVALID_ARGUMENT
                    return self.check("max core clock", unsafe { f(g.dev, CLOCK_LIMIT_RANGE_START, hi) });
                }
                self.check("max core clock", r)
            }
            None => {
                let f = self.api.unlock.ok_or("max core clock: missing in this driver's NVML")?;
                self.check("max core clock reset", unsafe { f(g.dev) })
            }
        }
    }

    /// Sets every fan to `pct`; None hands them back to the driver's automatic control.
    pub fn set_fans(&self, g: &Gpu, count: u32, pct: Option<u32>) -> Result<(), String> {
        for i in 0..count {
            match pct {
                Some(p) => {
                    let f = self.api.fan_set.ok_or("fan speed: missing in this driver's NVML")?;
                    self.check("fan speed", unsafe { f(g.dev, i, p) })?;
                }
                None => {
                    let f = self.api.fan_auto.ok_or("automatic fans: missing in this driver's NVML")?;
                    self.check("automatic fans", unsafe { f(g.dev, i) })?;
                }
            }
        }
        Ok(())
    }

    /// GPU temperature in °C.
    pub fn temp(&self, g: &Gpu) -> Option<u32> {
        let mut t = 0u32;
        self.api.temp.is_some_and(|f| unsafe { f(g.dev, TEMP_GPU, &mut t) } == SUCCESS).then_some(t)
    }

    /// What NVML answered, in words with the code.
    fn code(&self, r: Ret) -> String {
        match r {
            SUCCESS => "OK".into(),
            Ret::MAX => "missing".into(),
            3 => "not supported (3)".into(),
            4 => "no permission (4)".into(),
            r => format!("{} ({r})", self.error(r)),
        }
    }

    /// Through `nvmlDeviceSetClockOffsets` (P0).
    fn set_offset_new(&self, g: &Gpu, what: &str, clock: u32, mhz: i32) -> Result<(), String> {
        let f = self.api.offsets_set.ok_or_else(|| format!("{what}: missing in this driver's NVML"))?;
        let mut o = ClockOffset::new(clock, mhz);
        self.check(what, unsafe { f(g.dev, &mut o) })
    }

    pub fn set_core_offset(&self, g: &Gpu, mhz: i32, new_api: bool) -> Result<(), String> {
        if new_api {
            return self.set_offset_new(g, "core clock offset", CLOCK_GRAPHICS, mhz);
        }
        let f = self.api.gpc_set.ok_or("core clock offset: missing in this driver's NVML")?;
        self.check("core clock offset", unsafe { f(g.dev, mhz) })
    }

    pub fn set_mem_offset(&self, g: &Gpu, mhz: i32, new_api: bool) -> Result<(), String> {
        if new_api {
            return self.set_offset_new(g, "memory clock offset", CLOCK_MEM, mhz);
        }
        let f = self.api.mem_set.ok_or("memory clock offset: missing in this driver's NVML")?;
        self.check("memory clock offset", unsafe { f(g.dev, mhz) })
    }
}

pub fn architecture(a: u32) -> Option<&'static str> {
    Some(match a {
        2 => "Kepler",
        3 => "Maxwell",
        4 => "Pascal",
        5 => "Volta",
        6 => "Turing",
        7 => "Ampere",
        8 => "Ada Lovelace",
        9 => "Hopper",
        10 => "Blackwell",
        _ => return None,
    })
}

/// Why the GPU runs below its top clock right now, from the "clocks event reasons" bits.
pub fn reasons_text(bits: u64) -> String {
    const NAMES: [(u64, &str); 8] = [
        (0x1, "idle"),
        (0x2, "application clock setting"),
        (0x4, "power limit"),
        (0x8, "hardware slowdown"),
        (0x20, "temperature (driver)"),
        (0x40, "temperature (hardware)"),
        (0x80, "power brake (hardware)"),
        (0x100, "display clock setting"),
    ];
    let list: Vec<&str> = NAMES.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect();
    if list.is_empty() { "nothing (full speed allowed)".into() } else { list.join(", ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons() {
        assert_eq!(reasons_text(0), "nothing (full speed allowed)");
        assert_eq!(reasons_text(0x1), "idle");
        assert_eq!(reasons_text(0x4 | 0x20), "power limit, temperature (driver)");
    }

    #[test]
    fn pci_info_layout() {
        // nvmlPciInfo_t: 16-byte legacy bus id, five u32, 32-byte bus id.
        assert_eq!(size_of::<PciInfo>(), 16 + 5 * 4 + 32);
        assert_eq!(ClockOffset::new(0, 0).version, 24 | (1 << 24));
        assert_eq!(std::mem::offset_of!(PciInfo, pci_device_id), 16 + 12);
    }
}
