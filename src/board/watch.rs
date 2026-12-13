//! Keeps the [`Topology`] current: collected once at start, then again when a device
//! arrives or leaves. Windows calls back for that (`CM_Register_Notification`, what
//! WM_DEVICECHANGE is for a program without a window of its own), so nothing is polled.

use super::topology::{Topology, collect};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange};
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::core::GUID;

/// Interface classes whose coming and going can change the board: USB devices, drives,
/// monitors, graphics cards, network adapters.
const CLASSES: [GUID; 5] = [
    GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed),
    GUID::from_u128(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b),
    GUID::from_u128(0xe6f07b5f_ee97_4a90_b076_33f57bf4eaa7),
    GUID::from_u128(0x5b45201d_f2f2_4f3b_85bb_30ff1f953599),
    GUID::from_u128(0xcac88484_7515_4c03_82e6_71a87abac361),
];

/// One plug-in raises a burst of events; the board is read once it has been quiet this long.
const QUIET: Duration = Duration::from_millis(1200);

enum Wake {
    Change,
    Refresh,
}

static WAKE: OnceLock<Mutex<Sender<Wake>>> = OnceLock::new();

fn wake(w: Wake) {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(w);
    }
}

type Slot = Arc<Mutex<Option<Arc<Topology>>>>;

#[derive(Clone)]
pub struct Board(Slot);

impl Board {
    /// The latest topology, None until the first one is in.
    pub fn get(&self) -> Option<Arc<Topology>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reads everything again (the Refresh button, or the layout file changed).
    pub fn refresh(&self) {
        wake(Wake::Refresh);
    }
}

unsafe extern "system" fn device_event(_h: HCMNOTIFICATION, _ctx: *const core::ffi::c_void, action: CM_NOTIFY_ACTION, data: *const CM_NOTIFY_EVENT_DATA, _size: u32) -> u32 {
    if data.is_null() || (action != CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL && action != CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL) {
        return 0;
    }
    // FilterType and Reserved (4 bytes each), then the interface class.
    let class = unsafe { data.cast::<u8>().add(8).cast::<GUID>().read_unaligned() };
    if CLASSES.contains(&class) {
        wake(Wake::Change);
    }
    0
}

unsafe extern "system" fn network_event(_ctx: *const core::ffi::c_void, _row: *const MIB_IPINTERFACE_ROW, _kind: MIB_NOTIFICATION_TYPE) {
    wake(Wake::Change);
}

fn register() {
    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        Flags: CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        ..Default::default()
    };
    // Both registrations live as long as the process.
    let mut h = HCMNOTIFICATION::default();
    let r = unsafe { CM_Register_Notification(&filter, None, Some(device_event), &mut h) };
    if r.0 != 0 {
        eprintln!("board: CM_Register_Notification failed: {}", r.0);
    }
    let mut n = HANDLE::default();
    let _ = unsafe { NotifyIpInterfaceChange(AF_UNSPEC, Some(network_event), None, 0, &mut n) };
}

fn run(rx: Receiver<Wake>, slot: Slot, repaint: impl Fn()) {
    let mut fresh = false;
    loop {
        let t = collect(fresh);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(t));
        repaint();
        let Ok(w) = rx.recv() else { return };
        fresh = matches!(w, Wake::Refresh);
        // A refresh is answered at once; events are waited out.
        while !fresh {
            match rx.recv_timeout(QUIET) {
                Ok(Wake::Refresh) => fresh = true,
                Ok(Wake::Change) => {}
                Err(_) => break,
            }
        }
    }
}

/// Starts the watcher. `repaint` is called after each collection.
pub fn start(repaint: impl Fn() + Send + 'static) -> Board {
    let slot = Slot::default();
    let (tx, rx) = channel();
    let first = WAKE.set(Mutex::new(tx)).is_ok();
    let shared = slot.clone();
    let _ = std::thread::Builder::new().name("board".into()).spawn(move || {
        if first {
            register();
        }
        run(rx, shared, repaint);
    });
    Board(slot)
}
