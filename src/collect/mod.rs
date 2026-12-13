//! One-shot collectors for the information tabs. Each runs on its own thread.

pub mod bar;
pub mod battery;
pub mod board;
pub mod boot;
pub mod cpu;
pub mod d3d;
pub mod display;
pub mod disk_ioctl;
pub mod displays_win;
pub mod edid;
pub mod evtlog;
pub mod gaming;
pub mod shadercache;
pub mod smbios;
pub mod gpu;
pub mod intel_imc;
pub mod memory;
pub mod netaudio;
pub mod os;
pub mod overview;
pub mod pci;
pub mod pcie;
pub mod stability;
pub mod storage;
pub mod usb;
pub mod wear;
pub mod wmi_util;

use crate::model::Section;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Whether this PC is a laptop (or tablet / convertible), from the SMBIOS chassis type.
/// Some advice differs: a laptop's GPU lanes or memory slots are fixed by its board.
pub fn is_laptop() -> bool {
    static LAPTOP: OnceLock<bool> = OnceLock::new();
    *LAPTOP.get_or_init(|| {
        // 8 Portable, 9 Laptop, 10 Notebook, 11 Hand Held, 14 Sub Notebook, 30 Tablet,
        // 31 Convertible, 32 Detachable.
        const PORTABLE: [u64; 8] = [8, 9, 10, 11, 14, 30, 31, 32];
        let Some(con) = wmi_util::connect("ROOT\\CIMV2") else { return false };
        wmi_util::query(&con, "SELECT ChassisTypes FROM Win32_SystemEnclosure")
            .iter()
            .flat_map(|o| wmi_util::strings(o, "ChassisTypes"))
            .any(|t| t.parse::<u64>().is_ok_and(|t| PORTABLE.contains(&t)))
    })
}

/// A tab's data, loaded in the background.
pub struct Loader {
    name: &'static str,
    func: fn() -> Vec<Section>,
    data: Arc<Mutex<Option<(Arc<Vec<Section>>, f64)>>>,
}

impl Loader {
    pub fn new(name: &'static str, func: fn() -> Vec<Section>) -> Self {
        Loader { name, func, data: Arc::new(Mutex::new(None)) }
    }

    pub fn start(&self, on_done: impl Fn() + Send + 'static) {
        *self.data.lock().unwrap() = None;
        self.reload(on_done);
    }

    /// Collects again, keeping the old data on screen until the new data is in.
    pub fn reload(&self, on_done: impl Fn() + Send + 'static) {
        let data = self.data.clone();
        let func = self.func;
        let name = self.name;
        std::thread::Builder::new()
            .name(format!("collect-{name}"))
            .spawn(move || {
                let t = Instant::now();
                let sections = func();
                *data.lock().unwrap() = Some((Arc::new(sections), t.elapsed().as_secs_f64()));
                on_done();
            })
            .expect("spawn collector");
    }

    /// Sections and how long collection took, or None while loading. Cheap: shares the data.
    pub fn get(&self) -> Option<(Arc<Vec<Section>>, f64)> {
        self.data.lock().unwrap().clone()
    }
}
