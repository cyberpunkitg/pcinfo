//! GPU benchmark: FP32 multiply-add throughput and video memory bandwidth, measured with
//! compute shaders on the GPU device the stress tests use.

use super::{Measured, Metric, Progress};
use crate::stress::gpu::{self as g, Bind};
use eframe::wgpu;
use std::time::Instant;

const SHADER: &str = r#"
struct P { a: u32, b: u32, c: u32, d: u32 }
@group(0) @binding(0) var<storage, read_write> one: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read_write> two: array<vec4<u32>>;
@group(0) @binding(2) var<uniform> p: P;

// p.a = loop count. 8 independent chains of 4-wide multiply-adds per thread.
@compute @workgroup_size(256)
fn flops(@builtin(global_invocation_id) id: vec3<u32>) {
    let s = f32(id.x) * 1e-7;
    var a = vec4<f32>(s, s + 0.1, s + 0.2, s + 0.3);
    var b = a + 0.01;
    var c = a + 0.02;
    var d = a + 0.03;
    var e = a + 0.04;
    var f = a + 0.05;
    var g = a + 0.06;
    var h = a + 0.07;
    let m = vec4<f32>(0.99991, 0.99992, 0.99993, 0.99994);
    let k = vec4<f32>(0.00011, 0.00012, 0.00013, 0.00014);
    for (var i = 0u; i < p.a; i++) {
        a = fma(a, m, k);
        b = fma(b, m, k);
        c = fma(c, m, k);
        d = fma(d, m, k);
        e = fma(e, m, k);
        f = fma(f, m, k);
        g = fma(g, m, k);
        h = fma(h, m, k);
    }
    let r = a + b + c + d + e + f + g + h;
    // Never true in practice, but the compiler cannot know: keeps the work.
    if (r.x == 1234.5678) {
        two[id.x & 1023u] = bitcast<vec4<u32>>(r);
    }
}

// p.a = elements (vec4), p.b = stride (threads in the dispatch).
@compute @workgroup_size(256)
fn copy(@builtin(global_invocation_id) id: vec3<u32>) {
    var i = id.x;
    loop {
        if (i >= p.a) {
            break;
        }
        two[i] = one[i];
        i += p.b;
    }
}
"#;

const FLOPS_GROUPS: u32 = 4096;
const FLOPS_LOOPS: u32 = 2048;
const COPY_GROUPS: u32 = 16384;

/// Runs `dispatches` dispatches of `pipe` per submit, several times; returns the best
/// seconds per dispatch.
fn time(gpu: &g::Gpu, pipe: &wgpu::ComputePipeline, bind: &wgpu::BindGroup, groups: u32, p: &Progress) -> Result<f64, String> {
    let submit = |n: u32| -> f64 {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bind, &[]);
            for _ in 0..n {
                pass.dispatch_workgroups(groups, 1, 1);
            }
        }
        let t = Instant::now();
        gpu.queue.submit([enc.finish()]);
        gpu.wait();
        t.elapsed().as_secs_f64()
    };
    // Warm-up: the clocks rise. Then aim for ~150 ms per submit.
    let mut one = f64::MAX;
    for _ in 0..4 {
        one = one.min(submit(1));
    }
    let n = ((0.15 / one.max(1e-6)) as u32).clamp(1, 200);
    let mut best = f64::MAX;
    for _ in 0..8 {
        if p.stopped() {
            break;
        }
        best = best.min(submit(n) / n as f64);
        if let Some(e) = gpu.lost() {
            return Err(e);
        }
    }
    Ok(best)
}

pub fn run(p: &Progress) -> Measured {
    p.set("GPU: opening the device", 0.05);
    let gpu = g::open()?;
    let limits = gpu.device.limits();
    let copy_bytes = (512u64 << 20).min(limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size) >> 20 << 20;
    let storage = wgpu::BufferUsages::STORAGE;
    let one = gpu.buffer("bench one", copy_bytes, storage);
    let two = gpu.buffer("bench two", copy_bytes, storage);
    let params = gpu.buffer("bench params", 16, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("bench"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let (bgl, layout) = gpu.layout(wgpu::ShaderStages::COMPUTE, &[Bind::Storage, Bind::Storage, Bind::Uniform]);
    let bind = gpu.bind(&bgl, &[one.as_entire_binding(), two.as_entire_binding(), params.as_entire_binding()]);
    let set = |a: u32, b: u32| gpu.queue.write_buffer(&params, 0, &[a.to_le_bytes(), b.to_le_bytes(), [0; 4], [0; 4]].concat());

    p.set("GPU: FP32 compute", 0.15);
    set(FLOPS_LOOPS, 0);
    let flops_pipe = gpu.compute(&layout, &module, "flops");
    let secs = time(&gpu, &flops_pipe, &bind, FLOPS_GROUPS, p)?;
    let flops = (FLOPS_GROUPS as f64 * 256.0) * FLOPS_LOOPS as f64 * 8.0 * 4.0 * 2.0 / secs;
    if p.stopped() {
        return Err("stopped".into());
    }

    p.set("GPU: video memory speed", 0.6);
    let elements = (copy_bytes / 16) as u32;
    set(elements, COPY_GROUPS * 256);
    let copy_pipe = gpu.compute(&layout, &module, "copy");
    let secs = time(&gpu, &copy_pipe, &bind, COPY_GROUPS, p)?;
    let bandwidth = 2.0 * copy_bytes as f64 / secs;
    if let Some(e) = gpu.lost() {
        return Err(e);
    }
    let metrics = vec![Metric::new("FP32 compute (multiply-add)", flops / 1e12, "TFLOPS", true), Metric::new("Video memory copy (read + write)", bandwidth / 1e9, "GB/s", true)];
    Ok((gpu.name.clone(), format!("{}, {} MiB copied", gpu.backend, copy_bytes >> 20), metrics))
}
