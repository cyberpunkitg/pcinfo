//! Process list for the Processes tab: one `NtQuerySystemInformation` call per sample gives
//! every process's CPU time, memory, I/O, threads and handles without opening them.
//! A background thread samples once a second while the tab is in use.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    pub priority: i32,
    /// Percent of all logical processors (Task Manager style), over the last interval.
    pub cpu: f64,
    /// Private working set (what Task Manager calls "Memory").
    pub memory: u64,
    pub working_set: u64,
    pub commit: u64,
    /// Read + write bytes per second over the last interval.
    pub disk: f64,
    pub io_read: u64,
    pub io_write: u64,
    pub page_faults: u32,
    /// FILETIME (100 ns since 1601), 0 for System Idle / System.
    pub create_time: i64,
    pub cpu_time: Duration,
}

#[derive(Default)]
pub struct Snapshot {
    pub procs: Vec<Proc>,
    pub cpu_total: f64,
    pub taken: Option<Instant>,
}

pub type Shared = Arc<Mutex<Snapshot>>;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut u8, len: u32, ret_len: *mut u32) -> i32;
}

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

/// Raw counters of one process.
#[derive(Clone)]
struct Raw {
    p: Proc,
    cpu_100ns: i64,
    io_bytes: u64,
}

fn query(buf: &mut Vec<u8>) -> bool {
    loop {
        let mut need = 0u32;
        let st = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buf.as_mut_ptr(), buf.len() as u32, &mut need) };
        if st == STATUS_INFO_LENGTH_MISMATCH {
            buf.resize((need as usize).max(buf.len()) + 64 * 1024, 0);
            continue;
        }
        return st >= 0;
    }
}

/// Parses SYSTEM_PROCESS_INFORMATION entries (x64 layout).
fn parse(buf: &[u8]) -> Vec<Raw> {
    let rd_u32 = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let rd_i64 = |o: usize| i64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    let rd_u64 = |o: usize| u64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        if off + 256 > buf.len() {
            break;
        }
        let e = off;
        let next = rd_u32(e) as usize;
        let name_len = u16::from_le_bytes([buf[e + 56], buf[e + 57]]) as usize;
        let name_ptr = rd_u64(e + 64) as *const u16;
        let pid = rd_u64(e + 80) as u32;
        let name = if name_ptr.is_null() || name_len == 0 {
            if pid == 0 { "System Idle Process".to_string() } else { format!("Process {pid}") }
        } else {
            // The name points into the same buffer.
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(name_ptr, name_len / 2) })
        };
        let user = rd_i64(e + 40);
        let kernel = rd_i64(e + 48);
        let p = Proc {
            pid,
            parent: rd_u64(e + 88) as u32,
            name,
            threads: rd_u32(e + 4),
            handles: rd_u32(e + 96),
            session: rd_u32(e + 100),
            priority: rd_u32(e + 72) as i32,
            memory: rd_u64(e + 8),
            working_set: rd_u64(e + 144),
            commit: rd_u64(e + 184),
            io_read: rd_u64(e + 232),
            io_write: rd_u64(e + 240),
            page_faults: rd_u32(e + 128),
            create_time: rd_i64(e + 32),
            cpu_time: Duration::from_nanos(((user + kernel).max(0) as u64) * 100),
            ..Default::default()
        };
        out.push(Raw { cpu_100ns: user + kernel, io_bytes: p.io_read + p.io_write, p });
        if next == 0 {
            break;
        }
        off += next;
    }
    out
}

/// Starts the sampler; `active` returns whether the tab is being looked at (the thread
/// idles otherwise), `repaint` is called after each sample, one every `period`.
pub fn start(period: Duration, active: impl Fn() -> bool + Send + 'static, repaint: impl Fn() + Send + 'static) -> Shared {
    let shared: Shared = Arc::new(Mutex::new(Snapshot::default()));
    let out = shared.clone();
    std::thread::Builder::new()
        .name("processes".into())
        .spawn(move || {
            let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
            let mut buf = vec![0u8; 1 << 20];
            let mut prev: HashMap<(u32, i64), Raw> = HashMap::new();
            let mut prev_t = Instant::now();
            loop {
                if !active() {
                    prev.clear();
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                if !query(&mut buf) {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let now = Instant::now();
                let dt = now.duration_since(prev_t).as_secs_f64().max(0.001);
                let raws = parse(&buf);
                let first = prev.is_empty();
                let mut procs = Vec::with_capacity(raws.len());
                let mut total = 0.0;
                let mut next = HashMap::with_capacity(raws.len());
                for r in raws {
                    let key = (r.p.pid, r.p.create_time);
                    let mut p = r.p.clone();
                    if let Some(old) = prev.get(&key) {
                        // Sampling jitter can push it a little over 100 %.
                        p.cpu = (((r.cpu_100ns - old.cpu_100ns).max(0) as f64 / 1e7) / dt / cpus * 100.0).min(100.0);
                        p.disk = r.io_bytes.saturating_sub(old.io_bytes) as f64 / dt;
                    }
                    if p.pid != 0 {
                        total += p.cpu;
                    }
                    procs.push(p);
                    next.insert(key, r);
                }
                prev = next;
                prev_t = now;
                {
                    let mut s = out.lock().unwrap();
                    s.procs = procs;
                    s.cpu_total = total.min(100.0);
                    s.taken = Some(now);
                }
                repaint();
                // The first reading has no CPU shares yet: the second one follows soon.
                let pause = if first { period.min(Duration::from_secs(1)) } else { period };
                std::thread::sleep(pause.saturating_sub(now.elapsed()));
            }
        })
        .expect("spawn process sampler");
    shared
}

/// One snapshot without CPU or disk rates (for the report).
pub fn list_once() -> Vec<Proc> {
    let mut buf = vec![0u8; 1 << 20];
    if !query(&mut buf) {
        return Vec::new();
    }
    parse(&buf).into_iter().map(|r| r.p).collect()
}

/// Full path of a process's executable (needs only limited query rights).
pub fn image_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// FILETIME → local time.
pub fn filetime_local(ft: i64) -> Option<chrono::DateTime<chrono::Local>> {
    if ft <= 0 {
        return None;
    }
    let unix_100ns = ft - 116_444_736_000_000_000;
    chrono::DateTime::from_timestamp(unix_100ns / 10_000_000, ((unix_100ns % 10_000_000) * 100) as u32).map(|t| t.with_timezone(&chrono::Local))
}

/// Processes Windows needs to keep running; ending one crashes or logs off Windows.
pub fn critical(name: &str, pid: u32) -> bool {
    pid <= 4
        || ["csrss.exe", "wininit.exe", "winlogon.exe", "smss.exe", "services.exe", "lsass.exe", "system", "registry", "memory compression", "secure system", "svchost.exe", "dwm.exe", "fontdrvhost.exe", "lsaiso.exe"]
            .contains(&name.to_lowercase().as_str())
}

/// Ends a process (the UI asks the user first).
pub fn terminate(pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid).map_err(|e| format!("cannot open the process: {}", e.message()))?;
        let r = TerminateProcess(h, 1).map_err(|e| e.message().to_string());
        let _ = CloseHandle(h);
        r
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_has_self() {
        let mut buf = vec![0u8; 1 << 20];
        assert!(super::query(&mut buf));
        let list = super::parse(&buf);
        let me = std::process::id();
        let p = list.iter().find(|r| r.p.pid == me).expect("own process listed");
        assert!(p.p.threads >= 1 && p.p.working_set > 0);
        assert!(list.len() > 20);
    }
}
