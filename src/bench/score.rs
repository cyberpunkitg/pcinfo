//! The 3D score: two graphics tests and two CPU tests, each measured as a rate, turned into
//! two scores: **gaming** (how fast games run) and **work** (how much a PC gets through in
//! rendering, compiling, simulations).
//!
//! - Graphics test 1 ([`super::raster`]): rasterised geometry with shadows and many lights,
//!   the way games draw.
//! - Graphics test 2: ray marching (the 3D stress test's scene at a fixed load): long
//!   compute loops per pixel, like offline rendering or GPU compute.
//! - Gaming CPU test ([`super::sim`], big): a world of a million birds on at most 8 threads.
//!   It no longer fits in a usual L3 cache, so cache size and memory delay count, as in
//!   CPU-limited games.
//! - Work CPU test (small): 131 072 birds on every thread: total throughput.
//!
//! Both graphics tests render 2560 × 1440 off screen, so the monitor and V-Sync do not
//! matter, and run for a warm-up and then a fixed stretch of the same camera path.
//!
//! **How the points are made** (PC Info's own formula; harmonic means, so a weak part pulls
//! the score down as much as it would slow the real thing):
//! - Gaming graphics = [`GAME_GFX_K`] × weighted harmonic mean of the frame rates, test 1
//!   weighing [`GAME_RASTER_WEIGHT`] (games are mostly rasterised).
//! - Gaming CPU = [`GAME_CPU_K`] × the big flock's steps per second.
//! - Gaming score = weighted harmonic mean, graphics weighing [`GRAPHICS_WEIGHT`].
//! - Work GPU = [`WORK_GPU_K`] × test 2's frame rate; work CPU = [`CPU_K`] × the small
//!   flock's steps per second; work score = their harmonic mean (half each).
//!
//! The constants are set so that the reference PC scores about 10 000 in each: Ryzen 7
//! 9850X3D, Radeon RX 9070 XT with an undervolt of −50 mV and +10 % power limit
//! (2026-12-07, PC Info 0.1.3: 177 and 115 fps, 168 steps/s, the same within 0.2 % over two
//! runs; the big flock: 13.2 steps/s on 2026-12-08 with a game open in the background, which
//! slowed the small flock to 153 from 168, so about 14.5 steps/s idle: to be re-measured idle). Points are proportional to speed.
//!
//! Until 0.1.11 there was one score (graphics: plain harmonic mean of both tests, CPU: all
//! threads). It rated the ray-marching test as high as the game-like one and a many-core
//! CPU above a gaming CPU, which is not how games behave.

use super::{Measured, Metric, Progress};
use crate::stress::gpu::{self as g, Bind};
use eframe::wgpu;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

pub const SIZE: (u32, u32) = (2560, 1440);
pub const GAME_GFX_K: f64 = 64.0;
pub const GAME_RASTER_WEIGHT: f64 = 0.75;
pub const GAME_CPU_K: f64 = 690.0;
pub const GRAPHICS_WEIGHT: f64 = 0.8;
pub const WORK_GPU_K: f64 = 87.0;
pub const CPU_K: f64 = 59.0;
/// Warm-up before each graphics test is measured (clocks rise, shaders are compiled).
const WARM: f64 = 3.0;
/// Graphics test 2: one camera pass lasts this long.
const MARCH_SECS: f64 = 15.0;
/// Graphics test 2: ray-marching steps, noise octaves, shadow steps.
const MARCH_SHAPE: (u32, u32, u32) = (96, 2, 24);

pub fn game_graphics_score(fps1: f64, fps2: f64) -> f64 {
    GAME_GFX_K * harmonic(&[(fps1, GAME_RASTER_WEIGHT), (fps2, 1.0 - GAME_RASTER_WEIGHT)])
}

pub fn game_cpu_score(big_steps_per_sec: f64) -> f64 {
    GAME_CPU_K * big_steps_per_sec
}

pub fn gaming_score(graphics: f64, cpu: f64) -> f64 {
    harmonic(&[(graphics, GRAPHICS_WEIGHT), (cpu, 1.0 - GRAPHICS_WEIGHT)])
}

pub fn work_gpu_score(fps2: f64) -> f64 {
    WORK_GPU_K * fps2
}

pub fn work_cpu_score(steps_per_sec: f64) -> f64 {
    CPU_K * steps_per_sec
}

pub fn work_score(gpu: f64, cpu: f64) -> f64 {
    harmonic(&[(gpu, 0.5), (cpu, 0.5)])
}

/// Weighted harmonic mean of (value, weight).
fn harmonic(v: &[(f64, f64)]) -> f64 {
    let w: f64 = v.iter().map(|x| x.1).sum();
    let inv: f64 = v.iter().map(|(x, wt)| wt / x.max(1e-9)).sum();
    w / inv
}

// ---------------------------------------------------------------------------

/// A 4×4 matrix, columns first (as WGSL reads it).
#[derive(Clone, Copy)]
pub struct Mat(pub [[f32; 4]; 4]);

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt().max(1e-9);
    a.map(|v| v / l)
}

impl Mat {
    /// Right-handed camera at `eye` looking at `target`.
    pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat {
        let f = norm(sub(target, eye));
        let s = norm(cross(f, up));
        let u = cross(s, f);
        Mat([[s[0], u[0], -f[0], 0.0], [s[1], u[1], -f[1], 0.0], [s[2], u[2], -f[2], 0.0], [-dot(s, eye), -dot(u, eye), dot(f, eye), 1.0]])
    }

    /// Perspective projection to wgpu's depth range 0..1 (`fovy` in radians).
    pub fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> Mat {
        let f = 1.0 / (fovy / 2.0).tan();
        Mat([[f / aspect, 0.0, 0.0, 0.0], [0.0, f, 0.0, 0.0], [0.0, 0.0, far / (near - far), -1.0], [0.0, 0.0, near * far / (near - far), 0.0]])
    }

    /// Orthographic projection to depth 0..1.
    pub fn ortho(l: f32, r: f32, b: f32, t: f32, n: f32, f: f32) -> Mat {
        Mat([[2.0 / (r - l), 0.0, 0.0, 0.0], [0.0, 2.0 / (t - b), 0.0, 0.0], [0.0, 0.0, 1.0 / (n - f), 0.0], [(l + r) / (l - r), (t + b) / (b - t), n / (n - f), 1.0]])
    }

    pub fn mul(&self, o: &Mat) -> Mat {
        let mut c = [[0.0f32; 4]; 4];
        for (j, col) in c.iter_mut().enumerate() {
            for (i, v) in col.iter_mut().enumerate() {
                *v = (0..4).map(|k| self.0[k][i] * o.0[j][k]).sum();
            }
        }
        Mat(c)
    }

    #[cfg(test)]
    fn apply(&self, p: [f32; 3]) -> [f32; 4] {
        let v = [p[0], p[1], p[2], 1.0];
        let mut o = [0.0f32; 4];
        for (i, x) in o.iter_mut().enumerate() {
            *x = (0..4).map(|k| self.0[k][i] * v[k]).sum();
        }
        o
    }
}

// ---------------------------------------------------------------------------

const PW: u32 = 480;
const PH: u32 = 270;

const PREVIEW_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;
@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) g: vec3<u32>) {
    if (g.x >= 480u || g.y >= 270u) { return; }
    let d = textureDimensions(src);
    let c = textureLoad(src, vec2<i32>(i32(g.x * d.x / 480u), i32(g.y * d.y / 270u)), 0);
    dst[g.y * 480u + g.x] = pack4x8unorm(c);
}
"#;

/// The frame loop shared by the graphics tests: keeps at most two frames queued (as a game
/// does), counts the frames of the measured stretch, and now and then copies a small
/// picture for the Benchmarks tab without waiting for it.
pub struct Frames<'a> {
    pub size: (u32, u32),
    p: &'a Progress,
    /// The test's name, and its share of the whole run (start, length).
    pub label: String,
    pub span: (f32, f32),
}

/// 0 idle, 1 copy queued, 2 mapping requested, 3 ready to read.
struct PreviewCopy {
    pipe: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
    buf: wgpu::Buffer,
    back: Arc<wgpu::Buffer>,
    state: Arc<AtomicU8>,
    last: Instant,
}

impl PreviewCopy {
    fn new(gpu: &g::Gpu, src: &wgpu::TextureView) -> PreviewCopy {
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("preview"), source: wgpu::ShaderSource::Wgsl(PREVIEW_SHADER.into()) });
        let (bgl, layout) = gpu.layout(wgpu::ShaderStages::COMPUTE, &[Bind::TexF32, Bind::Storage]);
        let size = (PW * PH * 4) as u64;
        let buf = gpu.buffer("preview", size, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let back = Arc::new(gpu.buffer("preview readback", size, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST));
        let bind = gpu.bind(&bgl, &[wgpu::BindingResource::TextureView(src), buf.as_entire_binding()]);
        PreviewCopy { pipe: gpu.compute(&layout, &module, "main"), bind, buf, back, state: Arc::new(AtomicU8::new(0)), last: Instant::now() - Duration::from_secs(1) }
    }

    fn record(&mut self, enc: &mut wgpu::CommandEncoder) {
        if self.state.load(Ordering::Acquire) != 0 || self.last.elapsed() < Duration::from_millis(400) {
            return;
        }
        {
            let mut cp = enc.begin_compute_pass(&Default::default());
            cp.set_pipeline(&self.pipe);
            cp.set_bind_group(0, &self.bind, &[]);
            cp.dispatch_workgroups(PW.div_ceil(16), PH.div_ceil(16), 1);
        }
        enc.copy_buffer_to_buffer(&self.buf, 0, &self.back, 0, (PW * PH * 4) as u64);
        self.state.store(1, Ordering::Release);
    }

    fn submitted(&mut self) {
        if self.state.load(Ordering::Acquire) == 1 {
            self.state.store(2, Ordering::Release);
            let s = self.state.clone();
            self.back.map_async(wgpu::MapMode::Read, .., move |r| s.store(if r.is_ok() { 3 } else { 0 }, Ordering::Release));
        }
    }

    fn collect(&mut self, p: &Progress) {
        if self.state.load(Ordering::Acquire) != 3 {
            return;
        }
        let rgba = self.back.get_mapped_range(..).map(|v| v.to_vec()).unwrap_or_default();
        self.back.unmap();
        self.state.store(0, Ordering::Release);
        self.last = Instant::now();
        if rgba.len() == (PW * PH * 4) as usize {
            let mut pv = p.preview.lock().unwrap();
            let n = pv.as_ref().map_or(0, |x| x.n) + 1;
            *pv = Some(crate::stress::Preview { w: PW as usize, h: PH as usize, rgba, n });
        }
    }
}

impl<'a> Frames<'a> {
    pub fn new(p: &'a Progress, size: (u32, u32)) -> Frames<'a> {
        Frames { size, p, label: String::new(), span: (0.0, 1.0) }
    }

    /// Draws frames with `frame(encoder, seconds since start)` for `warm` + `secs` seconds;
    /// returns the frame rate of the last `secs`. `picture` is what the preview shows.
    pub fn run(&mut self, gpu: &g::Gpu, picture: &wgpu::TextureView, warm: f64, secs: f64, mut frame: impl FnMut(&mut wgpu::CommandEncoder, f64)) -> Result<f64, String> {
        let mut preview = PreviewCopy::new(gpu, picture);
        let t0 = Instant::now();
        let mut queued: VecDeque<wgpu::SubmissionIndex> = VecDeque::new();
        let mut measured: Option<(Instant, u64)> = None;
        let mut shown = (Instant::now(), 0u64, 0.0f64);
        let mut total = 0u64;
        loop {
            let t = t0.elapsed().as_secs_f64();
            if t >= warm + secs || self.p.stopped() {
                break;
            }
            if measured.is_none() && t >= warm {
                gpu.wait();
                queued.clear();
                measured = Some((Instant::now(), 0));
            }
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            frame(&mut enc, t);
            preview.record(&mut enc);
            queued.push_back(gpu.queue.submit([enc.finish()]));
            preview.submitted();
            if queued.len() > 2 {
                let idx = queued.pop_front().unwrap();
                let _ = gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(idx), timeout: None });
            }
            preview.collect(self.p);
            if let Some(why) = gpu.lost() {
                return Err(format!("the GPU stopped working ({why})"));
            }
            total += 1;
            if let Some((_, n)) = &mut measured {
                *n += 1;
            }
            let el = shown.0.elapsed().as_secs_f64();
            if el >= 0.5 {
                shown = (Instant::now(), total, (total - shown.1) as f64 / el);
            }
            let frac = (t / (warm + secs)) as f32;
            let phase = if measured.is_some() { "" } else { " (warming up)" };
            self.p.set(format!("{}: {:.0} fps{phase}", self.label, shown.2), self.span.0 + self.span.1 * frac);
        }
        gpu.wait();
        // A copy may still wait to be read; let it go so the buffer is free.
        if preview.state.load(Ordering::Acquire) == 3 {
            preview.back.unmap();
        }
        if self.p.stopped() {
            return Err("stopped".into());
        }
        let (start, n) = measured.ok_or("the test did not run")?;
        Ok(n as f64 / start.elapsed().as_secs_f64())
    }
}

/// Graphics test 2: the 3D stress test's ray-marched tunnel ([`MARCH_SHAPE`]: steps, noise
/// octaves, soft-shadow steps; with ambient occlusion), moving 8 views a second.
fn march(gpu: &g::Gpu, frames: &mut Frames, warm: f64, secs: f64) -> Result<f64, String> {
    let (width, height) = frames.size;
    let target = |format, label| {
        gpu.device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let color = target(wgpu::TextureFormat::Rgba8Unorm, "march color");
    let raw = target(wgpu::TextureFormat::R32Uint, "march raw");
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("march"), source: wgpu::ShaderSource::Wgsl(crate::stress::gpu3d::SHADER.into()) });
    let (bgl, layout) = gpu.layout(wgpu::ShaderStages::VERTEX_FRAGMENT, &[Bind::Uniform]);
    let state = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
    let pipe = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("march"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[state(wgpu::TextureFormat::Rgba8Unorm), state(wgpu::TextureFormat::R32Uint)],
        }),
        multiview_mask: None,
        cache: None,
    });
    let params = gpu.buffer("march params", 32, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
    let bind = gpu.bind(&bgl, &[params.as_entire_binding()]);
    let (steps, octaves, shadow) = MARCH_SHAPE;
    frames.run(gpu, &color, warm, secs, |enc, t| {
        let view = (t * 8.0) as u32;
        let pr: [u32; 8] = [(width as f32).to_bits(), (height as f32).to_bits(), steps, octaves, view, 0, shadow, 0];
        gpu.queue.write_buffer(&params, 0, &pr.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let attach = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } });
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("march"),
            color_attachments: &[attach(&color), attach(&raw)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_pipeline(&pipe);
        rp.set_bind_group(0, &bind, &[]);
        rp.draw(0..3, 0..1);
    })
}

/// `PCINFO_BENCH_SHOT=<folder>`: saves the last preview of each graphics test there as a
/// BMP file, for checking what the tests draw.
fn shot(p: &Progress, name: &str) {
    let Some(dir) = std::env::var_os("PCINFO_BENCH_SHOT") else { return };
    let Some(pic) = p.preview.lock().unwrap().clone() else { return };
    let (w, h) = (pic.w, pic.h);
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut f = Vec::with_capacity(size);
    f.extend(b"BM");
    for v in [size as u32, 0, 54, 40, w as u32, h as u32] {
        f.extend(v.to_le_bytes());
    }
    f.extend(1u16.to_le_bytes());
    f.extend(24u16.to_le_bytes());
    for v in [0u32, (row * h) as u32, 2835, 2835, 0, 0] {
        f.extend(v.to_le_bytes());
    }
    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            f.extend([pic.rgba[i + 2], pic.rgba[i + 1], pic.rgba[i]]);
        }
        f.resize(f.len() + row - w * 3, 0);
    }
    let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}.bmp")), f);
}

/// `PCINFO_BENCH_QUICK=1`: 640 × 360 and about a second per test, for checking the code;
/// `PCINFO_BENCH_QUICK=full`: the real size, a few seconds per test, for tuning the loads.
fn quick() -> Option<bool> {
    std::env::var("PCINFO_BENCH_QUICK").ok().map(|v| v == "full")
}

pub fn run(p: &Progress) -> Measured {
    p.set("3D score: opening the GPU", 0.01);
    let gpu = g::open()?;
    let q = quick();
    let size = if q == Some(false) { (640, 360) } else { SIZE };
    let (warm, secs1, secs2) = match q {
        Some(false) => (0.5, 1.0, 1.0),
        Some(true) => (2.0, 4.0, 4.0),
        None => (WARM, super::raster::PERIOD, MARCH_SECS),
    };
    let mut frames = Frames::new(p, size);

    frames.label = "Graphics test 1 (geometry and lights)".into();
    frames.span = (0.02, 0.34);
    let fps1 = super::raster::run(&gpu, &mut frames, warm, secs1)?;
    shot(p, "gt1");

    frames.label = "Graphics test 2 (ray marching)".into();
    frames.span = (0.37, 0.25);
    let fps2 = march(&gpu, &mut frames, warm, secs2)?;
    shot(p, "gt2");
    let (gpu_name, backend) = (gpu.name.clone(), gpu.backend.clone());
    drop(gpu);
    *p.preview.lock().unwrap() = None;

    let cpu_secs = if q.is_some() { 2.0 } else { super::sim::SECS };
    p.set("Gaming CPU test (big flock)", 0.63);
    let (big, big_birds, big_threads) = super::sim::run(p, (0.63, 0.18), cpu_secs, super::sim::Size::Big)?;
    p.set("CPU test (flock simulation)", 0.82);
    let (steps, birds, threads) = super::sim::run(p, (0.82, 0.18), cpu_secs, super::sim::Size::Small)?;

    let (gg, gc) = (game_graphics_score(fps1, fps2), game_cpu_score(big));
    let (wg, wc) = (work_gpu_score(fps2), work_cpu_score(steps));
    let metrics = vec![
        Metric::new("Gaming score", gaming_score(gg, gc), "points", true),
        Metric::new("Work score", work_score(wg, wc), "points", true),
        Metric::new("Gaming: graphics", gg, "points", true),
        Metric::new("Gaming: CPU", gc, "points", true),
        Metric::new("Work: GPU compute", wg, "points", true),
        Metric::new("Work: CPU, all threads", wc, "points", true),
        Metric::new("Graphics test 1: geometry, shadows, 64 lights", fps1, "fps", true),
        Metric::new("Graphics test 2: ray marching", fps2, "fps", true),
        Metric::new(format!("Gaming CPU test: {big_birds} birds, {big_threads} threads"), big, "steps/s", true),
        Metric::new(format!("CPU test: {birds} birds, {threads} threads"), steps, "steps/s", true),
    ];
    Ok((format!("{} + {}", gpu_name.trim(), super::cpu_name()), format!("{}×{}, {backend}", size.0, size.1), metrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores() {
        // Proportional to speed.
        assert!((game_graphics_score(100.0, 100.0) - 100.0 * GAME_GFX_K).abs() < 1e-6);
        assert!((game_graphics_score(200.0, 200.0) / game_graphics_score(100.0, 100.0) - 2.0).abs() < 1e-9);
        // The game-like test counts more than ray marching.
        assert!(game_graphics_score(150.0, 50.0) > game_graphics_score(50.0, 150.0));
        assert!((gaming_score(10_000.0, 10_000.0) - 10_000.0).abs() < 1e-6);
        assert!(gaming_score(10_000.0, 5_000.0) > gaming_score(5_000.0, 10_000.0));
        assert!((work_score(5_000.0, 15_000.0) - 7_500.0).abs() < 1e-6);
        // The reference PC (0.1.3 figures) is about 10 000.
        assert!((game_graphics_score(177.3, 115.0) / 10_000.0 - 1.0).abs() < 0.01);
        assert!((work_gpu_score(115.0) / 10_000.0 - 1.0).abs() < 0.01);
        assert!((work_cpu_score(168.5) / 10_000.0 - 1.0).abs() < 0.01);
    }

    #[test]
    fn projection() {
        // A point in front of the camera lands in the middle of the screen, depth in 0..1.
        let vp = Mat::perspective(1.0, 16.0 / 9.0, 0.5, 700.0).mul(&Mat::look_at([0.0, 0.0, 10.0], [0.0; 3], [0.0, 1.0, 0.0]));
        let c = vp.apply([0.0, 0.0, 0.0]);
        assert!(c[0].abs() < 1e-5 && c[1].abs() < 1e-5);
        let z = c[2] / c[3];
        assert!(z > 0.0 && z < 1.0);
        // Near plane maps to 0, far to 1.
        let n = vp.apply([0.0, 0.0, 9.5]);
        assert!((n[2] / n[3]).abs() < 1e-4);
        let o = Mat::ortho(-10.0, 10.0, -10.0, 10.0, 1.0, 100.0).mul(&Mat::look_at([0.0, 50.0, 0.1], [0.0; 3], [0.0, 1.0, 0.0]));
        let c = o.apply([5.0, 0.0, 0.0]);
        assert!((c[0] - 0.5).abs() < 1e-3 && c[2] > 0.0 && c[2] < 1.0);
    }
}
