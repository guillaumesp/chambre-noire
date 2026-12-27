//! Editable DNG: untouched RAW data, settings in the XMP, edited preview.
//!
//! `rawler` writes the RAW part; XMP, preview and lens corrections are then appended
//! to the file, along with a new main IFD. A DNG input goes through the same path:
//! its bytes are copied verbatim.
use crate::params::{Edit, LensCorrection, write_atomic};
use crate::xmp::{self, ExternalEdit, Frame, Target};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rawler::{
    RawImage, RawImageData,
    decoders::{FormatHint, RawDecodeParams},
    dng::{
        CropMode, DNG_VERSION_V1_4, DngCompression, DngPhotometricConversion, original::OriginalCompressed,
        writer::DngWriter,
    },
    formats::tiff::{Rational, SRational, Value},
    imgop::xyz::Illuminant,
    rawsource::RawSource,
    tags::{DngTag, ExifTag, TiffCommonTag},
};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

const SOFTWARE: &str = concat!("Chambre noire ", env!("CARGO_PKG_VERSION"));

const T_SUBFILE: u16 = 0x00fe;
const T_WIDTH: u16 = 0x0100;
const T_HEIGHT: u16 = 0x0101;
const T_STRIP_OFFSETS: u16 = 0x0111;
const T_ORIENTATION: u16 = 0x0112;
const T_STRIP_SIZES: u16 = 0x0117;
const T_SOFTWARE: u16 = 0x0131;
const T_SUBIFDS: u16 = 0x014a;
const T_XMP: u16 = 0x02bc;
const T_EXIF: u16 = 0x8769;
const T_GPS: u16 = 0x8825;
const T_MAKERNOTE: u16 = 0x927c;
const T_INTEROP: u16 = 0xa005;
const T_LENS_MODEL: u16 = 0xa434;
const T_DNG_VERSION: u16 = 0xc612;
const T_CROP_ORIGIN: u16 = 0xc61f;
const T_CROP_SIZE: u16 = 0xc620;
const T_ACTIVE_AREA: u16 = 0xc68d;
const T_OPCODES3: u16 = 0xc74e;
/// Lens corrections computed by Sony cameras, stored in the RAW IFD.
const SONY_LENS: std::ops::RangeInclusive<u16> = 0x7031..=0x7037;
const T_SONY_STATE: u16 = 0x7031;
const T_SONY_VIGNETTING: u16 = 0x7032;
const T_SONY_CHROMATIC: u16 = 0x7035;
const T_SONY_DISTORTION: u16 = 0x7037;

/// Signature of the block appended to the file: lets us replace it instead of growing
/// the file on every save.
const FOOTER: &[u8; 8] = b"CNOIRE01";
const FOOTER_LEN: usize = 24;

// ---------------------------------------------------------------- API

/// Writes an editable DNG from a RAW or a DNG.
///
/// * `preview`: sRGB JPEG of the edited image, as it should be seen. `None` keeps the existing preview.
/// * `embed_original`: embeds the original RAW file (no effect if the source is a DNG).
///
/// The source is never modified. Any other file already at `out` is replaced.
/// Returns warnings, if any, in French for the end user.
pub fn write_dng(
    src: &Path,
    out: &Path,
    edit: &Edit,
    preview: Option<&[u8]>,
    embed_original: bool,
) -> Result<Vec<String>> {
    let mut part = out.as_os_str().to_owned();
    part.push(".part");
    ensure!(
        !same_file(src, out) && !same_file(src, Path::new(&part)),
        "le DNG ne peut pas remplacer son fichier source ({})",
        src.display()
    );
    let bytes = std::fs::read(src).with_context(|| format!("lecture de {}", src.display()))?;
    let mut warn = vec![];
    let data = if is_dng(&bytes) {
        if embed_original {
            warn.push("La source est déjà un DNG : elle n'est pas jointe comme original.".into());
        }
        update(bytes, edit, preview.map(Preview::Displayed), &mut warn)?
    } else {
        guard(|| {
            let source = RawSource::new_from_shared_vec(bytes.into()).with_path(src);
            let (base, camera) = convert(&source, src, embed_original, preview.is_none(), &mut warn)?;
            let preview = preview.map(Preview::Displayed).or(camera.as_deref().map(Preview::Stored));
            let data = update(base, edit, preview, &mut warn)?;
            let data = std::sync::Arc::new(data);
            check_lossless(&source, RawSource::new_from_shared_vec(data.clone()))?;
            Ok(std::sync::Arc::unwrap_or_clone(data))
        })?
    };
    write_atomic(out, |tmp| Ok(std::fs::write(tmp, &data)?))?;
    Ok(warn)
}

/// Settings read back from a DNG.
#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedEdit {
    /// Complete settings, as we wrote them. `camera_profile` is a bare file name.
    pub edit: Edit,
    /// Set if other software changed the develop settings since then: the user must
    /// choose between the two.
    pub external: Option<ExternalEdit>,
}

/// Complete Chambre noire settings held in a DNG. `Ok(None)` if there are none, or if
/// the file is not a TIFF/DNG.
pub fn embedded_edit(path: &Path) -> Result<Option<EmbeddedEdit>> {
    let Some(x) = embedded_xmp(path)? else { return Ok(None) };
    let read = || -> Result<_> {
        let Some(edit) = xmp::from_xmp_embedded(&x)? else { return Ok(None) };
        let external = xmp::external_edit(&x, &edit, main_frame(path).ok().as_ref())?;
        Ok(Some(EmbeddedEdit { edit, external }))
    };
    read().with_context(|| path.display().to_string())
}

/// Useful dimensions and orientation of the RAW image.
fn main_frame(path: &Path) -> Result<Frame> {
    let mut t = Tiff::open(std::io::BufReader::new(std::fs::File::open(path)?))?;
    let root = t.ifd(t.root)?;
    let orientation = t.uint(&root, T_ORIENTATION)?.unwrap_or(1) as u16;
    let mut all = vec![root.clone()];
    for o in t.uints(&root, T_SUBIFDS)? {
        all.push(t.ifd(o)?);
    }
    for i in all {
        if i.fields.contains_key(&T_WIDTH) && t.uint(&i, T_SUBFILE)?.unwrap_or(0) == 0 {
            let a = Area::read(&mut t, &i)?;
            return Ok(Frame { w: a.crop[2] as u32, h: a.crop[3] as u32, orientation });
        }
    }
    bail!("aucune image RAW dans ce DNG")
}

/// XMP of the main IFD, e.g. for [`xmp::import_str`]. Only reads the bytes it needs.
pub fn embedded_xmp(path: &Path) -> Result<Option<String>> {
    let f = std::fs::File::open(path).with_context(|| format!("lecture de {}", path.display()))?;
    let Ok(mut t) = Tiff::open(std::io::BufReader::new(f)) else { return Ok(None) };
    let root = t.ifd(t.root).with_context(|| path.display().to_string())?;
    let Some(f) = root.fields.get(&T_XMP) else { return Ok(None) };
    Ok(Some(String::from_utf8_lossy(&t.data(f)?).into_owned()))
}

/// Largest JPEG preview in the file, as stored, with the orientation to apply to it.
pub fn embedded_preview(path: &Path) -> Result<Option<(Vec<u8>, u16)>> {
    let f = std::fs::File::open(path).with_context(|| format!("lecture de {}", path.display()))?;
    let Ok(mut t) = Tiff::open(std::io::BufReader::new(f)) else { return Ok(None) };
    let root = t.ifd(t.root)?;
    let orientation = t.uint(&root, T_ORIENTATION)?.unwrap_or(1) as u16;
    let Some((o, n)) = stored_preview(&mut t, &root)? else { return Ok(None) };
    Ok(Some((t.at(o, n)?, orientation)))
}

/// Offset and size of the largest JPEG preview.
fn stored_preview<R: Read + Seek>(t: &mut Tiff<R>, root: &Ifd) -> Result<Option<(u64, u64)>> {
    let mut best: Option<(u32, Ifd)> = None;
    for o in t.uints(root, T_SUBIFDS)? {
        let i = t.ifd(o)?;
        let w = t.uint(&i, T_WIDTH)?.unwrap_or(0);
        if is_preview(t, &i)? && t.uint(&i, 0x0103)? == Some(7) && best.as_ref().is_none_or(|b| w > b.0) {
            best = Some((w, i));
        }
    }
    let Some((_, i)) = best else { return Ok(None) };
    let (o, n) = (t.uints(&i, T_STRIP_OFFSETS)?, t.uints(&i, T_STRIP_SIZES)?);
    match (&o[..], &n[..]) {
        (&[o], &[n]) => Ok(Some((o as u64, n as u64))),
        _ => Ok(None),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    if let (Ok(a), Ok(b)) = (std::fs::metadata(a), std::fs::metadata(b)) {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
            return true;
        }
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// `rawler` may panic on damaged or exotic files: turn that into an error.
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(anyhow!("la conversion a échoué sur ce fichier")))
}

// ---------------------------------------------------------------- RAW -> DNG

/// DNG without XMP or preview, plus the camera preview if requested.
fn convert(
    source: &RawSource,
    path: &Path,
    embed: bool,
    want_preview: bool,
    warn: &mut Vec<String>,
) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let rp = RawDecodeParams::default();
    let dec = rawler::get_decoder(source)?;
    ensure!(!matches!(dec.format_hint(), FormatHint::DNG), "DNG endommagé ou d'un type non pris en charge");
    let raw = dec.raw_image(source, &rp, false)?;
    if ["fuji_rotation", "fuji_rotation_alt"].iter().any(|h| raw.camera.find_hint(h)) {
        bail!("capteur Fuji à 45° : conversion sans perte impossible");
    }
    let meta = dec.raw_metadata(source, &rp)?;

    let mut buf = Cursor::new(Vec::with_capacity(source.buf().len() + (8 << 20)));
    let mut dng = DngWriter::new(&mut buf, DNG_VERSION_V1_4)?;
    let mut tiff = Tiff::open(Cursor::new(source.buf())).ok();
    let compression = match raw.data {
        RawImageData::Integer(_) => DngCompression::Lossless,
        RawImageData::Float(_) => DngCompression::Uncompressed,
    };
    let mut frame = dng.subframe(0);
    frame.raw_image(&raw, CropMode::Best, compression, DngPhotometricConversion::Original, 1)?;
    if raw.make.eq_ignore_ascii_case("sony") {
        if let Some(t) = &mut tiff {
            for (tag, v) in sony_lens_fields(t).unwrap_or_default() {
                frame.ifd_mut().add_untyped_tag(tag, v);
            }
        }
    }
    frame.finalize()?;

    dng.load_base_tags(&raw)?;
    dng.load_metadata(&meta)?;
    color_tags(&mut dng, &raw);
    let root = dng.root_ifd_mut();
    root.add_tag(TiffCommonTag::NewSubFileType, 1u32);
    // Exact camera names: other software relies on them to pick its profiles.
    root.add_tag(TiffCommonTag::Make, raw.make.as_str());
    root.add_tag(TiffCommonTag::Model, raw.model.as_str());
    root.add_tag(TiffCommonTag::Software, SOFTWARE);
    root.add_tag(ExifTag::Orientation, crate::raw::orientation(raw.orientation, &meta).to_u16());
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    root.add_tag(DngTag::OriginalRawFileName, name.as_str());
    // Rating, keywords...: merged with the settings later on.
    let own_xmp = tiff.as_mut().and_then(|t| {
        let i = t.ifd(t.root).ok()?;
        t.data(i.fields.get(&T_XMP)?).ok()
    });
    if let Some(x) = dec.xpacket(source, &rp)?.or(own_xmp).filter(|x| !x.is_empty()) {
        root.add_tag(ExifTag::ApplicationNotes, &x[..]);
    }

    // `rawler` only carries over part of the EXIF: complete it from the source.
    match tiff.as_mut().map(|t| copy_exif(t, &mut dng)) {
        Some(Ok(())) => {}
        _ => warn.push("EXIF : seuls les champs courants ont pu être repris.".into()),
    }

    if embed {
        let o = OriginalCompressed::compress(&mut source.reader())?;
        dng.original_file(&o, &name)?;
    }
    dng.close()?;

    let camera = if want_preview {
        match dec.preview_image(source, &rp) {
            Ok(Some(i)) => {
                let i = i.to_rgb8();
                Some(encode_jpeg(i.as_raw(), i.width(), i.height())?)
            }
            _ => None,
        }
    } else {
        None
    };
    Ok((buf.into_inner(), camera))
}

/// Matrices and white balance: `rawler` truncates the values, we round them.
fn color_tags<W: std::io::Write + Seek>(dng: &mut DngWriter<W>, raw: &RawImage) {
    let root = dng.root_ifd_mut();
    if !root.contains(DngTag::AsShotNeutral) && raw.color_matrix.is_empty() {
        return;
    }
    let n = if raw.wb_coeffs[3].is_finite() && raw.camera.cfa.unique_colors() == 4 { 4 } else { 3 };
    let wb = &raw.wb_coeffs[..n];
    if raw.cpp != 2 && wb.iter().all(|v| v.is_finite() && *v > 0.0) && root.contains(DngTag::AsShotNeutral) {
        root.add_tag(DngTag::AsShotNeutral, &wb.iter().map(|v| reciprocal(*v)).collect::<Vec<_>>()[..]);
    }
    // Stable order: warm illuminant first, then D65, as the specification requires.
    let mut m: Vec<(&Illuminant, &Vec<f32>)> = raw.color_matrix.iter().filter(|m| !m.1.is_empty()).collect();
    let rank = |i: &Illuminant| match i {
        Illuminant::A => 0,
        Illuminant::D65 => 1,
        Illuminant::D50 => 2,
        i => 3 + u16::from(*i),
    };
    m.sort_by_key(|m| rank(m.0));
    for t in [
        DngTag::CalibrationIlluminant1,
        DngTag::ColorMatrix1,
        DngTag::CalibrationIlluminant2,
        DngTag::ColorMatrix2,
    ] {
        root.remove_tag(t);
    }
    for (slot, (i, v)) in m.into_iter().take(2).enumerate() {
        let v: Vec<SRational> = v.iter().map(|v| SRational::new((v * 10_000.0).round() as i32, 10_000)).collect();
        dng.color_matrix(slot + 1, *i, v);
    }
}

/// 1/v, preferably in a form that reads back as exactly `v`: demosaicing sometimes
/// flips on a tiny difference.
fn reciprocal(v: f32) -> Rational {
    (1..200_000u32)
        .map(|d| ((d as f64 / v as f64).round() as u32, d))
        .find(|&(n, d)| n > 0 && 1.0 / (n as f32 / d as f32) == v)
        .map_or_else(|| Rational::new((1e7 / v as f64).round() as u32, 10_000_000), |(n, d)| Rational::new(n, d))
}

/// Carries over the Sony tables as is, under their original tag numbers.
fn sony_lens_fields<R: Read + Seek>(t: &mut Tiff<R>) -> Result<Vec<(u16, Value)>> {
    let root = t.ifd(t.root)?;
    let mut out = vec![];
    for o in t.uints(&root, T_SUBIFDS)? {
        let i = t.ifd(o)?;
        for (tag, f) in i.fields.range(SONY_LENS) {
            if let Some(v) = t.value(f)? {
                out.push((*tag, v));
            }
        }
    }
    Ok(out)
}

fn copy_exif<R: Read + Seek, W: std::io::Write + Seek>(t: &mut Tiff<R>, dng: &mut DngWriter<W>) -> Result<()> {
    let root = t.ifd(t.root)?;
    let Some(o) = t.uint(&root, T_EXIF)? else { return Ok(()) };
    let exif = t.ifd(o)?;
    for (tag, f) in &exif.fields {
        if [T_MAKERNOTE, T_INTEROP, T_EXIF, T_GPS].contains(tag) {
            continue;
        }
        if let Some(v) = t.value(f)? {
            dng.exif_ifd_mut().add_untyped_tag(*tag, v);
        }
    }
    // `rawler` sometimes infers the wrong lens from the mount identifier: once the camera
    // has written the lens name, the original EXIF prevails, missing fields included.
    if exif.fields.contains_key(&T_LENS_MODEL) {
        for tag in [ExifTag::LensMake, ExifTag::LensSpecification] {
            if !exif.fields.contains_key(&u16::from(tag)) {
                dng.exif_ifd_mut().remove_tag(tag);
            }
        }
        let spec = exif.fields.get(&u16::from(ExifTag::LensSpecification)).map(|f| t.value(f)).transpose()?.flatten();
        match spec {
            Some(v) => dng.root_ifd_mut().add_tag(DngTag::LensInfo, v),
            None => dng.root_ifd_mut().remove_tag(DngTag::LensInfo),
        }
    }
    if let Some(f) = exif.fields.get(&T_MAKERNOTE) {
        // Adobe convention: maker notes go to DNGPrivateData along with their original
        // position, which their internal pointers depend on.
        let note = t.data(f)?;
        let mut p = b"Adobe\0MakN".to_vec();
        p.extend((note.len() as u32 + 6).to_be_bytes());
        p.extend(if t.be { b"MM" } else { b"II" });
        p.extend(t.u32(f.raw).to_be_bytes());
        p.extend(note);
        if p.len() % 2 == 1 {
            p.push(0);
        }
        dng.root_ifd_mut().add_tag(DngTag::DNGPrivateData, &p[..]);
    }
    Ok(())
}

/// Refuses to write a DNG whose RAW data would read back differently from the source.
fn check_lossless(a: &RawSource, b: RawSource) -> Result<()> {
    let rp = RawDecodeParams::default();
    let a = rawler::get_decoder(a)?.raw_image(a, &rp, false)?;
    let b = rawler::get_decoder(&b)?.raw_image(&b, &rp, false)?;
    let same = match (&a.data, &b.data) {
        (RawImageData::Integer(a), RawImageData::Integer(b)) => a == b,
        (RawImageData::Float(a), RawImageData::Float(b)) => a.iter().map(|v| v.to_bits()).eq(b.iter().map(|v| v.to_bits())),
        _ => false,
    };
    ensure!(
        same && (a.width, a.height, a.cpp) == (b.width, b.height, b.cpp),
        "contrôle échoué : les données RAW du DNG diffèrent de la source, fichier non écrit"
    );
    Ok(())
}

// ---------------------------------------------------------------- preview

enum Preview<'a> {
    /// As it should be seen.
    Displayed(&'a [u8]),
    /// Already in sensor orientation.
    Stored(&'a [u8]),
}

fn encode_jpeg(px: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut v = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut v, 95).encode(px, w, h, image::ExtendedColorType::Rgb8)?;
    Ok(v)
}

/// Turns a displayed image into the stored one, which the EXIF orientation will upright.
fn unorient(img: &image::RgbImage, orientation: u16) -> image::RgbImage {
    let (swap, fx, fy) = xmp::flips(orientation);
    let (w, h) = if swap { (img.height(), img.width()) } else { img.dimensions() };
    image::RgbImage::from_fn(w, h, |x, y| {
        let (x, y) = (if fx { w - 1 - x } else { x }, if fy { h - 1 - y } else { y });
        *if swap { img.get_pixel(y, x) } else { img.get_pixel(x, y) }
    })
}

/// Width, height, components and subsampling read from the JPEG header.
fn jpeg_header(j: &[u8]) -> Option<(u32, u32, u16, [u16; 2])> {
    if !j.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut p = 2;
    loop {
        while *j.get(p)? == 0xff && *j.get(p + 1)? == 0xff {
            p += 1;
        }
        let (m, s) = (*j.get(p + 1)?, j.get(p + 4..)?);
        if j[p] != 0xff {
            return None;
        }
        if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
            let n = *s.get(5)? as u16;
            let f = |i: usize| s.get(7 + 3 * i).map(|v| ((v >> 4) as u16, (v & 15) as u16));
            let sub = match (n, f(0), f(1)) {
                (3, Some(y), Some(c)) if c.0 > 0 && c.1 > 0 => [y.0 / c.0, y.1 / c.1],
                _ => [1, 1],
            };
            let be = |i: usize| s.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as u32);
            return Some((be(3)?, be(1)?, n, sub));
        }
        p += 2 + u16::from_be_bytes([*j.get(p + 2)?, *j.get(p + 3)?]) as usize;
    }
}

// ---------------------------------------------------------------- updating a DNG

fn is_preview<R: Read + Seek>(t: &mut Tiff<R>, i: &Ifd) -> Result<bool> {
    Ok(matches!(t.uint(i, T_SUBFILE)?, Some(1 | 0x10001)))
}

/// Replaces XMP and preview. Everything before the appended block stays identical
/// byte for byte, except the header pointer.
fn update(mut src: Vec<u8>, edit: &Edit, preview: Option<Preview>, warn: &mut Vec<String>) -> Result<Vec<u8>> {
    let base = base_len(&src);
    let mut t = Tiff::open(Cursor::new(&src[..]))?;
    let mut root = t.ifd(t.root)?;
    // Our old trailing block goes away: without a new preview, carry over the one it holds.
    let kept = match (&preview, stored_preview(&mut t, &root)?) {
        (None, Some((o, n))) if o >= base as u64 => Some(t.at(o, n)?),
        _ => None,
    };
    let preview = preview.or(kept.as_deref().map(Preview::Stored));
    ensure!(root.fields.contains_key(&T_DNG_VERSION), "ce fichier n'est pas un DNG");
    let orientation = match t.uint(&root, T_ORIENTATION)? {
        Some(o @ 1..=8) => o as u16,
        _ => 1,
    };

    // Secondary IFDs: keep the RAW and its companions, replace the old previews.
    let mut subs = vec![];
    for o in t.uints(&root, T_SUBIFDS)? {
        let i = t.ifd(o)?;
        if preview.is_some() && is_preview(&mut t, &i)? {
            continue;
        }
        subs.push((o, i));
    }
    let main_in_root = root.fields.contains_key(&T_WIDTH) && t.uint(&root, T_SUBFILE)?.unwrap_or(0) == 0;
    let mut main_sub = None;
    for (k, (_, i)) in subs.iter().enumerate() {
        if main_sub.is_none() && t.uint(i, T_SUBFILE)?.unwrap_or(0) == 0 && i.fields.contains_key(&T_WIDTH) {
            main_sub = Some(k);
        }
    }
    let main = match main_sub {
        _ if main_in_root => &root,
        Some(k) => &subs[k].1,
        None => bail!("aucune image RAW dans ce DNG"),
    };

    // Useful frame and lens corrections.
    let area = Area::read(&mut t, main)?;
    let mut optics_embedded = main.fields.contains_key(&T_OPCODES3);
    let lens = if main_in_root { None } else { SonyLens::read(&mut t, main)? };
    if let (Some(l), Some(k)) = (&lens, main_sub) {
        let f = &mut subs[k].1.fields;
        f.remove(&T_OPCODES3);
        optics_embedded = false;
        if let Some(b) = l.opcodes(&edit.lens, &area) {
            f.insert(T_OPCODES3, Field::new(7, b.len() as u32, b));
            optics_embedded = true;
        }
    }

    let target = Target {
        frame: Some(Frame { w: area.crop[2] as u32, h: area.crop[3] as u32, orientation }),
        optics_embedded,
    };
    let old = root.fields.get(&T_XMP).map(|f| t.data(f)).transpose()?;
    let old = old.map(|b| String::from_utf8_lossy(&b).into_owned()).filter(|s| s.contains('<'));
    let xmp = match &old {
        Some(o) => xmp::merge(o, edit, &target).unwrap_or_else(|| {
            warn.push("XMP d'origine illisible : remplacé.".into());
            xmp::to_xmp_for(edit, &target)
        }),
        None => xmp::to_xmp_for(edit, &target),
    };
    ensure!(
        xmp::from_xmp_embedded(&xmp).ok().flatten() == Some(xmp::portable(edit)),
        "ces réglages ne peuvent pas être enregistrés à l'identique (valeur non numérique ?)"
    );

    // Values located in the old trailing block: read them before it goes away.
    let own = |t: &mut Tiff<_>, i: &mut Ifd| -> Result<bool> {
        let mut moved = false;
        for f in i.fields.values_mut() {
            if f.owned.is_none() && f.size() > 4 && t.u32(f.raw) as usize >= base {
                f.owned = Some(t.data(f)?);
                moved = true;
            }
        }
        Ok(moved)
    };
    let mut rewrite = vec![];
    for (k, (o, i)) in subs.iter_mut().enumerate() {
        rewrite.push(own(&mut t, i)? || *o as usize >= base || (lens.is_some() && main_sub == Some(k)));
    }
    root.fields.remove(&T_XMP);
    if preview.is_some() && !main_in_root {
        // Thumbnail of the old main IFD.
        for tag in (T_SUBFILE..=T_STRIP_OFFSETS).chain(0x0115..=0x011d).chain(0x0140..=0x0145).chain([
            0x0201, 0x0202, 0x0211, 0x0212, 0x0213, 0x0214, 0x0152, 0x0153, 0x015b, 0x0128,
        ]) {
            if ![0x010e, 0x010f, 0x0110].contains(&tag) {
                root.fields.remove(&tag);
            }
        }
    }
    own(&mut t, &mut root)?;
    let be = t.be;
    let next = if (root.next as usize) < base { root.next } else { 0 };

    src.truncate(base);
    let mut w = Appender { out: src, be };
    w.align();
    let start = w.out.len();
    let mut offsets = vec![];
    for ((o, i), rewrite) in subs.iter().zip(rewrite) {
        offsets.push(if rewrite { w.ifd(i, if (i.next as usize) < base { i.next } else { 0 })? } else { *o });
    }

    if let Some(p) = preview {
        let (raw, displayed) = match p {
            Preview::Displayed(j) => (j, true),
            Preview::Stored(j) => (j, false),
        };
        let img = image::load_from_memory_with_format(raw, image::ImageFormat::Jpeg)
            .context("l'aperçu fourni n'est pas un JPEG lisible")?
            .to_rgb8();
        let rotated = (displayed && orientation != 1).then(|| unorient(&img, orientation));
        let stored = rotated.as_ref().unwrap_or(&img);
        let jpeg = match &rotated {
            Some(i) => std::borrow::Cow::Owned(encode_jpeg(i.as_raw(), i.width(), i.height())?),
            None => raw.into(),
        };
        offsets.push(w.preview(&jpeg)?);
        if !main_in_root {
            w.thumbnail(stored, &mut root)?;
        }
    }
    let xmp_len = xmp.len() as u32;
    root.fields.insert(T_XMP, Field::new(1, xmp_len, xmp.into_bytes()));
    let s = [SOFTWARE.as_bytes(), b"\0"].concat();
    root.fields.insert(T_SOFTWARE, Field::new(2, s.len() as u32, s));
    if !offsets.is_empty() {
        root.fields.insert(T_SUBIFDS, w.longs(&offsets));
    }
    let root_at = w.ifd(&root, next)?;
    let at = w.b32(root_at);
    w.out[4..8].copy_from_slice(&at);
    w.align();
    let total = (w.out.len() + FOOTER_LEN) as u64;
    ensure!(total <= u32::MAX as u64, "DNG de plus de 4 Go : non pris en charge");
    w.out.extend(FOOTER);
    w.out.extend((start as u32).to_be_bytes());
    w.out.extend(root_at.to_be_bytes());
    w.out.extend(total.to_be_bytes());
    Ok(w.out)
}

/// File length without our trailing block, if it is still exactly in place. Blocks may
/// be stacked: earlier versions kept the old one when saving without a new preview.
fn base_len(b: &[u8]) -> usize {
    let block = |n: usize| {
        let f = b.get(n.checked_sub(FOOTER_LEN)?..n)?;
        let u = |i: usize| u32::from_be_bytes(f[i..i + 4].try_into().unwrap());
        let (start, root) = (u(8), u(12));
        let ok = &f[..8] == FOOTER && u(16) == 0 && u(20) as usize == n && start >= 8 && start < root && (root as usize) < n;
        ok.then_some((start as usize, root))
    };
    let Some((mut n, root)) = block(b.len()) else { return b.len() };
    if !Tiff::open(Cursor::new(b)).is_ok_and(|t| t.root == root) {
        return b.len();
    }
    while let Some((start, _)) = block(n) {
        n = start;
    }
    n
}

struct Appender {
    out: Vec<u8>,
    be: bool,
}

impl Appender {
    fn b16(&self, v: u16) -> [u8; 2] {
        if self.be { v.to_be_bytes() } else { v.to_le_bytes() }
    }
    fn b32(&self, v: u32) -> [u8; 4] {
        if self.be { v.to_be_bytes() } else { v.to_le_bytes() }
    }
    fn align(&mut self) {
        self.out.resize(self.out.len().next_multiple_of(4), 0);
    }
    fn pos(&self) -> Result<u32> {
        u32::try_from(self.out.len()).context("DNG de plus de 4 Go : non pris en charge")
    }
    fn data(&mut self, d: &[u8]) -> Result<u32> {
        self.align();
        let p = self.pos()?;
        self.out.extend(d);
        Ok(p)
    }
    fn shorts(&self, v: &[u16]) -> Field {
        Field::new(3, v.len() as u32, v.iter().flat_map(|v| self.b16(*v)).collect())
    }
    fn longs(&self, v: &[u32]) -> Field {
        Field::new(4, v.len() as u32, v.iter().flat_map(|v| self.b32(*v)).collect())
    }
    fn rationals(&self, v: &[u32]) -> Field {
        Field::new(5, v.len() as u32, v.iter().flat_map(|v| [self.b32(*v), self.b32(1)]).flatten().collect())
    }

    fn ifd(&mut self, i: &Ifd, next: u32) -> Result<u32> {
        let mut table = self.b16(i.fields.len() as u16).to_vec();
        for (tag, f) in &i.fields {
            let v = match &f.owned {
                Some(d) if d.len() <= 4 => {
                    let mut v = [0; 4];
                    v[..d.len()].copy_from_slice(d);
                    v
                }
                Some(d) => {
                    let p = self.data(d)?;
                    self.b32(p)
                }
                None => f.raw,
            };
            table.extend(self.b16(*tag));
            table.extend(self.b16(f.ty));
            table.extend(self.b32(f.n));
            table.extend(v);
        }
        table.extend(self.b32(next));
        self.data(&table)
    }

    fn preview(&mut self, jpeg: &[u8]) -> Result<u32> {
        let (w, h, n, sub) = jpeg_header(jpeg).context("en-tête JPEG de l'aperçu illisible")?;
        let at = self.data(jpeg)?;
        let text = |s: &str| Field::new(2, s.len() as u32 + 1, [s.as_bytes(), b"\0"].concat());
        let mut f = BTreeMap::from([
            (T_SUBFILE, self.longs(&[1])),
            (T_WIDTH, self.longs(&[w])),
            (T_HEIGHT, self.longs(&[h])),
            (0x0102, self.shorts(&vec![8; n as usize])),
            (0x0103, self.shorts(&[7])),
            (0x0106, self.shorts(&[if n == 1 { 1 } else { 6 }])),
            (T_STRIP_OFFSETS, self.longs(&[at])),
            (0x0115, self.shorts(&[n])),
            (0x0116, self.longs(&[h])),
            (T_STRIP_SIZES, self.longs(&[jpeg.len() as u32])),
            (0x011c, self.shorts(&[1])),
            (0xc716, text("Chambre noire")),
            (0xc717, text(env!("CARGO_PKG_VERSION"))),
            (0xc71a, self.longs(&[if n == 1 { 1 } else { 2 }])), // gray gamma 2.2 or sRGB
        ]);
        if n == 3 {
            f.insert(0x0212, self.shorts(&sub));
            f.insert(0x0213, self.shorts(&[1]));
            f.insert(0x0214, self.rationals(&[0, 255, 128, 255, 128, 255]));
        }
        self.ifd(&Ifd { fields: f, next: 0 }, 0)
    }

    /// Uncompressed RGB thumbnail, as recommended by the DNG specification.
    fn thumbnail(&mut self, img: &image::RgbImage, root: &mut Ifd) -> Result<()> {
        let s = 256.0 / img.width().max(img.height()).max(256) as f64;
        let d = |v: u32| ((v as f64 * s).round() as u32).max(1);
        let t = image::imageops::thumbnail(img, d(img.width()), d(img.height()));
        let at = self.data(t.as_raw())?;
        root.fields.extend([
            (T_SUBFILE, self.longs(&[1])),
            (T_WIDTH, self.longs(&[t.width()])),
            (T_HEIGHT, self.longs(&[t.height()])),
            (0x0102, self.shorts(&[8, 8, 8])),
            (0x0103, self.shorts(&[1])),
            (0x0106, self.shorts(&[2])),
            (T_STRIP_OFFSETS, self.longs(&[at])),
            (0x0115, self.shorts(&[3])),
            (0x0116, self.longs(&[t.height()])),
            (T_STRIP_SIZES, self.longs(&[t.as_raw().len() as u32])),
            (0x011c, self.shorts(&[1])),
        ]);
        Ok(())
    }
}

// ---------------------------------------------------------------- lens corrections

/// Rectangles [x, y, width, height]; `crop` is relative to the active area.
#[derive(Clone, Copy, Debug)]
struct Area {
    active: [f64; 2],
    crop: [f64; 4],
}

impl Area {
    fn read<R: Read + Seek>(t: &mut Tiff<R>, i: &Ifd) -> Result<Area> {
        let (w, h) = (t.uint(i, T_WIDTH)?.unwrap_or(0) as f64, t.uint(i, T_HEIGHT)?.unwrap_or(0) as f64);
        let active = match t.numbers(i, T_ACTIVE_AREA)?[..] {
            [y0, x0, y1, x1] if x1 > x0 && y1 > y0 => [x1 - x0, y1 - y0],
            _ => [w, h],
        };
        let crop = match (&t.numbers(i, T_CROP_ORIGIN)?[..], &t.numbers(i, T_CROP_SIZE)?[..]) {
            (&[x, y], &[w, h]) if w > 0.0 && h > 0.0 => [x, y, w, h],
            _ => [0.0, 0.0, active[0], active[1]],
        };
        Ok(Area { active, crop })
    }
}

/// Sony tables, one value per knot, from center to corner.
struct SonyLens {
    distortion: Vec<f64>,
    red: Vec<f64>,
    blue: Vec<f64>,
    vignetting: Vec<f64>,
}

impl SonyLens {
    fn read<R: Read + Seek>(t: &mut Tiff<R>, i: &Ifd) -> Result<Option<SonyLens>> {
        // First item: number of meaningful values.
        let mut table = |tag| -> Result<Vec<f64>> {
            let v = t.numbers(i, tag)?;
            let n = v.first().map_or(0, |n| n.max(0.0) as usize);
            Ok(v.get(1..=n).map(<[f64]>::to_vec).unwrap_or_default())
        };
        let (vignetting, chroma, distortion) =
            (table(T_SONY_VIGNETTING)?, table(T_SONY_CHROMATIC)?, table(T_SONY_DISTORTION)?);
        // With this bit, the camera has already compensated vignetting in the RAW data
        // (same rule as `lens::LensProfile::sony`).
        let done = t.uint(i, T_SONY_STATE)?.is_some_and(|s| s & 0x10 != 0);
        let vignetting = if done { vec![] } else { vignetting };
        let (red, blue) = chroma.split_at(chroma.len() / 2);
        let l = SonyLens { distortion, red: red.to_vec(), blue: blue.to_vec(), vignetting };
        let any = [&l.distortion, &l.red, &l.blue, &l.vignetting].iter().any(|v| v.len() >= 2);
        Ok(any.then_some(l))
    }

    /// Linear interpolation; knot `i` sits at radius (i + 0.5) / (n - 1), 1 being the corner.
    fn at(v: &[f64], r: f64) -> f64 {
        if v.len() < 2 {
            return 0.0;
        }
        let x = (r * (v.len() - 1) as f64 - 0.5).clamp(0.0, (v.len() - 1) as f64);
        let k = (x as usize).min(v.len() - 2);
        v[k] + (v[k + 1] - v[k]) * (x - k as f64)
    }

    fn scale(&self, r: f64) -> f64 {
        1.0 + Self::at(&self.distortion, r) / 16384.0
    }

    /// Source radius / corrected radius, per channel, the corrected image being enlarged by `1 / zoom`.
    fn ratio(&self, on: &LensCorrection, zoom: f64, c: usize, r: f64) -> f64 {
        let r = r * zoom;
        let d = if on.distortion { self.scale(r) * zoom } else { zoom };
        let k = match c {
            0 => Self::at(&self.red, r),
            2 => Self::at(&self.blue, r),
            _ => 0.0,
        };
        if on.chromatic { d * (1.0 + k / 2097152.0) } else { d }
    }

    fn gain(&self, r: f64) -> f64 {
        ((Self::at(&self.vignetting, r) / 8192.0 - 1.0).exp2() - 0.5).exp2()
    }

    /// Translates the tables into a DNG OpcodeList3: FixVignetteRadial, then WarpRectilinear.
    fn opcodes(&self, on: &LensCorrection, a: &Area) -> Option<Vec<u8>> {
        let [x, y, w, h] = a.crop;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        // Sony measures from the corner of the useful image, DNG from that of the active area.
        let half = w.hypot(h) / 2.0;
        let far = cx.max(a.active[0] - cx).hypot(cy.max(a.active[1] - cy));
        if half <= 0.0 || far <= 0.0 {
            return None;
        }
        let k = far / half;
        let center = [cx / a.active[0], cy / a.active[1]];
        let mut ops: Vec<(u32, Vec<u8>)> = vec![];
        let bytes = |v: &[f64]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();

        if on.vignetting && self.vignetting.len() >= 2 {
            // Gain = 1 + k0 r² + ... + k4 r¹⁰.
            let p = fit(5, 1, |r| self.gain(r * k) / self.gain(0.0) - 1.0);
            ops.push((3, bytes(&[&p[..], &center].concat())));
        }
        let warp = (on.distortion && self.distortion.len() >= 2) || (on.chromatic && self.red.len() >= 2);
        if warp {
            // Smallest enlargement that keeps the edges filled.
            let edge = w.min(h) / 2.0 / half;
            let mut zoom = 1.0;
            if on.distortion {
                for _ in 0..8 {
                    let ratio = |i: usize| self.ratio(on, zoom, i % 3, edge + (1.0 - edge) * (i / 3) as f64 / 64.0);
                    zoom /= (0..195).map(ratio).fold(0.0, f64::max);
                }
            }
            let mut d = 3u32.to_be_bytes().to_vec();
            for c in 0..3 {
                let p = fit(4, 0, |r| self.ratio(on, zoom, c, r * k));
                d.extend(bytes(&[&p[..], &[0.0, 0.0]].concat()));
            }
            d.extend(bytes(&center));
            ops.push((1, d));
        }
        if ops.is_empty() {
            return None;
        }
        let mut b = (ops.len() as u32).to_be_bytes().to_vec();
        for (id, d) in ops {
            for v in [id, 0x0103_0000, 1, d.len() as u32] {
                b.extend(v.to_be_bytes());
            }
            b.extend(d);
        }
        Some(b)
    }
}

/// Least squares fit of `f` on [0,1] by Σ cᵢ r^(2(i+first)), the error being weighted
/// by the radius, like the resulting displacement.
fn fit(n: usize, first: i32, f: impl Fn(f64) -> f64) -> Vec<f64> {
    let mut m = vec![vec![0.0; n + 1]; n];
    for i in 1..=512 {
        let r = i as f64 / 512.0;
        let b: Vec<f64> = (0..n).map(|k| r.powi(2 * (k as i32 + first))).collect();
        let (y, w) = (f(r), r * r);
        for a in 0..n {
            for c in 0..n {
                m[a][c] += w * b[a] * b[c];
            }
            m[a][n] += w * b[a] * y;
        }
    }
    // Gaussian elimination with pivoting.
    for i in 0..n {
        let p = (i..n).max_by(|a, b| m[*a][i].abs().total_cmp(&m[*b][i].abs())).unwrap();
        m.swap(i, p);
        for r in 0..n {
            if r != i {
                let q = m[r][i] / m[i][i];
                for c in i..=n {
                    m[r][c] -= q * m[i][c];
                }
            }
        }
    }
    (0..n).map(|i| m[i][n] / m[i][i]).collect()
}

// ---------------------------------------------------------------- TIFF reading

struct Tiff<R> {
    r: R,
    be: bool,
    root: u32,
    len: u64,
}

#[derive(Clone, Default)]
struct Ifd {
    fields: BTreeMap<u16, Field>,
    next: u32,
}

/// IFD entry: value left in the file (`raw`, 4-byte field) or new (`owned`).
#[derive(Clone)]
struct Field {
    ty: u16,
    n: u32,
    raw: [u8; 4],
    owned: Option<Vec<u8>>,
}

impl Field {
    fn new(ty: u16, n: u32, data: Vec<u8>) -> Self {
        Field { ty, n, raw: [0; 4], owned: Some(data) }
    }

    /// Size of an item and of the words to swap.
    fn unit(&self) -> (u64, u64) {
        match self.ty {
            3 | 8 => (2, 2),
            4 | 9 | 11 | 13 => (4, 4),
            5 | 10 => (8, 4),
            12 | 16..=18 => (8, 8),
            _ => (1, 1),
        }
    }

    fn size(&self) -> u64 {
        self.unit().0 * self.n as u64
    }
}

impl<R: Read + Seek> Tiff<R> {
    fn open(mut r: R) -> Result<Self> {
        let len = r.seek(SeekFrom::End(0))?;
        r.rewind()?;
        let mut h = [0; 8];
        r.read_exact(&mut h)?;
        let be = match &h[..4] {
            b"II\x2a\0" => false,
            b"MM\0\x2a" => true,
            b"II\x2b\0" | b"MM\0\x2b" => bail!("BigTIFF non pris en charge"),
            _ => bail!("ce fichier n'est pas un TIFF"),
        };
        let mut t = Tiff { r, be, root: 0, len };
        t.root = t.u32(h[4..8].try_into().unwrap());
        Ok(t)
    }

    fn u16(&self, b: [u8; 2]) -> u16 {
        if self.be { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }
    fn u32(&self, b: [u8; 4]) -> u32 {
        if self.be { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
    }

    fn at(&mut self, off: u64, n: u64) -> Result<Vec<u8>> {
        ensure!(off.checked_add(n).is_some_and(|e| e <= self.len), "TIFF endommagé : données hors du fichier");
        self.r.seek(SeekFrom::Start(off))?;
        let mut v = vec![0; n as usize];
        self.r.read_exact(&mut v)?;
        Ok(v)
    }

    fn ifd(&mut self, off: u32) -> Result<Ifd> {
        let n = self.at(off as u64, 2)?;
        let n = self.u16([n[0], n[1]]) as usize;
        let b = self.at(off as u64 + 2, 12 * n as u64)?;
        // Some files end without the pointer to the next IFD.
        let next = self.at(off as u64 + 2 + 12 * n as u64, 4).map_or(0, |v| self.u32(v.try_into().unwrap()));
        let mut i = Ifd { next, ..Default::default() };
        for e in b.chunks_exact(12) {
            let f = Field {
                ty: self.u16([e[2], e[3]]),
                n: self.u32(e[4..8].try_into().unwrap()),
                raw: e[8..12].try_into().unwrap(),
                owned: None,
            };
            i.fields.insert(self.u16([e[0], e[1]]), f);
        }
        Ok(i)
    }

    fn data(&mut self, f: &Field) -> Result<Vec<u8>> {
        if let Some(d) = &f.owned {
            return Ok(d.clone());
        }
        let n = f.size();
        if n <= 4 { Ok(f.raw[..n as usize].to_vec()) } else { self.at(self.u32(f.raw) as u64, n) }
    }

    fn numbers(&mut self, i: &Ifd, tag: u16) -> Result<Vec<f64>> {
        let Some(f) = i.fields.get(&tag) else { return Ok(vec![]) };
        let d = self.data(f)?;
        let u16s = || d.chunks_exact(2).map(|b| self.u16([b[0], b[1]]));
        let u32s = || d.chunks_exact(4).map(|b| self.u32(b.try_into().unwrap()));
        Ok(match f.ty {
            1 => d.iter().map(|v| *v as f64).collect(),
            3 => u16s().map(f64::from).collect(),
            8 => u16s().map(|v| v as i16 as f64).collect(),
            4 | 13 => u32s().map(f64::from).collect(),
            9 => u32s().map(|v| v as i32 as f64).collect(),
            5 => u32s().collect::<Vec<_>>().chunks_exact(2).map(|v| v[0] as f64 / v[1] as f64).collect(),
            _ => vec![],
        })
    }

    fn uints(&mut self, i: &Ifd, tag: u16) -> Result<Vec<u32>> {
        Ok(self.numbers(i, tag)?.into_iter().map(|v| v as u32).collect())
    }

    fn uint(&mut self, i: &Ifd, tag: u16) -> Result<Option<u32>> {
        Ok(self.uints(i, tag)?.first().copied())
    }

    /// Value in `rawler` form. `None` for an empty field or an unknown type.
    fn value(&mut self, f: &Field) -> Result<Option<Value>> {
        let d = self.data(f)?;
        if d.is_empty() {
            return Ok(None);
        }
        let u16s = || d.chunks_exact(2).map(|b| self.u16([b[0], b[1]]));
        let u32s: Vec<u32> = d.chunks_exact(4).map(|b| self.u32(b.try_into().unwrap())).collect();
        Ok(Some(match f.ty {
            1 => Value::Byte(d),
            2 => {
                let s = String::from_utf8_lossy(&d);
                Value::from(s.trim_end_matches('\0'))
            }
            3 => Value::Short(u16s().collect()),
            4 => Value::Long(u32s),
            5 => Value::Rational(u32s.chunks_exact(2).map(|v| Rational::new(v[0], v[1])).collect()),
            7 => Value::Undefined(d),
            8 => Value::SShort(u16s().map(|v| v as i16).collect()),
            9 => Value::SLong(u32s.iter().map(|v| *v as i32).collect()),
            10 => Value::SRational(u32s.chunks_exact(2).map(|v| SRational::new(v[0] as i32, v[1] as i32)).collect()),
            _ => return Ok(None),
        }))
    }
}

fn is_dng(b: &[u8]) -> bool {
    let has = || Tiff::open(Cursor::new(b)).and_then(|mut t| t.ifd(t.root)).map(|i| i.fields.contains_key(&T_DNG_VERSION));
    has().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes the OpcodeList3 and compares it with the tables along the radius.
    #[test]
    fn opcodes_match_the_tables() {
        let l = SonyLens {
            distortion: vec![-1., 1., 7., 17., 31., 49., 69., 93., 121., 154., 189., 227., 269., 313., 360., 410.],
            red: vec![-896.; 16],
            blue: vec![512.; 16],
            vignetting: vec![
                0., 176., 496., 976., 1584., 2336., 3200., 4160., 5152., 6144., 7120., 8064., 8992., 9872., 10720., 11536.,
            ],
        };
        let a = Area { active: [7040.0, 4688.0], crop: [12.0, 8.0, 7008.0, 4672.0] };
        let on = LensCorrection::default();
        let b = l.opcodes(&on, &a).unwrap();
        let u = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
        let f = |i: usize| f64::from_be_bytes(b[i..i + 8].try_into().unwrap());
        assert_eq!((u(0), u(4), u(16)), (2, 3, 56));
        assert_eq!((u(76), u(88), u(92), b.len()), (1, 4 + 20 * 8, 3, 92 + 4 + 20 * 8));
        let half = 7008f64.hypot(4672.0) / 2.0;
        let k = half / 3524f64.hypot(2344.0).max(half);
        let poly = |at: usize, n: usize, r: f64| (0..n).map(|i| f(at + 8 * i) * r.powi(2 * i as i32)).sum::<f64>();
        let green = |r: f64| poly(96 + 48, 4, r * k);
        let zoom = green(0.0);
        for i in 0..=100 {
            let r = i as f64 / 100.0;
            let g = 1.0 + (r * k).powi(2) * poly(20, 5, r * k);
            assert!((g / l.gain(r) * l.gain(0.0) - 1.0).abs() < 0.005, "vignetting at {r}: {g}");
            for c in 0..3 {
                let e = (poly(96 + 48 * c, 4, r * k) - l.ratio(&on, zoom, c, r)) * r * half;
                assert!(e.abs() < 1.0, "warp, channel {c} at {r}: {e} pixel");
            }
            // Edges filled, without visibly exceeding the original image.
            if r > 0.5547 {
                assert!(green(r) < 1.0005);
            }
        }
        assert!(green(1.0) > 0.999);
        let off = LensCorrection { distortion: false, vignetting: false, chromatic: false };
        assert!(l.opcodes(&off, &a).is_none());
    }
}
