//! Choice between the GPU and CPU engines. Failures of the GPU are never fatal: the work is done
//! again by the CPU, and a message explains why.
#[cfg(feature = "gpu")]
use crate::gpu::Gpu;
use crate::engine::{self, BrushCache, View};
use crate::export::{render_full, to_8_bits};
use crate::params::Edit;
use crate::raw::Source;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// GPU if there is a hardware one, otherwise CPU, silently.
    #[default]
    Auto,
    /// GPU, software ones included; a message tells when none works.
    Gpu,
    Cpu,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub mode: Mode,
    /// Part of the text shown by `Adapter`, case ignored; `None` takes the best one.
    pub adapter: Option<String>,
}

/// Application settings, independent of the photos.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub preview: Choice,
    pub export: Choice,
}

/// A graphics card, seen through one programming interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub api: String,
    /// Emulated by the CPU.
    pub software: bool,
}

impl std::fmt::Display for Adapter {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} ({}{})", self.name, self.api, if self.software { ", logiciel" } else { "" })
    }
}

/// Adapters of the machine, in order of preference. Slow the first time.
pub fn adapters() -> Vec<Adapter> {
    #[cfg(feature = "gpu")]
    return crate::gpu::adapters();
    #[cfg(not(feature = "gpu"))]
    vec![]
}

/// Image ready to be shown.
pub enum Shown {
    /// On the device given to `Renderer::shared`: `Rgba8Unorm`, encoded sRGB.
    #[cfg(feature = "gpu")]
    Texture(wgpu::Texture),
    /// Opaque RGBA pixels, encoded sRGB.
    Pixels { w: usize, h: usize, rgba: Vec<u8> },
}

/// Engine in use, with the memory it keeps between renders.
#[derive(Default)]
pub struct Renderer {
    cache: BrushCache,
    #[cfg(feature = "gpu")]
    gpu: Option<Gpu>,
    #[cfg(feature = "gpu")]
    shared: bool,
    warnings: Vec<String>,
}

impl Renderer {
    /// CPU engine.
    pub fn cpu() -> Self {
        Self::default()
    }

    /// Engine asked for, or the CPU if it is not available.
    pub fn new(choice: &Choice) -> Self {
        let mut r = Self::default();
        if choice.mode == Mode::Cpu {
            return r;
        }
        #[cfg(feature = "gpu")]
        match Gpu::new(choice) {
            Ok(g) => r.gpu = Some(g),
            // Without any preference, a machine without a GPU is not worth a message.
            Err(_) if choice.mode == Mode::Auto && choice.adapter.is_none() => {}
            Err(e) => r.warnings.push(format!("{e:#} : calcul sur le processeur")),
        }
        #[cfg(not(feature = "gpu"))]
        if choice.mode == Mode::Gpu {
            r.warnings.push("programme compilé sans moteur graphique : calcul sur le processeur".into());
        }
        r
    }

    /// GPU engine on the device of the interface, whose textures it can display.
    #[cfg(feature = "gpu")]
    pub fn shared(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let mut r = Self::default();
        match Gpu::from_device(device, queue) {
            Ok(g) => (r.gpu, r.shared) = (Some(g), true),
            Err(e) => r.warnings.push(format!("{e:#} : calcul sur le processeur")),
        }
        r
    }

    /// Adapter in use; `None`: CPU.
    pub fn adapter(&self) -> Option<&Adapter> {
        #[cfg(feature = "gpu")]
        return self.gpu.as_ref().map(|g| g.adapter());
        #[cfg(not(feature = "gpu"))]
        None
    }

    /// Messages for the user since the last call, in French.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Tries the GPU. After a failure, this renderer stays on the CPU.
    #[cfg(feature = "gpu")]
    fn on_gpu<T>(&mut self, f: impl FnOnce(&mut Gpu) -> anyhow::Result<T>) -> Option<T> {
        let gpu = self.gpu.as_mut()?;
        match f(gpu) {
            Ok(v) => Some(v),
            Err(e) => {
                self.warnings.push(format!("{} : {e:#}. Calcul repris sur le processeur.", gpu.adapter()));
                self.gpu = None;
                None
            }
        }
    }

    #[cfg(all(test, feature = "gpu"))]
    pub fn break_gpu(&mut self, lost: bool) {
        self.gpu.as_mut().unwrap().break_down(lost);
    }

    /// Renders `view` as encoded sRGB, 65535 = white. See `engine::render`.
    pub fn render(&mut self, src: &Source, e: &Edit, view: View, overlay: Option<usize>) -> Vec<[u16; 3]> {
        #[cfg(feature = "gpu")]
        if let Some(px) = self.on_gpu(|g| g.render(src, e, view, overlay)) {
            return px;
        }
        let px = engine::render(src, e, view, &mut self.cache, overlay);
        px.par_iter().map(|c| c.map(|v| (v * 65535.0 + 0.5) as u16)).collect()
    }

    /// Full-resolution render, in pieces to bound memory use.
    pub fn render_full(&mut self, src: &Source, e: &Edit) -> Vec<[u16; 3]> {
        #[cfg(feature = "gpu")]
        if let Some(px) = self.on_gpu(|g| g.render_full(src, e)) {
            return px;
        }
        render_full(src, e)
    }

    /// Renders `view` for display, without going through memory when the device is shared.
    pub fn show(&mut self, src: &Source, e: &Edit, view: View, overlay: Option<usize>) -> Shown {
        #[cfg(feature = "gpu")]
        if self.shared
            && let Some(t) = self.on_gpu(|g| g.texture(src, e, view, overlay))
        {
            return Shown::Texture(t);
        }
        let px = self.render(src, e, view, overlay);
        let rgba = px.par_iter().flat_map_iter(|c| [c[0], c[1], c[2], 65535].map(to_8_bits)).collect();
        Shown::Pixels { w: view.out_w, h: view.out_h, rgba }
    }
}
