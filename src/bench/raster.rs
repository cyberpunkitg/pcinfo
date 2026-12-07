//! Graphics test 1 of the 3D score: a classic rasterised scene. A field of 16 384 rocks
//! (about 1 000 triangles each, built in the vertex shader from the vertex number, so no
//! mesh is uploaded) on a ground plane, drawn twice per frame: into a 2048² shadow map
//! from the sun, then to the screen with per-pixel lighting from the sun (16-tap soft
//! shadows) and 48 moving point lights, procedural surface noise and fog, into a 16-bit
//! HDR target. A post-processing pass adds glow around bright parts, maps HDR to the
//! screen range and darkens the corners.
//!
//! The camera flies one loop around the field every [`PERIOD`] seconds; a measurement
//! lasts exactly one loop, so every run draws the same pictures.

use super::score::{Frames, Mat};
use crate::stress::gpu::{self as g, Bind};
use eframe::wgpu;

/// Rocks per side of the field.
const SIDE: u32 = 128;
/// Rock mesh: segments around and rings top to bottom (2 triangles each).
const SEG: u32 = 32;
const RINGS: u32 = 16;
const LIGHTS: usize = 48;
pub const PERIOD: f64 = 20.0;

const SHADER: &str = r#"
struct U {
    view_proj: mat4x4<f32>,
    light_vp: mat4x4<f32>,
    cam: vec4<f32>,
    sun: vec4<f32>,
    grid: vec4<u32>,
    lights: array<vec4<f32>, 64>,
}
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_cmp: sampler_comparison;

fn hash(x: u32) -> u32 {
    var v = x;
    v ^= v >> 16u; v *= 0x7feb352du;
    v ^= v >> 15u; v *= 0x846ca68bu;
    v ^= v >> 16u;
    return v;
}
fn rnd(x: u32) -> f32 { return f32(hash(x) & 0xFFFFFFu) / 16777216.0; }
fn h3(x: vec3<f32>) -> f32 {
    let q = bitcast<vec3<u32>>(vec3<i32>(floor(x)));
    return f32(hash(q.x ^ hash(q.y ^ hash(q.z))) & 0xFFFFFFu) / 16777216.0;
}
fn noise(x: vec3<f32>) -> f32 {
    let i = floor(x);
    let f = fract(x);
    let w = f * f * (3.0 - 2.0 * f);
    let a = mix(mix(h3(i), h3(i + vec3(1.0, 0.0, 0.0)), w.x), mix(h3(i + vec3(0.0, 1.0, 0.0)), h3(i + vec3(1.0, 1.0, 0.0)), w.x), w.y);
    let b = mix(mix(h3(i + vec3(0.0, 0.0, 1.0)), h3(i + vec3(1.0, 0.0, 1.0)), w.x), mix(h3(i + vec3(0.0, 1.0, 1.0)), h3(i + vec3(1.0, 1.0, 1.0)), w.x), w.y);
    return mix(a, b, w.z);
}
fn fbm(x: vec3<f32>) -> f32 {
    return 0.5 * noise(x) + 0.25 * noise(x * 2.03 + 7.1) + 0.125 * noise(x * 4.11 + 3.3) + 0.0625 * noise(x * 8.07 + 1.9);
}

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(flat) tint: f32,
}

// Vertex `id` of the rock mesh (a bumpy sphere) for instance `inst`, or of the ground
// (the last instance: the same mesh flattened into a disc).
fn place(id: u32, inst: u32) -> V {
    let seg = u.grid.y;
    let rings = u.grid.z;
    let i = id % (seg + 1u);
    let j = id / (seg + 1u);
    let phi = f32(i) / f32(seg) * 6.2831853;
    let th = f32(j) / f32(rings) * 3.1415927;
    let n = vec3(sin(th) * cos(phi), cos(th), sin(th) * sin(phi));
    var o: V;
    let side = u.grid.x;
    if (inst >= side * side) {
        o.world = vec3(n.x * 600.0, 0.0, n.z * 600.0);
        o.normal = vec3(0.0, 1.0, 0.0);
        o.kind = 1u;
        o.tint = 0.0;
        return o;
    }
    let h = rnd(inst * 3u + 1u);
    let ix = f32(inst % side) - f32(side) * 0.5;
    let iz = f32(inst / side) - f32(side) * 0.5;
    let base = vec3(ix * 3.0 + (rnd(inst * 3u + 2u) - 0.5) * 2.0, 0.0, iz * 3.0 + (rnd(inst * 3u + 3u) - 0.5) * 2.0);
    let s = 0.5 + 1.1 * h;
    let bump = 1.0 + 0.2 * sin(n.x * 7.0 + h * 40.0) * sin(n.y * 5.0 + h * 13.0) * sin(n.z * 6.0 + h * 7.0);
    let k = vec3(1.0, 0.7 + 0.5 * h, 1.0);
    var p = n * bump * k * s;
    let a = h * 6.2831853 + u.cam.w * (h - 0.5) * 0.6;
    let c = cos(a);
    let sn = sin(a);
    p = vec3(c * p.x - sn * p.z, p.y, sn * p.x + c * p.z);
    let nn = normalize(n / k);
    o.normal = vec3(c * nn.x - sn * nn.z, nn.y, sn * nn.x + c * nn.z);
    o.world = base + p + vec3(0.0, s * 0.35, 0.0);
    o.kind = 0u;
    o.tint = h;
    return o;
}

@vertex
fn vs_shadow(@builtin(vertex_index) id: u32, @builtin(instance_index) inst: u32) -> @builtin(position) vec4<f32> {
    let v = place(id, inst);
    return u.light_vp * vec4(v.world, 1.0);
}

@vertex
fn vs_main(@builtin(vertex_index) id: u32, @builtin(instance_index) inst: u32) -> V {
    var v = place(id, inst);
    v.pos = u.view_proj * vec4(v.world, 1.0);
    return v;
}

fn shadow(world: vec3<f32>) -> f32 {
    let c = u.light_vp * vec4(world, 1.0);
    let uv = c.xy * vec2(0.5, -0.5) + 0.5;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) { return 1.0; }
    let texel = 1.0 / 2048.0;
    var lit = 0.0;
    for (var y = -1.5; y <= 1.5; y += 1.0) {
        for (var x = -1.5; x <= 1.5; x += 1.0) {
            lit += textureSampleCompareLevel(shadow_map, shadow_cmp, uv + vec2(x, y) * texel, c.z - 0.0015);
        }
    }
    return lit / 16.0;
}

@fragment
fn fs_main(v: V) -> @location(0) vec4<f32> {
    let n = normalize(v.normal);
    let view = normalize(u.cam.xyz - v.world);
    var albedo: vec3<f32>;
    var rough: f32;
    if (v.kind == 1u) {
        let g = fbm(v.world * 0.15);
        albedo = mix(vec3(0.10, 0.17, 0.06), vec3(0.30, 0.27, 0.17), g * g * 1.6);
        rough = 8.0;
    } else {
        let g = fbm(v.world * 1.7);
        let stone = mix(vec3(0.55, 0.45, 0.36), vec3(0.42, 0.46, 0.50), v.tint);
        albedo = stone * (0.45 + 0.75 * g) * (0.75 + 0.25 * noise(v.world * 9.0));
        rough = 32.0;
    }
    let sun = normalize(u.sun.xyz);
    let sh = shadow(v.world);
    let hsun = normalize(sun + view);
    let ambient = mix(vec3(0.05, 0.05, 0.03), vec3(0.16, 0.20, 0.28), n.y * 0.5 + 0.5);
    var col = albedo * (ambient + vec3(1.0, 0.9, 0.75) * max(dot(n, sun), 0.0) * sh * 1.7);
    col += vec3(1.0, 0.9, 0.75) * pow(max(dot(n, hsun), 0.0), rough) * sh * 0.4;
    for (var k = 0u; k < u.grid.w; k++) {
        let l = u.lights[k];
        let d = l.xyz - v.world;
        let dist = length(d);
        if (dist < l.w) {
            let ld = d / dist;
            let fall = (1.0 - dist / l.w);
            let lc = 0.5 + 0.5 * cos(vec3(0.0, 2.1, 4.2) + f32(k) * 0.9);
            let hv = normalize(ld + view);
            col += lc * fall * fall * (albedo * max(dot(n, ld), 0.0) * 5.0 + pow(max(dot(n, hv), 0.0), rough) * 1.2);
        }
    }
    let dist = length(u.cam.xyz - v.world);
    col = mix(vec3(0.42, 0.52, 0.68), col, exp(-dist * 0.0018));
    return vec4(col, 1.0);
}

// Post-processing: glow, tone mapping, vignette.
@group(0) @binding(0) var hdr: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_post(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(hdr));
    let p = vec2<i32>(pos.xy);
    var c = textureLoad(hdr, p, 0).rgb;
    var glow = vec3(0.0);
    for (var k = 0; k < 24; k++) {
        let a = f32(k) * 0.2617994;
        let r = select(5.0, 13.0, (k & 1) == 1);
        let q = clamp(p + vec2<i32>(vec2(cos(a), sin(a)) * r), vec2(0), dims - 1);
        glow += max(textureLoad(hdr, q, 0).rgb - vec3(0.9), vec3(0.0));
    }
    c += glow * 0.035;
    c = vec3(1.0) - exp(-c * 1.4);
    // A little more contrast in the middle tones.
    c = mix(c, c * c * (3.0 - 2.0 * c), 0.35);
    let uv = pos.xy / vec2<f32>(dims) - 0.5;
    c *= 1.0 - 0.7 * dot(uv, uv);
    return vec4(pow(c, vec3(0.4545)), 1.0);
}
"#;

pub struct Scene {
    shadow_pipe: wgpu::RenderPipeline,
    main_pipe: wgpu::RenderPipeline,
    post_pipe: wgpu::RenderPipeline,
    shadow_bind: wgpu::BindGroup,
    main_bind: wgpu::BindGroup,
    post_bind: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    index: wgpu::Buffer,
    indices: u32,
    shadow_view: wgpu::TextureView,
    hdr_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    pub out_view: wgpu::TextureView,
    size: (u32, u32),
}

fn texture(gpu: &g::Gpu, (width, height): (u32, u32), format: wgpu::TextureFormat, label: &str) -> wgpu::TextureView {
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
}

impl Scene {
    pub fn new(gpu: &g::Gpu, size: (u32, u32)) -> Scene {
        let dev = &gpu.device;
        let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("score raster"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let shadow_view = texture(gpu, (2048, 2048), wgpu::TextureFormat::Depth32Float, "shadow map");
        let hdr_view = texture(gpu, size, wgpu::TextureFormat::Rgba16Float, "hdr");
        let depth_view = texture(gpu, size, wgpu::TextureFormat::Depth32Float, "depth");
        let out_view = texture(gpu, size, wgpu::TextureFormat::Rgba8Unorm, "picture");
        let uniforms = gpu.buffer("score uniforms", 1200, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);

        // The rock mesh: (SEG + 1) × (RINGS + 1) vertices, two triangles per quad.
        let mut idx: Vec<u32> = Vec::new();
        for j in 0..RINGS {
            for i in 0..SEG {
                let a = j * (SEG + 1) + i;
                let b = a + SEG + 1;
                idx.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        let index = gpu.buffer("rock indices", idx.len() as u64 * 4, wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST);
        gpu.queue.write_buffer(&index, 0, &idx.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());

        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let shadow_bgl = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[uniform_entry] });
        let main_bgl = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison), count: None },
            ],
        });
        let (post_bgl, post_layout) = gpu.layout(wgpu::ShaderStages::FRAGMENT, &[Bind::TexF32]);
        let layout = |bgl: &wgpu::BindGroupLayout| dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(bgl)], immediate_size: 0 });
        let depth = |bias| {
            Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias,
            })
        };
        let vertex = |entry| wgpu::VertexState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), buffers: &[] };
        let target = |format| [Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let hdr_target = target(wgpu::TextureFormat::Rgba16Float);
        let out_target = target(wgpu::TextureFormat::Rgba8Unorm);
        let fragment = |entry, targets| Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets });
        let culled = wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), front_face: wgpu::FrontFace::Cw, ..Default::default() };
        let shadow_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&layout(&shadow_bgl)),
            vertex: vertex("vs_shadow"),
            primitive: culled,
            depth_stencil: depth(wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let main_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("main"),
            layout: Some(&layout(&main_bgl)),
            vertex: vertex("vs_main"),
            primitive: culled,
            depth_stencil: depth(Default::default()),
            multisample: Default::default(),
            fragment: fragment("fs_main", &hdr_target),
            multiview_mask: None,
            cache: None,
        });
        let post_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("post"),
            layout: Some(&post_layout),
            vertex: vertex("vs_full"),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: fragment("fs_post", &out_target),
            multiview_mask: None,
            cache: None,
        });
        let cmp = dev.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow compare"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_bind = gpu.bind(&shadow_bgl, &[uniforms.as_entire_binding()]);
        let main_bind = gpu.bind(&main_bgl, &[uniforms.as_entire_binding(), wgpu::BindingResource::TextureView(&shadow_view), wgpu::BindingResource::Sampler(&cmp)]);
        let post_bind = gpu.bind(&post_bgl, &[wgpu::BindingResource::TextureView(&hdr_view)]);
        Scene {
            shadow_pipe,
            main_pipe,
            post_pipe,
            shadow_bind,
            main_bind,
            post_bind,
            uniforms,
            index,
            indices: idx.len() as u32,
            shadow_view,
            hdr_view,
            depth_view,
            out_view,
            size,
        }
    }

    /// Camera, sun and lights at time `t` (seconds), as the shader's uniform block.
    fn uniforms(&self, t: f64) -> Vec<u8> {
        let a = (t / PERIOD * std::f64::consts::TAU) as f32;
        let eye = [110.0 * a.cos(), 20.0 + 8.0 * (2.0 * a).sin(), 110.0 * a.sin()];
        let b = a + 0.7;
        let target = [55.0 * b.cos(), 2.0, 55.0 * b.sin()];
        let aspect = self.size.0 as f32 / self.size.1 as f32;
        let view_proj = Mat::perspective(1.0, aspect, 0.5, 700.0).mul(&Mat::look_at(eye, target, [0.0, 1.0, 0.0]));
        let sun = [0.6f32, 0.42, 0.3];
        let len = (sun[0] * sun[0] + sun[1] * sun[1] + sun[2] * sun[2]).sqrt();
        let sun = sun.map(|v| v / len);
        let light_vp = Mat::ortho(-230.0, 230.0, -230.0, 230.0, 1.0, 1000.0).mul(&Mat::look_at(sun.map(|v| v * 450.0), [0.0; 3], [0.0, 1.0, 0.0]));
        let mut f: Vec<f32> = Vec::with_capacity(300);
        f.extend(view_proj.0.iter().flatten());
        f.extend(light_vp.0.iter().flatten());
        f.extend([eye[0], eye[1], eye[2], t as f32]);
        f.extend([sun[0], sun[1], sun[2], 0.0]);
        let mut bytes: Vec<u8> = f.iter().flat_map(|v| v.to_le_bytes()).collect();
        for v in [SIDE, SEG, RINGS, LIGHTS as u32] {
            bytes.extend(v.to_le_bytes());
        }
        let tf = t as f32;
        for k in 0..64usize {
            let kf = k as f32;
            let ang = kf / LIGHTS as f32 * std::f32::consts::TAU + tf * 0.15 * (1.0 + (k % 3) as f32);
            let r = 20.0 + ((k * 37) % 170) as f32;
            let light = if k < LIGHTS { [r * ang.cos(), 3.0 + (k % 5) as f32 * 1.5, r * ang.sin(), 30.0] } else { [0.0; 4] };
            bytes.extend(light.iter().flat_map(|v| v.to_le_bytes()));
        }
        bytes
    }

    /// Records one frame at time `t`.
    pub fn frame(&self, gpu: &g::Gpu, enc: &mut wgpu::CommandEncoder, t: f64) {
        gpu.queue.write_buffer(&self.uniforms, 0, &self.uniforms(t));
        let instances = SIDE * SIDE + 1;
        let depth_attach = |view| {
            Some(wgpu::RenderPassDepthStencilAttachment { view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None })
        };
        let color = |view, clear| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store } });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: depth_attach(&self.shadow_view),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.shadow_pipe);
            rp.set_bind_group(0, &self.shadow_bind, &[]);
            rp.set_index_buffer(self.index.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..self.indices, 0, 0..instances);
        }
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[color(&self.hdr_view, wgpu::Color { r: 0.42, g: 0.52, b: 0.68, a: 1.0 })],
                depth_stencil_attachment: depth_attach(&self.depth_view),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.main_pipe);
            rp.set_bind_group(0, &self.main_bind, &[]);
            rp.set_index_buffer(self.index.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..self.indices, 0, 0..instances);
        }
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post"),
                color_attachments: &[color(&self.out_view, wgpu::Color::BLACK)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.post_pipe);
            rp.set_bind_group(0, &self.post_bind, &[]);
            rp.draw(0..3, 0..1);
        }
    }
}

/// Runs graphics test 1 for one camera loop after `warm` seconds; returns frames per second.
pub fn run(gpu: &g::Gpu, frames: &mut Frames, warm: f64, secs: f64) -> Result<f64, String> {
    let scene = Scene::new(gpu, frames.size);
    frames.run(gpu, &scene.out_view, warm, secs, |enc, t| scene.frame(gpu, enc, t))
}
