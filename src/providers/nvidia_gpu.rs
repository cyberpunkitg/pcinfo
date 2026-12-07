//! NVIDIA graphics through NVML ([`crate::nvml`], part of the NVIDIA driver).
//!
//! A laptop's NVIDIA GPU sleeps while nothing uses it and any NVML question wakes it, so
//! NVML is asked only while Windows says the GPU is awake (the sensors add more rules, see
//! [`crate::sensors::NvidiaSource`]). G-SYNC comes from NVAPI ([`crate::nvapi`]), asked
//! only about displays this GPU drives.

use super::gpu::{DriverDisplay, GpuInfo, GpuProvider, Vrr};
use crate::model::Section;
use crate::sensors::Source;
use crate::{hw, nvapi, nvml};

pub struct NvidiaGpu {
    gpu: hw::Gpu,
}

impl NvidiaGpu {
    pub fn new(gpu: hw::Gpu) -> NvidiaGpu {
        NvidiaGpu { gpu }
    }

    /// This GPU in NVML: by PCI bus and device, else by its IDs.
    fn find(&self, n: &nvml::Nvml) -> Option<nvml::Gpu> {
        let gpus = n.gpus();
        let addr = self.gpu.pci_addr;
        gpus.iter()
            .find(|g| addr.is_some_and(|(b, d, _)| g.bus.1 == b && g.bus.2 == d))
            .or_else(|| gpus.iter().find(|g| g.vendor_id == self.gpu.vendor_id && g.device_id == self.gpu.device_id))
            .cloned()
    }

    /// The details section. Read only while the GPU is awake.
    fn details(&self) -> Section {
        let mut s = Section::new("NVIDIA details (NVML)");
        if self.gpu.asleep() {
            s.note(
                "The GPU is asleep to save power (a laptop's NVIDIA GPU sleeps while nothing uses it). \
                 PC Info does not wake it for these details: start a game or a 3D app, then press Refresh.",
            );
            return s;
        }
        let n = match nvml::get() {
            Ok(n) => n,
            Err(e) => {
                s.note(format!("{e}."));
                return s;
            }
        };
        let Some(g) = self.find(n) else {
            s.note("NVML does not list this GPU.");
            return s;
        };
        // The driver number is in the Driver section already (from Windows, so it shows
        // while the GPU sleeps too).
        for (k, v) in n.details(&g).into_iter().filter(|(k, _)| k != "NVIDIA driver") {
            s.kv(k, v);
        }
        let m = n.metrics(&g);
        if let Some(p) = m.pstate {
            s.kv("Performance state now", format!("P{p}{}", if p == 0 { " (highest)" } else { "" }));
        }
        if let Some(r) = m.reasons {
            s.kv("Clocks held back by", nvml::reasons_text(r));
        }
        s
    }
}

impl GpuProvider for NvidiaGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "NVIDIA NVML"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        if !nvml::installed() {
            return Err("the NVIDIA driver's nvml.dll was not found (is the NVIDIA driver installed?)".into());
        }
        // NVML answers on a thread of its own: its first call can take a while, and a
        // laptop GPU that is waking up answers slowly.
        let gpu = self.gpu.clone();
        Ok(crate::sensors::background("sensors-nvidia", move || Some(Box::new(crate::sensors::NvidiaSource::new(gpu)) as Box<dyn Source>)))
    }

    fn telemetry_note(&self) -> Option<String> {
        // The same GPUs the sensor reads only while they are busy (NvidiaSource::new).
        (self.gpu.can_sleep || crate::collect::is_laptop()).then(|| {
            "temperature, power and clocks show only while the GPU is in use (a game or a 3D app). \
             It sleeps to save battery the rest of the time, and PC Info does not wake it just to read it. \
             Load and memory use come from Windows and always show."
                .to_string()
        })
    }

    fn info(&self) -> GpuInfo {
        GpuInfo { sections: vec![self.details()], ..Default::default() }
    }

    /// G-SYNC for each display this GPU drives. A laptop's NVIDIA GPU usually drives none
    /// (the built-in screen hangs on the integrated GPU) and may be asleep: then NVAPI is
    /// not started at all. A GPU that drives a display is awake anyway.
    fn displays(&self) -> Vec<DriverDisplay> {
        let luid = self.gpu.luid;
        let mine: Vec<_> = crate::collect::displays_win::displays()
            .into_iter()
            .filter(|d| d.adapter.LowPart == luid.LowPart && d.adapter.HighPart == luid.HighPart)
            .collect();
        if mine.is_empty() || self.gpu.asleep() {
            return Vec::new();
        }
        let Ok(n) = nvapi::get() else { return Vec::new() };
        mine.into_iter()
            .filter_map(|d| {
                let v = n.display_id(&d.gdi).and_then(|id| n.vrr(id)).ok()?;
                Some(DriverDisplay {
                    name: d.name,
                    vendor: "NVIDIA",
                    // Which flag means "turned on in the control panel" is not certain yet
                    // (see docs §17): either counts as on.
                    vrr: Some(Vrr {
                        name: "G-SYNC",
                        supported: v.possible,
                        enabled: v.possible && (v.enabled || v.in_vrr_mode),
                        how_to_enable: "NVIDIA Control Panel → Display → Set up G-SYNC → Enable G-SYNC, G-SYNC Compatible.",
                    }),
                    ..Default::default()
                })
            })
            .collect()
    }
}
