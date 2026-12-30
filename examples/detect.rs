//! Tries the detection on photos: `detect MODELS OUT PHOTO...` writes each area in red over the photo.
use chambre_noire::engine::{BrushCache, View, render};
use chambre_noire::params::{Edit, Mask, Shape, Area};
use std::path::Path;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (models, out) = (Path::new(&a[0]), Path::new(&a[1]));
    for photo in &a[2..] {
        let src = chambre_noire::raw::load(Path::new(photo))?;
        for target in [Area::Subject, Area::Sky] {
            let start = Instant::now();
            let coverage = chambre_noire::detect::find(models, &src, &Edit::default(), target)?;
            let (took, bytes) = (start.elapsed(), coverage.bytes());
            let e = Edit { masks: vec![Mask::new("m", Shape::Auto { target, coverage })], ..Default::default() };
            let v = View::full(&src, &e, 1400);
            let px: Vec<u8> = render(&src, &e, v, &mut BrushCache::default(), Some(0)).iter().flatten().map(|c| (c * 255.0 + 0.5) as u8).collect();
            let name = format!("{}-{target:?}.jpg", Path::new(photo).file_stem().unwrap().to_string_lossy());
            image::save_buffer(out.join(&name), &px, v.out_w as u32, v.out_h as u32, image::ExtendedColorType::Rgb8)?;
            println!("{name}: {took:.1?}, {} KB", bytes / 1024);
        }
    }
    Ok(())
}
