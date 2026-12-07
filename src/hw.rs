//! Who made the hardware (stage 8, phase 2, step 1): the CPU's vendor from CPUID, every
//! graphics adapter with its PCI vendor ID, which GPU is built into the processor, and
//! which one Windows lets sleep while idle (a laptop's switchable graphics). The later
//! steps choose the AMD / Intel / NVIDIA code from this.
//!
//! Nothing here wakes a sleeping GPU: the adapter list comes from DXGI, the adapter type
//! from the Windows graphics kernel (D3DKMT), the power state from the PnP manager.

use crate::collect::pci;
use crate::win;
use std::ffi::c_void;
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::Foundation::LUID;
use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERTYPE,
};
use windows::core::GUID;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Vendor {
    Amd,
    Intel,
    Nvidia,
    Other,
}

impl Vendor {
    /// From a PCI vendor ID.
    pub fn from_pci(id: u32) -> Vendor {
        match id {
            0x1002 | 0x1022 => Vendor::Amd,
            0x8086 => Vendor::Intel,
            0x10DE => Vendor::Nvidia,
            _ => Vendor::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            Vendor::Nvidia => "NVIDIA",
            Vendor::Other => "other",
        }
    }
}

/// The CPU's vendor, from the CPUID vendor string.
pub fn cpu_vendor() -> Vendor {
    match crate::collect::cpu::vendor().as_str() {
        "AuthenticAMD" => Vendor::Amd,
        "GenuineIntel" => Vendor::Intel,
        _ => Vendor::Other,
    }
}

#[derive(Clone, Debug)]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub luid: LUID,
    pub dedicated_vram: u64,
    /// Built into the processor (uses the system RAM).
    pub integrated: bool,
    /// Where `integrated` comes from: Windows itself, or a guess (see [`guess_integrated`]).
    pub integrated_from_windows: bool,
    /// Windows powers it off while nothing uses it: the discrete GPU of switchable
    /// graphics with runtime power management. (Desktop cards report runtime power
    /// management too, but one that drives a monitor stays on.)
    pub can_sleep: bool,
    /// Its PnP device node: power state and device properties.
    pub devinst: Option<u32>,
    /// PCI (bus, device, function).
    pub pci_addr: Option<(u32, u32, u32)>,
}

impl Gpu {
    /// LUID as the GPU load counters and ADLX write it: `luid_0x00000000_0x0000D1E2`.
    pub fn pdh_luid(&self) -> String {
        format!("luid_0x{:08X}_0x{:08X}", self.luid.HighPart as u32, self.luid.LowPart)
    }

    /// Asleep right now (only a GPU that can sleep ever is).
    pub fn asleep(&self) -> bool {
        self.devinst.is_some_and(|d| !awake(d))
    }

    /// "Discrete" / "Integrated (in the processor)", and whether it sleeps.
    pub fn kind(&self) -> String {
        let base = if self.integrated { "Integrated (in the processor)" } else { "Discrete" };
        if self.can_sleep { format!("{base}, powered off by Windows while idle") } else { base.to_string() }
    }
}

// D3DKMT_ADAPTERTYPE bits (d3dkmthk.h).
const HYBRID_DISCRETE: u32 = 1 << 4;
const HYBRID_INTEGRATED: u32 = 1 << 5;
const RUNTIME_POWER_MANAGEMENT: u32 = 1 << 13;

/// The adapter type flags Windows keeps for an adapter.
fn adapter_type(luid: LUID) -> Option<u32> {
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        if D3DKMTOpenAdapterFromLuid(&mut open).is_err() {
            return None;
        }
        let mut value = 0u32;
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERTYPE,
            pPrivateDriverData: &mut value as *mut u32 as *mut c_void,
            PrivateDriverDataSize: 4,
        };
        let r = D3DKMTQueryAdapterInfo(&mut q);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        r.is_ok().then_some(value)
    }
}

/// Windows marks integrated and discrete GPUs only on switchable-graphics machines. On
/// others: Intel GPUs with little memory of their own are the processor's (Arc cards have
/// 4 GB or more), and AMD names its processor graphics "... Graphics" ("AMD Radeon(TM)
/// Graphics", "Radeon 780M Graphics", "Radeon RX Vega 11 Graphics"), its cards not.
pub fn guess_integrated(vendor: Vendor, name: &str, dedicated_vram: u64) -> bool {
    match vendor {
        Vendor::Intel => dedicated_vram < 2 << 30,
        Vendor::Amd => name.to_ascii_lowercase().contains("graphics"),
        _ => false,
    }
}

/// `DEVPKEY_Gpu_Luid`: a display adapter's LUID on its device node.
const GPU_LUID: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x60b193cb_5276_4d0f_96fc_f173abad3ec6), pid: 2 };

/// Every hardware graphics adapter (not the Microsoft Basic Render Driver).
pub fn gpus() -> Vec<Gpu> {
    let nodes = pci::display_nodes();
    let node_luid = |d: &pci::DisplayNode| pci::prop_raw(d.devinst, &GPU_LUID).and_then(|b| Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?)));
    win::adapters()
        .into_iter()
        .filter(|a| !a.software)
        .map(|a| {
            let vendor = Vendor::from_pci(a.vendor_id);
            let flags = adapter_type(a.luid).unwrap_or(0);
            let windows_says = flags & (HYBRID_DISCRETE | HYBRID_INTEGRATED) != 0;
            let integrated = if windows_says { flags & HYBRID_INTEGRATED != 0 } else { guess_integrated(vendor, &a.name, a.dedicated_vram) };
            let luid = (a.luid.HighPart as u32 as u64) << 32 | a.luid.LowPart as u64;
            let same_ids = |d: &&pci::DisplayNode| d.vendor as u32 == a.vendor_id && d.device as u32 == a.device_id;
            let devinst = nodes.iter().find(|d| node_luid(d) == Some(luid)).or_else(|| {
                let mut m = nodes.iter().filter(same_ids);
                match (m.next(), m.next()) {
                    (Some(d), None) => Some(d),
                    _ => None,
                }
            });
            Gpu {
                vendor,
                vendor_id: a.vendor_id,
                device_id: a.device_id,
                luid: a.luid,
                dedicated_vram: a.dedicated_vram,
                integrated,
                integrated_from_windows: windows_says,
                can_sleep: flags & HYBRID_DISCRETE != 0 && flags & RUNTIME_POWER_MANAGEMENT != 0,
                devinst: devinst.map(|d| d.devinst),
                pci_addr: devinst.and_then(|d| d.addr),
                name: a.name,
            }
        })
        .collect()
}

/// PCI power state Windows last set for a device: 0 = D0 (on) ... 3 = D3 (asleep). Read from
/// the PnP manager (`DEVPKEY_Device_PowerData`), so the device itself is not touched.
pub fn power_state(devinst: u32) -> Option<u32> {
    let raw = pci::prop_raw(devinst, &windows::Win32::Devices::Properties::DEVPKEY_Device_PowerData)?;
    // CM_POWER_DATA: PD_Size (u32), PD_MostRecentPowerState (DEVICE_POWER_STATE: 1 = D0 ... 4 = D3).
    let s = u32::from_le_bytes(raw.get(4..8)?.try_into().ok()?);
    (1..=4).contains(&s).then(|| s - 1)
}

/// Awake (D0), or the state is unknown: better one question too many than no data at all.
pub fn awake(devinst: u32) -> bool {
    power_state(devinst).is_none_or(|s| s == 0)
}

/// What was found, one line each (for `--dump` and `--hwtest`).
pub fn describe() -> String {
    let mut o = format!("hw cpu vendor: {} ({})\n", cpu_vendor().label(), crate::collect::cpu::vendor());
    for g in gpus() {
        let state = g.devinst.and_then(power_state).map_or("?".to_string(), |s| format!("D{s}"));
        o += &format!(
            "hw gpu: {} | {} {:04X}:{:04X} | {} ({}) | adapter flags {:#06x} | {} MB own memory | power state {state} | device node {}\n",
            g.name,
            g.vendor.label(),
            g.vendor_id,
            g.device_id,
            g.kind(),
            if g.integrated_from_windows { "Windows" } else { "guessed" },
            adapter_type(g.luid).unwrap_or(0),
            g.dedicated_vram >> 20,
            if g.devinst.is_some() { "found" } else { "not found" },
        );
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrated_guess() {
        assert!(guess_integrated(Vendor::Amd, "AMD Radeon(TM) Graphics", 512 << 20));
        assert!(guess_integrated(Vendor::Amd, "AMD Radeon 780M Graphics", 4 << 30));
        assert!(guess_integrated(Vendor::Amd, "AMD Radeon(TM) RX Vega 11 Graphics", 2 << 30));
        assert!(!guess_integrated(Vendor::Amd, "AMD Radeon RX 9070 XT", 16 << 30));
        assert!(guess_integrated(Vendor::Intel, "Intel(R) UHD Graphics", 128 << 20));
        assert!(!guess_integrated(Vendor::Intel, "Intel(R) Arc(TM) A770 Graphics", 16 << 30));
        assert!(!guess_integrated(Vendor::Nvidia, "NVIDIA GeForce RTX 3050 Laptop GPU", 4 << 30));
        assert_eq!(Vendor::from_pci(0x10DE), Vendor::Nvidia);
        assert_eq!(Vendor::from_pci(0x8086), Vendor::Intel);
    }
}
