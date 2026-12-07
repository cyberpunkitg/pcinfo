//! 3D Adaptive: renders a heavy procedural scene (ray marching through a twisted tunnel
//! of blended spheres and boxes, with noise, soft shadows and ambient occlusion) off
//! screen, as fast as the chosen load pattern allows.
//!
//! Error check: the scene is rendered from a fixed set of views, so the same frame comes
//! up again and again. For every frame the GPU also writes the exact bits of each pixel's
//! colour into a second target and reduces them to a checksum. Equal frames must give
//! equal checksums; the first two agreeing renders of a frame become its reference (the
//! same vote as the CPU test). A different checksum means the GPU computed a different
//! picture: an unstable core clock / undervolt or VRAM error. A driver reset after a
//! hang is reported too.

use super::gpu;
use super::{Limits, NO_CPU, Preview, Run, Verdict, Votes, Worker};
use eframe::wgpu;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum GpuLoad {
    Steady,
    Variable,
    Switch,
    CoilWhine,
}

impl GpuLoad {
    pub const ALL: [GpuLoad; 4] = [GpuLoad::Steady, GpuLoad::Variable, GpuLoad::Switch, GpuLoad::CoilWhine];
    pub fn label(self) -> &'static str {
        match self {
            GpuLoad::Steady => "Steady",
            GpuLoad::Variable => "Variable",
            GpuLoad::Switch => "Switch",
            GpuLoad::CoilWhine => "Coil whine",
        }
    }
    pub fn about(self) -> &'static str {
        match self {
            GpuLoad::Steady => "Full load all the time: the most heat, for checking cooling and a steady overclock.",
            GpuLoad::Variable => "The scene gets lighter and heavier every few seconds, so clock, voltage and power keep moving: finds undervolts that fail on transitions.",
            GpuLoad::Switch => "Full load and no load in turn: tests how the power supply and the card's power stages handle sudden steps.",
            GpuLoad::CoilWhine => "A light scene at frame rates that step from 30 to several thousand per second, to find the rates at which the card's coils whine.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Complexity {
    Light,
    Heavy,
    Extreme,
    Custom,
}

impl Complexity {
    pub const ALL: [Complexity; 4] = [Complexity::Light, Complexity::Heavy, Complexity::Extreme, Complexity::Custom];
    pub fn label(self) -> &'static str {
        match self {
            Complexity::Light => "Light",
            Complexity::Heavy => "Heavy",
            Complexity::Extreme => "Extreme",
            Complexity::Custom => "Custom",
        }
    }
}

pub const RESOLUTIONS: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Gpu3dSettings {
    pub load: GpuLoad,
    pub complexity: Complexity,
    /// Ray-marching steps and noise octaves for Custom.
    pub steps: u32,
    pub octaves: u32,
    /// Index into [`RESOLUTIONS`].
    pub resolution: usize,
    /// Switch: length of each load and each idle phase.
    pub switch_ms: u32,
}

impl Default for Gpu3dSettings {
    fn default() -> Self {
        Gpu3dSettings { load: GpuLoad::Steady, complexity: Complexity::Heavy, steps: 200, octaves: 3, resolution: 1, switch_ms: 500 }
    }
}

impl Gpu3dSettings {
    /// (steps, noise octaves, shadow steps) at full complexity.
    pub fn shape(&self) -> (u32, u32, u32) {
        let (steps, octaves) = match (self.load, self.complexity) {
            (GpuLoad::CoilWhine, _) => (24, 0),
            (_, Complexity::Light) => (64, 1),
            (_, Complexity::Heavy) => (160, 3),
            (_, Complexity::Extreme) => (320, 5),
            (_, Complexity::Custom) => (self.steps.clamp(8, 1024), self.octaves.min(8)),
        };
        (steps, octaves, if self.load == GpuLoad::CoilWhine { 0 } else { (steps / 4).clamp(8, 96) })
    }

    pub fn size(&self) -> (u32, u32) {
        if self.load == GpuLoad::CoilWhine { (640, 360) } else { RESOLUTIONS[self.resolution.min(RESOLUTIONS.len() - 1)] }
    }
}

pub const SHADER: &str = r#"
struct P { res: vec2<f32>, steps: u32, octaves: u32, view: u32, slot: u32, shadow: u32, fault: u32 }
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var raw_tex: texture_2d<u32>;
@group(0) @binding(2) var<storage, read_write> ring: array<atomic<u32>>;
@group(0) @binding(3) var color_tex: texture_2d<f32>;
@group(0) @binding(4) var<storage, read_write> prev: array<u32>;

const PW: u32 = 480u;
const PH: u32 = 270u;

fn hash1(x: u32) -> u32 {
    var v = x;
    v ^= v >> 16u; v *= 0x7feb352du;
    v ^= v >> 15u; v *= 0x846ca68bu;
    v ^= v >> 16u;
    return v;
}

fn h3(x: vec3<f32>) -> f32 {
    let q = bitcast<vec3<u32>>(vec3<i32>(floor(x)));
    return f32(hash1(q.x ^ hash1(q.y ^ hash1(q.z))) & 0xFFFFFFu) / 16777216.0;
}

fn noise(x: vec3<f32>) -> f32 {
    let i = floor(x);
    let f = fract(x);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(h3(i), h3(i + vec3(1.0, 0.0, 0.0)), u.x), mix(h3(i + vec3(0.0, 1.0, 0.0)), h3(i + vec3(1.0, 1.0, 0.0)), u.x), u.y);
    let b = mix(mix(h3(i + vec3(0.0, 0.0, 1.0)), h3(i + vec3(1.0, 0.0, 1.0)), u.x), mix(h3(i + vec3(0.0, 1.0, 1.0)), h3(i + vec3(1.0, 1.0, 1.0)), u.x), u.y);
    return mix(a, b, u.z);
}

fn fbm(x: vec3<f32>) -> f32 {
    var a = 0.5;
    var s = 0.0;
    var q = x;
    for (var i = 0u; i < p.octaves; i++) {
        s += a * noise(q);
        q = q * 2.03 + vec3(1.7, 9.2, 3.1);
        a *= 0.5;
    }
    return s;
}

fn sd_box(q: vec3<f32>, b: vec3<f32>) -> f32 {
    let d = abs(q) - b;
    return length(max(d, vec3(0.0))) + min(max(d.x, max(d.y, d.z)), 0.0);
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn rot(a: f32) -> mat2x2<f32> {
    let c = cos(a);
    let s = sin(a);
    return mat2x2<f32>(c, s, -s, c);
}

fn map(q: vec3<f32>) -> f32 {
    let xy = rot(q.z * 0.11) * q.xy;
    let w = vec3(xy, q.z);
    let r = length(w.xy);
    let tunnel = 3.2 - r;
    let c = w - 2.0 * round(w * 0.5);
    let objs = smin(length(c) - 0.42, sd_box(c, vec3(0.28)) - 0.06, 0.25);
    // The blobs line the walls (radius 1.5 to 2.9), leaving the middle clear for the camera.
    let d = min(tunnel, max(objs, abs(r - 2.2) - 0.7));
    return d + (fbm(q * 1.7) - 0.25) * 0.12;
}

fn normal(x: vec3<f32>) -> vec3<f32> {
    let e = vec2(0.002, -0.002);
    return normalize(e.xyy * map(x + e.xyy) + e.yyx * map(x + e.yyx) + e.yxy * map(x + e.yxy) + e.xxx * map(x + e.xxx));
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

struct Out {
    @location(0) color: vec4<f32>,
    @location(1) raw: u32,
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> Out {
    let uv = (pos.xy - 0.5 * p.res) / p.res.y;
    let v = f32(p.view);
    let ro = vec3(0.3 * sin(v * 1.3), 0.4 * cos(v * 0.7), v * 1.37);
    let yaw = rot(0.25 * sin(v * 2.1)) * vec2(uv.x, 1.2);
    let rd = normalize(vec3(yaw.x, -uv.y, yaw.y));
    var t = 0.0;
    var hit = false;
    var i = 0u;
    loop {
        if (i >= p.steps) { break; }
        let d = map(ro + rd * t);
        if (d < 0.0005 * t) { hit = true; break; }
        t += d * 0.8;
        if (t > 40.0) { break; }
        i++;
    }
    let sky = vec3(0.02, 0.03, 0.05);
    var col = sky;
    if (hit) {
        let x = ro + rd * t;
        let n = normal(x);
        let l = normalize(vec3(0.6, 0.7, -0.4));
        var sh = 1.0;
        var st = 0.02;
        for (var k = 0u; k < p.shadow; k++) {
            let h = map(x + l * st);
            sh = min(sh, 8.0 * h / st);
            st += clamp(h, 0.02, 0.3);
            if (sh < 0.001 || st > 8.0) { break; }
        }
        sh = clamp(sh, 0.0, 1.0);
        var ao = 0.0;
        for (var k = 1u; k <= 4u; k++) {
            let hk = 0.06 * f32(k);
            ao += (hk - map(x + n * hk)) / hk;
        }
        ao = clamp(1.0 - 0.3 * ao, 0.0, 1.0);
        let base = 0.5 + 0.5 * cos(vec3(0.0, 2.0, 4.0) + x.z * 0.35 + fbm(x * 3.0) * 2.0);
        let dif = max(dot(n, l), 0.0) * sh;
        let spec = pow(max(dot(reflect(rd, n), l), 0.0), 24.0) * sh;
        col = base * (0.12 + 0.88 * dif) * ao + vec3(spec * 0.6);
        col = mix(col, sky, 1.0 - exp(-0.004 * t * t));
    }
    col = pow(max(col, vec3(0.0)), vec3(0.4545));
    var raw = (bitcast<u32>(col.r) * 0x9E3779B1u) ^ (bitcast<u32>(col.g) * 0x85EBCA77u) ^ (bitcast<u32>(col.b) * 0xC2B2AE3Du) ^ (bitcast<u32>(t) + i);
    // Test hook: one wrong pixel.
    if (p.fault == 1u && u32(pos.x) == 100u && u32(pos.y) == 100u) { raw ^= 1u; }
    return Out(vec4(col, 1.0), raw);
}

var<workgroup> wsum: atomic<u32>;
var<workgroup> wxor: atomic<u32>;

// Order-independent reduction of every pixel's raw bits (with its position) to two words.
@compute @workgroup_size(16, 16)
fn checksum(@builtin(global_invocation_id) g: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    if (li == 0u) {
        atomicStore(&wsum, 0u);
        atomicStore(&wxor, 0u);
    }
    workgroupBarrier();
    let dims = textureDimensions(raw_tex);
    if (g.x < dims.x && g.y < dims.y) {
        let v = textureLoad(raw_tex, vec2<i32>(g.xy), 0).x;
        atomicAdd(&wsum, hash1(v ^ hash1(g.x + g.y * dims.x)));
        atomicXor(&wxor, (v * 0x9E3779B1u) + g.x * 31u + g.y);
    }
    workgroupBarrier();
    if (li == 0u) {
        atomicAdd(&ring[p.slot * 2u], atomicLoad(&wsum));
        atomicXor(&ring[p.slot * 2u + 1u], atomicLoad(&wxor));
    }
}

@compute @workgroup_size(16, 16)
fn preview(@builtin(global_invocation_id) g: vec3<u32>) {
    if (g.x >= PW || g.y >= PH) { return; }
    let dims = textureDimensions(color_tex);
    let c = textureLoad(color_tex, vec2<i32>(i32(g.x * dims.x / PW), i32(g.y * dims.y / PH)), 0);
    prev[g.y * PW + g.x] = pack4x8unorm(c);
}
"#;

const PW: usize = 480;
const PH: usize = 270;
/// Distinct camera views (each comes back every VIEWS frames).
const VIEWS: u64 = 8;
/// Checksum slots on the GPU; a batch of frames uses consecutive ones.
const RING: u64 = 64;
/// Frames queued before their checksums are read back.
const BATCH: u64 = 8;
/// Coil whine: frame rates stepped through, 0 = as fast as possible.
const COIL_FPS: [u32; 12] = [30, 60, 120, 144, 240, 360, 500, 750, 1000, 2000, 4000, 0];
const COIL_STEP_SECS: f64 = 4.0;

pub fn start(s: &Gpu3dSettings, duration: Option<Duration>, limits: Limits, sensors: crate::sensors::Shared) -> Arc<Run> {
    super::launch_parts("3D Adaptive", duration, limits, sensors, vec![part(s)])
}

pub fn part(s: &Gpu3dSettings) -> super::Part {
    let s = s.clone();
    super::Part { name: "3D".into(), workers: vec![Worker::new("GPU (3D)", NO_CPU, usize::MAX)], body: Box::new(move |run, r| render(run, r.start, &s)) }
}

/// The render loop, on worker slot `w` of `run` (the Power test runs it next to the CPU
/// test).
pub fn render(run: &Run, w: usize, s: &Gpu3dSettings) {
    let g = match gpu::open() {
        Ok(g) => g,
        Err(e) => {
            run.error_from("GPU", e);
            return;
        }
    };
    let (width, height) = s.size();
    let (full_steps, octaves, full_shadow) = s.shape();
    run.note(format!("{} ({}), {width}×{height}, {} load, {full_steps} steps, {octaves} noise octaves", g.name, g.backend, s.load.label()));

    let target = |format, label| {
        let t = g.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let v = t.create_view(&Default::default());
        (t, v)
    };
    let (_color, color_view) = target(wgpu::TextureFormat::Rgba8Unorm, "color");
    let (_raw, raw_view) = target(wgpu::TextureFormat::R32Uint, "raw");
    let module = g.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("3d"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    use gpu::Bind;
    use wgpu::BufferUsages as U;
    let (rbgl, rlayout) = g.layout(wgpu::ShaderStages::VERTEX_FRAGMENT, &[Bind::Uniform]);
    let (cbgl, clayout) = g.layout(wgpu::ShaderStages::COMPUTE, &[Bind::Uniform, Bind::TexU32, Bind::Storage, Bind::TexF32, Bind::Storage]);
    let target_state = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
    let pipeline = g.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene"),
        layout: Some(&rlayout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[target_state(wgpu::TextureFormat::Rgba8Unorm), target_state(wgpu::TextureFormat::R32Uint)],
        }),
        multiview_mask: None,
        cache: None,
    });
    let checksum = g.compute(&clayout, &module, "checksum");
    let preview = g.compute(&clayout, &module, "preview");
    let params = g.buffer("params", 32, U::UNIFORM | U::COPY_DST);
    let ring = g.buffer("checksums", RING * 8, U::STORAGE | U::COPY_SRC | U::COPY_DST);
    let ring_back = g.buffer("checksum readback", BATCH * 8, U::MAP_READ | U::COPY_DST);
    let prev = g.buffer("preview", (PW * PH * 4) as u64, U::STORAGE | U::COPY_SRC);
    let prev_back = g.buffer("preview readback", (PW * PH * 4) as u64, U::MAP_READ | U::COPY_DST);
    let rbind = g.bind(&rbgl, &[params.as_entire_binding()]);
    let cbind = g.bind(
        &cbgl,
        &[params.as_entire_binding(), wgpu::BindingResource::TextureView(&raw_view), ring.as_entire_binding(), wgpu::BindingResource::TextureView(&color_view), prev.as_entire_binding()],
    );
    // Test hook: PCINFO_STRESS_FAULT=3d makes frame 37 come out one bit different.
    let fault = std::env::var("PCINFO_STRESS_FAULT").is_ok_and(|v| v == "3d");

    let votes = Votes::new(false);
    let worker = &run.workers[w];
    worker.active.store(true, Ordering::Relaxed);
    let t0 = Instant::now();
    let mut frame: u64 = 0;
    let mut last_preview = t0 - Duration::from_secs(10);
    let mut fps_mark = (t0, 0u64);
    let mut fps = 0.0;
    let mut next_frame = t0;
    let mut level = 8u32;
    let mut level_until = t0;
    let mut rng = 0x3D_u64;
    let mut checked = 0u64;
    let mut coil_noted = usize::MAX;
    'run: while !run.stopped() {
        // Switch: wait out the idle half.
        if s.load == GpuLoad::Switch {
            let ms = s.switch_ms.max(20) as u128;
            worker.active.store(true, Ordering::Relaxed);
            while (t0.elapsed().as_millis() / ms) % 2 == 1 {
                worker.active.store(false, Ordering::Relaxed);
                if run.stopped() {
                    break 'run;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            worker.active.store(true, Ordering::Relaxed);
        }
        let first = frame;
        let mut metas: Vec<(u64, u32, u32, u32)> = Vec::new();
        while (frame - first) < BATCH {
            let now = Instant::now();
            if s.load == GpuLoad::Variable && now >= level_until {
                // Eight levels between a quarter and full, held for 1 to 3 seconds.
                rng = super::splitmix(rng);
                level = 2 + (rng % 7) as u32;
                level_until = now + Duration::from_millis(1000 + (rng >> 8) % 2000);
            }
            if s.load == GpuLoad::Switch && (t0.elapsed().as_millis() / s.switch_ms.max(20) as u128) % 2 == 1 {
                break;
            }
            if s.load == GpuLoad::CoilWhine {
                let step = ((t0.elapsed().as_secs_f64() / COIL_STEP_SECS) as usize) % COIL_FPS.len();
                let target = COIL_FPS[step];
                if step != coil_noted {
                    coil_noted = step;
                    next_frame = Instant::now();
                }
                if target > 0 {
                    let wait = next_frame.saturating_duration_since(Instant::now());
                    if wait > Duration::from_micros(1500) {
                        std::thread::sleep(wait - Duration::from_millis(1));
                    }
                    while Instant::now() < next_frame {
                        std::hint::spin_loop();
                    }
                    next_frame += Duration::from_secs_f64(1.0 / target as f64);
                }
            }
            let steps = full_steps * level / 8;
            let shadow = full_shadow * level / 8;
            let view = (frame % VIEWS) as u32;
            let slot = (frame % RING) as u32;
            let pr: [u32; 8] = [(width as f32).to_bits(), (height as f32).to_bits(), steps, octaves, view, slot, shadow, (fault && frame == 37) as u32];
            g.queue.write_buffer(&params, 0, &pr.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            let mut enc = g.device.create_command_encoder(&Default::default());
            enc.clear_buffer(&ring, slot as u64 * 8, Some(8));
            {
                let attach = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } });
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[attach(&color_view), attach(&raw_view)],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&pipeline);
                rp.set_bind_group(0, &rbind, &[]);
                rp.draw(0..3, 0..1);
            }
            {
                let mut cp = enc.begin_compute_pass(&Default::default());
                cp.set_pipeline(&checksum);
                cp.set_bind_group(0, &cbind, &[]);
                cp.dispatch_workgroups(width.div_ceil(16), height.div_ceil(16), 1);
            }
            g.queue.submit([enc.finish()]);
            metas.push((frame, view, steps, shadow));
            frame += 1;
        }
        if metas.is_empty() {
            continue;
        }
        // Read the batch's checksums (and now and then a preview of the last frame).
        let want_preview = last_preview.elapsed() >= Duration::from_millis(700);
        let mut enc = g.device.create_command_encoder(&Default::default());
        let n = metas.len() as u64;
        enc.copy_buffer_to_buffer(&ring, (first % RING) * 8, &ring_back, 0, n * 8);
        if want_preview {
            let mut cp = enc.begin_compute_pass(&Default::default());
            cp.set_pipeline(&preview);
            cp.set_bind_group(0, &cbind, &[]);
            cp.dispatch_workgroups((PW as u32).div_ceil(16), (PH as u32).div_ceil(16), 1);
            drop(cp);
            enc.copy_buffer_to_buffer(&prev, 0, &prev_back, 0, (PW * PH * 4) as u64);
        }
        g.queue.submit([enc.finish()]);
        let mut back = if want_preview { g.read_back(&[&ring_back, &prev_back]) } else { g.read_back(&[&ring_back]) };
        if let Some(why) = g.lost() {
            run.error_from("GPU", format!("the GPU stopped working ({why}): typical of an unstable GPU overclock or undervolt"));
            break;
        }
        let sums = gpu::u32s(&back[0]);
        for (k, &(f, view, steps, shadow)) in metas.iter().enumerate() {
            let value = (sums[k * 2] as u64) << 32 | sums[k * 2 + 1] as u64;
            let key = super::key(&[0x3D, width as u64, height as u64, steps as u64, octaves as u64, shadow as u64, view as u64]);
            let (verdict, late) = votes.check(key, value, f as u32, w);
            match verdict {
                Verdict::Ok => {
                    checked += 1;
                    worker.passes.fetch_add(1, Ordering::Relaxed);
                }
                Verdict::Wrong { expected } => {
                    checked += 1;
                    worker.passes.fetch_add(1, Ordering::Relaxed);
                    run.error(w, format!("frame {f} (view {view}, {steps} steps) came out different from earlier renders of the same frame: checksum {value:016x}, expected {expected:016x}"));
                }
                Verdict::Pending => {}
            }
            for (_, got, expected) in late {
                run.error(w, format!("an earlier render of view {view} ({steps} steps) differed from the agreed picture: checksum {got:016x}, expected {expected:016x}"));
            }
        }
        if want_preview && back.len() > 1 {
            last_preview = Instant::now();
            let rgba = std::mem::take(&mut back[1]);
            if rgba.len() == PW * PH * 4 {
                let mut p = run.preview.lock().unwrap();
                let n = p.as_ref().map_or(0, |x| x.n) + 1;
                *p = Some(Preview { w: PW, h: PH, rgba, n });
            }
        }
        let el = fps_mark.0.elapsed().as_secs_f64();
        if el >= 1.0 {
            fps = (frame - fps_mark.1) as f64 / el;
            fps_mark = (Instant::now(), frame);
        }
        let what = match s.load {
            GpuLoad::Steady => String::new(),
            GpuLoad::Variable => format!(", load {}%", level * 100 / 8),
            GpuLoad::Switch => format!(", {} ms on / {} ms off", s.switch_ms, s.switch_ms),
            GpuLoad::CoilWhine => {
                let t = COIL_FPS[coil_noted.min(COIL_FPS.len() - 1)];
                if t == 0 { ", target: unlimited".into() } else { format!(", target {t} fps") }
            }
        };
        run.set_status(format!("{width}×{height}: {fps:.0} fps{what}; frame {frame}, {checked} checked"));
    }
    worker.active.store(false, Ordering::Relaxed);
    run.note(format!("{frame} frames rendered, {checked} checked"));
}
