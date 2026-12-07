//! Safe Rust side of the ADLX wrapper (native/adlx_shim.cpp).
//!
//! ADLX is AMD's official driver API. It is initialised once per process; the
//! wrapper serialises calls with a mutex, so any thread may call these functions.
//! Only [`tuning_apply`] and [`tuning_reset`] change anything; the rest reads.

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuMetrics {
    pub usage: f64,
    pub clock_mhz: f64,
    pub vram_clock_mhz: f64,
    pub temp_c: f64,
    pub hotspot_c: f64,
    pub mem_temp_c: f64,
    pub intake_c: f64,
    pub power_w: f64,
    pub board_power_w: f64,
    pub fan_rpm: f64,
    pub fan_duty: f64,
    pub vram_mb: f64,
    pub shared_mb: f64,
    pub voltage_mv: f64,
}

type KvCb = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char);

/// Mirror of `PcTuneSet` in the shim: what to write; `has_*` = 0 leaves a value alone.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TuneSet {
    pub has_max_freq: i32,
    pub max_freq: i32,
    pub has_min_freq: i32,
    pub min_freq: i32,
    pub has_voltage: i32,
    pub voltage: i32,
    pub has_power: i32,
    pub power: i32,
    pub has_tdc: i32,
    pub tdc: i32,
    pub has_vram_freq: i32,
    pub vram_freq: i32,
    pub has_vram_timing: i32,
    pub vram_timing: i32,
    pub fan_points: i32,
    pub fan_temp: [i32; 8],
    pub fan_speed: [i32; 8],
    pub has_zero_rpm: i32,
    pub zero_rpm: i32,
}

unsafe extern "C" {
    fn pc_adlx_init(err: *mut c_char, errlen: i32) -> i32;
    fn pc_adlx_gpu_count() -> i32;
    fn pc_adlx_gpu_info(idx: i32, cb: KvCb, ctx: *mut c_void);
    fn pc_adlx_version(out: *mut c_char, len: i32);
    fn pc_adlx_gpu_metrics(idx: i32, out: *mut GpuMetrics) -> i32;
    fn pc_adlx_tuning_caps(idx: i32, cb: KvCb, ctx: *mut c_void);
    fn pc_adlx_displays(cb: KvCb, ctx: *mut c_void);
    fn pc_adlx_tuning_reset(idx: i32, msg: *mut c_char, len: i32) -> i32;
    fn pc_adlx_tuning_apply(idx: i32, t: *const TuneSet, reset_first: i32, msg: *mut c_char, len: i32) -> i32;
}

fn result_of(f: impl FnOnce(*mut c_char, i32) -> i32) -> Result<(), String> {
    let mut buf = [0 as c_char; 512];
    let r = f(buf.as_mut_ptr(), buf.len() as i32);
    if r == 0 { Ok(()) } else { Err(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()) }
}

/// Factory settings for clocks, voltage, power, VRAM and fan. **Writes to the driver.**
pub fn tuning_reset(idx: usize) -> Result<(), String> {
    init()?;
    result_of(|m, l| unsafe { pc_adlx_tuning_reset(idx as i32, m, l) })
}

/// Writes manual tuning. The shim re-checks every value against the driver's ranges and
/// refuses the whole set if one is outside; on a failed write it resets to factory.
/// **Writes to the driver.**
pub fn tuning_apply(idx: usize, t: &TuneSet, reset_first: bool) -> Result<(), String> {
    init()?;
    result_of(|m, l| unsafe { pc_adlx_tuning_apply(idx as i32, t, reset_first as i32, m, l) })
}

/// (section, key, value) triples from the wrapper.
pub type Kv = Vec<(String, String, String)>;

unsafe extern "C" fn push_kv(ctx: *mut c_void, sec: *const c_char, key: *const c_char, val: *const c_char) {
    let out = unsafe { &mut *(ctx as *mut Kv) };
    let s = |p: *const c_char| if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() };
    out.push((s(sec), s(key), s(val)));
}

fn collect(f: impl FnOnce(KvCb, *mut c_void)) -> Kv {
    let mut out: Kv = Vec::new();
    f(push_kv, &mut out as *mut Kv as *mut c_void);
    out
}

/// Initialises ADLX once. Err explains why it is unavailable (no AMD GPU / driver).
pub fn init() -> Result<(), String> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        let _gfx = crate::win::gfx_lock();
        let mut buf = [0 as c_char; 256];
        let r = unsafe { pc_adlx_init(buf.as_mut_ptr(), buf.len() as i32) };
        if r == 0 {
            Ok(())
        } else {
            Err(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
        }
    })
    .clone()
}

/// The ADLX version in the AMD driver ("1.4.0.86"), if ADLX works and the driver says.
/// Functions newer than this are not called (see `adlx_at_least` in the shim).
pub fn version() -> Option<String> {
    init().ok()?;
    let mut buf = [0 as c_char; 64];
    unsafe { pc_adlx_version(buf.as_mut_ptr(), buf.len() as i32) };
    let v = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
    (!v.is_empty()).then_some(v)
}

pub fn gpu_count() -> usize {
    if init().is_err() {
        return 0;
    }
    unsafe { pc_adlx_gpu_count() }.max(0) as usize
}

pub fn gpu_info(idx: usize) -> Kv {
    collect(|cb, ctx| unsafe { pc_adlx_gpu_info(idx as i32, cb, ctx) })
}

pub fn metrics(idx: usize) -> Option<GpuMetrics> {
    let mut m = GpuMetrics::default();
    (unsafe { pc_adlx_gpu_metrics(idx as i32, &mut m) } == 0).then_some(m)
}

pub fn tuning_caps(idx: usize) -> Kv {
    collect(|cb, ctx| unsafe { pc_adlx_tuning_caps(idx as i32, cb, ctx) })
}

pub fn displays() -> Kv {
    if init().is_err() {
        return Vec::new();
    }
    collect(|cb, ctx| unsafe { pc_adlx_displays(cb, ctx) })
}

/// Looks up `key` in a section of a [`Kv`] list.
pub fn get<'a>(kv: &'a Kv, sec: &str, key: &str) -> Option<&'a str> {
    kv.iter().find(|(s, k, _)| s == sec && k == key).map(|(_, _, v)| v.as_str())
}

/// PCIe generation and lane count the AMD driver reports for the GPU's link to the board.
/// Windows cannot see that link on RDNA cards (it sits behind the card's own PCIe switch).
pub fn pcie_link(info: &Kv) -> Option<(u32, u32)> {
    let generation = get(info, "", "bus_type")?.strip_prefix("PCIe ")?.split('.').next()?.parse().ok()?;
    let lanes: u32 = get(info, "", "bus_lanes")?.parse().ok()?;
    (lanes > 0).then_some((generation, lanes))
}

/// Driver info of the AMD GPU with this PnP instance id.
pub fn gpu_by_pnp(instance_id: &str) -> Option<Kv> {
    init().ok()?;
    (0..gpu_count()).map(gpu_info).find(|kv| get(kv, "", "pnp").is_some_and(|p| p.eq_ignore_ascii_case(instance_id)))
}

/// "min|max|step" → (min, max, step)
pub fn parse_range(v: &str) -> Option<(i64, i64, i64)> {
    let mut it = v.split('|').map(|x| x.parse::<i64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}
