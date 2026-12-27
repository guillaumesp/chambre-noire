//! What the library reads from photo files: capture data, identity, preview, statistics.
//! TIFF-based RAW files are read partially: a few kilobytes instead of tens of megabytes.
//! GPS positions are never kept.
use crate::color::{apply, hue_degrees, oklab, srgb_encode, WORK_LUMA};
use crate::params::{BAND_HUES, WhiteBalance};
use crate::{dng, raw};
use anyhow::{Context as _, Result, anyhow, bail};
use rawler::exif::Exif;
use rawler::formats::tiff::{GenericTiffReader, IFD, Rational, Value, reader::TiffReader};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// `YYYY-MM-DD HH:MM:SS`, camera local time.
    pub taken: Option<String>,
    pub camera: String,
    pub lens: String,
    pub iso: Option<u32>,
    /// Millimetres.
    pub focal: Option<f64>,
    /// f-number.
    pub aperture: Option<f64>,
    /// Seconds.
    pub shutter: Option<f64>,
}

fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(anyhow!("le décodeur a échoué sur ce fichier")))
}

fn tiff(path: &Path) -> Result<Option<(BufReader<File>, GenericTiffReader)>> {
    let mut f = BufReader::new(File::open(path)?);
    let mut magic = [0; 4];
    if f.read_exact(&mut magic).is_err() || !matches!(&magic, b"II*\0" | b"MM\0*") {
        return Ok(None);
    }
    f.rewind()?;
    let t = GenericTiffReader::new(&mut f, 0, 0, None, &[])?;
    Ok(Some((f, t)))
}

pub fn read_shot(path: &Path) -> Result<Shot> {
    guard(|| {
        if let Some((_, t)) = tiff(path)? {
            let text = |tag: u16| match t.root_ifd().entries().get(&tag).map(|e| &e.value) {
                Some(Value::Ascii(s)) => s.first().map(|s| s.trim().to_owned()).unwrap_or_default(),
                _ => String::new(),
            };
            let s = shot(&Exif::new(t.root_ifd())?, None, &text(0x010f), &text(0x0110));
            if !s.camera.is_empty() && !s.lens.is_empty() && s.iso.is_some() && s.taken.is_some() {
                return Ok(s);
            }
        }
        let file = rawler::rawsource::RawSource::new(path)?;
        let m = rawler::get_decoder(&file)?.raw_metadata(&file, &Default::default())?;
        Ok(shot(&m.exif, m.lens.map(|l| l.lens_model), &m.make, &m.model))
    })
}

fn shot(e: &Exif, lens: Option<String>, make: &str, model: &str) -> Shot {
    let q = |r: &Option<Rational>| r.as_ref().filter(|r| r.d != 0 && r.n != 0).map(|r| r.n as f64 / r.d as f64);
    Shot {
        taken: e.date_time_original.as_deref().and_then(exif_date),
        camera: camera_name(make, model),
        lens: e.lens_model.clone().or(lens).unwrap_or_default().trim().to_owned(),
        iso: e
            .iso_speed_ratings
            .map(u32::from)
            .filter(|&i| i != 0 && i != 65535)
            .or(e.recommended_exposure_index)
            .or(e.iso_speed),
        focal: q(&e.focal_length),
        aperture: q(&e.fnumber),
        shutter: q(&e.exposure_time),
    }
}

/// Same name whether it comes from EXIF ("NIKON CORPORATION") or from `rawler` ("Nikon").
fn camera_name(make: &str, model: &str) -> String {
    let brand = make.split_whitespace().next().unwrap_or("");
    if model.to_lowercase().starts_with(&brand.to_lowercase()) {
        return model.trim().to_owned();
    }
    let brand = if brand.len() > 3 {
        brand.chars().take(1).chain(brand.chars().skip(1).flat_map(char::to_lowercase)).collect()
    } else {
        brand.to_owned()
    };
    format!("{brand} {model}").trim().to_owned()
}

/// Strict: the result also names a folder when importing.
fn exif_date(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let ok = b.len() >= 19
        && b[..19].iter().enumerate().all(|(i, c)| match i {
            4 | 7 => matches!(c, b':' | b'-'),
            10 => matches!(c, b' ' | b'T'),
            13 | 16 => *c == b':',
            _ => c.is_ascii_digit(),
        });
    let num = |r: std::ops::Range<usize>| s[r].parse::<u32>().unwrap_or(0);
    (ok && num(0..4) > 1900 && (1..=12).contains(&num(5..7)) && (1..=31).contains(&num(8..10)))
        .then(|| format!("{}-{}-{} {}", &s[..4], &s[5..7], &s[8..10], &s[11..19]))
}

// ---------------------------------------------------------------- identity

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub size: i64,
    /// Milliseconds since 1970.
    pub mtime: i64,
}

/// `None` if there is no such file.
pub fn stat(path: &Path) -> Option<Stat> {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let mtime = m.modified().ok()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    Some(Stat { size: m.len() as i64, mtime })
}

/// Hash of the size and of three 64 KB samples. Different fingerprints mean different
/// files; equal ones still need [`full_hash`] before declaring a duplicate.
pub fn fingerprint(path: &Path) -> Result<String> {
    const N: u64 = 65536;
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut h = blake3::Hasher::new();
    h.update(&len.to_le_bytes());
    let mut buf = vec![];
    for at in [0, (len / 2).max(N), len.saturating_sub(N).max(2 * N)] {
        f.seek(SeekFrom::Start(at))?;
        buf.clear();
        Read::by_ref(&mut f).take(N).read_to_end(&mut buf)?;
        h.update(&buf);
    }
    Ok(h.finalize().to_hex()[..32].to_owned())
}

pub fn full_hash(path: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    let mut f = File::open(path)?;
    let mut buf = vec![0; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(h.finalize().to_hex().to_string()),
            n => h.update(&buf[..n]),
        };
    }
}

// ---------------------------------------------------------------- preview

/// Upright JPEG thumbnail made from the preview embedded in the file.
pub fn thumbnail(path: &Path, size: u32) -> Result<Vec<u8>> {
    let small = guard(|| embedded_jpeg(path, size)).ok().flatten();
    let img = match small {
        Some(i) => i.thumbnail(size, size).to_rgb8(),
        None => {
            let (w, h, px) = raw::thumbnail(path, size)?;
            image::RgbImage::from_raw(w as u32, h as u32, px.into_flattened()).context("vignette incohérente")?
        }
    };
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&img)?;
    Ok(out)
}

/// Upright preview held by the file, at least `size` pixels long if there is one.
pub fn preview(path: &Path, size: u32) -> Result<Option<image::DynamicImage>> {
    guard(|| embedded_jpeg(path, size))
}

/// Smallest embedded JPEG at least `size` pixels long.
fn embedded_jpeg(path: &Path, size: u32) -> Result<Option<image::DynamicImage>> {
    let Some((mut f, t)) = tiff(path)? else { return Ok(None) };
    let len = f.get_ref().metadata()?.len();
    let number = |i: &IFD, tag: u16| i.entries().get(&tag).map(|e| e.value.force_u32(0) as u64);
    let mut spans = vec![];
    let mut todo: Vec<&IFD> = t.chains().iter().collect();
    while let Some(i) = todo.pop() {
        todo.extend(i.sub_ifds().values().flatten());
        if let (Some(at), Some(n)) = (number(i, 0x0201), number(i, 0x0202))
            && n > 0
            && at + n <= len
        {
            spans.push((n, at));
        }
    }
    spans.sort();
    let mut orientation = number(t.root_ifd(), 0x0112).unwrap_or(1) as u8;
    let mut best = None;
    for (n, at) in spans {
        let mut b = vec![0; n as usize];
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut b)?;
        let dim = image::ImageReader::with_format(Cursor::new(&b), image::ImageFormat::Jpeg).into_dimensions();
        if let Ok((w, h)) = dim {
            best = Some(b);
            if w.max(h) >= size {
                break;
            }
        }
    }
    if best.is_none()
        && let Some((b, o)) = dng::embedded_preview(path)?
    {
        (best, orientation) = (Some(b), o as u8);
    }
    let Some(b) = best else { return Ok(None) };
    let mut img = image::load_from_memory_with_format(&b, image::ImageFormat::Jpeg)?;
    if let Some(o) = image::metadata::Orientation::from_exif(orientation) {
        img.apply_orientation(o);
    }
    Ok(Some(img))
}

// ---------------------------------------------------------------- statistics

/// Measures of the unedited image, white balance as shot. They depend on the RAW file
/// alone, hence can be taken at any time, even after editing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub version: u32,
    /// White balance as shot.
    pub temp: f32,
    pub tint: f32,
    /// Luminance in EV below sensor saturation, at 1, 5, 25, 50, 75, 95 and 99 %.
    pub luma_ev: [f32; 7],
    /// Share of pixels with a saturated channel.
    pub clipped: f32,
    /// Share of pixels more than 10 EV below saturation.
    pub crushed: f32,
    /// Shares, over sRGB-encoded luminance.
    pub histogram: Vec<f32>,
    /// Mean OKLab a, b and chroma.
    pub mean_a: f32,
    pub mean_b: f32,
    pub chroma: f32,
    /// Share of the chroma in each band of [`crate::params::BAND_NAMES`].
    pub hues: [f32; 8],
}

impl Context {
    pub const VERSION: u32 = 1;

    pub fn measure(src: &raw::Source) -> Result<Context> {
        const BINS: usize = 64;
        let px = &src.levels.last().context("image vide")?.px;
        if px.is_empty() {
            bail!("image vide");
        }
        let (gain, m) = src.color.transform(WhiteBalance::AsShot);
        let n = px.len() as f32;
        let (mut hist, mut hues, mut sum) = (vec![0f32; BINS], [0f32; 8], [0f64; 3]);
        let (mut clipped, mut crushed) = (0f32, 0f32);
        let mut ev = Vec::with_capacity(px.len());
        for p in px {
            clipped += f32::from(p.iter().any(|&v| v >= 64000));
            let c = apply(&m, std::array::from_fn(|i| (p[i] as f32 / 65535.0 * gain[i]).min(1.0))).map(|v| v.max(0.0));
            let y: f32 = (0..3).map(|i| c[i] * WORK_LUMA[i]).sum();
            let e = y.max(1e-6).log2();
            crushed += f32::from(e < -10.0);
            ev.push(e);
            hist[((srgb_encode(y) * BINS as f32) as usize).min(BINS - 1)] += 1.0 / n;
            let [_, a, b] = oklab(c);
            let chroma = a.hypot(b);
            let hue = hue_degrees(a, b);
            let away = |h: f32| (hue - h).abs().min(360.0 - (hue - h).abs());
            let band = (0..8).min_by(|&i, &j| away(BAND_HUES[i]).total_cmp(&away(BAND_HUES[j]))).unwrap();
            hues[band] += chroma;
            for (s, v) in sum.iter_mut().zip([a, b, chroma]) {
                *s += v as f64;
            }
        }
        ev.sort_unstable_by(f32::total_cmp);
        let total: f32 = hues.iter().sum::<f32>().max(1e-6);
        let mean = sum.map(|v| (v / n as f64) as f32);
        let (temp, tint) = src.color.as_shot();
        Ok(Context {
            version: Self::VERSION,
            temp,
            tint,
            luma_ev: [0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99].map(|q| ev[((n - 1.0) * q) as usize]),
            clipped: clipped / n,
            crushed: crushed / n,
            histogram: hist,
            mean_a: mean[0],
            mean_b: mean[1],
            chroma: mean[2],
            hues: hues.map(|v| v / total),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_strict() {
        assert_eq!(exif_date("2025:12:17 12:10:23").as_deref(), Some("2025-12-17 12:10:23"));
        for bad in ["", "0000:00:00 00:00:00", "../../../../etc/pwd", "2025:13:17 12:10:23", "    :  :     :  :  "] {
            assert_eq!(exif_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn camera_names_agree() {
        assert_eq!(camera_name("SONY", "ILCE-7M4"), "Sony ILCE-7M4");
        assert_eq!(camera_name("Sony", "ILCE-7M4"), "Sony ILCE-7M4");
        assert_eq!(camera_name("NIKON CORPORATION", "NIKON Z 8"), "NIKON Z 8");
        assert_eq!(camera_name("Canon", "Canon EOS R5"), "Canon EOS R5");
    }

    #[test]
    fn statistics_follow_exposure() {
        let color = crate::color::CameraColor { matrices: vec![(6504.0, crate::color::XYZ_TO_SRGB)], neutral: [1.0; 3] };
        let measure = |v: u16| Context::measure(&raw::Source::from_pixels(64, 64, vec![[v; 3]; 4096], color.clone())).unwrap();
        let (dark, light) = (measure(4096), measure(16384));
        assert!((light.luma_ev[3] - dark.luma_ev[3] - 2.0).abs() < 0.01);
        assert!(dark.chroma < 0.01 && dark.clipped == 0.0 && measure(65535).clipped == 1.0);
        assert!((dark.histogram.iter().sum::<f32>() - 1.0).abs() < 1e-3);
    }
}
