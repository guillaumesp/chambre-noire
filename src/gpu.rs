//! GPU rendering engine: the stages of `engine::render`, as compute shaders (`gpu.wgsl`).
//!
//! The photo is uploaded once, each reduction level the first time it is read. A render then only
//! sends settings, tables and masks. Large images are cut into tiles, which keeps every resource
//! within the default limits of WebGPU (also those of the device created by `eframe`).
use crate::engine::{BrushCache, GREY_EV, Guided, LUT_N, Plan, Raster, View, output_size};
use crate::params::{Edit, Mask, Shape, Tone};
use crate::raw::{Level, Source};
use crate::renderer::{Adapter, Choice, Mode};
use crate::{color, engine};
use anyhow::{Context, Result, anyhow, bail};
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use rayon::prelude::*;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;
use wgpu::TextureFormat as Format;

/// Pixels processed at once, margins included. Bounds memory, and the time of one submission: Windows
/// resets a GPU that does not answer for two seconds.
const MAX_WORK: usize = 5 << 20;
/// Beyond this, the GPU is considered lost.
const TIMEOUT: Duration = Duration::from_secs(60);
const PASS_SLOT: usize = 256;
const PASS_SLOTS: usize = 64;

/// Same layout as in the shader, where the fields are described.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Uniforms {
    affine: [[f32; 4]; 2],
    grid: [f32; 4],
    size: [u32; 4],
    out: [u32; 4],
    level: [u32; 4],
    lens: [f32; 4],
    gains: [f32; 4],
    to_work: [[f32; 4]; 3],
    to_srgb: [[f32; 4]; 3],
    noise: [f32; 4],
    tone: [[f32; 4]; 3],
    misc: [f32; 4],
    grade: [[f32; 4]; 3],
    base: [u32; 4],
    tex: [u32; 4],
    flags: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Pass {
    a: [u32; 4],
    b: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct MaskData {
    a: [f32; 4],
    b: [f32; 4],
    tone: [[f32; 4]; 3],
    kind: [u32; 4],
}

mod flag {
    pub const SPLIT: u32 = 1;
    pub const RADIAL: u32 = 2;
    pub const VIGNETTING: u32 = 4;
    pub const NOISE: u32 = 8;
    pub const LOCAL: u32 = 16;
    pub const BASE: u32 = 32;
    pub const TEXTURE: u32 = 64;
    pub const SHARPEN: u32 = 128;
    pub const COLOR: u32 = 256;
    pub const BANDS: u32 = 512;
    pub const GRADE: u32 = 1024;
    pub const HOLES: u32 = 2048;
    pub const OVERLAY: u32 = 4096;
    pub const CUBIC: u32 = 8192;
}

/// Shader entry points and the bindings they use, in the order of `Stage`.
const STAGES: [(&str, &[u32]); 8] = [
    ("sample_photo", &[0, 2, 3, 4, 5, 11]),
    ("noise_h", &[0, 1, 6, 11]),
    ("noise_v", &[0, 1, 6, 7, 10, 11]),
    ("develop", &[0, 2, 3, 5, 6, 10, 11]),
    ("reduce", &[0, 1, 6, 12]),
    ("blur", &[1, 6, 12]),
    ("finish8", &[0, 2, 3, 5, 6, 7, 8, 9, 13]),
    ("finish16", &[0, 2, 3, 5, 6, 7, 8, 9, 14]),
];

#[derive(Clone, Copy)]
enum Stage {
    Sample,
    NoiseH,
    NoiseV,
    Develop,
    Reduce,
    Blur,
    Finish8,
    Finish16,
}

fn binding_type(binding: u32) -> wgpu::BindingType {
    let buffer = |ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
    let texture = |sample_type, view_dimension| wgpu::BindingType::Texture { sample_type, view_dimension, multisampled: false };
    let storage = |format| wgpu::BindingType::StorageTexture {
        access: wgpu::StorageTextureAccess::WriteOnly,
        format,
        view_dimension: wgpu::TextureViewDimension::D2,
    };
    match binding {
        0 | 1 => buffer(wgpu::BufferBindingType::Uniform),
        2 | 3 => buffer(wgpu::BufferBindingType::Storage { read_only: true }),
        4 | 5 => texture(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2Array),
        10 => buffer(wgpu::BufferBindingType::Storage { read_only: false }),
        11 => storage(Format::Rgba32Float),
        12 => storage(Format::Rg32Float),
        13 => storage(Format::Rgba8Unorm),
        14 => storage(Format::Rgba16Uint),
        _ => texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2),
    }
}

/// An instance is slow to create and only lists the adapters: one is enough. OpenGL is left out:
/// it is only offered where a better interface is missing, and lacks some of the formats used here.
fn instance() -> &'static wgpu::Instance {
    static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
        d.backends = wgpu::Backends::PRIMARY;
        wgpu::Instance::new(d)
    })
}

fn describe(i: &wgpu::AdapterInfo) -> Adapter {
    let name = i.name.to_lowercase();
    let software = ["llvmpipe", "lavapipe", "swiftshader", "basic render"].iter().any(|s| name.contains(s));
    Adapter {
        name: i.name.clone(),
        api: match i.backend {
            wgpu::Backend::Vulkan => "Vulkan",
            wgpu::Backend::Metal => "Metal",
            wgpu::Backend::Dx12 => "DirectX 12",
            wgpu::Backend::Gl => "OpenGL",
            _ => "autre",
        }
        .into(),
        software: software || i.device_type == wgpu::DeviceType::Cpu,
    }
}

/// Best first: hardware before software, dedicated before integrated, native interface of the
/// system before the others.
fn candidates() -> Vec<(Adapter, wgpu::Adapter)> {
    let mut v: Vec<_> = pollster::block_on(instance().enumerate_adapters(wgpu::Backends::PRIMARY))
        .into_iter()
        .map(|a| (describe(&a.get_info()), a))
        .collect();
    v.sort_by_key(|(d, a)| {
        use wgpu::DeviceType::*;
        let i = a.get_info();
        let kind = match i.device_type {
            DiscreteGpu => 0,
            IntegratedGpu => 1,
            VirtualGpu => 2,
            Other => 3,
            Cpu => 4,
        };
        (d.software, kind, i.backend == wgpu::Backend::Vulkan)
    });
    v
}

/// Adapters of the machine, in order of preference.
pub fn adapters() -> Vec<Adapter> {
    candidates().into_iter().map(|a| a.0).collect()
}

/// Bytes of the tables, in the order of the shader: look, three curves, encoding, bands, optics.
const LUT_BYTES: usize = 4 * (5 * LUT_N + 3 * 361 + 4 * crate::lens::SAMPLES);

struct Photo {
    id: u64,
    /// Texture of each reduction level already sent, and size of its tiles.
    levels: Vec<Option<(wgpu::Texture, [usize; 2])>>,
}

/// Masks drawn point by point, one per layer, as 16-bit integers.
struct Brushes {
    layers: Vec<Raster>,
    image: (usize, usize),
    texture: wgpu::Texture,
}

/// Runs `f`, and turns any error met by the GPU meanwhile into an error. So are panics: that is how
/// `wgpu` reports a device lost while waiting for it.
fn checked<T>(device: &wgpu::Device, lost: &AtomicBool, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use wgpu::ErrorFilter::*;
    let scopes = [OutOfMemory, Validation, Internal].map(|f| device.push_error_scope(f));
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(anyhow!("la carte graphique ne répond plus")));
    let errors: Vec<_> = scopes.into_iter().rev().filter_map(|s| pollster::block_on(s.pop())).collect();
    if result.is_err() || !errors.is_empty() {
        // Lets the device report its loss, which explains the other errors.
        let _ = catch_unwind(AssertUnwindSafe(|| device.poll(wgpu::PollType::Poll)));
    }
    if lost.load(Ordering::Relaxed) {
        bail!("la carte graphique ne répond plus");
    }
    match errors.into_iter().next() {
        Some(wgpu::Error::OutOfMemory { .. }) => bail!("mémoire graphique insuffisante"),
        Some(e) => bail!("erreur graphique : {}", e.to_string().split_whitespace().collect::<Vec<_>>().join(" ")),
        None => result,
    }
}

/// Compiles the shaders, in parallel: this is the slowest part of the creation of a `Gpu`.
fn build_pipelines(device: &wgpu::Device, lost: &AtomicBool) -> Result<Vec<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>> {
    let shader = checked(device, lost, || Ok(device.create_shader_module(wgpu::include_wgsl!("gpu.wgsl"))))?;
    let make = |&(name, bindings): &(&str, &[u32])| {
        let entries: Vec<_> = bindings
            .iter()
            .map(|&binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: binding_type(binding),
                count: None,
            })
            .collect();
        let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(name), entries: &entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(name),
            bind_group_layouts: &[Some(&group)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: Some(&layout),
            module: &shader,
            entry_point: Some(name),
            compilation_options: Default::default(),
            cache: None,
        });
        (pipeline, group)
    };
    // Errors are caught per thread.
    STAGES.par_iter().map(|s| checked(device, lost, || Ok(make(s)))).collect()
}

struct Core {
    device: wgpu::Device,
    queue: wgpu::Queue,
    lost: Arc<AtomicBool>,
    pipelines: Vec<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>,
    /// Settings of a tile, followed by those of each pass.
    settings: wgpu::Buffer,
    luts: wgpu::Buffer,
}

pub struct Gpu {
    adapter: Adapter,
    core: Core,
    max_dim: usize,
    max_work: usize,
    photo: Option<Photo>,
    brushes: Option<Brushes>,
    raster: BrushCache,
    /// Working buffers, reused from one tile and one render to the next.
    details: Option<wgpu::Buffer>,
    pool: Vec<wgpu::Texture>,
    returns: Vec<wgpu::Buffer>,
}

/// What the tiles of a render have in common.
struct Job<'a> {
    plan: Plan<'a>,
    settings: Uniforms,
    masks: wgpu::Buffer,
    photo: wgpu::TextureView,
    brushes: wgpu::TextureView,
    /// Position and size in the output.
    tiles: Vec<[usize; 4]>,
}

impl Core {
    fn wait(&self, index: wgpu::SubmissionIndex) -> Result<()> {
        self.device
            .poll(wgpu::PollType::Wait { submission_index: Some(index), timeout: Some(TIMEOUT) })
            .map(|_| ())
            .map_err(|_| anyhow!("la carte graphique ne répond plus"))
    }

    fn buffer(&self, size: usize, usage: wgpu::BufferUsages, mapped: bool) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: size as u64, usage, mapped_at_creation: mapped })
    }

    fn texture(&self, [w, h, layers]: [usize; 3], format: Format, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: layers as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    /// Sends a layer of an integer texture, whose pixel `i` of row `y` is `at(y, i)`.
    fn upload<T: Pod + Send>(
        &self,
        texture: &wgpu::Texture,
        layer: usize,
        [w, h]: [usize; 2],
        at: impl Fn(usize, usize) -> T + Sync,
    ) -> Result<()> {
        let rows = (BAND_BYTES / (w * size_of::<T>())).max(1);
        let mut band = vec![T::zeroed(); w * rows.min(h)];
        let mut previous = None;
        for y in (0..h).step_by(rows) {
            let n = rows.min(h - y);
            band[..w * n].par_chunks_mut(w).enumerate().for_each(|(j, row)| {
                row.iter_mut().enumerate().for_each(|(i, o)| *o = at(y + j, i));
            });
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: y as u32, z: layer as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                cast_slice(&band[..w * n]),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some((w * size_of::<T>()) as u32), rows_per_image: None },
                wgpu::Extent3d { width: w as u32, height: n as u32, depth_or_array_layers: 1 },
            );
            // Two bands in flight at most: bounds memory.
            if let Some(p) = previous.replace(self.queue.submit([])) {
                self.wait(p)?;
            }
        }
        Ok(())
    }
}

const BAND_BYTES: usize = 32 << 20;

fn array_view(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
}

/// The smallest texture of the pool that is large enough, otherwise a new one.
fn take(core: &Core, pool: &mut Vec<wgpu::Texture>, [w, h]: [usize; 2], format: Format) -> wgpu::Texture {
    let fits = |t: &wgpu::Texture| t.format() == format && t.width() as usize >= w && t.height() as usize >= h;
    let best = (0..pool.len()).filter(|&i| fits(&pool[i])).min_by_key(|&i| pool[i].width() as u64 * pool[i].height() as u64);
    if let Some(i) = best {
        return pool.swap_remove(i);
    }
    // One texture too small makes way for the new one.
    if let Some(i) = pool.iter().position(|t| t.format() == format) {
        pool.swap_remove(i);
    }
    core.texture([w, h, 1], format, wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC)
}

/// Records the passes of one tile.
struct Recorder<'g> {
    core: &'g Core,
    pool: &'g mut Vec<wgpu::Texture>,
    job: &'g Job<'g>,
    details: Option<&'g wgpu::Buffer>,
    pass: wgpu::ComputePass<'static>,
    settings: Vec<u8>,
}

impl Recorder<'_> {
    fn take(&mut self, size: [usize; 2], format: Format) -> wgpu::Texture {
        take(self.core, self.pool, size, format)
    }

    /// Commands run in order: a texture can be reused as soon as its last use is recorded.
    fn give(&mut self, t: wgpu::Texture) {
        self.pool.push(t);
    }

    fn run(&mut self, stage: Stage, p: Pass, textures: &[(u32, &wgpu::Texture)], [w, h]: [usize; 2]) {
        let slot = self.settings.len();
        assert!(slot < PASS_SLOT * PASS_SLOTS);
        self.settings.extend(bytes_of(&p));
        self.settings.resize(slot + PASS_SLOT, 0);
        let views: Vec<_> = textures.iter().map(|(i, t)| (*i, t.create_view(&Default::default()))).collect();
        let part = |offset: usize, size: usize| {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.core.settings,
                offset: offset as u64,
                size: wgpu::BufferSize::new(size as u64),
            })
        };
        let entries: Vec<_> = STAGES[stage as usize]
            .1
            .iter()
            .map(|&binding| wgpu::BindGroupEntry {
                binding,
                resource: match binding {
                    0 => part(0, size_of::<Uniforms>()),
                    1 => part(slot, size_of::<Pass>()),
                    2 => self.core.luts.as_entire_binding(),
                    3 => self.job.masks.as_entire_binding(),
                    4 => wgpu::BindingResource::TextureView(&self.job.photo),
                    5 => wgpu::BindingResource::TextureView(&self.job.brushes),
                    10 => self.details.expect("noise reduction buffer").as_entire_binding(),
                    _ => wgpu::BindingResource::TextureView(&views.iter().find(|v| v.0 == binding).expect("bound texture").1),
                },
            })
            .collect();
        let (pipeline, layout) = &self.core.pipelines[stage as usize];
        let group = self.core.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries });
        self.pass.set_pipeline(pipeline);
        self.pass.set_bind_group(0, &group, &[]);
        self.pass.dispatch_workgroups(w.div_ceil(8) as u32, h.div_ceil(8) as u32, 1);
    }

    /// Averages over a square, from the first texture to a new one.
    fn blur(&mut self, from: &wgpu::Texture, size: [usize; 2], r: usize, eps: f32) -> wgpu::Texture {
        let (tmp, out) = (self.take(size, Format::Rg32Float), self.take(size, Format::Rg32Float));
        let p = |vertical, eps| Pass { a: [r as u32, size[0] as u32, size[1] as u32, vertical], b: [eps, 0.0, 0.0, 0.0] };
        self.run(Stage::Blur, p(0, 0.0), &[(6, from), (12, &tmp)], size);
        self.run(Stage::Blur, p(1, eps), &[(6, &tmp), (12, &out)], size);
        self.give(tmp);
        out
    }

    fn reduce(&mut self, from: &wgpu::Texture, sub: usize, size: [usize; 2]) -> wgpu::Texture {
        let out = self.take(size, Format::Rg32Float);
        let p = Pass { a: [sub as u32, size[0] as u32, size[1] as u32, 0], ..Default::default() };
        self.run(Stage::Reduce, p, &[(6, from), (12, &out)], size);
        out
    }

    /// Coefficients of the guided filter.
    fn guided(&mut self, small: &wgpu::Texture, f: Guided, size: [usize; 2]) -> wgpu::Texture {
        let first = self.blur(small, size, f.r, f.eps);
        let out = self.blur(&first, size, f.r, 0.0);
        self.give(first);
        out
    }

    /// All the stages, for a working area of `size` pixels.
    fn tile(&mut self, size: [usize; 2], out: &wgpu::Texture, out_size: [usize; 2]) {
        let plan = &self.job.plan;
        let color = Format::Rgba32Float;
        let mut px = self.take(size, color);
        self.run(Stage::Sample, Pass::default(), &[(11, &px)], size);
        if let Some(n) = &plan.noise {
            let (tmp, mut low) = (self.take(size, color), self.take(size, color));
            for i in 0..n.scales {
                let p = Pass { a: [1 << i, (i == 0) as u32, 0, 0], b: [n.luma[i], n.chroma[i], n.chroma[i], 0.0] };
                self.run(Stage::NoiseH, p, &[(6, &px), (11, &tmp)], size);
                self.run(Stage::NoiseV, p, &[(6, &px), (7, &tmp), (11, &low)], size);
                std::mem::swap(&mut px, &mut low);
            }
            self.run(Stage::Develop, Pass::default(), &[(6, &px), (11, &low)], size);
            std::mem::swap(&mut px, &mut low);
            self.give(tmp);
            self.give(low);
        }

        // The unreduced averages serve several filters.
        let mut whole = None;
        let mut filter = |r: &mut Self, f: Option<Guided>| {
            f.map(|f| {
                let s = size.map(|v| v.div_ceil(f.sub));
                if f.sub == 1 {
                    let small = whole.take().unwrap_or_else(|| r.reduce(&px, 1, size));
                    let out = r.guided(&small, f, s);
                    whole = Some(small);
                    out
                } else {
                    let small = r.reduce(&px, f.sub, s);
                    let out = r.guided(&small, f, s);
                    r.give(small);
                    out
                }
            })
        };
        let base = filter(self, plan.base);
        let tex = filter(self, plan.tex);
        let fine = plan.sharpen.map(|(r, _)| {
            let small = whole.take().unwrap_or_else(|| self.reduce(&px, 1, size));
            let out = self.blur(&small, size, r, 0.0);
            whole = Some(small);
            out
        });

        let (stage, binding) = if out.format() == Format::Rgba8Unorm { (Stage::Finish8, 13) } else { (Stage::Finish16, 14) };
        let or = |t: &Option<wgpu::Texture>| t.clone().unwrap_or_else(|| px.clone());
        self.run(stage, Pass::default(), &[(6, &px), (7, &or(&base)), (8, &or(&tex)), (9, &or(&fine)), (binding, out)], out_size);
        self.pool.extend([Some(px), base, tex, fine, whole].into_iter().flatten());
    }
}

fn four(v: color::V3, w: f32) -> [f32; 4] {
    [v[0], v[1], v[2], w]
}

fn tone_data(t: &Tone, exposure: f32, temp: f32, tint: f32) -> [[f32; 4]; 3] {
    [[exposure, t.contrast, t.highlights, t.shadows], [t.whites, t.blacks, t.texture, t.clarity], [t.saturation, temp, tint, 0.0]]
}

/// `layer`: that of the first raster of the shape, if it has any.
fn shape_data(shape: &Shape, image: (usize, usize), layer: usize) -> MaskData {
    let (fw, fh) = (image.0 as f32, image.1 as f32);
    let long = fw.max(fh);
    let (kind, a, b) = match shape {
        Shape::Radial { center, radius, angle, feather } => {
            let (s, c) = angle.to_radians().sin_cos();
            let r = radius.map(|r| (r * long).max(1.0));
            (0, [center[0] * fw, center[1] * fh, r[0], r[1]], [s, c, (1.0 - feather).min(0.99), 0.0])
        }
        Shape::Linear { from, to } => {
            let a = [from[0] * fw, from[1] * fh];
            (1, [a[0], a[1], to[0] * fw - a[0], to[1] * fh - a[1]], [0.0; 4])
        }
        Shape::Brush { .. } | Shape::Auto { .. } => {
            let [w, h] = engine::raster_size(image);
            (2, [w as f32, h as f32, layer as f32, (layer + 1) as f32], [0.0; 4])
        }
    };
    MaskData { a, b, kind: [kind, 0, 0, 0], ..Default::default() }
}

/// The masks, then their parts, and the rasters they refer to.
fn masks_data(all: &[(&Mask, &Tone)], image: (usize, usize)) -> (Vec<MaskData>, Vec<Raster>) {
    let (mut masks, mut parts, mut rasters) = (vec![], vec![], vec![]);
    for (m, tone) in all {
        let mut d = shape_data(&m.shape, image, rasters.len());
        rasters.extend(Raster::of(&m.shape, false));
        d.tone = tone_data(tone, m.tone.exposure, m.temp / 100.0, m.tint / 100.0);
        d.kind[1..].copy_from_slice(&[m.invert as u32, (all.len() + parts.len()) as u32, m.parts.len() as u32]);
        masks.push(d);
        for p in &m.parts {
            let mut d = shape_data(&p.shape, image, rasters.len());
            let own = Raster::of(&p.shape, !p.subtract);
            d.kind[1] = if p.subtract { 0 } else { own.len().max(1) as u32 };
            rasters.extend(own);
            parts.push(d);
        }
    }
    masks.extend(parts);
    (masks, rasters)
}

/// Size of the tiles that cover `w` x `h` with the least work. Multiples of 16, which keeps the
/// reductions of the filters in phase.
fn tile_size(w: usize, h: usize, pad: usize, max_dim: usize, max_work: usize) -> Option<[usize; 2]> {
    let cut = |n: usize, k: usize| n.div_ceil(k).next_multiple_of(16).min(n);
    (1..=64)
        .flat_map(|x| (1..=64).map(move |y| (x, y)))
        .filter_map(|(x, y)| {
            let t = [cut(w, x), cut(h, y)];
            let work = [t[0] + 2 * pad, t[1] + 2 * pad];
            let ok = work[0].max(work[1]) <= max_dim && work[0] * work[1] <= max_work;
            ok.then_some((x * y * work[0] * work[1], t))
        })
        .min_by_key(|v| v.0)
        .map(|v| v.1)
}

impl Gpu {
    /// Creates a device on the adapter chosen by the settings.
    pub fn new(choice: &Choice) -> Result<Gpu> {
        let wanted = choice.adapter.as_ref().map(|a| a.to_lowercase());
        let (_, adapter) = candidates()
            .into_iter()
            .filter(|(d, _)| wanted.as_ref().is_none_or(|w| d.to_string().to_lowercase().contains(w)))
            .find(|(d, _)| choice.mode != Mode::Auto || !d.software)
            .ok_or_else(|| match &choice.adapter {
                Some(a) => anyhow!("carte graphique « {a} » introuvable ou inutilisable"),
                None => anyhow!("aucune carte graphique utilisable"),
            })?;
        let request = adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("chambre-noire"),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        });
        let (device, queue) = pollster::block_on(request).context("ouverture de la carte graphique")?;
        Self::from_device(device, queue)
    }

    /// Uses an existing device, such as the one of the interface: the textures returned can then be
    /// displayed directly. Replaces its device-lost callback.
    pub fn from_device(device: wgpu::Device, queue: wgpu::Queue) -> Result<Gpu> {
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |_, _| flag.store(true, Ordering::Relaxed));
        let buffer = |size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: size as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (adapter, l) = (describe(&device.adapter_info()), device.limits());
        let mut core = Core {
            settings: buffer(PASS_SLOT * PASS_SLOTS, wgpu::BufferUsages::UNIFORM),
            luts: buffer(LUT_BYTES, wgpu::BufferUsages::STORAGE),
            pipelines: vec![],
            device,
            queue,
            lost,
        };
        core.pipelines = build_pipelines(&core.device, &core.lost)?;
        Ok(Gpu {
            adapter,
            core,
            max_dim: l.max_texture_dimension_2d as usize,
            max_work: MAX_WORK.min(l.max_storage_buffer_binding_size as usize / 12),
            photo: None,
            brushes: None,
            raster: BrushCache::default(),
            details: None,
            pool: vec![],
            returns: vec![],
        })
    }

    pub fn adapter(&self) -> &Adapter {
        &self.adapter
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.core.device
    }

    /// Makes the next renders fail: lost device, or invalid commands.
    #[cfg(test)]
    pub fn break_down(&mut self, lost: bool) {
        if lost {
            self.core.device.destroy();
        } else {
            self.core.luts.destroy();
        }
    }

    /// Frees the memory of the photo and of the working images.
    pub fn clear(&mut self) {
        (self.photo, self.brushes, self.details) = (None, None, None);
        self.pool.clear();
        self.returns.clear();
    }

    /// Texture of a reduction level, sent if it is not there yet.
    fn level(&mut self, src: &Source, k: usize) -> Result<(wgpu::TextureView, [usize; 2])> {
        if self.photo.as_ref().is_none_or(|p| p.id != src.id) {
            self.photo = None; // frees the previous one first
            self.photo = Some(Photo { id: src.id, levels: src.levels.iter().map(|_| None).collect() });
        }
        let slot = &mut self.photo.as_mut().unwrap().levels[k];
        if slot.is_none() {
            let l: &Level = &src.levels[k];
            let tile = [l.w, l.h].map(|n| n.div_ceil(n.div_ceil(self.max_dim)));
            let (nx, ny) = (l.w.div_ceil(tile[0]), l.h.div_ceil(tile[1]));
            let t = self.core.texture([tile[0], tile[1], nx * ny], Format::Rgba16Uint, wgpu::TextureUsages::COPY_DST);
            for i in 0..nx * ny {
                let (x, y) = (i % nx * tile[0], i / nx * tile[1]);
                let size = [tile[0].min(l.w - x), tile[1].min(l.h - y)];
                self.core.upload(&t, i, size, |j, i| {
                    let p = l.px[(y + j) * l.w + x + i];
                    [p[0], p[1], p[2], 0]
                })?;
            }
            *slot = Some((t, tile));
        }
        let (t, tile) = slot.as_ref().unwrap();
        Ok((array_view(t), *tile))
    }

    /// Brings the brush layers up to date; only the masks that changed are drawn again.
    fn brush_layers(&mut self, wanted: Vec<Raster>, image: (usize, usize)) -> Result<&wgpu::Texture> {
        let kept = self.brushes.take().filter(|b| b.image == image && b.layers.len() == wanted.len());
        let mut old = kept.unwrap_or_else(|| Brushes {
            layers: vec![],
            image,
            texture: self.core.texture([1, 1, 1], Format::R16Uint, wgpu::TextureUsages::COPY_DST),
        });
        let [w, h] = engine::raster_size(image);
        for (i, raster) in wanted.iter().enumerate() {
            if old.layers.get(i) == Some(raster) {
                continue;
            }
            let px = raster.draw(image, &mut self.raster);
            if old.layers.len() < wanted.len() && i == 0 {
                old.texture = self.core.texture([w, h, wanted.len()], Format::R16Uint, wgpu::TextureUsages::COPY_DST);
            }
            self.core.upload(&old.texture, i, [w, h], |y, x| (px[y * w + x] * 65535.0 + 0.5) as u16)?;
        }
        old.layers = wanted;
        Ok(&self.brushes.insert(old).texture)
    }

    /// Sends everything that the tiles share.
    fn prepare<'a>(&mut self, src: &Source, e: &'a Edit, view: &View, overlay: Option<usize>) -> Result<Job<'a>> {
        let plan = Plan::new(src, e, view);
        let (g, lens, ops) = (&plan.grid, &plan.lens, &plan.ops);
        let k = engine::level_for(src, plan.step);
        let [tw, th] = tile_size(view.out_w, view.out_h, g.pad, self.max_dim, self.max_work)
            .context("image trop grande pour la carte graphique")?;
        let tiles = (0..view.out_h)
            .step_by(th)
            .flat_map(|y| (0..view.out_w).step_by(tw).map(move |x| [x, y, tw.min(view.out_w - x), th.min(view.out_h - y)]))
            .collect();

        // Masks, then the one shown as an overlay.
        let over = overlay.and_then(|i| e.masks.get(i)).filter(|m| !m.shapes().any(Shape::is_pending));
        let neutral = Tone::default();
        let all: Vec<(&Mask, &Tone)> = plan.masks.iter().copied().zip(&plan.tones).chain(over.map(|m| (m, &neutral))).collect();
        let (mut masks, rasters) = masks_data(&all, src.size());
        let brushes = array_view(self.brush_layers(rasters, src.size())?);
        if masks.is_empty() {
            masks.push(MaskData::default()); // a binding cannot be empty
        }
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let mask_buffer = self.core.buffer(size_of_val(&masks[..]), usage, false);
        self.core.queue.write_buffer(&mask_buffer, 0, cast_slice(&masks));

        let mut luts: Vec<f32> = Vec::with_capacity(LUT_BYTES / 4);
        luts.extend(&plan.look);
        plan.curves.iter().for_each(|c| luts.extend(c));
        luts.extend(&plan.enc);
        let bands = luts.len();
        luts.extend(ops.bands.iter().flatten().flatten());
        luts.resize(bands + 3 * 361, 0.0);
        let radials = luts.len();
        luts.extend(lens.radial.iter().flatten().flat_map(|r| &r.0));
        luts.resize(radials + 3 * crate::lens::SAMPLES, 0.0);
        luts.extend(lens.gain.iter().flat_map(|r| &r.0));
        luts.resize(LUT_BYTES / 4, 0.0);
        self.core.queue.write_buffer(&self.core.luts, 0, cast_slice(&luts));

        let (photo, tile) = self.level(src, k)?;
        let l = &src.levels[k];
        let flags = [
            (lens.split, flag::SPLIT),
            (lens.radial.is_some(), flag::RADIAL),
            (lens.gain.is_some(), flag::VIGNETTING),
            (plan.noise.is_some(), flag::NOISE),
            (plan.local, flag::LOCAL),
            (plan.base.is_some(), flag::BASE),
            (plan.tex.is_some(), flag::TEXTURE),
            (plan.sharpen.is_some(), flag::SHARPEN),
            (ops.active, flag::COLOR),
            (ops.bands.is_some(), flag::BANDS),
            (ops.grade.is_some(), flag::GRADE),
            (plan.holes, flag::HOLES),
            (over.is_some(), flag::OVERLAY),
            (k == 0, flag::CUBIC),
        ];
        let image = [g.image.0 as f32, g.image.1 as f32];
        let settings = Uniforms {
            affine: std::array::from_fn(|i| four(g.affine[i], image[i])),
            size: [0, 0, g.pad as u32, plan.masks.len() as u32],
            level: [l.w as u32, l.h as u32, tile[0] as u32, tile[1] as u32],
            lens: [lens.center[0], lens.center[1], lens.inv_radius, 1.0 / (1u32 << k) as f32],
            gains: four(plan.develop.gains, plan.develop.exposure),
            to_work: plan.develop.matrix.map(|r| four(r, 0.0)),
            to_srgb: color::work_to_srgb().map(|r| four(r, 0.0)),
            noise: plan.noise.map_or([0.0; 4], |n| four(n.weight, n.offset)),
            tone: tone_data(&plan.tone, 0.0, 0.0, 0.0),
            misc: [plan.sharpen.map_or(0.0, |s| s.1), ops.vibrance, GREY_EV.exp2(), 0.0],
            grade: ops.grade.map_or([[0.0; 4]; 3], |g| g.map(|g| [g[0], g[1], 0.0, 0.0])),
            flags: [flags.iter().filter(|f| f.0).map(|f| f.1).sum(), 0, 0, 0],
            ..Default::default()
        };
        Ok(Job { settings, masks: mask_buffer, photo, brushes, tiles, plan })
    }

    /// Records the render of a tile into `out`, at `position`.
    fn record(&mut self, job: &Job, tile: [usize; 4], out: &wgpu::Texture, position: [usize; 2]) -> wgpu::CommandEncoder {
        let (g, [x, y, w, h]) = (&job.plan.grid, tile);
        let size = [w + 2 * g.pad, h + 2 * g.pad];
        let reduced = |f: Option<Guided>| {
            f.map_or([1; 4], |f| [f.sub as u32, size[0].div_ceil(f.sub) as u32, size[1].div_ceil(f.sub) as u32, 0])
        };
        let settings = Uniforms {
            grid: [g.origin[0] + x as f32 * g.step[0], g.origin[1] + y as f32 * g.step[1], g.step[0], g.step[1]],
            size: [size[0] as u32, size[1] as u32, job.settings.size[2], job.settings.size[3]],
            out: [w as u32, h as u32, position[0] as u32, position[1] as u32],
            base: reduced(job.plan.base),
            tex: reduced(job.plan.tex),
            ..job.settings
        };
        let bytes = size[0] * size[1] * 12;
        if job.plan.noise.is_some() && self.details.as_ref().is_none_or(|d| d.size() < bytes as u64) {
            self.details = None;
            self.details = Some(self.core.buffer(bytes, wgpu::BufferUsages::STORAGE, false));
        }
        let mut encoder = self.core.device.create_command_encoder(&Default::default());
        let mut first = bytes_of(&settings).to_vec();
        first.resize(first.len().next_multiple_of(PASS_SLOT), 0);
        let mut r = Recorder {
            core: &self.core,
            pool: &mut self.pool,
            job,
            details: self.details.as_ref(),
            pass: encoder.begin_compute_pass(&Default::default()).forget_lifetime(),
            settings: first,
        };
        r.tile(size, out, [w, h]);
        let settings = r.settings;
        self.core.queue.write_buffer(&self.core.settings, 0, &settings);
        encoder
    }

    /// Runs `f`, and turns any error met by the GPU meanwhile into an error.
    fn checked<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let (device, lost) = (self.core.device.clone(), self.core.lost.clone());
        checked(&device, &lost, || f(self))
    }

    /// Renders `view` into a new `Rgba8Unorm` texture holding encoded sRGB, as `egui` expects. The
    /// work is submitted but not awaited: the queue orders it before any later use of the texture.
    pub fn texture(&mut self, src: &Source, e: &Edit, view: View, overlay: Option<usize>) -> Result<wgpu::Texture> {
        if view.out_w.max(view.out_h) > self.max_dim {
            bail!("aperçu trop grand pour la carte graphique");
        }
        self.checked(|gpu| {
            let job = gpu.prepare(src, e, &view, overlay)?;
            let usage = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC;
            let out = gpu.core.texture([view.out_w, view.out_h, 1], Format::Rgba8Unorm, usage);
            for &t in &job.tiles {
                let encoder = gpu.record(&job, t, &out, [t[0], t[1]]);
                gpu.core.queue.submit([encoder.finish()]);
            }
            Ok(out)
        })
    }

    /// Renders `view` into memory: encoded sRGB, 65535 = white.
    pub fn render(&mut self, src: &Source, e: &Edit, view: View, overlay: Option<usize>) -> Result<Vec<[u16; 3]>> {
        self.checked(|gpu| {
            let job = gpu.prepare(src, e, &view, overlay)?;
            let mut out = vec![[0u16; 3]; view.out_w * view.out_h];
            // One tile is copied back while the next one is computed.
            let mut pending = VecDeque::new();
            for &t in &job.tiles {
                if pending.len() == 2 {
                    gpu.collect(pending.pop_front().unwrap(), &mut out, view.out_w)?;
                }
                pending.push_back(gpu.submit_readable(&job, t)?);
            }
            for p in pending {
                gpu.collect(p, &mut out, view.out_w)?;
            }
            Ok(out)
        })
    }

    pub fn render_full(&mut self, src: &Source, e: &Edit) -> Result<Vec<[u16; 3]>> {
        let (w, h) = output_size(src, e);
        self.render(src, e, View { x: 0.0, y: 0.0, w: w as f32, h: h as f32, out_w: w, out_h: h }, None)
    }

    fn submit_readable(&mut self, job: &Job, t: [usize; 4]) -> Result<Pending> {
        let [_, _, w, h] = t;
        let out = take(&self.core, &mut self.pool, [w, h], Format::Rgba16Uint);
        let mut encoder = self.record(job, t, &out, [0, 0]);
        let stride = (w * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let i = self.returns.iter().position(|b| b.size() >= (stride * h) as u64);
        let buffer = i.map(|i| self.returns.swap_remove(i)).unwrap_or_else(|| {
            self.core.buffer(stride * h, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, false)
        });
        encoder.copy_texture_to_buffer(
            out.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride as u32), rows_per_image: None },
            },
            wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        );
        self.pool.push(out);
        let index = self.core.queue.submit([encoder.finish()]);
        let (tx, mapped) = mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, ..(stride * h) as u64, move |r| {
            let _ = tx.send(r);
        });
        Ok(Pending { buffer, stride, tile: t, index, mapped })
    }

    fn collect(&mut self, p: Pending, out: &mut [[u16; 3]], out_w: usize) -> Result<()> {
        self.core.wait(p.index)?;
        p.mapped.try_recv().map_err(|_| anyhow!("la carte graphique ne répond plus"))??;
        let [x, y, w, h] = p.tile;
        let view = p.buffer.get_mapped_range(..(p.stride * h) as u64)?;
        let bytes: &[u8] = &view;
        out[y * out_w..].par_chunks_mut(out_w).zip(bytes.par_chunks(p.stride)).take(h).for_each(|(o, row)| {
            let px: &[[u16; 4]] = cast_slice(&row[..w * 8]);
            o[x..][..w].iter_mut().zip(px).for_each(|(o, p)| *o = [p[0], p[1], p[2]]);
        });
        drop(view);
        p.buffer.unmap();
        self.returns.push(p.buffer);
        Ok(())
    }
}

/// Tile being computed, and where its pixels will arrive.
struct Pending {
    buffer: wgpu::Buffer,
    stride: usize,
    tile: [usize; 4],
    index: wgpu::SubmissionIndex,
    mapped: mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::render;
    use crate::engine::tests::{composed, everything, scene, with};
    use crate::params::{Band, Curve, Geometry, Grade, LensCorrection, Look, WhiteBalance};
    use crate::renderer::{Renderer, Shown};

    /// The GPU to test: `CN_GPU` selects one by name. Without any, the tests check nothing.
    fn gpu() -> Option<Gpu> {
        let g = Gpu::new(&Choice { mode: Mode::Gpu, adapter: std::env::var("CN_GPU").ok() });
        g.inspect_err(|e| eprintln!("no GPU, nothing checked: {e:#}")).ok()
    }

    fn cpu(s: &Source, e: &Edit, v: View, overlay: Option<usize>) -> Vec<[u16; 3]> {
        render(s, e, v, &mut BrushCache::default(), overlay).iter().map(|c| c.map(|v| (v * 65535.0 + 0.5) as u16)).collect()
    }

    struct Gap {
        /// Differences in levels out of 255: largest, exceeded by one value in 1000, mean.
        max: f32,
        p999: f32,
        mean: f32,
        /// Pixel with the largest difference.
        at: usize,
        /// Share of the pixels off by more than one level.
        over: f32,
    }

    fn gap(a: &[[u16; 3]], b: &[[u16; 3]]) -> Gap {
        assert_eq!(a.len(), b.len());
        let d: Vec<u16> = a.iter().zip(b).map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap()).collect();
        let at = (0..d.len()).max_by_key(|&i| d[i]).unwrap();
        let mut sorted = d.clone();
        let i = d.len() - 1 - d.len() / 1000;
        let p999 = *sorted.select_nth_unstable(i).1;
        let mean = d.iter().map(|&v| v as f64).sum::<f64>() / d.len() as f64 / 257.0;
        let over = d.iter().filter(|&&v| v > 257).count() as f32 / d.len() as f32;
        Gap { max: d[at] as f32 / 257.0, p999: p999 as f32 / 257.0, mean: mean as f32, at, over }
    }

    /// Each setting alone, then all together.
    fn cases() -> Vec<(&'static str, Edit)> {
        let tone = |f: fn(&mut Tone)| with(|e| f(&mut e.tone));
        let all = everything();
        let masks = |i: usize| with(|e| e.masks = vec![all.masks[i].clone()]);
        let geometry = |turns, angle, crop| with(|e| e.geometry = Geometry { turns, angle, crop });
        let none = LensCorrection { distortion: false, vignetting: false, chromatic: false };
        vec![
            ("neutral", Edit::default()),
            ("look neutral", with(|e| e.look = Look::Neutral)),
            ("look linear", with(|e| e.look = Look::Linear)),
            ("no lens", with(|e| e.lens = none)),
            ("distortion", with(|e| e.lens = LensCorrection { distortion: true, ..none })),
            ("vignetting", with(|e| e.lens = LensCorrection { vignetting: true, ..none })),
            ("chromatic", with(|e| e.lens = LensCorrection { chromatic: true, ..none })),
            ("turn", geometry(1, 0.0, [0.1, 0.2, 0.9, 0.8])),
            ("angle", geometry(0, 7.0, [0.0, 0.0, 1.0, 1.0])),
            ("turn and angle", geometry(3, -4.0, [0.05, 0.1, 0.95, 0.9])),
            ("noise luma", with(|e| e.noise_luma = 60.0)),
            ("noise color", with(|e| e.noise_color = 80.0)),
            ("white balance", with(|e| e.wb = WhiteBalance::Custom { temp: 3200.0, tint: 25.0 })),
            ("exposure +3", tone(|t| t.exposure = 3.0)),
            ("exposure -3", tone(|t| t.exposure = -3.0)),
            ("contrast", tone(|t| t.contrast = 80.0)),
            ("highlights", tone(|t| t.highlights = -100.0)),
            ("shadows", tone(|t| t.shadows = 100.0)),
            ("whites", tone(|t| t.whites = 100.0)),
            ("blacks", tone(|t| t.blacks = -100.0)),
            ("texture", tone(|t| t.texture = 100.0)),
            ("clarity", tone(|t| t.clarity = 100.0)),
            ("saturation", tone(|t| t.saturation = 60.0)),
            ("black and white", tone(|t| t.saturation = -100.0)),
            ("vibrance", with(|e| e.vibrance = 80.0)),
            ("sharpen", with(|e| e.sharpen = 100.0)),
            ("curves", with(|e| {
                e.curves.rgb = Curve(vec![[0.0, 0.05], [0.3, 0.2], [0.7, 0.85], [1.0, 1.0]]);
                e.curves.r = Curve(vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]]);
                e.curves.b = Curve(vec![[0.0, 0.1], [1.0, 0.9]]);
            })),
            ("bands", with(|e| e.bands = std::array::from_fn(|i| {
                let v = if i % 2 == 0 { 100.0 } else { -80.0 };
                Band { hue: v, sat: -v, lum: v * 0.5 }
            }))),
            ("grading", with(|e| e.grading = [220.0, 90.0, 40.0].map(|hue| Grade { hue, amount: 60.0 }))),
            ("ellipse", masks(0)),
            ("gradient", masks(1)),
            ("brush", masks(2)),
            ("composed mask", with(|e| e.masks = vec![composed()])),
            ("composed masks", with(|e| {
                e.masks = vec![all.masks[2].clone(), composed(), all.masks[0].clone(), composed()];
                e.masks[3].invert = true;
            })),
            ("inverted masks", with(|e| {
                e.masks = all.masks.clone();
                e.masks.iter_mut().for_each(|m| m.invert = true);
                e.masks[1].enabled = false;
            })),
            ("masks at their limits", with(|e| {
                e.tone.shadows = 80.0;
                e.masks = all.masks.clone();
                e.masks.iter_mut().for_each(|m| (m.tone.shadows, m.tone.contrast, m.tone.saturation, m.tint) = (90.0, 90.0, 60.0, 50.0));
            })),
            ("everything", all.clone()),
            ("everything, angle", Edit { geometry: Geometry { turns: 2, angle: 6.0, crop: [0.1, 0.05, 0.9, 0.97] }, ..all }),
        ]
    }

    /// Compares every case and prints a table. Positions are rounded differently by the two engines,
    /// by some 1/2000 of a pixel: next to the sharpest edges, a few pixels may be off by just over
    /// one level.
    fn compare(g: &mut Gpu, s: &Source, view: impl Fn(&Edit) -> View) {
        let mut wrong = vec![];
        for (name, e) in cases() {
            let v = view(&e);
            let r = gap(&cpu(s, &e, v, None), &g.render(s, &e, v, None).unwrap());
            eprintln!(
                "{name:22} max {:.3} at {},{}  p99.9 {:.4}  mean {:.5}  over 1: {:.5} %",
                r.max, r.at % v.out_w, r.at / v.out_w, r.p999, r.mean, r.over * 100.0
            );
            if !(r.max <= 2.0 && r.p999 <= 0.25 && r.over <= 1e-5) {
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn matches_cpu() {
        let Some(mut g) = gpu() else { return };
        eprintln!("{}", g.adapter());
        let s = scene(1500, 1000);
        // Whole image, reduced image, and enlarged part.
        compare(&mut g, &s, |e| View::full(&s, e, usize::MAX));
        compare(&mut g, &s, |e| View::full(&s, e, 400));
        let part = View { x: 200.5, y: 90.0, w: 240.0, h: 180.0, out_w: 720, out_h: 540 };
        compare(&mut g, &s, |_| part);
    }

    /// Real photo: `CN_ARW=file.ARW cargo test`. Without it, the test checks nothing.
    #[test]
    fn matches_cpu_on_a_photo() {
        let (Some(p), Some(mut g)) = (std::env::var_os("CN_ARW"), gpu()) else { return };
        let s = crate::raw::load(p.as_ref()).unwrap();
        eprintln!("preview");
        compare(&mut g, &s, |e| View::full(&s, e, 2048));
        eprintln!("100 %");
        compare(&mut g, &s, |_| View { x: 2600.0, y: 1800.0, w: 1200.0, h: 800.0, out_w: 1200, out_h: 800 });
    }

    #[test]
    fn tiles_match_single_render() {
        let Some(mut g) = gpu() else { return };
        let s = scene(900, 1400);
        for e in [Edit::default(), everything(), cases().pop().unwrap().1] {
            let one = g.render_full(&s, &e).unwrap();
            let v = View::full(&s, &e, usize::MAX);
            // Small limits: the photo itself is also cut into tiles.
            let limits = (g.max_dim, g.max_work);
            (g.max_dim, g.max_work) = (640, 640 * 512);
            g.clear();
            assert!(g.prepare(&s, &e, &v, None).unwrap().tiles.len() > 4);
            let cut = g.render_full(&s, &e).unwrap();
            (g.max_dim, g.max_work) = limits;
            g.clear();
            let r = gap(&one, &cut);
            eprintln!("tiles: max {:.5} mean {:.6}", r.max, r.mean);
            assert!(r.max <= 0.05, "{} at {}", r.max, r.at);
        }
    }

    #[test]
    fn follows_changes_of_masks() {
        let Some(mut g) = gpu() else { return };
        let s = scene(500, 400);
        let mut e = everything();
        for i in 0..4 {
            match i {
                1 => {
                    let Shape::Brush { strokes } = &mut e.masks[2].shape else { unreachable!() };
                    strokes[1].points.push([0.9, 0.9]);
                }
                2 => e.masks.extend([e.masks[2].clone(), composed()]),
                3 => e.masks.truncate(1),
                _ => {}
            }
            let v = View::full(&s, &e, usize::MAX);
            for overlay in [None, Some(0), Some(e.masks.len() - 1), Some(9)] {
                let r = gap(&cpu(&s, &e, v, overlay), &g.render(&s, &e, v, overlay).unwrap());
                assert!(r.max <= 1.0, "step {i}, overlay {overlay:?}: {}", r.max);
            }
        }
        // Another photo replaces the first one.
        let other = scene(300, 500);
        let v = View::full(&other, &e, usize::MAX);
        assert!(gap(&cpu(&other, &e, v, None), &g.render(&other, &e, v, None).unwrap()).max <= 1.0);
    }

    #[test]
    fn texture_holds_the_same_image() {
        let Some(mut g) = gpu() else { return };
        let (s, e) = (scene(500, 400), everything());
        let v = View::full(&s, &e, 320);
        g.max_work = 200_000; // several tiles
        let want = g.render(&s, &e, v, None).unwrap();
        let t = g.texture(&s, &e, v, None).unwrap();
        assert_eq!((t.width(), t.height()), (320, 256));
        let b = g.core.buffer(1280 * 256, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, false);
        let mut enc = g.core.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(1280), rows_per_image: None };
        enc.copy_texture_to_buffer(t.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &b, layout }, t.size());
        let index = g.core.queue.submit([enc.finish()]);
        b.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        g.core.wait(index).unwrap();
        let px = b.get_mapped_range(..).unwrap();
        for (i, (p, w)) in px.chunks(4).zip(&want).enumerate() {
            assert!((0..3).all(|c| (p[c] as f32 - w[c] as f32 / 257.0).abs() <= 0.51), "pixel {i}: {p:?} {w:?}");
            assert_eq!(p[3], 255);
        }
    }

    #[test]
    fn shows_on_a_shared_device() {
        let Some(g) = gpu() else { return };
        let (s, e) = (scene(300, 200), Edit::default());
        let v = View::full(&s, &e, 150);
        let mut shared = Renderer::shared(g.core.device.clone(), g.core.queue.clone());
        assert!(matches!(shared.show(&s, &e, v, None), Shown::Texture(t) if (t.width(), t.height()) == (150, 100)));
        // On its own device, the pixels come back through memory.
        for mut r in [Renderer::cpu(), Renderer::new(&Choice { mode: Mode::Gpu, adapter: std::env::var("CN_GPU").ok() })] {
            let Shown::Pixels { w: 150, h: 100, rgba } = r.show(&s, &e, v, None) else { panic!("pixels expected") };
            assert!(rgba.len() == 60_000 && rgba.chunks(4).all(|p| p[3] == 255) && r.take_warnings().is_empty());
        }
    }

    #[test]
    fn cpu_takes_over() {
        let (s, e) = (scene(200, 150), everything());
        let want = crate::export::render_full(&s, &e);
        // Unknown adapter.
        let mut r = Renderer::new(&Choice { mode: Mode::Auto, adapter: Some("none such".into()) });
        assert!(r.adapter().is_none() && r.take_warnings()[0].contains("« none such » introuvable"));
        assert!(r.render_full(&s, &e) == want);
        // Device lost, then a render that the GPU refuses.
        if gpu().is_none() {
            return;
        }
        for lost in [true, false] {
            let mut r = Renderer::new(&Choice { mode: Mode::Gpu, adapter: std::env::var("CN_GPU").ok() });
            r.render_full(&s, &e);
            assert!(r.take_warnings().is_empty());
            r.break_gpu(lost);
            assert!(r.render_full(&s, &e) == want);
            let w = r.take_warnings();
            eprintln!("{w:?}");
            assert!(w.len() == 1 && w[0].contains("processeur") && r.adapter().is_none());
            assert!(!lost || w[0].contains("ne répond plus"));
            assert!(r.render_full(&s, &e) == want && r.take_warnings().is_empty());
        }
        assert!(gpu().unwrap().checked::<()>(|_| panic!("simulated failure of wgpu")).is_err());
    }
}
