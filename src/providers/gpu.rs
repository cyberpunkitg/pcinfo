//! Graphics cards behind one interface: AMD through ADLX ([`super::amd_gpu`]), NVIDIA
//! through NVML ([`super::nvidia_gpu`]), any other with what Windows itself reports (its
//! load and memory counters come for every GPU from the Windows counters source, whatever
//! the vendor).
//!
//! Most functions of the trait have a default body ("nothing known"): a vendor implements
//! only what its library can tell, and the tabs show the rest as unknown.

use crate::hw::{self, Vendor};
use crate::model::Section;
use crate::sensors::Source;

pub use super::amd_gpu::AmdGpu;
pub use super::nvidia_gpu::NvidiaGpu;

pub trait GpuProvider: Send + Sync {
    /// The adapter: name, vendor, LUID, integrated or not, PnP node.
    fn gpu(&self) -> &hw::Gpu;

    /// Where the vendor data comes from, for messages ("AMD ADLX").
    fn library(&self) -> &'static str;

    /// Live sensors with the common names (`gpu.<name>.temp`, `.tbp`, `.clock`...), or why
    /// there are none.
    fn telemetry(&self) -> Result<Box<dyn Source>, String>;

    /// What the vendor library adds to the GPU tab.
    fn info(&self) -> GpuInfo {
        GpuInfo::default()
    }

    /// The real PCIe link (generation, lanes) when the vendor knows it better than Windows:
    /// Windows sees only the switch inside RDNA cards.
    fn pcie_link(&self) -> Option<(u32, u32)> {
        None
    }

    /// The vendor's own Resizable BAR switch (AMD Smart Access Memory).
    fn resizable_bar(&self) -> Option<VendorBar> {
        None
    }
}

/// What a vendor library tells about a GPU beyond Windows, for the GPU tab. Every field is
/// optional: each vendor fills what its library knows.
#[derive(Default)]
pub struct GpuInfo {
    /// The board as the vendor names it ("ASRock Navi48 XTX G292 16GB 304W").
    pub board: Option<String>,
    /// "RDNA4", "Ampere (CUDA compute capability 8.6)"...
    pub architecture: Option<String>,
    pub revision: Option<String>,
    /// "Discrete" / "Integrated", as the driver says.
    pub kind: Option<String>,
    pub vram_type: Option<String>,
    /// Peak memory bandwidth, GB/s.
    pub vram_bandwidth: Option<f64>,
    /// Video BIOS rows: version, part number, date.
    pub vbios: Vec<(&'static str, String)>,
    /// Driver rows ("AMD Software", "Driver build"...).
    pub driver: Vec<(&'static str, String)>,
    /// The vendor's driver release date ("2026-11-18"); shown with its age in place of
    /// the date Windows has.
    pub driver_date: Option<String>,
    /// The vendor's own sections, shown after DirectX (NVIDIA details, the driver's
    /// tuning ranges), or a note on why the library gave nothing.
    pub sections: Vec<Section>,
}

/// A vendor's Resizable BAR switch: its name ("AMD SAM") and state.
pub struct VendorBar {
    pub name: &'static str,
    pub supported: bool,
    pub enabled: bool,
}

/// One provider per hardware GPU, in Windows' adapter order.
pub fn all() -> Vec<Box<dyn GpuProvider>> {
    hw::gpus()
        .into_iter()
        .map(|g| -> Box<dyn GpuProvider> {
            match g.vendor {
                Vendor::Amd => Box::new(AmdGpu::new(g)),
                Vendor::Nvidia => Box::new(NvidiaGpu::new(g)),
                _ => Box::new(GenericGpu { gpu: g }),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------

/// Any other GPU (Intel for now): only what Windows reports.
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
