//! Direct3D 12 capabilities of an adapter (GPU-Z style "DirectX support"), and
//! Resizable BAR detection that works for any vendor: D3D12 reports GPU upload
//! heaps only when the CPU can see all of VRAM, i.e. Resizable BAR / SAM is on.

use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1};
use windows::core::Interface;

#[derive(Clone, Debug, Default)]
pub struct D3dCaps {
    pub feature_level: String,
    pub shader_model: String,
    pub raytracing_tier: String,
    pub mesh_shader_tier: String,
    pub vrs_tier: String,
    pub sampler_feedback_tier: String,
    /// Some(true) when Resizable BAR / SAM is active for this adapter.
    pub resizable_bar: Option<bool>,
}

/// Capabilities for the adapter whose LUID matches, by DXGI index order otherwise.
pub fn caps_for_luid(low: u32, high: i32) -> Option<D3dCaps> {
    let _gfx = crate::win::gfx_lock();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let d = a.GetDesc1().ok()?;
            if d.AdapterLuid.LowPart == low && d.AdapterLuid.HighPart == high {
                return caps(&a);
            }
        }
    }
    None
}

fn caps(adapter: &IDXGIAdapter1) -> Option<D3dCaps> {
    unsafe {
        let mut dev: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter.cast::<windows::core::IUnknown>().ok()?, D3D_FEATURE_LEVEL_11_0, &mut dev).ok()?;
        let dev = dev?;
        let mut c = D3dCaps::default();

        let levels = [
            D3D_FEATURE_LEVEL_12_2,
            D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_0,
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
        ];
        let mut fl = D3D12_FEATURE_DATA_FEATURE_LEVELS {
            NumFeatureLevels: levels.len() as u32,
            pFeatureLevelsRequested: levels.as_ptr(),
            ..Default::default()
        };
        if dev.CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &mut fl as *mut _ as *mut _, size_of_val(&fl) as u32).is_ok() {
            let v = fl.MaxSupportedFeatureLevel.0;
            c.feature_level = format!("{}_{}", v >> 12, (v >> 8) & 0xF);
        }

        // Ask for the newest shader model this SDK knows, stepping down until the runtime accepts.
        for sm in (0x60..=0x69).rev() {
            let mut d = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL(sm) };
            if dev.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &mut d as *mut _ as *mut _, size_of_val(&d) as u32).is_ok() {
                let v = d.HighestShaderModel.0;
                c.shader_model = format!("{}.{}", v >> 4, v & 0xF);
                break;
            }
        }

        let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        if dev.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &mut o5 as *mut _ as *mut _, size_of_val(&o5) as u32).is_ok() {
            c.raytracing_tier = match o5.RaytracingTier.0 {
                0 => "Not supported".into(),
                10 => "Tier 1.0".into(),
                11 => "Tier 1.1".into(),
                12 => "Tier 1.2".into(),
                v => format!("Tier {}.{}", v / 10, v % 10),
            };
        }
        let mut o6 = D3D12_FEATURE_DATA_D3D12_OPTIONS6::default();
        if dev.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS6, &mut o6 as *mut _ as *mut _, size_of_val(&o6) as u32).is_ok() {
            c.vrs_tier = tier(o6.VariableShadingRateTier.0);
        }
        let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        if dev.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &mut o7 as *mut _ as *mut _, size_of_val(&o7) as u32).is_ok() {
            c.mesh_shader_tier = tier(o7.MeshShaderTier.0 / 10);
            c.sampler_feedback_tier = match o7.SamplerFeedbackTier.0 {
                0 => "Not supported".into(),
                90 => "Tier 0.9".into(),
                100 => "Tier 1.0".into(),
                v => format!("{v}"),
            };
        }
        let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        if dev.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, &mut o16 as *mut _ as *mut _, size_of_val(&o16) as u32).is_ok() {
            c.resizable_bar = Some(o16.GPUUploadHeapSupported.as_bool());
        }
        Some(c)
    }
}

fn tier(v: i32) -> String {
    if v == 0 { "Not supported".into() } else { format!("Tier {v}") }
}
