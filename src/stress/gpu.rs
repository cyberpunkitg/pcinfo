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

// ---------------------------------------------------------------------------
// Which GPU the tests run on

/// A GPU the tests can run on, as Windows lists it.
#[derive(Clone, Debug)]
pub struct TestGpu {
    /// The adapter name, as the GPU's sensors are grouped (`gpu.<name>.temp`), trimmed.
    pub name: String,
    /// Dedicated video memory (bytes).
    pub vram: u64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub integrated: bool,
}

static LIST: std::sync::OnceLock<Vec<TestGpu>> = std::sync::OnceLock::new();

fn read_list() -> Vec<TestGpu> {
    trace("gpu list");
    crate::hw::gpus()
        .into_iter()
        .map(|g| TestGpu { name: g.name.trim().to_string(), vram: g.dedicated_vram, vendor_id: g.vendor_id, device_id: g.device_id, integrated: g.integrated })
        .collect()
}

/// The GPUs, waiting for Windows if needed (it waits for the graphics lock: never call
/// this on the UI thread).
fn list() -> &'static [TestGpu] {
    LIST.get_or_init(read_list)
}

/// The GPUs, for the UI: read on a thread of its own the first time, empty until then.
pub fn gpus() -> &'static [TestGpu] {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            let _ = list();
        });
    });
    LIST.get().map_or(&[], Vec::as_slice)
}

/// `%LOCALAPPDATA%\pcinfo\test-gpu.txt`: the name of the GPU chosen for the tests. The
/// Stress and Benchmarks tabs both choose it, so it lives here and not in either's settings.
fn chosen_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("test-gpu.txt"))
}

/// The chosen GPU's name (None: the default), read from its file once.
static CHOSEN: Mutex<Option<Option<String>>> = Mutex::new(None);

/// The GPU name the user chose for the tests; None means the default ([`default_gpu`]).
pub fn chosen() -> Option<String> {
    let mut c = CHOSEN.lock().unwrap();
    c.get_or_insert_with(|| {
        chosen_path().and_then(|p| std::fs::read_to_string(p).ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    })
    .clone()
}

/// Sets the GPU for the tests (None: back to the default) and keeps the choice.
pub fn choose(name: Option<String>) {
    if let Some(p) = chosen_path() {
        let _ = match &name {
            Some(n) => std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, n)),
            None => std::fs::remove_file(&p),
        };
    }
    *CHOSEN.lock().unwrap() = Some(name);
}

/// Uses the GPU whose name contains `part` for this process only, without keeping it
/// (`gpu=<part>` on the command line).
pub fn choose_for_now(part: &str) {
    *CHOSEN.lock().unwrap() = Some(Some(part.to_string()));
}

/// Without a choice: the discrete GPU with the most video memory (the fastest, nearly
/// always), else the integrated one.
pub fn default_gpu(list: &[TestGpu]) -> Option<&TestGpu> {
    list.iter().max_by_key(|g| (!g.integrated, g.vram))
}

/// The chosen GPU in `list` (by its name, or a part of it from the command line), else
/// the default.
fn pick<'a>(list: &'a [TestGpu], chosen: Option<&str>) -> Option<&'a TestGpu> {
    let by_name = chosen.and_then(|c| {
        let c = c.trim().to_lowercase();
        list.iter().find(|g| g.name.to_lowercase() == c).or_else(|| list.iter().find(|g| g.name.to_lowercase().contains(&c)))
    });
    by_name.or_else(|| default_gpu(list))
}

/// The GPU the GPU tests and the 3D score run on, and whose sensors their limits, charts
/// and reports use. For the UI: None until the GPU list is read.
pub fn test_gpu() -> Option<TestGpu> {
    pick(gpus(), chosen().as_deref()).cloned()
}

/// Of the GPU sensors whose id ends with `suffix` (`.temp`, `.tbp`...), the ones of the
/// GPU the tests run on: the highest value. While that GPU is not known yet (the first
/// second), the highest of all GPUs.
pub fn sensor_max(snap: &[crate::sensors::Sensor], suffix: &str) -> Option<f64> {
    test_sensors(snap, suffix).map(|s| s.value).reduce(f64::max)
}

/// The sensors of the GPU the tests run on whose id ends with `suffix` (of every GPU while
/// that GPU is not known yet).
pub fn test_sensors<'a>(snap: &'a [crate::sensors::Sensor], suffix: &str) -> impl Iterator<Item = &'a crate::sensors::Sensor> + use<'a> {
    let name = test_gpu().map(|g| g.name);
    let suffix = suffix.to_string();
    snap.iter().filter(move |s| s.id.starts_with("gpu.") && s.id.ends_with(&suffix) && name.as_ref().is_none_or(|n| s.group.trim() == n))
}

/// The wgpu adapter of `want`: same PCI IDs, Direct3D 12 before Vulkan, then the same name
/// (two cards of one model). Direct3D 12 first because most games use it, so results
/// compare between PCs (on the RX 9070 XT the first graphics test ran 20 % faster on it).
fn find_adapter(instance: &wgpu::Instance, backends: wgpu::Backends, want: &TestGpu) -> Option<wgpu::Adapter> {
    let all = pollster::block_on(instance.enumerate_adapters(backends));
    all.into_iter()
        .filter(|a| {
            let i = a.get_info();
            i.vendor == want.vendor_id && i.device == want.device_id
        })
        .max_by_key(|a| {
            let i = a.get_info();
            (i.backend == wgpu::Backend::Dx12, i.name.trim() == want.name)
        })
}

pub fn open() -> Result<Gpu, String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    // `PCINFO_GPU_BACKEND` = dx12 | vulkan picks one API (for comparing drivers).
    desc.backends = match std::env::var("PCINFO_GPU_BACKEND").as_deref() {
        Ok("dx12") => wgpu::Backends::DX12,
        Ok("vulkan") => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
    };
    let backends = desc.backends;
    trace("instance");
    // Ask for "out of memory" errors before the driver starts paging video memory to RAM.
    desc.memory_budget_thresholds = wgpu::MemoryBudgetThresholds { for_resource_creation: Some(92), for_device_loss: None };
    // Read before the graphics lock below: reading the list takes it too.
    let want = pick(list(), chosen().as_deref()).cloned();
    let gfx = crate::win::gfx_lock();
    let instance = wgpu::Instance::new(desc);
    trace("request_adapter");
    let adapter = match want.as_ref().and_then(|w| find_adapter(&instance, backends, w)) {
        Some(a) => a,
        // Not found among wgpu's adapters (or no GPU list): the most powerful GPU.
        None => pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU for the test: {e}"))?,
    };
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
    let vram = list().iter().find(|g| g.name == info.name.trim()).map(|g| g.vram);
    trace("open done");
    Ok(Gpu { device, queue, name: info.name.clone(), backend: format!("{:?}", info.backend), vram, lost })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn g(name: &str, vram_gb: u64, integrated: bool) -> TestGpu {
        TestGpu { name: name.into(), vram: vram_gb << 30, vendor_id: 0, device_id: 0, integrated }
    }

    #[test]
    fn default_is_the_biggest_discrete_gpu() {
        // The 660M laptop: the integrated GPU is listed first and has some memory of its own.
        let list = [g("AMD Radeon(TM) 660M", 0, true), g("NVIDIA GeForce RTX 4050 Laptop GPU", 6, false)];
        assert_eq!(pick(&list, None).unwrap().name, "NVIDIA GeForce RTX 4050 Laptop GPU");
        let two = [g("Small", 4, false), g("Big", 16, false), g("iGPU", 0, true)];
        assert_eq!(pick(&two, None).unwrap().name, "Big");
        // Only integrated graphics.
        assert_eq!(pick(&[g("Intel(R) UHD Graphics", 0, true)], None).unwrap().name, "Intel(R) UHD Graphics");
        assert!(pick(&[], None).is_none());
    }

    #[test]
    fn chosen_by_name_or_part_of_it() {
        let list = [g("Intel(R) UHD Graphics", 0, true), g("NVIDIA GeForce RTX 3050 Laptop GPU", 4, false)];
        assert_eq!(pick(&list, Some("Intel(R) UHD Graphics")).unwrap().name, "Intel(R) UHD Graphics");
        assert_eq!(pick(&list, Some("uhd")).unwrap().name, "Intel(R) UHD Graphics");
        // A GPU that is gone (a card taken out): the default.
        assert_eq!(pick(&list, Some("Radeon")).unwrap().name, "NVIDIA GeForce RTX 3050 Laptop GPU");
    }
}
