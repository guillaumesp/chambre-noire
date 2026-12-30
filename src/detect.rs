//! Finds the subject or the sky of a photo, on this computer. The models are downloaded once,
//! when the user asks for them; the photos never leave.
use crate::coverage::{Coverage, LONG, resize};
use crate::engine::{self, BrushCache, View};
use crate::params::{Edit, Geometry, Area};
use crate::raw::Source;
use crate::update::{Failure, Kind, source};
use anyhow::{Context, Result, ensure};
use image::imageops::FilterType;
use rayon::prelude::*;
use rten::Model as Network;
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;
use std::path::{Path, PathBuf};

/// A published file, known by its digest: nothing else is ever loaded.
pub struct Model {
    file: &'static str,
    url: &'static str,
    pub size: u64,
    sha256: &'static str,
    /// Side of the square it looks at.
    side: usize,
    /// Shown to the user before the download.
    pub about: &'static str,
}

const SUBJECT: Model = Model {
    file: "isnet-general-use.onnx",
    url: "https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx",
    size: 178_648_008,
    sha256: "60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a",
    side: 1024,
    about: "IS-Net (DIS), licence Apache 2.0, depuis github.com",
};
// Not an 8-bit one: without some instructions, processors compute those wrong.
const SCENE: Model = Model {
    file: "upernet-convnext-tiny-ade20k.onnx",
    url: "https://huggingface.co/srom5/upernet-convnext-tiny-ade20k-onnx/resolve/816f06ba45c465de97342e5e5832d62d82fc4f38/upernet-convnext-tiny.onnx",
    size: 237_482_685,
    sha256: "43a455772b3603afafc5d909cd9c178fadc863f2edad6ddc0ffb9d6f92cf76ca",
    side: 512,
    about: "UPerNet ConvNeXt (OpenMMLab), licence MIT, depuis huggingface.co",
};
/// Number of the sky among the 150 classes of ADE20K.
const SKY: usize = 2;

pub fn model(t: Area) -> &'static Model {
    match t {
        Area::Subject => &SUBJECT,
        Area::Sky => &SCENE,
    }
}

impl Model {
    fn path(&self, folder: &Path) -> PathBuf {
        folder.join(self.file)
    }

    pub fn is_installed(&self, folder: &Path) -> bool {
        self.path(folder).metadata().is_ok_and(|m| m.is_file() && m.len() == self.size)
    }

    /// `on` is told how many bytes came, and stops it by returning false.
    pub fn download(&self, folder: &Path, on: &mut dyn FnMut(u64) -> bool) -> Result<(), Failure> {
        std::fs::create_dir_all(folder)?;
        let part = folder.join(format!("{}.part", self.file));
        let done = source::Source::Project.client().download(self.url, &part, self.size, self.sha256, on).map_err(|f| match f.kind {
            Kind::Unreachable | Kind::NothingPublished => Failure::new(f.kind, "Le modèle n’a pas pu être téléchargé. Vérifiez la connexion à Internet, puis réessayez."),
            _ => f,
        });
        let done = done.and_then(|()| Ok(std::fs::rename(&part, self.path(folder))?));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done
    }
}

/// Runs the model on the photo, upright but not cropped: the area is then in the frame of the masks.
pub fn find(folder: &Path, src: &Source, edit: &Edit, target: Area) -> Result<Coverage> {
    let turns = edit.geometry.turns;
    let mut seen = Edit { look: edit.look, lens: edit.lens, wb: edit.wb, geometry: Geometry { turns, ..Default::default() }, ..Default::default() };
    // A photo taken dark is easier to read once the user has made it brighter.
    seen.tone.exposure = edit.tone.exposure;
    let view = View::full(src, &seen, LONG);
    let size = [view.out_w, view.out_h];
    let rgb = engine::render(src, &seen, view, &mut BrushCache::default(), None);
    let raw = run(folder, &rgb, size, target)?;
    let found = refine(&rgb, size, raw, target);
    let (px, [w, h]) = unturn(&found, size, turns);
    Ok(Coverage::new(w, h, &px))
}

/// What the model answers, enlarged to the size of the image.
fn run(folder: &Path, rgb: &[[f32; 3]], [w, h]: [usize; 2], target: Area) -> Result<Vec<f32>> {
    let m = model(target);
    let n = m.side;
    let image = image::Rgb32FImage::from_raw(w as u32, h as u32, rgb.concat()).context("image")?;
    let small = image::imageops::resize(&image, n as u32, n as u32, FilterType::Triangle);
    let (mean, std) = match target {
        Area::Subject => ([0.5; 3], [1.0; 3]),
        Area::Sky => ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]),
    };
    let px = small.as_raw();
    let input = NdTensor::<f32, 4>::from_fn([1, 3, n, n], |[_, c, y, x]| (px[(y * n + x) * 3 + c] - mean[c]) / std[c]);
    let network = Network::load_file(m.path(folder)).context("modèle illisible")?;
    let first = *network.output_ids().first().context("modèle sans résultat")?;
    let id = *network.input_ids().first().context("modèle sans entrée")?;
    let out = network.run(vec![(id, input.into())], &[first], None).context("calcul du modèle")?.remove(0);
    let out: NdTensor<f32, 4> = out.try_into().ok().context("résultat inattendu du modèle")?;
    let [_, classes, oh, ow] = out.shape();
    let values = out.to_vec();
    let plane = oh * ow;
    let score: Vec<f32> = match target {
        Area::Subject => {
            // The best point is not always at 1; a photo without any subject stays near 0.
            let top = values[..plane].iter().copied().fold(0.0, f32::max);
            values[..plane].iter().map(|v| if top > 0.3 { v / top } else { 0.0 }).collect()
        }
        Area::Sky => {
            ensure!(classes > SKY, "résultat inattendu du modèle");
            (0..plane)
                .map(|i| {
                    let sky = values[SKY * plane + i];
                    1.0 / (0..classes).map(|c| (values[c * plane + i] - sky).exp()).sum::<f32>()
                })
                .collect()
        }
    };
    ensure!(score.iter().all(|v| v.is_finite()), "résultat inattendu du modèle");
    Ok(resize(&score, [ow, oh], [w, h]))
}

/// Follows the edges of the photo, which the model only sees reduced: guided filter.
fn refine(rgb: &[[f32; 3]], [w, h]: [usize; 2], p: Vec<f32>, target: Area) -> Vec<f32> {
    let (r, eps) = match target {
        Area::Subject => (4, 1e-3),
        Area::Sky => (18, 2e-4),
    };
    // Blue tells a sky from leaves or rocks as bright as it is.
    let weights = if target == Area::Sky { [0.15, 0.35, 0.5] } else { [0.25, 0.65, 0.1] };
    let guide: Vec<f32> = rgb.iter().map(|c| (0..3).map(|i| c[i] * weights[i]).sum()).collect();
    let product = |a: &[f32], b: &[f32]| -> Vec<f32> { a.iter().zip(b).map(|(a, b)| a * b).collect() };
    let mean = |v: &[f32]| average(v, w, h, r);
    let (mi, mp, mii, mip) = (mean(&guide), mean(&p), mean(&product(&guide, &guide)), mean(&product(&guide, &p)));
    let a: Vec<f32> = (0..w * h).map(|i| (mip[i] - mi[i] * mp[i]) / (mii[i] - mi[i] * mi[i] + eps)).collect();
    let b: Vec<f32> = (0..w * h).map(|i| mp[i] - a[i] * mi[i]).collect();
    let (a, b) = (mean(&a), mean(&b));
    // Firmer than the filter leaves it: no veil far from the edges.
    let (low, high) = if target == Area::Sky { (0.2, 0.85) } else { (0.06, 0.94) };
    (0..w * h).map(|i| ((a[i] * guide[i] + b[i] - low) / (high - low)).clamp(0.0, 1.0)).collect()
}

/// Mean over a square of side `2 r + 1`, cut at the edges.
fn average(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    // Along the rows, transposed: twice gives both directions and the first orientation.
    let pass = |v: &[f32], w: usize, h: usize| -> Vec<f32> {
        let rows: Vec<Vec<f32>> = v
            .par_chunks(w)
            .map(|row| {
                let mut sums = Vec::with_capacity(w + 1);
                let mut s = 0.0f64;
                sums.push(s);
                sums.extend(row.iter().map(|&x| {
                    s += f64::from(x);
                    s
                }));
                (0..w)
                    .map(|i| {
                        let (a, b) = (i.saturating_sub(r), (i + r + 1).min(w));
                        ((sums[b] - sums[a]) / (b - a) as f64) as f32
                    })
                    .collect()
            })
            .collect();
        (0..w * h).into_par_iter().map(|i| rows[i % h][i / h]).collect()
    };
    pass(&pass(v, w, h), h, w)
}

/// Back to the orientation of the sensor.
fn unturn(px: &[f32], [w, h]: [usize; 2], turns: u8) -> (Vec<f32>, [usize; 2]) {
    let [ow, oh] = if turns % 2 == 1 { [h, w] } else { [w, h] };
    let at = |x: usize, y: usize| match turns % 4 {
        0 => (x, y),
        1 => (w - 1 - y, x),
        2 => (w - 1 - x, h - 1 - y),
        _ => (y, h - 1 - x),
    };
    let out = (0..ow * oh)
        .map(|i| {
            let (x, y) = at(i % ow, i / ow);
            px[y * w + x]
        })
        .collect();
    (out, [ow, oh])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Frame;

    #[test]
    fn areas_go_back_to_the_frame_of_the_masks() {
        for turns in 0..4 {
            // One point of the photo, seen after the quarter turns.
            let g = Geometry { turns, ..Default::default() };
            let f = Frame::new((30, 20), &g);
            let (w, h) = f.size;
            let q = f.from_mask([7.5 / 30.0, 4.5 / 20.0]);
            let mut seen = vec![0.0; w * h];
            seen[q[1] as usize * w + q[0] as usize] = 1.0;
            let (px, size) = unturn(&seen, [w, h], turns);
            assert_eq!((size, px.iter().position(|v| *v == 1.0)), ([30, 20], Some(4 * 30 + 7)), "{turns} turns");
        }
    }

    #[test]
    fn edges_of_the_photo_are_followed() {
        // The model saw the edge 6 pixels too far, and blurred.
        let (w, h) = (120, 40);
        let rgb: Vec<[f32; 3]> = (0..w * h).map(|i| if i % w < 60 { [0.8; 3] } else { [0.1; 3] }).collect();
        let raw: Vec<f32> = (0..w * h).map(|i| (0.5 - ((i % w) as f32 - 66.0) / 16.0).clamp(0.0, 1.0)).collect();
        let out = refine(&rgb, [w, h], raw, Area::Sky);
        let row = &out[20 * w..21 * w];
        assert!(row[20] > 0.98 && row[57] > 0.8 && row[62] < row[57] - 0.5 && row[100] < 0.02, "{row:?}");
    }

    #[test]
    fn averages_are_those_of_the_square() {
        let (w, h, r) = (9, 7, 2);
        let v: Vec<f32> = (0..w * h).map(|i| ((i * 37) % 11) as f32).collect();
        let out = average(&v, w, h, r);
        for y in 0..h {
            for x in 0..w {
                let (xs, ys) = (x.saturating_sub(r)..(x + r + 1).min(w), y.saturating_sub(r)..(y + r + 1).min(h));
                let n = xs.len() * ys.len();
                let s: f32 = ys.flat_map(|y| xs.clone().map(move |x| (x, y))).map(|(x, y)| v[y * w + x]).sum();
                assert!((out[y * w + x] - s / n as f32).abs() < 1e-4);
            }
        }
    }
}
