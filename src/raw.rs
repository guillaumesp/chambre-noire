//! RAW/DNG loading, through `rawler`.
use crate::color::{CameraColor, M3, V3, XYZ_TO_SRGB};
use crate::denoise::Noise;
use crate::lens::LensProfile;
use anyhow::{Result, anyhow, bail};
use rawler::{
    RawImage, RawImageData,
    decoders::{Orientation, RawDecodeParams, RawMetadata},
    formats::tiff::{GenericTiffReader, Value, reader::TiffReader},
    imgop::{
        develop::{Intermediate, ProcessingStep as S, RawDevelop},
        sensor::{Demosaic, SensorType, bayer::ppg::PPGDemosaic},
        xyz::Illuminant,
    },
    pixarray::PixF32,
    rawimage::RawPhotometricInterpretation,
    rawsource::RawSource,
    tags::ExifTag,
};
use rayon::prelude::*;
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub struct Level {
    pub w: usize,
    pub h: usize,
    /// Linear sensor RGB, 65535 = saturation.
    pub px: Vec<[u16; 3]>,
}

/// Decoded image, with its successive halvings.
pub struct Source {
    /// Distinguishes loaded photos, so that the GPU engine uploads each one only once.
    pub id: u64,
    pub levels: Vec<Level>,
    pub color: CameraColor,
    pub info: Info,
    /// Optical corrections recorded in the file.
    pub lens: Option<LensProfile>,
    pub noise: Noise,
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub date: String,
    pub exposure: Option<(u32, u32)>,
    pub fnumber: Option<(u32, u32)>,
    pub focal: Option<(u32, u32)>,
    pub iso: Option<u32>,
}

impl Info {
    fn new(m: &RawMetadata) -> Self {
        let r = |v: &Option<rawler::formats::tiff::Rational>| v.as_ref().map(|r| (r.n, r.d)).filter(|r| r.1 != 0);
        Info {
            make: m.make.clone(),
            model: m.model.clone(),
            lens: m
                .exif
                .lens_model
                .clone()
                .or_else(|| m.lens.as_ref().map(|l| l.lens_model.clone()))
                .unwrap_or_default(),
            date: m.exif.date_time_original.clone().unwrap_or_default(),
            exposure: r(&m.exif.exposure_time),
            fnumber: r(&m.exif.fnumber),
            focal: r(&m.exif.focal_length),
            iso: m
                .exif
                .iso_speed_ratings
                .map(u32::from)
                .filter(|&i| i != 0 && i != 65535)
                .or(m.exif.recommended_exposure_index)
                .or(m.exif.iso_speed),
        }
    }

    pub fn summary(&self) -> String {
        let q = |v: (u32, u32)| v.0 as f32 / v.1 as f32;
        let mut s = vec![format!("{} {}", self.make, self.model)];
        if !self.lens.is_empty() {
            s.push(self.lens.clone());
        }
        if let Some(f) = self.focal {
            s.push(format!("{:.0} mm", q(f)));
        }
        if let Some(f) = self.fnumber {
            s.push(format!("f/{}", (q(f) * 10.0).round() / 10.0));
        }
        if let Some(e) = self.exposure {
            let e = q(e);
            s.push(if e > 0.0 && e < 0.4 { format!("1/{:.0} s", 1.0 / e) } else { format!("{e:.1} s") });
        }
        if let Some(i) = self.iso {
            s.push(format!("ISO {i}"));
        }
        s.join("  ·  ")
    }
}

impl Source {
    /// Linear sensor RGB image, already upright; computes the reductions.
    pub fn from_pixels(w: usize, h: usize, px: Vec<[u16; 3]>, color: CameraColor) -> Source {
        assert_eq!(px.len(), w * h);
        let mut levels = vec![Level { w, h, px }];
        while levels.last().is_some_and(|l| l.w.max(l.h) > 1024 && l.w.min(l.h) > 2) {
            levels.push(halve(levels.last().unwrap()));
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Source { id, levels, color, info: Info::default(), lens: None, noise: Noise::default() }
    }

    /// Sensor average of a square of radius `r` around a point of the source image (in pixels).
    /// `None` if the area is clipped or too dark to give a color.
    pub fn mean_at(&self, p: [f32; 2], r: usize) -> Option<V3> {
        let l = &self.levels[0];
        let span = |v: f32, n: usize| {
            let c = (v.max(0.0) as usize).min(n - 1);
            (c.saturating_sub(r), (c + r + 1).min(n))
        };
        let ((x0, x1), (y0, y1)) = (span(p[0], l.w), span(p[1], l.h));
        let (mut sum, mut top) = ([0.0f64; 3], 0);
        for y in y0..y1 {
            for c in &l.px[y * l.w + x0..y * l.w + x1] {
                for (s, &v) in sum.iter_mut().zip(c) {
                    *s += v as f64;
                    top = top.max(v);
                }
            }
        }
        let n = ((x1 - x0) * (y1 - y0)) as f64 * 65535.0;
        let m = sum.map(|v| (v / n) as f32);
        (top < 64000 && m.iter().all(|&v| v > 2e-4)).then_some(m)
    }

    pub fn size(&self) -> (usize, usize) {
        (self.levels[0].w, self.levels[0].h)
    }
}

/// `rawler` may panic on damaged or unusual files: turn that into an error.
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(anyhow!("le décodeur a échoué sur ce fichier")))
}

pub fn load(path: &Path) -> Result<Source> {
    guard(|| load_inner(path))
}

fn illuminant_temp(i: &Illuminant) -> Option<f32> {
    Some(match i {
        Illuminant::A | Illuminant::Tungsten => 2856.0,
        Illuminant::D50 => 5003.0,
        Illuminant::D55 | Illuminant::Daylight | Illuminant::Flash => 5503.0,
        Illuminant::D65 => 6504.0,
        Illuminant::D75 => 7504.0,
        _ => return None,
    })
}

fn load_inner(path: &Path) -> Result<Source> {
    let file = RawSource::new(path)?;
    let dec = rawler::get_decoder(&file)?;
    let rp = RawDecodeParams::default();
    let raw = dec.raw_image(&file, &rp, false)?;
    let meta = dec.raw_metadata(&file, &rp)?;
    let info = Info::new(&meta);

    let mut matrices: Vec<(f32, M3)> = raw
        .color_matrix
        .iter()
        .filter(|(_, m)| m.len() == 9)
        .filter_map(|(i, m)| {
            Some((illuminant_temp(i)?, std::array::from_fn(|r| std::array::from_fn(|c| m[r * 3 + c]))))
        })
        .collect();
    matrices.sort_by(|a, b| a.0.total_cmp(&b.0));

    let orientation = orientation(raw.orientation, &meta);
    let mut wb = raw.wb_coeffs;
    let (dim, px, noise, rgb) = develop(raw)?;
    if !rgb {
        // Monochrome, or four colors already converted to sRGB by rawler.
        matrices.clear();
        wb = [1.0; 4];
    }
    if matrices.is_empty() {
        matrices = vec![(6504.0, XYZ_TO_SRGB)];
    }
    let mut color = CameraColor { matrices, neutral: [1.0; 3] };
    color.neutral = if wb[..3].iter().all(|v| v.is_finite() && *v > 0.0) {
        [1.0 / wb[0], 1.0 / wb[1], 1.0 / wb[2]]
    } else {
        color.neutral_for(5500.0, 0.0)
    };
    let (w, h, px) = orient(dim.0, dim.1, px, orientation);
    let mut src = Source::from_pixels(w, h, px, color);
    (src.info, src.noise) = (info, noise);
    src.lens = embedded_lens(&file, &mut src.info);
    Ok(src)
}

/// Dimensions, sensor pixels, noise, and true if these pixels still need the camera matrix.
type Developed = ((usize, usize), Vec<[u16; 3]>, Noise, bool);

/// Demosaicing and cropping, without white balance or color.
fn develop(mut raw: RawImage) -> Result<Developed> {
    let q = |v: f32| (v * 65535.0 + 0.5) as u16; // saturating conversion
    if let RawPhotometricInterpretation::Cfa(config) = raw.photometric.clone()
        && raw.cpp == 1
        && config.cfa.is_rgb()
        && config.sensor == SensorType::Bayer
        && raw.fuji_rotation_width.is_none()
    {
        raw.apply_scaling()?;
        let RawImageData::Float(mut data) = raw.data else { bail!("données RAW inattendues") };
        let (w, h, cfa) = (raw.width, raw.height, &config.cfa);
        let green = usize::from(cfa.color_at(0, 0) != 1);
        let noise = Noise::estimate(w / 2, h / 2, |x, y| data[2 * y * w + 2 * x + green]);
        // Demosaicing compares channels with one another: it needs balanced greys.
        let wb: V3 = std::array::from_fn(|i| Some(raw.wb_coeffs[i]).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0));
        data.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let k = [wb[cfa.color_at(y, 0)], wb[cfa.color_at(y, 1)]];
            row.iter_mut().enumerate().for_each(|(x, v)| *v = v.min(1.0) * k[x & 1]);
        });
        let pixels = PixF32::new_with(data, w, h);
        let active = raw.active_area.unwrap_or(pixels.rect());
        let crop = raw.crop_area.unwrap_or(active);
        let rgb = PPGDemosaic::new().demosaic(&pixels, cfa, &config.colors, active);
        drop(pixels);
        let (x0, y0) = (crop.p.x.saturating_sub(active.p.x), crop.p.y.saturating_sub(active.p.y));
        if x0 >= rgb.width || y0 >= rgb.height || crop.d.w * crop.d.h == 0 {
            bail!("cadrage RAW incohérent");
        }
        let (cw, ch) = (crop.d.w.min(rgb.width - x0), crop.d.h.min(rgb.height - y0));
        let mut px = vec![[0u16; 3]; cw * ch];
        px.par_chunks_mut(cw).enumerate().for_each(|(y, row)| {
            let line = &rgb.pixels()[(y + y0) * rgb.width + x0..][..cw];
            row.iter_mut().zip(line).for_each(|(o, c)| *o = std::array::from_fn(|i| q(c[i] / wb[i])));
        });
        return Ok(((cw, ch), px, noise, true));
    }

    let mut steps = vec![S::Rescale, S::Demosaic, S::FujiRotate, S::CropActiveArea, S::CropDefault];
    let mut inter = RawDevelop::new_with(&steps).develop_intermediate(&raw)?;
    let mut rgb = matches!(inter, Intermediate::ThreeColor(_));
    if matches!(inter, Intermediate::FourColor(_)) {
        // Four-color sensors: rawler directly provides linear sRGB.
        steps.extend([S::WhiteBalance, S::Calibrate]);
        inter = RawDevelop::new_with(&steps).develop_intermediate(&raw)?;
        rgb = false;
    }
    let d = inter.dim();
    let px: Vec<[u16; 3]> = match inter {
        Intermediate::Monochrome(p) => p.into_inner().par_iter().map(|&v| [q(v); 3]).collect(),
        Intermediate::ThreeColor(p) => p.into_inner().par_iter().map(|c| c.map(q)).collect(),
        Intermediate::FourColor(_) => bail!("capteur à quatre couleurs non pris en charge"),
    };
    let noise = Noise::estimate(d.w, d.h, |x, y| px[y * d.w + x][1] as f32 / 65535.0);
    Ok(((d.w, d.h), px, noise, rgb))
}

/// Sony corrections, and lens name as written in the EXIF: rawler sometimes derives a wrong one
/// from the mount identifier.
fn embedded_lens(file: &RawSource, info: &mut Info) -> Option<LensProfile> {
    if !matches!(file.buf().get(..4), Some(b"II*\0" | b"MM\0*")) {
        return None;
    }
    let tiff = GenericTiffReader::new(&mut file.reader(), 0, 0, None, &[]).ok()?;
    let find = |t: ExifTag| tiff.find_first_ifd_with_tag(t).and_then(|i| i.get_entry(t));
    if let Some(Value::Ascii(s)) = find(ExifTag::LensModel).map(|e| &e.value)
        && let Some(s) = s.first().map(|s| s.trim()).filter(|s| !s.is_empty())
    {
        info.lens = s.to_string();
    }
    let table = |t: ExifTag| -> Vec<i32> {
        find(t).map_or(vec![], |e| (0..e.value.count()).map(|i| e.value.force_i32(i)).collect())
    };
    let state = table(ExifTag::VignettingCorrection).first().map_or(256, |&v| v as u32);
    LensProfile::sony(
        state,
        &table(ExifTag::VignettingCorrParams),
        &table(ExifTag::ChromaticAberrationCorrParams),
        &table(ExifTag::DistortionCorrParams),
    )
}

fn halve(l: &Level) -> Level {
    let (w, h) = (l.w / 2, l.h / 2);
    let mut px = vec![[0u16; 3]; w * h];
    px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let (a, b) = (&l.px[2 * y * l.w..], &l.px[(2 * y + 1) * l.w..]);
        for (x, o) in row.iter_mut().enumerate() {
            for c in 0..3 {
                let s = a[2 * x][c] as u32 + a[2 * x + 1][c] as u32 + b[2 * x][c] as u32 + b[2 * x + 1][c] as u32;
                o[c] = ((s + 2) / 4) as u16;
            }
        }
    });
    Level { w, h, px }
}

/// Orientation of the photo. `rawler` only fills the one of the image for a few formats, DNG among
/// them, and leaves `Normal` for the others: the EXIF then has the answer.
pub(crate) fn orientation(image: Orientation, m: &RawMetadata) -> Orientation {
    match (image, m.exif.orientation.map(Orientation::from_u16)) {
        (Orientation::Normal | Orientation::Unknown, Some(o)) if o != Orientation::Unknown => o,
        (Orientation::Unknown, _) => Orientation::Normal,
        _ => image,
    }
}

/// Turns the image upright according to the EXIF orientation.
fn orient<T: Copy + Default + Send + Sync>(w: usize, h: usize, px: Vec<T>, o: Orientation) -> (usize, usize, Vec<T>) {
    let (swap, fx, fy) = o.to_flips();
    if !swap && !fx && !fy {
        return (w, h, px);
    }
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![T::default(); w * h];
    out.par_chunks_mut(ow).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let (sx, sy) = if swap { (y, x) } else { (x, y) };
            let sx = if fx { w - 1 - sx } else { sx };
            let sy = if fy { h - 1 - sy } else { sy };
            *o = px[sy * w + sx];
        }
    });
    (ow, oh, out)
}

/// Upright thumbnail, taken from the embedded preview when there is one.
pub fn thumbnail(path: &Path, size: u32) -> Result<(usize, usize, Vec<[u8; 3]>)> {
    guard(|| {
        let file = RawSource::new(path)?;
        let dec = rawler::get_decoder(&file)?;
        let rp = RawDecodeParams::default();
        let img = match dec.thumbnail_image(&file, &rp) {
            Ok(Some(i)) => i,
            _ => match dec.preview_image(&file, &rp)? {
                Some(i) => i,
                None => rawler::analyze::raw_to_srgb(path, &rp)?,
            },
        };
        let o = orientation(Orientation::Unknown, &dec.raw_metadata(&file, &rp)?);
        let t = img.thumbnail(size, size).to_rgb8();
        let (w, h) = (t.width() as usize, t.height() as usize);
        Ok(orient(w, h, t.pixels().map(|p| p.0).collect(), o))
    })
}

pub const EXTENSIONS: [&str; 24] = [
    "arw", "dng", "cr2", "cr3", "crw", "nef", "nrw", "raf", "orf", "rw2", "pef", "srw", "sr2", "srf", "arq", "raw",
    "rwl", "iiq", "3fr", "fff", "mrw", "erf", "kdc", "dcr",
];

pub fn is_raw(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}
