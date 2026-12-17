//! Frame times of other programs, the way PresentMon gets them: Windows' own event tracing
//! (ETW). Every time a program shows a frame through DXGI (Direct3D 10/11/12, also most
//! Vulkan and OpenGL games on Windows go through it) or Direct3D 9, the system logs a
//! "Present" event with the process id and a precise timestamp. Nothing is injected into
//! the game, so anti-cheat systems are not touched.
//!
//! The time between two presents of a process is its frame time ("MsBetweenPresents" in
//! PresentMon's words). Starting a trace session needs administrator rights (or the
//! "Performance Log Users" group).
//!
//! Event ids come from the providers' manifests (`Get-WinEvent -ListProvider ...`):
//! Microsoft-Windows-DXGI Present/win:Start = 42, Microsoft-Windows-D3D9 Present/win:Start = 1.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::{GUID, PCWSTR, PWSTR};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const DXGI_PRESENT_START: u16 = 42;
const D3D9_PRESENT_START: u16 = 1;

const SESSION: &str = "PC Info frame times";
/// Microsoft-Windows-DxgKrnl: the kernel side of every present (diagnostics only).
const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);

/// The session's name: `PCINFO_ETW_SESSION` lets `--fps` run beside a PC Info that traces.
fn session_name() -> String {
    std::env::var("PCINFO_ETW_SESSION").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| SESSION.to_string())
}

/// `PCINFO_ETW_ALL=1` (`--fps` diagnostics): no event filter, DxgKrnl too, and every event
/// counted per provider, event id and process.
static ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn counts_map() -> &'static Mutex<HashMap<(&'static str, u16, u32), u64>> {
    static M: OnceLock<Mutex<HashMap<(&'static str, u16, u32), u64>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// (provider, event id, process id, events) seen in `PCINFO_ETW_ALL` mode, most first.
pub fn counts() -> Vec<(&'static str, u16, u32, u64)> {
    let mut v: Vec<_> = counts_map().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(&(p, id, pid), &n)| (p, id, pid, n)).collect();
    v.sort_by(|a, b| b.3.cmp(&a.3));
    v
}
/// Presents kept per process: 20 s (the longest graph window) at 400 fps.
const KEEP: usize = 8192;
/// How far back the statistics look (seconds).
const WINDOW_S: f64 = 5.0;

/// Present timestamps (QPC ticks) of one process, oldest first: a ring of fixed size, made
/// once when the process first draws, so the event callback never allocates.
struct Ring {
    buf: Box<[i64]>,
    /// Where the next timestamp goes.
    head: usize,
    len: usize,
}

impl Ring {
    fn new() -> Ring {
        Ring { buf: vec![0; KEEP].into_boxed_slice(), head: 0, len: 0 }
    }

    fn push(&mut self, t: i64) {
        self.buf[self.head] = t;
        self.head = (self.head + 1) % KEEP;
        self.len = (self.len + 1).min(KEEP);
    }

    fn back(&self) -> Option<i64> {
        (self.len > 0).then(|| self.buf[(self.head + KEEP - 1) % KEEP])
    }

    /// Oldest first.
    fn iter(&self) -> impl DoubleEndedIterator<Item = i64> + ExactSizeIterator + '_ {
        let start = self.head + KEEP - self.len;
        (0..self.len).map(move |i| self.buf[(start + i) % KEEP])
    }

    /// The newest timestamps after `after`, oldest first.
    fn after(&self, after: i64) -> impl Iterator<Item = i64> + '_ {
        let n = self.iter().rev().take_while(|&t| t > after).count();
        self.iter().skip(self.len - n)
    }
}

/// Present timestamps per process id.
fn presents() -> &'static Mutex<HashMap<u32, Ring>> {
    static P: OnceLock<Mutex<HashMap<u32, Ring>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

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

fn qpc_now() -> i64 {
    let mut t = 0i64;
    unsafe {
        let _ = windows::Win32::System::Performance::QueryPerformanceCounter(&mut t);
    }
    t
}

/// Every event the session delivered (for `--fps` diagnostics).
pub static EVENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(r) = (unsafe { rec.as_ref() }) else { return };
    let h = &r.EventHeader;
    let id = h.EventDescriptor.Id;
    if ALL.load(std::sync::atomic::Ordering::Relaxed) {
        let prov = if h.ProviderId == DXGI {
            "DXGI"
        } else if h.ProviderId == D3D9 {
            "D3D9"
        } else if h.ProviderId == DXGKRNL {
            "DxgKrnl"
        } else {
            "other"
        };
        *counts_map().lock().unwrap_or_else(|e| e.into_inner()).entry((prov, id, h.ProcessId)).or_insert(0) += 1;
    }
    let ours = (h.ProviderId == DXGI && id == DXGI_PRESENT_START) || (h.ProviderId == D3D9 && id == D3D9_PRESENT_START);
    if !ours {
        return;
    }
    let mut p = presents().lock().unwrap_or_else(|e| e.into_inner());
    p.entry(h.ProcessId).or_insert_with(Ring::new).push(h.TimeStamp);
}

/// What the overlay shows about one program.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// Frames in the last second.
    pub fps: f64,
    /// Average over the last few seconds.
    pub avg_fps: f64,
    /// "1 % low": the frame rate of the slowest 1 % of frames in the window.
    pub low1_fps: f64,
    /// The last frame time (ms).
    pub frametime_ms: f64,
}

/// LogFileMode flag: FlushTimer is in milliseconds (Windows 8+; missing from the bindings).
const EVENT_TRACE_USE_MS_FLUSH_TIMER: u32 = 0x10;
/// How often ETW hands the collected events over (ms).
const FLUSH_MS: u32 = 100;
/// The newest present may be this old (seconds) while a program still draws: delivery is
/// late by up to a flush, and a game may stall briefly (loading).
const DELIVERY_LAG_S: f64 = 1.5;

/// Statistics from present timestamps (seconds, oldest first). The windows ("last second",
/// "last few seconds") end at the newest present, because events arrive late.
pub fn stats_from(times: &[f64]) -> Option<Stats> {
    let now = *times.last()?;
    let recent: Vec<f64> = times.iter().copied().filter(|&t| now - t <= WINDOW_S).collect();
    if recent.len() < 3 {
        return None;
    }
    let ft: Vec<f64> = recent.windows(2).map(|w| (w[1] - w[0]) * 1000.0).collect();
    let fps = recent.iter().filter(|&&t| now - t <= 1.0).count() as f64;
    let span = recent[recent.len() - 1] - recent[0];
    let avg_fps = (recent.len() - 1) as f64 / span.max(1e-6);
    let mut sorted = ft.clone();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    // Mean of the slowest 1 % of frames (at least one).
    let n = (sorted.len() / 100).max(1);
    let slow = sorted[..n].iter().sum::<f64>() / n as f64;
    Some(Stats { fps, avg_fps, low1_fps: 1000.0 / slow.max(1e-6), frametime_ms: *ft.last().unwrap_or(&0.0) })
}

/// A running trace session. Stops when dropped.
pub struct Frames {
    session: CONTROLTRACE_HANDLE,
    trace: PROCESSTRACE_HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// EVENT_FILTER_EVENT_ID with room for one id.
#[repr(C)]
struct EventIdFilter {
    filter_in: u8,
    reserved: u8,
    count: u16,
    id: u16,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// EVENT_TRACE_PROPERTIES followed by room for the session name, as ETW wants it.
fn properties() -> Vec<u8> {
    let name_bytes = (session_name().encode_utf16().count() + 1) * 2;
    let size = size_of::<EVENT_TRACE_PROPERTIES>() + name_bytes;
    let mut buf = vec![0u8; size];
    let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    unsafe {
        (*p).Wnode.BufferSize = size as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        // Timestamps in QueryPerformanceCounter ticks.
        (*p).Wnode.ClientContext = 1;
        // Hand buffers over every FLUSH_MS (not the default once a second), so the overlay's
        // numbers are fresh at a few refreshes per second.
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
        (*p).FlushTimer = FLUSH_MS;
        (*p).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

fn check(r: WIN32_ERROR, what: &str) -> Result<(), String> {
    if r == ERROR_SUCCESS {
        Ok(())
    } else if r.0 == 5 {
        Err(format!("{what}: access denied (frame times need PC Info to run as administrator)"))
    } else {
        Err(format!("{what}: error {}", r.0))
    }
}

/// Stops a session of ours left over from a run that did not end cleanly.
fn stop_old() {
    let mut props = properties();
    let name = wide(&session_name());
    unsafe {
        let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), PCWSTR(name.as_ptr()), props.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP);
    }
}

/// Starts collecting present events of every program.
pub fn start() -> Result<Frames, String> {
    let all = std::env::var("PCINFO_ETW_ALL").is_ok_and(|v| v == "1");
    ALL.store(all, std::sync::atomic::Ordering::Relaxed);
    let name = wide(&session_name());
    let mut props = properties();
    let mut session = CONTROLTRACE_HANDLE::default();
    let mut r = unsafe { StartTraceW(&mut session, PCWSTR(name.as_ptr()), props.as_mut_ptr() as *mut _) };
    if r == ERROR_ALREADY_EXISTS {
        stop_old();
        props = properties();
        r = unsafe { StartTraceW(&mut session, PCWSTR(name.as_ptr()), props.as_mut_ptr() as *mut _) };
    }
    check(r, "starting the trace session")?;
    let stop = |e: String| {
        let mut p = properties();
        unsafe {
            let _ = ControlTraceW(session, PCWSTR::null(), p.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP);
        }
        e
    };
    for (guid, id, what) in [(DXGI, DXGI_PRESENT_START, "DXGI"), (D3D9, D3D9_PRESENT_START, "Direct3D 9")] {
        // Keyword 0: the present events carry no keyword. Level 5 (verbose) takes all levels.
        // The event id filter makes Windows drop the provider's other events before they
        // reach the session (Windows 8.1+); without it everything arrives and on_event skips it.
        let mut filter = EventIdFilter { filter_in: 1, reserved: 0, count: 1, id };
        let desc = EVENT_FILTER_DESCRIPTOR { Ptr: &mut filter as *mut _ as u64, Size: size_of::<EventIdFilter>() as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
        let params = ENABLE_TRACE_PARAMETERS { Version: ENABLE_TRACE_PARAMETERS_VERSION_2, EnableFilterDesc: &desc as *const _ as *mut _, FilterDescCount: 1, ..Default::default() };
        let mut r = if all { ERROR_ACCESS_DENIED } else { unsafe { EnableTraceEx2(session, &guid, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, 5, 0, 0, 0, Some(&params)) } };
        if r != ERROR_SUCCESS {
            r = unsafe { EnableTraceEx2(session, &guid, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, 5, 0, 0, 0, None) };
        }
        check(r, &format!("enabling {what} events")).map_err(stop)?;
    }
    if all {
        // Keywords Base | Present, as PresentMon asks for them.
        let r = unsafe { EnableTraceEx2(session, &DXGKRNL, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, 5, 0x0800_0001, 0, 0, None) };
        check(r, "enabling DxgKrnl events").map_err(stop)?;
    }
    let mut name_buf = wide(&session_name());
    let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(name_buf.as_mut_ptr()), ..Default::default() };
    log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    log.Anonymous2.EventRecordCallback = Some(on_event);
    let trace = unsafe { OpenTraceW(&mut log) };
    if trace.Value == u64::MAX {
        return Err(stop("opening the trace session failed".to_string()));
    }
    let _ = qpc_freq();
    let thread = std::thread::Builder::new()
        .name("frames-etw".into())
        .spawn(move || unsafe {
            // Timestamps come from the system, so a late callback costs no precision: let the
            // game's threads go first.
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            // Blocks, calling on_event, until the session stops.
            let _ = ProcessTrace(&[trace], None, None);
        })
        .map_err(|e| stop(e.to_string()))?;
    Ok(Frames { session, trace, thread: Some(thread) })
}

impl Frames {
    /// Statistics for one process, or None if it has not drawn in the last second.
    pub fn stats(&self, pid: u32) -> Option<Stats> {
        let f = qpc_freq();
        let now = qpc_now() as f64 / f;
        // Only the statistics window is copied (the lock is held briefly).
        let times: Vec<f64> = {
            let p = presents().lock().unwrap_or_else(|e| e.into_inner());
            let q = p.get(&pid)?;
            let last = q.back()?;
            q.after(last - (WINDOW_S * f) as i64 - 1).map(|t| t as f64 / f).collect()
        };
        // Nothing new for a while: the program stopped drawing (minimised, closed).
        if now - times.last()? > DELIVERY_LAG_S {
            return None;
        }
        stats_from(&times)
    }

    /// Present timestamps of one process newer than `after` (QPC ticks; 0 = all kept), and
    /// the ticks per second. For session recording: call at least every few seconds.
    pub fn presents_after(&self, pid: u32, after: i64) -> (Vec<i64>, f64) {
        let p = presents().lock().unwrap_or_else(|e| e.into_inner());
        let v = p.get(&pid).map(|q| q.after(after).collect()).unwrap_or_default();
        (v, qpc_freq())
    }

    /// Calls `f` with every present of one process newer than `after` (QPC ticks), oldest
    /// first, and returns the ticks per second. Allocates nothing (for the frame time graph,
    /// several times a second); `f` runs under the lock the event callback also takes, so it
    /// must be quick.
    pub fn each_present_after(&self, pid: u32, after: i64, mut f: impl FnMut(i64)) -> f64 {
        let p = presents().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(q) = p.get(&pid) {
            q.after(after).for_each(&mut f);
        }
        qpc_freq()
    }

    /// The current time in QPC ticks (the clock of the present timestamps).
    pub fn now_ticks(&self) -> i64 {
        qpc_now()
    }

    /// Processes that drew in the last second, with their frame rate, busiest first.
    pub fn active(&self) -> Vec<(u32, f64)> {
        let f = qpc_freq();
        let now = qpc_now();
        let mut p = presents().lock().unwrap_or_else(|e| e.into_inner());
        // Forget programs that stopped drawing a while ago.
        p.retain(|_, q| q.back().is_some_and(|t| (now - t) as f64 / f < 30.0));
        let secs = |a: i64, b: i64| (a - b) as f64 / f;
        let mut out: Vec<(u32, f64)> = p
            .iter()
            .filter_map(|(&pid, q)| {
                let last = q.back()?;
                (secs(now, last) <= DELIVERY_LAG_S).then(|| (pid, q.iter().rev().take_while(|&t| secs(last, t) <= 1.0).count() as f64))
            })
            .collect();
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let mut p = properties();
        unsafe {
            let _ = ControlTraceW(self.session, PCWSTR::null(), p.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP);
            let _ = CloseTrace(self.trace);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_60_fps_with_one_hitch() {
        // 3 s at 60 fps, one frame of 50 ms in the middle.
        let mut t = Vec::new();
        let mut now = 0.0;
        for i in 0..180 {
            now += if i == 90 { 0.050 } else { 1.0 / 60.0 };
            t.push(now);
        }
        let s = stats_from(&t).unwrap();
        assert!((s.fps - 60.0).abs() <= 1.0, "{s:?}");
        assert!((s.frametime_ms - 16.67).abs() < 0.1);
        // The slowest 1 % (one frame of 179) is the 50 ms hitch: 20 fps.
        assert!((s.low1_fps - 20.0).abs() < 0.5, "{s:?}");
        assert!(s.avg_fps < 60.0 && s.avg_fps > 58.0);
    }

    #[test]
    fn ring_keeps_the_newest_in_order() {
        let mut r = Ring::new();
        assert_eq!(r.back(), None);
        for t in 1..=(KEEP as i64 + 10) {
            r.push(t);
        }
        assert_eq!(r.iter().len(), KEEP);
        assert_eq!(r.iter().next(), Some(11));
        assert_eq!(r.back(), Some(KEEP as i64 + 10));
        let tail: Vec<i64> = r.after(KEEP as i64 + 7).collect();
        assert_eq!(tail, vec![KEEP as i64 + 8, KEEP as i64 + 9, KEEP as i64 + 10]);
    }

    #[test]
    fn too_few_frames_have_no_stats() {
        assert_eq!(stats_from(&[0.0, 0.016]), None);
        assert_eq!(stats_from(&[]), None);
    }
}
