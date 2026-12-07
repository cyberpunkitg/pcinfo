//! VRAM test: video memory is taken in chunks (as large as the driver allows), and a
//! compute shader fills every chunk with a pattern and then checks it, counting the words
//! that come back different. The checking runs on the GPU, so only a small error record
//! travels back to the CPU.

use super::gpu;
use super::{Limits, NO_CPU, Run, Worker};
use eframe::wgpu;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VramSettings {
    pub by_percent: bool,
    pub percent: u32,
    pub megabytes: u64,
}

impl Default for VramSettings {
    fn default() -> Self {
        VramSettings { by_percent: true, percent: 75, megabytes: 4096 }
    }
}

impl VramSettings {
    pub fn bytes(&self, vram: Option<u64>) -> u64 {
        if self.by_percent { vram.unwrap_or(4 << 30) / 100 * self.percent.clamp(1, 95) as u64 } else { self.megabytes << 20 }
    }
}

const SHADER: &str = r#"
struct Params { seed: u32, pattern: u32, words: u32, base: u32, pass_no: u32, p0: u32, p1: u32, p2: u32 }
@group(0) @binding(0) var<storage, read_write> data: array<u32>;
@group(0) @binding(1) var<uniform> p: Params;
@group(0) @binding(2) var<storage, read_write> errs: array<atomic<u32>>;

fn hash(x: u32) -> u32 {
    var v = x;
    v ^= v >> 16u; v *= 0x7feb352du;
    v ^= v >> 15u; v *= 0x846ca68bu;
    v ^= v >> 16u;
    return v;
}

fn want(i: u32) -> u32 {
    switch p.pattern {
        case 0u: { return hash(i ^ p.seed); }
        case 1u: { return (p.base + i) ^ p.seed; }
        case 2u: { return select(0x55555555u, 0xAAAAAAAAu, ((i ^ p.pass_no) & 1u) == 0u); }
        case 3u: { return 1u << ((i + p.pass_no) & 31u); }
        default: { return ~(1u << ((i + p.pass_no) & 31u)); }
    }
}

@compute @workgroup_size(256)
fn fill(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>) {
    let stride = nwg.x * 256u;
    for (var i = gid.x; i < p.words; i += stride) {
        data[i] = want(i);
    }
}

@compute @workgroup_size(256)
fn check(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>) {
    let stride = nwg.x * 256u;
    for (var i = gid.x; i < p.words; i += stride) {
        let v = data[i];
        let e = want(i);
        if (v != e) {
            let k = atomicAdd(&errs[0], 1u);
            if (k < 32u) {
                atomicStore(&errs[1u + k * 3u], i);
                atomicStore(&errs[2u + k * 3u], e);
                atomicStore(&errs[3u + k * 3u], v);
            }
        }
    }
}
"#;

const PATTERNS: [&str; 5] = ["Random", "Own address", "Checkerboard", "Walking ones", "Walking zeros"];
const ERR_WORDS: u64 = 1 + 32 * 3;

pub fn start(s: &VramSettings, duration: Option<Duration>, limits: Limits, sensors: crate::sensors::Shared) -> Arc<Run> {
    // The chunk count is known only once the GPU is open, so the workers are made
    // generously and the unused ones are hidden (no label).
    super::launch_parts("VRAM", duration, limits, sensors, vec![part(s)])
}

pub fn part(s: &VramSettings) -> super::Part {
    let s = s.clone();
    let workers: Vec<Worker> = (0..64).map(|_| Worker::new("", NO_CPU, usize::MAX)).collect();
    super::Part { name: "VRAM".into(), workers, body: Box::new(move |run, r| body(run, r, s)) }
}

fn body(run: &Run, r: std::ops::Range<usize>, s: VramSettings) {
    let g = match gpu::open() {
        Ok(g) => g,
        Err(e) => {
            run.error_from("GPU", e);
            return;
        }
    };
    gpu::trace("vram: opened");
    let want = s.bytes(g.vram) & !0xFFFFF;
    let lim = g.device.limits();
    let chunk_max = lim.max_storage_buffer_binding_size.min(lim.max_buffer_size).min(1 << 30) & !0xFFFFF;
    run.note(format!(
        "{} ({}), {} of video memory{}; chunks up to {}",
        g.name,
        g.backend,
        super::cpu::bytes(want as usize),
        g.vram.map(|v| format!(" of {}", super::cpu::bytes(v as usize))).unwrap_or_default(),
        super::cpu::bytes(chunk_max as usize)
    ));
    // Take the memory chunk by chunk until the amount is reached or the driver says no.
    let mut chunks: Vec<wgpu::Buffer> = Vec::new();
    let mut total = 0u64;
    while total < want && chunks.len() < r.len() && !run.stopped() {
        let size = (want - total).min(chunk_max);
        let scope = g.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let buf = g.device.create_buffer(&wgpu::BufferDescriptor { label: Some("vram chunk"), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        if pollster::block_on(scope.pop()).is_some() {
            break;
        }
        chunks.push(buf);
        total += size;
    }
    gpu::trace(&format!("vram: {} chunks", chunks.len()));
    if chunks.is_empty() {
        run.error_from("GPU", "could not get any video memory");
        return;
    }
    if total < want {
        run.note(format!("The driver gave {} of the {} asked for", super::cpu::bytes(total as usize), super::cpu::bytes(want as usize)));
    }
    // Name the worker slots after the chunks (the rest stay hidden).
    let sizes: Vec<u64> = chunks.iter().map(|b| b.size()).collect();
    run.set_labels(r.start, &sizes.iter().enumerate().map(|(i, &b)| format!("Chunk {i} ({})", super::cpu::bytes(b as usize))).collect::<Vec<_>>());

    let module = g.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("vram"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let (bgl, layout) = g.layout(wgpu::ShaderStages::COMPUTE, &[gpu::Bind::Storage, gpu::Bind::Uniform, gpu::Bind::Storage]);
    let (fill, check) = (g.compute(&layout, &module, "fill"), g.compute(&layout, &module, "check"));
    // Every chunk has its own parameters and error record, so a whole pass (fill all,
    // then check all) goes to the GPU in two submissions.
    let mut base = 0u64;
    let per: Vec<(wgpu::Buffer, wgpu::Buffer, wgpu::BindGroup, u32)> = chunks
        .iter()
        .map(|c| {
            let params = g.device.create_buffer(&wgpu::BufferDescriptor { label: Some("params"), size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let errs = g.device.create_buffer(&wgpu::BufferDescriptor { label: Some("errors"), size: ERR_WORDS * 4, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let bind = g.bind(&bgl, &[c.as_entire_binding(), params.as_entire_binding(), errs.as_entire_binding()]);
            let b = (base / 4) as u32;
            base += c.size();
            (params, errs, bind, b)
        })
        .collect();
    let rec_bytes = ERR_WORDS * 4;
    let staging = g.device.create_buffer(&wgpu::BufferDescriptor { label: Some("error readback"), size: rec_bytes * chunks.len() as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    // Test hook: PCINFO_STRESS_FAULT=vram corrupts one word of chunk 0 between the fill and
    // the check every third pass, to see an error travel through to the report.
    let fault = std::env::var("PCINFO_STRESS_FAULT").is_ok_and(|v| v == "vram");
    for w in run.workers[r.clone()].iter().take(chunks.len()) {
        w.active.store(true, Ordering::Relaxed);
    }
    let dispatch = |pl: &wgpu::ComputePipeline| {
        let mut enc = g.device.create_command_encoder(&Default::default());
        for (k, c) in chunks.iter().enumerate() {
            let mut cp = enc.begin_compute_pass(&Default::default());
            cp.set_pipeline(pl);
            cp.set_bind_group(0, &per[k].2, &[]);
            cp.dispatch_workgroups(((c.size() / 4) as u32).div_ceil(256).min(8192), 1, 1);
        }
        enc
    };
    let mut pass = 0u32;
    let t0 = std::time::Instant::now();
    while !run.stopped() {
        let pattern = pass % PATTERNS.len() as u32;
        let seed = super::splitmix(pass as u64) as u32;
        for (k, c) in chunks.iter().enumerate() {
            let p = [seed, pattern, (c.size() / 4) as u32, per[k].3, pass, 0, 0, 0];
            g.queue.write_buffer(&per[k].0, 0, &p.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            g.queue.write_buffer(&per[k].1, 0, &vec![0u8; rec_bytes as usize]);
        }
        g.queue.submit([dispatch(&fill).finish()]);
        if fault && pass % 3 == 2 {
            g.queue.write_buffer(&chunks[0], 4096 * 4, &0xDEAD_BEEFu32.to_le_bytes());
        }
        let mut enc = dispatch(&check);
        for (k, (_, errs, _, _)) in per.iter().enumerate() {
            enc.copy_buffer_to_buffer(errs, 0, &staging, k as u64 * rec_bytes, rec_bytes);
        }
        g.queue.submit([enc.finish()]);
        let all = gpu::u32s(&g.read_back(&[&staging])[0]);
        if let Some(why) = g.lost() {
            run.error_from("GPU", format!("the driver reset the GPU ({why}): typical of an unstable GPU or VRAM overclock"));
            break;
        }
        for (k, rec) in all.chunks_exact(ERR_WORDS as usize).enumerate() {
            let count = rec[0];
            for e in rec[1..].chunks_exact(3).take(count.min(32) as usize) {
                let (i, want, got) = (e[0], e[1], e[2]);
                let diff = want ^ got;
                let bits: Vec<String> = (0..32).filter(|b| diff >> b & 1 == 1).map(|b| b.to_string()).collect();
                run.error(
                    r.start + k,
                    format!(
                        "{}, pass {pass}: chunk {k} at offset {}, expected {want:08x}, read {got:08x}, bit{} {}",
                        PATTERNS[pattern as usize],
                        super::cpu::bytes(i as usize * 4),
                        if bits.len() == 1 { "" } else { "s" },
                        bits.join(", ")
                    ),
                );
            }
            if count > 32 {
                run.workers[r.start + k].errors.fetch_add((count - 32) as u64, Ordering::Relaxed);
            }
            run.workers[r.start + k].passes.fetch_add(1, Ordering::Relaxed);
        }
        pass += 1;
        // Every pass writes and reads all of the memory once.
        let rate = 2.0 * total as f64 * pass as f64 / t0.elapsed().as_secs_f64() / 1e9;
        run.set_status(format!("{} on {}: pass {pass} ({}), {rate:.0} GB/s", super::cpu::bytes(total as usize), g.name, PATTERNS[pattern as usize]));
        if pass == 3 {
            run.note(format!("Memory traffic: {rate:.0} GB/s (write + read)"));
        }
    }
    for w in &run.workers[r] {
        w.active.store(false, Ordering::Relaxed);
    }
}
