//! Full-resolution export and batch processing.
use crate::engine::{BrushCache, View, output_size, render};
use crate::params::{Edit, Preset, write_atomic};
use crate::{
    dng,
    raw::{self, Info, Source},
    renderer::Renderer,
};
use anyhow::{Context, Result};
use image::{ExtendedColorType, ImageEncoder};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Tiff16,
    Png16,
    /// Untouched RAW data, with the edits stored as settings and shown in the preview.
    Dng,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Tiff16 => "tif",
            Format::Png16 => "png",
            Format::Dng => "dng",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Options {
    pub format: Format,
    pub quality: u8,
    /// Maximum long side, in pixels.
    pub long_side: Option<u32>,
    pub dir: PathBuf,
    pub suffix: String,
    pub embed_original: bool,
}

/// Full-resolution render by the CPU, in strips to bound memory use.
pub fn render_full(src: &Source, e: &Edit) -> Vec<[u16; 3]> {
    let (w, h) = output_size(src, e);
    let mut cache = BrushCache::default();
    let mut out = Vec::with_capacity(w * h);
    let mut y = 0;
    while y < h {
        let n = (h - y).min(1024);
        let v = View { x: 0.0, y: y as f32, w: w as f32, h: n as f32, out_w: w, out_h: n };
        let strip = render(src, e, v, &mut cache, None);
        out.par_extend(strip.par_iter().map(|c| c.map(|v| (v * 65535.0 + 0.5) as u16)));
        y += n;
    }
    out
}

pub fn to_8_bits(v: u16) -> u8 {
    ((v as u32 + 128) / 257) as u8
}

/// Long side of the JPEG preview stored in a DNG, in pixels.
const DNG_PREVIEW: usize = 2560;

fn preview_jpeg(src: &Source, e: &Edit, r: &mut Renderer) -> Result<Vec<u8>> {
    let v = View::full(src, e, DNG_PREVIEW);
    let px: Vec<u8> = r.render(src, e, v, None).as_flattened().iter().map(|&v| to_8_bits(v)).collect();
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).write_image(
        &px,
        v.out_w as u32,
        v.out_h as u32,
        ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// Takes a free name in `dir` by creating an empty file, so that nothing is ever
/// overwritten, even by several exports at once. Removed again unless kept.
struct Reserved {
    path: PathBuf,
    kept: bool,
}

impl Reserved {
    fn new(dir: &Path, stem: &str, ext: &str) -> Result<Reserved> {
        for i in 0.. {
            let name = if i == 0 { format!("{stem}.{ext}") } else { format!("{stem}-{i}.{ext}") };
            let path = dir.join(&name);
            if dir.join(format!("{name}.part")).exists() {
                continue; // name of our temporary file
            }
            match std::fs::File::create_new(&path) {
                Ok(_) => return Ok(Reserved { path, kept: false }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                // Windows answers this for a folder of that name.
                Err(_) if path.exists() => {}
                Err(e) => return Err(e).with_context(|| format!("écriture de {}", path.display())),
            }
        }
        unreachable!()
    }

    fn keep(mut self) -> PathBuf {
        self.kept = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Returns the file written and warnings for the user, in French. A failure of the GPU is one of
/// them: `r` then goes on with the CPU.
pub fn export(
    path: &Path,
    src: Option<&Source>,
    edit: &Edit,
    o: &Options,
    r: &mut Renderer,
) -> Result<(PathBuf, Vec<String>)> {
    std::fs::create_dir_all(&o.dir)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let loaded;
    let src = match src {
        Some(s) => s,
        None => {
            loaded = raw::load(path)?;
            &loaded
        }
    };
    let out = Reserved::new(&o.dir, &format!("{stem}{}", o.suffix), o.format.ext())?;
    if o.format == Format::Dng {
        let preview = preview_jpeg(src, edit, r)?;
        let mut warnings = r.take_warnings();
        warnings.extend(dng::write_dng(path, &out.path, edit, Some(&preview), o.embed_original)?);
        return Ok((out.keep(), warnings));
    }
    let (w, h) = output_size(src, edit);
    let px = r.render_full(src, edit);
    let mut img = image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(w as u32, h as u32, px.into_flattened()).unwrap();
    if let Some(l) = o.long_side.filter(|&l| l > 0 && l < w.max(h) as u32) {
        let s = l as f64 / w.max(h) as f64;
        let d = |v: usize| ((v as f64 * s).round() as u32).max(1);
        img = image::imageops::resize(&img, d(w), d(h), image::imageops::FilterType::Lanczos3);
    }
    let (w, h) = img.dimensions();
    let exif = exif_blob(&src.info);
    write_atomic(&out.path, |tmp| {
        let mut f = std::io::BufWriter::new(std::fs::File::create(tmp)?);
        let raw16 = || img.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
        match o.format {
            Format::Jpeg => {
                let px: Vec<u8> = img.iter().map(|&v| to_8_bits(v)).collect();
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, o.quality.clamp(1, 100));
                let _ = enc.set_exif_metadata(exif);
                enc.write_image(&px, w, h, ExtendedColorType::Rgb8)?;
            }
            Format::Png16 => {
                let mut enc = image::codecs::png::PngEncoder::new(&mut f);
                let _ = enc.set_exif_metadata(exif);
                enc.write_image(&raw16(), w, h, ExtendedColorType::Rgb16)?;
            }
            Format::Tiff16 => {
                image::codecs::tiff::TiffEncoder::new(&mut f).write_image(&raw16(), w, h, ExtendedColorType::Rgb16)?
            }
            Format::Dng => unreachable!(),
        }
        std::io::Write::flush(&mut f)?;
        Ok(())
    })?;
    Ok((out.keep(), r.take_warnings()))
}

/// Minimal EXIF block (little-endian TIFF): camera, date, exposure, lens.
fn exif_blob(i: &Info) -> Vec<u8> {
    enum V {
        S(String),
        H(u16),
        R((u32, u32)),
        Ptr(u32),
    }
    fn ifd(base: u32, tags: &[(u16, V)]) -> Vec<u8> {
        let mut head = (tags.len() as u16).to_le_bytes().to_vec();
        let mut data: Vec<u8> = vec![];
        let off = base + 2 + 12 * tags.len() as u32 + 4;
        for (t, v) in tags {
            let (ty, n, bytes): (u16, u32, Vec<u8>) = match v {
                V::S(s) => {
                    let mut b = s.as_bytes().to_vec();
                    b.push(0);
                    (2, b.len() as u32, b)
                }
                V::H(x) => (3, 1, x.to_le_bytes().to_vec()),
                V::R(r) => (5, 1, [r.0.to_le_bytes(), r.1.to_le_bytes()].concat()),
                V::Ptr(p) => (4, 1, p.to_le_bytes().to_vec()),
            };
            head.extend(t.to_le_bytes());
            head.extend(ty.to_le_bytes());
            head.extend(n.to_le_bytes());
            if bytes.len() <= 4 {
                let mut b = bytes;
                b.resize(4, 0);
                head.extend(b);
            } else {
                head.extend((off + data.len() as u32).to_le_bytes());
                data.extend(bytes);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            }
        }
        head.extend([0; 4]);
        head.extend(data);
        head
    }
    // Tags must stay in ascending order within each IFD.
    let mut exif = vec![];
    if let Some(v) = i.exposure {
        exif.push((0x829a, V::R(v)));
    }
    if let Some(v) = i.fnumber {
        exif.push((0x829d, V::R(v)));
    }
    if let Some(v) = i.iso {
        exif.push((0x8827, V::H(v.min(65535) as u16)));
    }
    if !i.date.is_empty() {
        exif.push((0x9003, V::S(i.date.clone())));
    }
    if let Some(v) = i.focal {
        exif.push((0x920a, V::R(v)));
    }
    exif.push((0xa001, V::H(1))); // sRGB
    if !i.lens.is_empty() {
        exif.push((0xa434, V::S(i.lens.clone())));
    }
    let root = |ptr: u32| {
        ifd(8, &[
            (0x010f, V::S(i.make.clone())),
            (0x0110, V::S(i.model.clone())),
            (0x0131, V::S("Chambre noire".into())),
            (0x8769, V::Ptr(ptr)),
        ])
    };
    let ptr = 8 + root(0).len() as u32;
    let mut out = b"II\x2a\0\x08\0\0\0".to_vec();
    out.extend(root(ptr));
    out.extend(ifd(ptr, &exif));
    out
}

/// Settings held in a DNG file, if any, and warnings for the user, in French.
pub(crate) fn embedded_edit(path: &Path) -> Result<(Option<Edit>, Vec<String>)> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
        return Ok((None, vec![]));
    }
    let Some(d) = dng::embedded_edit(path)? else { return Ok((None, vec![])) };
    let warning = "réglages modifiés dans un autre logiciel : ceux de Chambre noire sont utilisés";
    Ok((Some(d.edit), d.external.map(|_| warning.to_owned()).into_iter().collect()))
}

/// Edit to apply to a file of the batch: its own, modified by the preset if any.
/// Its own edit is the sidecar, else the settings embedded in the DNG, else the default.
/// Also returns warnings for the user, in French.
pub fn edit_for(path: &Path, preset: Option<&Preset>) -> Result<(Edit, Vec<String>)> {
    let (own, warnings) = match Edit::load_sidecar(path)? {
        Some(e) => (e, vec![]),
        None => {
            let (e, w) = embedded_edit(path)?;
            (e.unwrap_or_default(), w)
        }
    };
    Ok((preset.map_or(own.clone(), |p| p.apply(&own)), warnings))
}
