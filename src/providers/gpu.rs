//! Graphics cards behind one interface: AMD through ADLX, NVIDIA through NVML, any other
//! with what Windows itself reports (its load and memory counters come for every GPU from
//! the Windows counters source, whatever the vendor).

use crate::hw::{self, Vendor};
use crate::sensors::Source;

pub trait GpuProvider: Send + Sync {
    /// The adapter: name, vendor, LUID, integrated or not, PnP node.
    fn gpu(&self) -> &hw::Gpu;

    /// Where the vendor data comes from, for messages ("AMD ADLX").
    fn library(&self) -> &'static str;

    /// Live sensors with the common names (`gpu.<name>.temp`, `.tbp`, `.clock`...), or why
    /// there are none.
    fn telemetry(&self) -> Result<Box<dyn Source>, String>;
}

/// One provider per hardware GPU.
pub fn all() -> Vec<Box<dyn GpuProvider>> {
    hw::gpus()
        .into_iter()
        .map(|g| -> Box<dyn GpuProvider> {
            match g.vendor {
                Vendor::Amd => Box::new(AmdGpu::new(g)),
                Vendor::Nvidia => Box::new(NvidiaGpu { gpu: g }),
                _ => Box::new(GenericGpu { gpu: g }),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------

pub struct AmdGpu {
    gpu: hw::Gpu,
    /// The GPU's index in ADLX, or why ADLX cannot be used.
    adlx: Result<usize, String>,
}

impl AmdGpu {
    fn new(gpu: hw::Gpu) -> AmdGpu {
        let adlx = crate::adlx::init().and_then(|_| {
            let luid = gpu.pdh_luid();
            (0..crate::adlx::gpu_count())
                .find(|&i| crate::adlx::get(&crate::adlx::gpu_info(i), "", "luid").is_some_and(|l| l.eq_ignore_ascii_case(&luid)))
                .ok_or_else(|| "the AMD driver does not list this GPU".to_string())
        });
        AmdGpu { gpu, adlx }
    }
}

impl GpuProvider for AmdGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "AMD ADLX"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        let idx = self.adlx.clone()?;
        Ok(Box::new(crate::sensors::AdlxSource::new(idx, self.gpu.name.clone())))
    }
}

// ---------------------------------------------------------------------------

pub struct NvidiaGpu {
    gpu: hw::Gpu,
}

impl GpuProvider for NvidiaGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "NVIDIA NVML"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        if !crate::nvml::installed() {
            return Err("the NVIDIA driver's nvml.dll was not found (is the NVIDIA driver installed?)".into());
        }
        // NVML answers on a thread of its own: its first call can take a while, and a
        // laptop GPU that is waking up answers slowly.
        let gpu = self.gpu.clone();
        Ok(crate::sensors::background("sensors-nvidia", move || Some(Box::new(crate::sensors::NvidiaSource::new(gpu)) as Box<dyn Source>)))
    }
}

// ---------------------------------------------------------------------------

pub struct GenericGpu {
    gpu: hw::Gpu,
}

impl GpuProvider for GenericGpu {
    fn gpu(&self) -> &hw::Gpu {
        &self.gpu
    }

    fn library(&self) -> &'static str {
        "Windows"
    }

    fn telemetry(&self) -> Result<Box<dyn Source>, String> {
        Err(match self.gpu.vendor {
            Vendor::Intel => "temperature and power of Intel graphics are not read yet (planned: Intel IGCL); load and memory use come from Windows",
            _ => "no temperature or power readings for this GPU; load and memory use come from Windows",
        }
        .into())
    }
}
