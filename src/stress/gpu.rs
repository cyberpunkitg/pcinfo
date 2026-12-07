//! The GPU device the GPU tests use: a wgpu device of their own (Direct3D 12 or Vulkan),
//! separate from the one the window draws with, so a test's load or a driver reset does
//! not take the window down with it.

use eframe::wgpu;
use std::sync::{Arc, Mutex};

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    pub backend: String,
    /// Dedicated video memory (from DXGI), if known.
    pub vram: Option<u64>,
    /// Set when the driver drops the device (a reset after a hang, often from an unstable
    /// GPU overclock).
    pub lost: Arc<Mutex<Option<String>>>,
}

/// Debug trace (`PCINFO_GPU_TRACE=<file>`): timestamped steps, for finding where GPU setup
/// stops.
pub fn trace(what: &str) {
    if let Some(path) = std::env::var_os("PCINFO_GPU_TRACE") {
        use std::io::Write;
        static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let t = T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{t:8.3} [{:?}] {what}", std::thread::current().name().unwrap_or("?"));
        }
    }
}

pub fn open() -> Result<Gpu, String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    // `PCINFO_GPU_BACKEND` = dx12 | vulkan picks one API (for comparing drivers).
    desc.backends = match std::env::var("PCINFO_GPU_BACKEND").as_deref() {
        Ok("dx12") => wgpu::Backends::DX12,
        Ok("vulkan") => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
    };
    trace("instance");
    // Ask for "out of memory" errors before the driver starts paging video memory to RAM.
    desc.memory_budget_thresholds = wgpu::MemoryBudgetThresholds { for_resource_creation: Some(92), for_device_loss: None };
    let gfx = crate::win::gfx_lock();
    let instance = wgpu::Instance::new(desc);
    trace("request_adapter");
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .map_err(|e| format!("no GPU for the test: {e}"))?;
    let info = adapter.get_info();
    trace(&format!("adapter {} {:?}; request_device", info.name, info.backend));
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("pcinfo stress"),
        required_features: wgpu::Features::empty(),
        required_limits: adapter.limits(),
        experimental_features: Default::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: Default::default(),
    }))
    .map_err(|e| format!("cannot open the GPU: {e}"))?;
    drop(gfx);
    trace("device ready");
    let lost = Arc::new(Mutex::new(None));
    {
        let l = lost.clone();
        device.set_device_lost_callback(move |reason, msg| {
            *l.lock().unwrap() = Some(format!("{reason:?}: {msg}"));
        });
        // Errors nobody catches would panic by default; out of memory and internal driver
        // errors (what a crashing GPU produces) end the test with a message instead.
        let l = lost.clone();
        device.on_uncaptured_error(Arc::new(move |e| {
            let mut g = l.lock().unwrap();
            if g.is_none() {
                *g = Some(e.to_string().lines().find(|x| !x.trim().is_empty()).unwrap_or("GPU error").trim().to_string());
            }
        }));
    }
    trace("dxgi");
    let vram = crate::win::adapters().into_iter().filter(|a| !a.software).find(|a| a.name.trim() == info.name.trim()).map(|a| a.dedicated_vram);
    trace("open done");
    Ok(Gpu { device, queue, name: info.name.clone(), backend: format!("{:?}", info.backend), vram, lost })
}

/// The GPU with the most dedicated video memory (name, bytes), from DXGI: what the
/// settings page shows before a test opens the device. Read on a thread of its own the
/// first time (it waits for the graphics lock, which the UI thread must never do);
/// None until then.
pub fn main_gpu() -> Option<(String, u64)> {
    static G: std::sync::OnceLock<Option<(String, u64)>> = std::sync::OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            trace("main_gpu");
            let _ = G.set(crate::win::adapters().into_iter().filter(|a| !a.software).max_by_key(|a| a.dedicated_vram).map(|a| (a.name.trim().to_string(), a.dedicated_vram)));
        });
    });
    G.get().cloned().flatten()
}

impl Gpu {
    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Maps the given MAP_READ buffers (after the work that fills them was submitted),
    /// waits, and returns their contents (empty if the device was lost).
    pub fn read_back(&self, bufs: &[&wgpu::Buffer]) -> Vec<Vec<u8>> {
        for b in bufs {
            b.map_async(wgpu::MapMode::Read, .., |_| {});
        }
        self.wait();
        bufs.iter()
            .map(|b| {
                let v = b.get_mapped_range(..).map(|v| v.to_vec()).unwrap_or_default();
                b.unmap();
                v
            })
            .collect()
    }

    pub fn buffer(&self, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
    }

    /// Bind group layout + pipeline layout whose bindings are, in order, the given kinds
    /// (all in group 0), seen by the given shader stages. Shared by every entry point of
    /// a shader so one bind group fits them all, whichever bindings each one uses.
    pub fn layout(&self, stages: wgpu::ShaderStages, binds: &[Bind]) -> (wgpu::BindGroupLayout, wgpu::PipelineLayout) {
        let buffer = |ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
        let texture = |sample_type| wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let entries: Vec<wgpu::BindGroupLayoutEntry> = binds
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: stages,
                ty: match b {
                    Bind::Storage => buffer(wgpu::BufferBindingType::Storage { read_only: false }),
                    Bind::Uniform => buffer(wgpu::BufferBindingType::Uniform),
                    Bind::TexU32 => texture(wgpu::TextureSampleType::Uint),
                    Bind::TexF32 => texture(wgpu::TextureSampleType::Float { filterable: false }),
                },
                count: None,
            })
            .collect();
        let bgl = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries });
        let pl = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        (bgl, pl)
    }

    pub fn compute(&self, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, entry: &str) -> wgpu::ComputePipeline {
        self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(layout), module, entry_point: Some(entry), compilation_options: Default::default(), cache: None })
    }

    pub fn bind(&self, layout: &wgpu::BindGroupLayout, resources: &[wgpu::BindingResource]) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry> = resources.iter().enumerate().map(|(i, r)| wgpu::BindGroupEntry { binding: i as u32, resource: r.clone() }).collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
    }

    /// Why the device stopped working, if it did: lost (driver reset) or an error the
    /// driver reported.
    pub fn lost(&self) -> Option<String> {
        self.lost.lock().unwrap().clone()
    }
}

#[derive(Clone, Copy)]
pub enum Bind {
    Storage,
    Uniform,
    /// texture_2d<u32>
    TexU32,
    /// texture_2d<f32>, read with textureLoad
    TexF32,
}

pub fn u32s(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
