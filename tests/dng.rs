use chambre_noire::dng::*;
use chambre_noire::params::*;
use rawler::{RawImageData, decoders::RawDecodeParams, rawsource::RawSource};
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chambre-noire-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Recognizable JPEG: a gradient, plus a white marker in the top left corner.
fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let i = image::RgbImage::from_fn(w, h, |x, y| {
        if x < w / 4 && y < h / 4 { image::Rgb([255; 3]) } else { image::Rgb([(x * 200 / w) as u8, (y * 200 / h) as u8, 60]) }
    });
    let mut v = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut v, 92).encode_image(&i).unwrap();
    v
}

fn edit(exposure: f32) -> Edit {
    let mut e = Edit::default();
    e.tone.exposure = exposure;
    e.geometry = Geometry { turns: 0, angle: 1.5, crop: [0.1, 0.1, 0.9, 0.8] };
    e.masks.push(Mask::new("Subject <&>", Shape::Linear { from: [0.0, 0.1], to: [0.3, 1.0 / 3.0] }));
    e
}

/// Expected reading when nothing changed since we wrote the file.
fn ours(edit: Edit) -> Option<EmbeddedEdit> {
    Some(EmbeddedEdit { edit, external: None })
}

/// Stands in for other software: rewrites the XMP in place, padded to the same length.
fn rewrite_xmp(p: &Path, f: impl Fn(&str) -> String) {
    let old = embedded_xmp(p).unwrap().unwrap();
    let mut new = f(&old).into_bytes();
    let trailer = b"<?xpacket end=\"w\"?>";
    let body = new.len() - trailer.len();
    assert!(new.ends_with(trailer) && new[..body].is_ascii() == old.is_ascii());
    while new.len() > old.len() {
        let at = new.len() - trailer.len() - 1;
        assert!(new[at].is_ascii_whitespace(), "not enough padding");
        new.remove(at);
    }
    new.resize(old.len(), b' ');
    let mut b = std::fs::read(p).unwrap();
    let at = b.windows(old.len()).rposition(|w| w == old.as_bytes()).unwrap();
    b[at..at + new.len()].copy_from_slice(&new);
    std::fs::write(p, b).unwrap();
}

fn raw(p: &Path) -> rawler::RawImage {
    let s = RawSource::new(p).unwrap();
    rawler::get_decoder(&s).unwrap().raw_image(&s, &RawDecodeParams::default(), false).unwrap()
}

fn assert_same_raw(a: &rawler::RawImage, b: &rawler::RawImage) {
    let (RawImageData::Integer(x), RawImageData::Integer(y)) = (&a.data, &b.data) else { panic!("non-integer data") };
    assert!(x == y, "pixels differ");
    assert_eq!((a.width, a.height, a.cpp), (b.width, b.height, b.cpp));
    assert_eq!(a.blacklevel.as_bayer_array(), b.blacklevel.as_bayer_array());
    assert_eq!(a.whitelevel, b.whitelevel);
    assert_eq!((a.crop_area, a.orientation), (b.crop_area, b.orientation));
    assert_eq!(a.active_area.unwrap_or(a.crop_area.unwrap()), b.active_area.unwrap_or(b.crop_area.unwrap()));
    assert_eq!(a.camera.cfa.name, b.camera.cfa.name);
    assert_eq!((&a.make, &a.model), (&b.make, &b.model));
    assert_eq!(a.color_matrix, b.color_matrix);
    for (a, b) in a.wb_coeffs[..3].iter().zip(&b.wb_coeffs[..3]) {
        assert!((a / b - 1.0).abs() < 1e-6, "white balance: {a} / {b}");
    }
}

/// Real RAW files, if `CHAMBRE_NOIRE_RAW` gives their paths (separated as in `PATH`).
/// `CHAMBRE_NOIRE_OUT` keeps the resulting files in that directory.
#[test]
fn real_raw_files() {
    let Some(files) = std::env::var_os("CHAMBRE_NOIRE_RAW") else {
        return eprintln!("skipped: CHAMBRE_NOIRE_RAW not set");
    };
    let keep = std::env::var_os("CHAMBRE_NOIRE_OUT").map(PathBuf::from);
    let d = keep.clone().unwrap_or_else(|| dir("raw"));
    for f in std::env::split_paths(&files) {
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        let (a, b, c) = (d.join(format!("{stem}.dng")), d.join(format!("{stem}-2.dng")), d.join(format!("{stem}-orig.dng")));
        let (j1, j2) = (jpeg(1500, 1000), jpeg(1200, 800));
        let t = std::time::Instant::now();
        let w = write_dng(&f, &a, &edit(0.5), Some(&j1), false).unwrap();
        println!("{stem}: {:.1} s, {} bytes", t.elapsed().as_secs_f32(), a.metadata().unwrap().len());
        assert!(w.is_empty(), "{w:?}");
        let r = raw(&f);
        assert_same_raw(&r, &raw(&a));
        assert_eq!(embedded_edit(&a).unwrap(), ours(edit(0.5)));
        assert_eq!(embedded_preview(&a).unwrap(), Some((j1, 1)));

        // DNG to DNG: same RAW, settings and preview replaced, no accumulation.
        let mut e2 = edit(-1.0);
        e2.lens.distortion = false;
        write_dng(&a, &b, &e2, Some(&j2), false).unwrap();
        assert_same_raw(&r, &raw(&b));
        assert_eq!(embedded_edit(&b).unwrap(), ours(e2));
        assert_eq!(embedded_preview(&b).unwrap(), Some((j2.clone(), 1)));
        assert!(b.metadata().unwrap().len() < a.metadata().unwrap().len() + 4096);
        // Third pass without a new preview: the old one stays.
        let e = d.join(format!("{stem}-3.dng"));
        write_dng(&b, &e, &edit(2.0), None, false).unwrap();
        assert_same_raw(&r, &raw(&e));
        assert_eq!(embedded_preview(&e).unwrap(), Some((j2, 1)));
        assert_eq!(embedded_edit(&e).unwrap(), ours(edit(2.0)));

        // Embedded original, read back byte for byte; camera preview by default.
        write_dng(&f, &c, &Edit::default(), None, true).unwrap();
        assert!(embedded_preview(&c).unwrap().is_some());
        let mut back = std::io::Cursor::new(vec![]);
        rawler::dng::original::extract_original(&RawSource::new(&c).unwrap(), &mut back, true).unwrap();
        assert!(back.into_inner() == std::fs::read(&f).unwrap(), "embedded original differs");
    }
    if keep.is_none() {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Small uncompressed big-endian DNG built by hand, independently from `rawler`.
fn tiny_dng(orientation: u16, raw_in_root: bool) -> Vec<u8> {
    const W: u16 = 32;
    const H: u16 = 24;
    let mut b = b"MM\0\x2a\0\0\0\0".to_vec();
    let pixels = b.len() as u32;
    b.extend((0..W * H).flat_map(|v| (v * 7).to_be_bytes()));
    let thumb = b.len() as u32;
    b.extend([9u8; 8 * 6 * 3]);
    fn ifd(b: &mut Vec<u8>, tags: &[(u16, u16, Vec<u8>)]) -> u32 {
        let size = |t: u16| [1, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8][t as usize];
        let mut table = (tags.len() as u16).to_be_bytes().to_vec();
        for (tag, ty, d) in tags {
            table.extend(tag.to_be_bytes());
            table.extend(ty.to_be_bytes());
            table.extend((d.len() as u32 / size(*ty)).to_be_bytes());
            if d.len() <= 4 {
                let mut d = d.clone();
                d.resize(4, 0);
                table.extend(d);
            } else {
                table.extend((b.len() as u32).to_be_bytes());
                b.extend(d);
                b.resize(b.len().next_multiple_of(2), 0);
            }
        }
        table.extend([0; 4]);
        let at = b.len() as u32;
        b.extend(table);
        at
    }
    let s = |v: &[u16]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let l = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let main = vec![
        (0x00fe, 4, l(&[0])),
        (0x0100, 3, s(&[W])),
        (0x0101, 3, s(&[H])),
        (0x0102, 3, s(&[16])),
        (0x0103, 3, s(&[1])),
        (0x0106, 3, s(&[32803])),
        (0x0111, 4, l(&[pixels])),
        (0x0115, 3, s(&[1])),
        (0x0116, 3, s(&[H])),
        (0x0117, 4, l(&[W as u32 * H as u32 * 2])),
        (0x011c, 3, s(&[1])),
        (0x828d, 3, s(&[2, 2])),
        (0x828e, 1, vec![0, 1, 1, 2]),
        (0xc61a, 3, s(&[10])),
        (0xc61d, 3, s(&[6000])),
        (0xc61f, 4, l(&[0, 0])),
        (0xc620, 4, l(&[W as u32, H as u32])),
    ];
    let common = vec![
        (0x010f, 2, b"Test\0".to_vec()),
        (0x0110, 2, b"Camera\0".to_vec()),
        (0x0112, 3, s(&[orientation])),
        (0xc612, 1, vec![1, 4, 0, 0]),
        (0xc614, 2, b"Test Camera\0".to_vec()),
        (0xc621, 10, l(&[1, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0, 1, 0, 1, 0, 1, 1, 1])),
        (0xc628, 5, l(&[1, 2, 1, 1, 2, 3])),
        (0xc65a, 3, s(&[21])),
    ];
    let mut root = if raw_in_root {
        main
    } else {
        let sub = ifd(&mut b, &main);
        vec![
            (0x00fe, 4, l(&[1])),
            (0x0100, 3, s(&[8])),
            (0x0101, 3, s(&[6])),
            (0x0102, 3, s(&[8, 8, 8])),
            (0x0103, 3, s(&[1])),
            (0x0106, 3, s(&[2])),
            (0x0111, 4, l(&[thumb])),
            (0x0115, 3, s(&[3])),
            (0x0116, 3, s(&[6])),
            (0x0117, 4, l(&[8 * 6 * 3])),
            (0x014a, 4, l(&[sub])),
        ]
    };
    root.extend(common);
    root.sort_by_key(|t| t.0);
    let at = ifd(&mut b, &root);
    b[4..8].copy_from_slice(&at.to_be_bytes());
    b
}

#[test]
fn big_endian_dng() {
    let d = dir("mini");
    for (o, in_root) in [(1, false), (6, false), (8, true), (3, false), (5, false)] {
        let (a, b, c) = (d.join("a.dng"), d.join("b.dng"), d.join("c.dng"));
        let bytes = tiny_dng(o, in_root);
        std::fs::write(&a, &bytes).unwrap();
        let j = jpeg(240, 160);
        write_dng(&a, &b, &edit(1.0), Some(&j), false).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), bytes, "source modified");
        let out = std::fs::read(&b).unwrap();
        assert!(out[8..bytes.len()] == bytes[8..], "original bytes modified");
        assert_same_raw(&raw(&a), &raw(&b));
        assert_eq!(embedded_edit(&b).unwrap(), ours(edit(1.0)));

        // The stored preview, uprighted per the orientation, must give back the supplied image.
        let (p, po) = embedded_preview(&b).unwrap().unwrap();
        assert_eq!(po, o);
        let stored = image::load_from_memory(&p).unwrap();
        let shown = match o {
            3 => stored.rotate180(),
            5 => stored.rotate90().fliph(),
            6 => stored.rotate90(),
            8 => stored.rotate270(),
            _ => stored,
        }
        .to_rgb8();
        let want = image::load_from_memory(&j).unwrap().to_rgb8();
        assert_eq!(shown.dimensions(), want.dimensions());
        let err = shown.iter().zip(want.iter()).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>() as f64 / want.len() as f64;
        assert!(err < 2.0, "orientation {o}: mean difference {err}");

        write_dng(&b, &c, &edit(2.0), Some(&j), false).unwrap();
        assert!(c.metadata().unwrap().len().abs_diff(b.metadata().unwrap().len()) < 64, "the file grows");
        assert_same_raw(&raw(&a), &raw(&c));
        assert_eq!(embedded_edit(&c).unwrap(), ours(edit(2.0)));
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn protected_source_and_errors() {
    let d = dir("errors");
    let a = d.join("a.dng");
    let bytes = tiny_dng(1, false);
    std::fs::write(&a, &bytes).unwrap();
    assert!(write_dng(&a, &a, &Edit::default(), None, false).is_err());
    assert!(write_dng(&a, &d.join(".").join("a.dng"), &Edit::default(), None, false).is_err());
    #[cfg(unix)]
    {
        std::fs::hard_link(&a, d.join("link.dng")).unwrap();
        assert!(write_dng(&a, &d.join("link.dng"), &Edit::default(), None, false).is_err());
    }
    let out = d.join("b.dng");
    assert!(write_dng(&a, &out, &Edit::default(), Some(b"not a jpeg"), false).is_err());
    let mut bad = Edit::default();
    bad.tone.exposure = f32::NAN;
    assert!(write_dng(&a, &out, &bad, None, false).is_err());
    // Truncated files: an error, never a panic nor a partial file.
    for n in (0..bytes.len() - 4).step_by(97) {
        let t = d.join("t.dng");
        std::fs::write(&t, &bytes[..n]).unwrap();
        let _ = embedded_edit(&t);
        assert!(write_dng(&t, &out, &Edit::default(), None, false).is_err(), "truncated at {n}");
    }
    assert!(!out.exists() && !d.join("b.dng.part").exists());
    assert_eq!(std::fs::read(&a).unwrap(), bytes);
    assert_eq!(embedded_edit(&a).unwrap(), None);
    std::fs::write(&out, "some text").unwrap();
    assert_eq!(embedded_edit(&out).unwrap(), None);
    let _ = std::fs::remove_dir_all(d);
}

/// Saving again without a preview must not leave the previous settings in the file.
#[test]
fn no_leftovers_when_saving_again() {
    let d = dir("leftovers");
    let (a, b, c) = (d.join("a.dng"), d.join("b.dng"), d.join("c.dng"));
    std::fs::write(&a, tiny_dng(6, false)).unwrap();
    for first in [Some(jpeg(240, 160)), None] {
        write_dng(&a, &b, &edit(0.5), first.as_deref(), false).unwrap();
        let (preview, size) = (embedded_preview(&b).unwrap(), b.metadata().unwrap().len());
        assert_eq!(preview.is_some(), first.is_some());
        // As written by an earlier version: the full profile path is in the XMP.
        rewrite_xmp(&b, |x| x.replacen("&quot;camera_profile&quot;:null", "&quot;camera_profile&quot;:&quot;/home/jane/x.dcp&quot;", 1));
        for _ in 0..3 {
            write_dng(&b, &c, &edit(1.5), None, false).unwrap();
            std::fs::rename(&c, &b).unwrap();
            let x = std::fs::read(&b).unwrap();
            assert!(!x.windows(5).any(|w| w == b"/jane"));
            assert_eq!(x.windows(8).filter(|w| w == b"CNOIRE01").count(), 1);
            assert!(x.len() as u64 <= size + 16, "{} > {size}", x.len());
            assert_eq!(embedded_preview(&b).unwrap(), preview);
            assert_eq!(embedded_edit(&b).unwrap(), ours(edit(1.5)));
        }
    }
    let _ = std::fs::remove_dir_all(d);
}

/// Lightroom is not available here: the change is simulated by rewriting the XMP.
#[test]
fn external_change_in_a_dng() {
    let d = dir("external");
    let (a, b, c) = (d.join("a.dng"), d.join("b.dng"), d.join("c.dng"));
    std::fs::write(&a, tiny_dng(6, false)).unwrap();
    write_dng(&a, &b, &edit(0.5), Some(&jpeg(240, 160)), false).unwrap();
    rewrite_xmp(&b, |x| x.replacen(" <rdf:Description", " <rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"3\"", 1));
    assert_eq!(embedded_edit(&b).unwrap(), ours(edit(0.5)), "a rating is not a develop setting");
    rewrite_xmp(&b, |x| x.replacen("crs:Exposure2012=\"+0.50\"", "crs:Exposure2012=\"-1.20\"", 1));
    let r = embedded_edit(&b).unwrap().unwrap();
    assert_eq!(r.edit, edit(0.5));
    let external = r.external.expect("change not detected");
    assert_eq!(external.edit, edit(-1.2));
    // Once the user has chosen, saving again clears the flag and keeps the rating.
    write_dng(&b, &c, &external.edit, None, false).unwrap();
    assert_eq!(embedded_edit(&c).unwrap(), ours(edit(-1.2)));
    assert!(embedded_xmp(&c).unwrap().unwrap().contains("xmp:Rating=\"3\""));

    // A new crop is converted with the dimensions and orientation held in the DNG.
    let mut e = edit(0.5);
    e.geometry = Geometry { turns: 1, angle: 2.0, crop: [0.2, 0.25, 0.7, 0.8] };
    let mut e2 = e.clone();
    e2.geometry = Geometry { turns: 1, angle: -3.0, crop: [0.3, 0.2, 0.8, 0.6] };
    write_dng(&a, &b, &e, None, false).unwrap();
    write_dng(&a, &c, &e2, None, false).unwrap();
    let crop = |p: &Path| {
        let x = embedded_xmp(p).unwrap().unwrap();
        let at = x.find("crs:CropLeft").unwrap();
        x[at..at + x[at..].find("crs:CropConstrain").unwrap()].to_owned()
    };
    let (from, to) = (crop(&b), crop(&c));
    rewrite_xmp(&b, |x| x.replacen(&from, &to, 1));
    let g = embedded_edit(&b).unwrap().unwrap().external.unwrap().edit.geometry;
    assert!((g.angle + 3.0).abs() < 1e-3 && g.turns == 1);
    assert!(g.crop.iter().zip(e2.geometry.crop).all(|(a, b)| (a - b).abs() < 1e-3), "{g:?}");
    let _ = std::fs::remove_dir_all(d);
}

/// Neither the folders nor the user name may leak into a DNG meant to be shared.
#[test]
fn no_local_path_in_the_dng() {
    let d = dir("secretfolder");
    let mut e = edit(0.5);
    e.camera_profile = Some(d.join("secretprofiles").join("Camera ST.dcp"));
    let src = d.join("photo.dng");
    std::fs::write(&src, tiny_dng(1, false)).unwrap();
    let mut files = vec![src];
    if let Some(f) = std::env::var_os("CHAMBRE_NOIRE_RAW") {
        // Copied so that the source path itself holds the marker.
        for f in std::env::split_paths(&f) {
            let to = d.join(f.file_name().unwrap());
            std::fs::copy(&f, &to).unwrap();
            files.push(to);
        }
    }
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    let mut words = vec!["secretfolder".to_string(), "secretprofiles".into()];
    words.extend(Some(user).filter(|u| u.len() > 3));
    for f in files {
        for embed in [false, true] {
            let out = d.join("out.dng");
            write_dng(&f, &out, &e, Some(&jpeg(240, 160)), embed).unwrap();
            let r = embedded_edit(&out).unwrap().unwrap();
            assert_eq!(r.edit.camera_profile, Some("Camera ST.dcp".into()));
            assert_eq!(r.external, None);
            let mut b = std::fs::read(&out).unwrap();
            b.make_ascii_lowercase();
            for w in &words {
                let w = w.to_lowercase();
                let wide: Vec<u8> = w.encode_utf16().flat_map(u16::to_le_bytes).collect();
                for p in [w.as_bytes(), &wide] {
                    assert!(!b.windows(p.len()).any(|x| x == p), "\"{w}\" found in the DNG of {}", f.display());
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(d);
}

/// Opening a DNG picks up its embedded settings; a sidecar takes precedence.
#[test]
fn embedded_settings_are_used_when_opening() {
    use chambre_noire::export::edit_for;
    let d = dir("open");
    let (src, out) = (d.join("src.dng"), d.join("out.dng"));
    std::fs::write(&src, tiny_dng(1, true)).unwrap();
    assert_eq!(edit_for(&src, None).unwrap(), (Edit::default(), vec![]));
    write_dng(&src, &out, &edit(0.5), Some(&jpeg(32, 24)), false).unwrap();
    assert_eq!(edit_for(&out, None).unwrap(), (edit(0.5), vec![]));
    edit(1.5).save_sidecar(&out).unwrap();
    assert_eq!(edit_for(&out, None).unwrap(), (edit(1.5), vec![]));
    std::fs::remove_dir_all(d).unwrap();
}

/// Copy of a RAW file whose main directory (little-endian) gives another orientation.
fn turned_copy(from: &Path, to: &Path, orientation: u16) {
    let mut b = std::fs::read(from).unwrap();
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    assert_eq!(&b[..4], b"II*\0");
    let ifd = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let n = u16_at(&b, ifd) as usize;
    let at = (0..n).map(|i| ifd + 2 + 12 * i).find(|&i| u16_at(&b, i) == 0x0112).expect("no orientation");
    b[at + 8..at + 10].copy_from_slice(&orientation.to_le_bytes());
    std::fs::write(to, b).unwrap();
}

/// Photos taken with the camera turned are upright, from the RAW as from the DNG made from it.
#[test]
fn turned_raw_files_are_upright() {
    let Some(files) = std::env::var_os("CHAMBRE_NOIRE_RAW") else {
        return eprintln!("skipped: CHAMBRE_NOIRE_RAW not set");
    };
    let d = dir("turned");
    let (a, b, c) = (d.join("a.ARW"), d.join("b.dng"), d.join("c.dng"));
    let first = std::env::split_paths(&files).next().unwrap();
    turned_copy(&first, &a, 1);
    let flat = chambre_noire::raw::load(&a).unwrap();
    let (w, h) = flat.size();
    assert!(w > h);
    for o in [3, 6, 8] {
        turned_copy(&first, &a, o);
        let upright = |p: &Path| {
            let s = chambre_noire::raw::load(p).unwrap();
            assert_eq!(s.size(), if o == 3 { (w, h) } else { (h, w) }, "orientation {o}, {p:?}");
            let sw = s.size().0;
            let same = s.levels[0].px.iter().enumerate().all(|(i, v)| {
                let (x, y) = (i % sw, i / sw);
                // Where this point is on the sensor.
                let (x, y) = match o {
                    3 => (w - 1 - x, h - 1 - y),
                    6 => (y, h - 1 - x),
                    _ => (w - 1 - y, x),
                };
                flat.levels[0].px[y * w + x] == *v
            });
            assert!(same, "orientation {o}, {p:?}: other pixels");
        };
        upright(&a);
        let shown = if o == 3 { jpeg(1500, 1000) } else { jpeg(1000, 1500) };
        write_dng(&a, &b, &edit(0.5), Some(&shown), false).unwrap();
        upright(&b);
        let (stored, po) = embedded_preview(&b).unwrap().unwrap();
        assert_eq!(po, o);
        assert_eq!(image::load_from_memory(&stored).unwrap().width(), 1500, "stored like the sensor");
        assert_eq!(embedded_edit(&b).unwrap(), ours(edit(0.5)));
        // DNG to DNG: not turned twice.
        write_dng(&b, &c, &edit(1.0), None, false).unwrap();
        upright(&c);
        // The preview taken by the camera and the thumbnail agree.
        let (tw, th, _) = chambre_noire::raw::thumbnail(&a, 300).unwrap();
        assert_eq!(tw > th, o == 3);
    }
    let _ = std::fs::remove_dir_all(d);
}
