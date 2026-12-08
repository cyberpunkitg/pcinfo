//! DPC and ISR execution times, the way LatencyMon measures them: Windows' kernel event
//! tracing logs every deferred procedure call and interrupt service routine with its start
//! time ("InitialTime") and the routine's address; the event's own timestamp is the end. A
//! driver whose DPCs or ISRs run long (hundreds of µs) delays everything else on that CPU:
//! audio crackles, the mouse stutters, frames hitch.
//!
//! Event layout from Microsoft's documentation (PerfInfo class
//! {ce1dbfb4-137e-4da6-87b0-3f59aa102cbc}): opcodes 66 threaded DPC, 68 DPC, 69 timer DPC,
//! 67 ISR; payload InitialTime (WmiTime, 8 bytes), Routine (pointer). Enabled by
//! EVENT_TRACE_FLAG_DPC and EVENT_TRACE_FLAG_INTERRUPT in a private system-logger session
//! (Windows 8+). Needs administrator rights. Runs only while the user turns it on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::{GUID, PCWSTR, PWSTR};

const PERF_INFO: GUID = GUID::from_u128(0xce1dbfb4_137e_4da6_87b0_3f59aa102cbc);
/// Our own session id (a system-logger session needs one of its own).
const SESSION_GUID: GUID = GUID::from_u128(0x6f1c2a4e_3b7d_4c55_9a0e_5c1d2b7e8f31);
const SESSION: &str = "PC Info DPC latency";
const EVENT_HEADER_FLAG_64_BIT_HEADER: u16 = 0x0040;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Dpc,
    Isr,
}

#[derive(Clone, Copy, Debug, Default)]
struct Agg {
    count: u64,
    total_ticks: u64,
    max_ticks: u64,
}

#[derive(Default)]
struct Data {
    /// (kind, routine address) → totals since the start.
    routines: HashMap<(Kind, u64), Agg>,
    /// Longest of each kind since the last sensor sample.
    window_max: [u64; 2],
    window_count: [u64; 2],
}

fn data() -> &'static Mutex<Data> {
    static D: OnceLock<Mutex<Data>> = OnceLock::new();
    D.get_or_init(Default::default)
}

static RUNNING: AtomicBool = AtomicBool::new(false);

fn qpc_freq() -> f64 {
    static F: OnceLock<f64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = windows::Win32::System::Performance::QueryPerformanceFrequency(&mut f);
        }
        f.max(1) as f64
    })
}

fn us(ticks: u64) -> f64 {
    ticks as f64 / qpc_freq() * 1e6
}

/// (InitialTime, Routine) from an event's payload.
fn parse(payload: &[u8], ptr64: bool) -> Option<(u64, u64)> {
    let initial = u64::from_le_bytes(payload.get(0..8)?.try_into().ok()?);
    let routine = if ptr64 {
        u64::from_le_bytes(payload.get(8..16)?.try_into().ok()?)
    } else {
        u32::from_le_bytes(payload.get(8..12)?.try_into().ok()?) as u64
    };
    Some((initial, routine))
}

fn kind_of(opcode: u8) -> Option<Kind> {
    match opcode {
        66 | 68 | 69 => Some(Kind::Dpc),
        67 => Some(Kind::Isr),
        _ => None,
    }
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let Some(r) = (unsafe { rec.as_ref() }) else { return };
    let h = &r.EventHeader;
    if h.ProviderId != PERF_INFO {
        return;
    }
    let Some(kind) = kind_of(h.EventDescriptor.Opcode) else { return };
    if r.UserData.is_null() {
        return;
    }
    let payload = unsafe { std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize) };
    let Some((initial, routine)) = parse(payload, h.Flags & EVENT_HEADER_FLAG_64_BIT_HEADER != 0) else { return };
    let end = h.TimeStamp as u64;
    // A start after the end or over a second long is not a real measurement.
    if initial == 0 || end < initial || us(end - initial) > 1e6 {
        return;
    }
    let ticks = end - initial;
    let mut d = data().lock().unwrap_or_else(|e| e.into_inner());
    let a = d.routines.entry((kind, routine)).or_default();
    a.count += 1;
    a.total_ticks += ticks;
    a.max_ticks = a.max_ticks.max(ticks);
    let i = kind as usize;
    d.window_max[i] = d.window_max[i].max(ticks);
    d.window_count[i] += 1;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn properties() -> Vec<u8> {
    let size = size_of::<EVENT_TRACE_PROPERTIES>() + (SESSION.len() + 1) * 2;
    let mut buf = vec![0u8; size];
    let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    unsafe {
        (*p).Wnode.BufferSize = size as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).Wnode.Guid = SESSION_GUID;
        // Timestamps (and InitialTime) in QueryPerformanceCounter ticks.
        (*p).Wnode.ClientContext = 1;
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        (*p).EnableFlags = EVENT_TRACE_FLAG_DPC | EVENT_TRACE_FLAG_INTERRUPT;
        // DPCs come by the thousand per second: room enough not to lose them.
        (*p).BufferSize = 256;
        (*p).MinimumBuffers = 32;
        (*p).MaximumBuffers = 128;
        (*p).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

fn check(r: WIN32_ERROR, what: &str) -> Result<(), String> {
    match r.0 {
        0 => Ok(()),
        5 => Err(format!("{what}: access denied (PC Info has to run as administrator)")),
        e => Err(format!("{what}: error {e}")),
    }
}

fn stop_session() {
    let mut p = properties();
    let name = wide(SESSION);
    unsafe {
        let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), PCWSTR(name.as_ptr()), p.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP);
    }
}

/// Starts measuring (does nothing if it already runs). Clears earlier totals.
pub fn start() -> Result<(), String> {
    if RUNNING.load(Ordering::Relaxed) {
        return Ok(());
    }
    *data().lock().unwrap_or_else(|e| e.into_inner()) = Data::default();
    let name = wide(SESSION);
    let mut props = properties();
    let mut session = CONTROLTRACE_HANDLE::default();
    let mut r = unsafe { StartTraceW(&mut session, PCWSTR(name.as_ptr()), props.as_mut_ptr() as *mut _) };
    if r == ERROR_ALREADY_EXISTS {
        stop_session();
        props = properties();
        r = unsafe { StartTraceW(&mut session, PCWSTR(name.as_ptr()), props.as_mut_ptr() as *mut _) };
    }
    check(r, "starting the kernel trace")?;
    let mut name_buf = wide(SESSION);
    let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(name_buf.as_mut_ptr()), ..Default::default() };
    log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    log.Anonymous2.EventRecordCallback = Some(on_event);
    let trace = unsafe { OpenTraceW(&mut log) };
    if trace.Value == u64::MAX {
        stop_session();
        return Err("opening the kernel trace failed".into());
    }
    let _ = qpc_freq();
    RUNNING.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("latency-etw".into()).spawn(move || unsafe {
        // Blocks, calling on_event, until the session stops.
        let _ = ProcessTrace(&[trace], None, None);
        let _ = CloseTrace(trace);
        RUNNING.store(false, Ordering::Relaxed);
    });
    if spawned.is_err() {
        stop_session();
        RUNNING.store(false, Ordering::Relaxed);
        return Err("could not start the trace thread".into());
    }
    Ok(())
}

/// Stops measuring; the totals stay readable.
pub fn stop() {
    if RUNNING.load(Ordering::Relaxed) {
        stop_session();
    }
}

pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Longest DPC and ISR in µs since the last call (None: none ran), for the sensors.
pub fn take_window() -> (Option<f64>, Option<f64>, u64, u64) {
    let mut d = data().lock().unwrap_or_else(|e| e.into_inner());
    let out = (
        (d.window_count[0] > 0).then(|| us(d.window_max[0])),
        (d.window_count[1] > 0).then(|| us(d.window_max[1])),
        d.window_count[0],
        d.window_count[1],
    );
    d.window_max = [0; 2];
    d.window_count = [0; 2];
    out
}

/// Loaded kernel drivers: (base address, file name), sorted by address.
fn drivers() -> Vec<(u64, String)> {
    use windows::Win32::System::ProcessStatus::{EnumDeviceDrivers, GetDeviceDriverBaseNameW};
    let mut bases = vec![std::ptr::null_mut(); 1024];
    let mut need = 0u32;
    unsafe {
        if EnumDeviceDrivers(bases.as_mut_ptr(), (bases.len() * size_of::<usize>()) as u32, &mut need).is_err() {
            return Vec::new();
        }
    }
    bases.truncate(need as usize / size_of::<usize>());
    let mut out: Vec<(u64, String)> = bases
        .into_iter()
        .filter(|b| !b.is_null())
        .map(|b| {
            let mut name = [0u16; 260];
            let n = unsafe { GetDeviceDriverBaseNameW(b, &mut name) } as usize;
            (b as u64, String::from_utf16_lossy(&name[..n.min(name.len())]))
        })
        .collect();
    out.sort_by_key(|d| d.0);
    out
}

/// The driver an address belongs to: the one with the highest base at or below it.
fn driver_of(list: &[(u64, String)], addr: u64) -> String {
    let i = list.partition_point(|d| d.0 <= addr);
    if i == 0 { format!("0x{addr:X}") } else { list[i - 1].1.clone() }
}

/// One driver's totals since measuring started.
#[derive(Clone, Debug, PartialEq)]
pub struct DriverStat {
    pub driver: String,
    pub kind: Kind,
    pub count: u64,
    pub max_us: f64,
    pub avg_us: f64,
    /// Share of all CPU time spent in it, in %.
    pub total_ms: f64,
}

/// Drivers by their longest DPC or ISR, longest first.
pub fn top(n: usize) -> Vec<DriverStat> {
    let routines: Vec<((Kind, u64), Agg)> = data().lock().unwrap_or_else(|e| e.into_inner()).routines.iter().map(|(k, v)| (*k, *v)).collect();
    let list = drivers();
    let mut by: HashMap<(Kind, String), Agg> = HashMap::new();
    for ((kind, addr), a) in routines {
        let e = by.entry((kind, driver_of(&list, addr))).or_default();
        e.count += a.count;
        e.total_ticks += a.total_ticks;
        e.max_ticks = e.max_ticks.max(a.max_ticks);
    }
    let mut out: Vec<DriverStat> = by
        .into_iter()
        .map(|((kind, driver), a)| DriverStat {
            driver,
            kind,
            count: a.count,
            max_us: us(a.max_ticks),
            avg_us: us(a.total_ticks) / a.count.max(1) as f64,
            total_ms: us(a.total_ticks) / 1000.0,
        })
        .collect();
    out.sort_by(|a, b| b.max_us.partial_cmp(&a.max_us).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(n);
    out
}

/// How a longest time rates: under 500 µs is fine for audio and games (LatencyMon's
/// guidance is similar), over 2000 µs causes drop-outs.
pub fn rating(max_us: f64) -> crate::model::Level {
    use crate::model::Level;
    if max_us < 500.0 {
        Level::Good
    } else if max_us < 2000.0 {
        Level::Warn
    } else {
        Level::Bad
    }
}

/// Live sensors while measuring: longest DPC and ISR of each sample, and how many ran.
pub struct LatencySource;

impl crate::sensors::Source for LatencySource {
    fn sample(&mut self, out: &mut Vec<crate::sensors::Reading>) {
        use crate::sensors::{Reading, Unit};
        if !running() {
            return;
        }
        let (dpc, isr, _, _) = take_window();
        let r = |id: &str, name: &str, v: f64| Reading { id: id.into(), group: "DPC / ISR latency".into(), name: name.into(), unit: Unit::Microsecond, value: v };
        out.push(r("latency.dpc", "Longest DPC", dpc.unwrap_or(0.0)));
        out.push(r("latency.isr", "Longest ISR", isr.unwrap_or(0.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_and_drivers() {
        let mut p = 1234u64.to_le_bytes().to_vec();
        p.extend(0xFFFF_F801_2345_6789u64.to_le_bytes());
        assert_eq!(parse(&p, true), Some((1234, 0xFFFF_F801_2345_6789)));
        assert_eq!(parse(&p[..12], false), Some((1234, 0x2345_6789)));
        assert_eq!(parse(&p[..6], true), None);
        assert_eq!((kind_of(68), kind_of(67), kind_of(46)), (Some(Kind::Dpc), Some(Kind::Isr), None));
        let list = vec![(0x1000, "ntoskrnl.exe".to_string()), (0x5000, "ndis.sys".to_string())];
        assert_eq!(driver_of(&list, 0x5100), "ndis.sys");
        assert_eq!(driver_of(&list, 0x4FFF), "ntoskrnl.exe");
        assert_eq!(driver_of(&list, 0x10), "0x10");
    }
}
