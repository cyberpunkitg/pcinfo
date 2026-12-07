//! One-shot collectors for the information tabs. Each runs on its own thread.

pub mod board;
pub mod cpu;
pub mod d3d;
pub mod display;
pub mod disk_ioctl;
pub mod displays_win;
pub mod edid;
pub mod evtlog;
pub mod gpu;
pub mod memory;
pub mod netaudio;
pub mod os;
pub mod overview;
pub mod pci;
pub mod pcie;
pub mod stability;
pub mod storage;
pub mod usb;
pub mod wmi_util;

use crate::model::Section;
use std::sync::{Arc, Mutex};
use std::time::Instant;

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
