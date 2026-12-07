//! Live log of USB devices connecting and disconnecting, to catch devices that drop out.
//!
//! Runs from app start through `CM_Register_Notification` on the USB device interface
//! class. Entries are kept in memory and appended to `%LOCALAPPDATA%\pcinfo\usb_log.tsv`,
//! so the log survives restarts. A device that disconnects and comes back within
//! [`FLAKY_SECS`] is flagged: that is what a loose cable, a bad port or a USB power
//! problem looks like.

use chrono::{DateTime, Local};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::core::GUID;

const USB_DEVICE: GUID = GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed);
pub const FLAKY_SECS: i64 = 10;
const KEEP: usize = 500;

#[derive(Clone, Debug)]
pub struct Entry {
    pub time: DateTime<Local>,
    pub connected: bool,
    pub name: String,
    pub id: String,
    pub note: String,
}

struct Log {
    entries: Vec<Entry>,
    names: HashMap<String, String>,
    repaint: Option<Box<dyn Fn() + Send>>,
}

fn log() -> &'static Mutex<Log> {
    static LOG: OnceLock<Mutex<Log>> = OnceLock::new();
    LOG.get_or_init(|| Mutex::new(Log { entries: load(), names: HashMap::new(), repaint: None }))
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Changes whenever a device connects or disconnects (the USB tree is then re-read).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Entries, newest first.
pub fn entries() -> Vec<Entry> {
    let l = log().lock().unwrap();
    l.entries.iter().rev().cloned().collect()
}

fn file() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("usb_log.tsv"))
}

fn load() -> Vec<Entry> {
    let Some(text) = file().and_then(|f| std::fs::read_to_string(f).ok()) else { return Vec::new() };
    let mut v: Vec<Entry> = text
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let time = DateTime::parse_from_rfc3339(p.next()?).ok()?.with_timezone(&Local);
            let connected = p.next()? == "connected";
            Some(Entry { time, connected, name: p.next()?.into(), id: p.next()?.into(), note: p.next().unwrap_or("").into() })
        })
        .collect();
    let n = v.len().saturating_sub(KEEP);
    v.drain(..n);
    v
}

fn save(e: &Entry) {
    let Some(f) = file() else { return };
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(mut h) = std::fs::OpenOptions::new().create(true).append(true).open(&f) {
        let clean = |s: &str| s.replace(['\t', '\n'], " ");
        let _ = writeln!(
            h,
            "{}\t{}\t{}\t{}\t{}",
            e.time.to_rfc3339(),
            if e.connected { "connected" } else { "disconnected" },
            clean(&e.name),
            clean(&e.id),
            clean(&e.note)
        );
    }
}

/// `\\?\USB#VID_046D&PID_C52B#5&2a1b#{guid}` → `USB\VID_046D&PID_C52B\5&2a1b`.
fn instance_id(link: &str) -> String {
    let s = link.trim_start_matches(r"\\?\");
    let s = s.rsplit_once("#{").map_or(s, |(a, _)| a);
    s.replace('#', "\\").to_uppercase()
}

/// "VID_046D&PID_C52B" part as "046D:C52B".
pub fn vid_pid(id: &str) -> String {
    let hex = |tag: &str| id.find(tag).and_then(|i| id.get(i + tag.len()..i + tag.len() + 4)).map(str::to_string);
    match (hex("VID_"), hex("PID_")) {
        (Some(v), Some(p)) => format!("{v}:{p}"),
        _ => String::new(),
    }
}

fn record(link: &str, connected: bool) {
    let id = instance_id(link);
    let now = Local::now();
    let mut l = log().lock().unwrap();
    let name = if connected {
        let mut inst = 0u32;
        let h = windows::core::HSTRING::from(id.as_str());
        let n = (unsafe { CM_Locate_DevNodeW(&mut inst, windows::core::PCWSTR(h.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) }.0 == 0)
            .then(|| crate::collect::usb::device_name(inst));
        let n = n.or_else(|| l.names.get(&id).cloned()).unwrap_or_else(|| format!("USB device {}", vid_pid(&id)));
        l.names.insert(id.clone(), n.clone());
        n
    } else {
        l.names.get(&id).cloned().unwrap_or_else(|| format!("USB device {}", vid_pid(&id)))
    };
    let mut note = String::new();
    if connected
        && let Some(prev) = l.entries.iter().rev().find(|e| e.id == id)
        && !prev.connected
    {
        let secs = (now - prev.time).num_seconds();
        if secs <= FLAKY_SECS {
            note = format!("Dropped out for {secs} s and came back: check the cable, port or hub");
        }
    }
    let e = Entry { time: now, connected, name, id, note };
    save(&e);
    l.entries.push(e);
    let n = l.entries.len().saturating_sub(KEEP);
    l.entries.drain(..n);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if let Some(r) = &l.repaint {
        r();
    }
}

unsafe extern "system" fn callback(
    _h: HCMNOTIFICATION,
    _ctx: *const core::ffi::c_void,
    action: CM_NOTIFY_ACTION,
    data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    if data.is_null() {
        return 0;
    }
    let connected = match action {
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL => true,
        CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL => false,
        _ => return 0,
    };
    // CM_NOTIFY_EVENT_DATA: FilterType, Reserved, then ClassGuid (16) and the symbolic link.
    let link = unsafe {
        let p = (data as *const u8).add(8 + 16) as *const u16;
        let mut n = 0;
        while *p.add(n) != 0 && n < 1024 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    };
    // The callback runs on a system thread pool thread; keep it short.
    std::thread::spawn(move || record(&link, connected));
    0
}

/// Starts watching (once). `repaint` is called after each event.
pub fn start(repaint: impl Fn() + Send + 'static) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    {
        let mut l = log().lock().unwrap();
        l.repaint = Some(Box::new(repaint));
    }
    // Names of what is plugged in now, for the disconnect entries.
    std::thread::spawn(|| {
        let mut names = HashMap::new();
        for id in crate::collect::usb::ids("USB") {
            let mut inst = 0u32;
            let h = windows::core::HSTRING::from(id.as_str());
            if unsafe { CM_Locate_DevNodeW(&mut inst, windows::core::PCWSTR(h.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) }.0 == 0 {
                names.insert(id.to_uppercase(), crate::collect::usb::device_name(inst));
            }
        }
        log().lock().unwrap().names.extend(names);
    });
    let mut filter = CM_NOTIFY_FILTER { cbSize: size_of::<CM_NOTIFY_FILTER>() as u32, FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, ..Default::default() };
    filter.u.DeviceInterface.ClassGuid = USB_DEVICE;
    let mut h = HCMNOTIFICATION::default();
    let r = unsafe { CM_Register_Notification(&filter, None, Some(callback), &mut h) };
    if r.0 != 0 {
        eprintln!("CM_Register_Notification failed: {}", r.0);
    }
    // The registration lives for the whole process.
    let _ = h;
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_from_links() {
        let id = super::instance_id(r"\\?\USB#VID_046D&PID_C52B#5&2a1b&0&3#{a5dcbf10-6530-11d2-901f-00c04fb951ed}");
        assert_eq!(id, r"USB\VID_046D&PID_C52B\5&2A1B&0&3");
        assert_eq!(super::vid_pid(&id), "046D:C52B");
    }
}
