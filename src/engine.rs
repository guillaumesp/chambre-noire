//! CPU rendering engine, used as the reference. One function serves preview, zoom and export.
//!
//! Stages: sampling (geometry and optics) → noise → sensor color → smoothed versions → tone,
//! curves and colors. Everything that does not depend on the pixel is prepared before the loops,
//! as scalars and lookup tables, so that it ports directly to shaders.
use crate::color::{self, M3, V3};
use crate::coverage::Coverage;
use crate::denoise;
use crate::lens::LensOps;
use crate::params::*;
use crate::raw::{Level, Source};
use crate::scratch::Scratch;
use rayon::prelude::*;

/// Area of the (cropped) output image to render, in full-resolution pixels, and render size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub out_w: usize,
    pub out_h: usize,
}

impl View {
    /// The whole image, scaled down to `long_side` if needed.
    pub fn full(src: &Source, e: &Edit, long_side: usize) -> View {
        let (w, h) = output_size(src, e);
        let s = (long_side as f32 / w.max(h) as f32).min(1.0);
        View {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
            out_w: ((w as f32 * s).round() as usize).max(1),
            out_h: ((h as f32 * s).round() as usize).max(1),
        }
    }
}

/// Size of the cropped image, at full resolution.
pub fn output_size(src: &Source, e: &Edit) -> (usize, usize) {
    Frame::new(src.size(), &e.geometry).size
}

/// Mapping between the (cropped) output image and the corrected image, which is the mask space.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// Output size, in pixels.
    pub size: (usize, usize),
    /// Image size before geometry.
    image: (usize, usize),
    /// Output → corrected image, in pixels: `[a, b, c]` gives `a * x + b * y + c`.
    affine: [[f32; 3]; 2],
}

impl Frame {
    pub fn new(image: (usize, usize), g: &Geometry) -> Frame {
        let (w, h) = (image.0 as f32, image.1 as f32);
        let turns = g.turns % 4;
        let (tw, th) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        // Edges rounded to whole pixels: a plain crop does not resample the image.
        let span = |a: f32, b: f32, n: f32| {
            let a = (a * n).round().clamp(0.0, n - 1.0);
            (a, (b * n).round().clamp(a + 1.0, n))
        };
        let ((x0, x1), (y0, y1)) = (span(g.crop[0], g.crop[2], tw), span(g.crop[1], g.crop[3], th));
        // Inverse rotation around the center: the image turns clockwise (y pointing down).
        let (s, c) = g.angle.to_radians().sin_cos();
        let (cx, cy) = (tw * 0.5, th * 0.5);
        let (dx, dy) = (x0 - cx, y0 - cy);
        let u = [c, s, c * dx + s * dy + cx];
        let v = [-s, c, -s * dx + c * dy + cy];
        let neg = |r: [f32; 3], n: f32| [-r[0], -r[1], n - r[2]];
        let affine = match turns {
            0 => [u, v],
            1 => [v, neg(u, h)],
            2 => [neg(u, w), neg(v, h)],
            _ => [neg(v, w), u],
        };
        Frame { size: ((x1 - x0) as usize, (y1 - y0) as usize), image, affine }
    }

    /// Output point (pixels) → corrected image (pixels).
    #[inline(always)]
    fn image_px(&self, p: [f32; 2]) -> [f32; 2] {
        self.affine.map(|r| r[0] * p[0] + r[1] * p[1] + r[2])
    }

    /// Output point (pixels) → mask space (fractions of the corrected image).
    pub fn to_mask(&self, p: [f32; 2]) -> [f32; 2] {
        let q = self.image_px(p);
        [q[0] / self.image.0 as f32, q[1] / self.image.1 as f32]
    }

    /// Mask space → output point (pixels), possibly outside the frame.
    pub fn from_mask(&self, m: [f32; 2]) -> [f32; 2] {
        let [a, b] = self.affine; // the linear part is orthogonal: its inverse is its transpose
        let d = [m[0] * self.image.0 as f32 - a[2], m[1] * self.image.1 as f32 - b[2]];
        [a[0] * d[0] + b[0] * d[1], a[1] * d[0] + b[1] * d[1]]
    }
}

/// Largest centered crop, with the image's proportions, that leaves no empty corner after straightening.
pub fn inscribed_crop(image: (usize, usize), turns: u8, angle: f32) -> [f32; 4] {
    let (w, h) = if turns % 2 == 1 { (image.1, image.0) } else { image };
    let (w, h) = (w as f32, h as f32);
    let (s, c) = angle.to_radians().sin_cos();
    let (s, c) = (s.abs(), c.abs());
    let k = 0.5 * (w / (w * c + h * s)).min(h / (w * s + h * c)).min(1.0);
    [0.5 - k, 0.5 - k, 0.5 + k, 0.5 + k]
}

/// White balance that makes an output point (pixels) neutral. `None` if the area is clipped,
/// too dark or outside the image.
pub fn white_balance_at(src: &Source, e: &Edit, p: [f32; 2]) -> Option<(f32, f32)> {
    let size = src.size();
    let q = Frame::new(size, &e.geometry).image_px(p);
    if q[0] < 0.0 || q[1] < 0.0 || q[0] >= size.0 as f32 || q[1] >= size.1 as f32 {
        return None;
    }
    let lens = LensOps::new(src.lens.as_ref(), &e.lens, size);
    let neutral = src.mean_at(lens.source(q, 1), 6)?;
    Some(src.color.temp_tint_of(neutral))
}

/// Middle grey exposure, in EV relative to sensor saturation.
pub(crate) const GREY_EV: f32 = -3.75;
/// Filter radii, as a fraction of the long side.
const R_BASE: f32 = 0.012;
const R_TEXTURE: f32 = 0.0009;
const BRUSH_RES: usize = 2048;
pub(crate) const LUT_N: usize = 4096;

/// "Camera" look: exposure in EV relative to saturation → sRGB value. Points fitted on the JPEGs
/// of two Sony bodies (A7 IV, A7 V), Standard style.
const CAMERA_CURVE: [[f32; 2]; 12] = [
    [-12.0, 0.0],
    [-10.5, 0.0109],
    [-9.0, 0.0259],
    [-7.5, 0.0458],
    [-6.25, 0.1041],
    [-5.25, 0.1957],
    [-4.25, 0.3425],
    [-3.25, 0.5717],
    [-2.25, 0.7566],
    [-1.25, 0.8961],
    [-0.25, 0.9818],
    [0.5, 1.0],
];

/// Rendering curve, from scene linear to display linear. The abscissa x / (x + middle grey) covers
/// the whole dynamic range with even precision.
fn look_lut(look: Look) -> Vec<f32> {
    let grey = GREY_EV.exp2();
    let camera = (look == Look::Camera).then(|| {
        let (a, b) = (CAMERA_CURVE[0][0], CAMERA_CURVE[11][0]);
        (a, b - a, Curve(CAMERA_CURVE.iter().map(|p| [(p[0] - a) / (b - a), p[1]]).collect()).lut(LUT_N))
    });
    (0..LUT_N)
        .map(|i| {
            let t = i as f32 / (LUT_N - 1) as f32;
            let x = grey * t / (1.0 - t).max(1e-6);
            match &camera {
                Some((a, range, c)) => color::srgb_decode(lut(c, (x.max(1e-9).log2() - a) / range)),
                None if look == Look::Neutral => {
                    // Soft sigmoid: same middle grey, white at sensor saturation.
                    const C: f32 = 1.2;
                    const MID: f32 = 0.1845;
                    let sat = (1.0 / grey).powf(C);
                    let white = (sat - 1.0) / (sat - 1.0 / MID);
                    let r = (x / grey).powf(C);
                    (white * r / (r + (white - MID) / MID)).min(1.0)
                }
                None => x.min(1.0),
            }
        })
        .collect()
}

/// Memory kept between renders: buffers, and brush rasters holding every stroke but the last,
/// so that painting does not recompute everything.
#[derive(Default)]
pub struct BrushCache {
    entries: Vec<BrushEntry>,
    /// Areas found by a model, at the size of the rasters.
    found: Vec<(Coverage, [usize; 2], Vec<f32>)>,
    pool: Scratch,
}

struct BrushEntry {
    strokes: Vec<Stroke>,
    w: usize,
    h: usize,
    px: Vec<f32>,
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn stamp(px: &mut [f32], w: usize, h: usize, s: &Stroke) {
    if s.points.is_empty() {
        return;
    }
    let r = (s.radius * w.max(h) as f32).max(0.5);
    let pts: Vec<[f32; 2]> = s.points.iter().map(|p| [p[0] * w as f32, p[1] * h as f32]).collect();
    let inner = r * s.hardness.clamp(0.0, 0.98);
    px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let fy = y as f32 + 0.5;
        let mut near: Vec<f32> = Vec::new(); // smallest squared distance to the stroke
        let mut dab = |a: [f32; 2], b: [f32; 2]| {
            if fy < a[1].min(b[1]) - r || fy > a[1].max(b[1]) + r {
                return;
            }
            let x0 = (a[0].min(b[0]) - r).max(0.0) as usize;
            let x1 = ((a[0].max(b[0]) + r).max(0.0) as usize + 1).min(w);
            if x0 >= x1 {
                return;
            }
            if near.is_empty() {
                near = vec![f32::MAX; w];
            }
            let d = [b[0] - a[0], b[1] - a[1]];
            let l2 = (d[0] * d[0] + d[1] * d[1]).max(1e-9);
            for (x, n) in near.iter_mut().enumerate().take(x1).skip(x0) {
                let p = [x as f32 + 0.5 - a[0], fy - a[1]];
                let t = ((p[0] * d[0] + p[1] * d[1]) / l2).clamp(0.0, 1.0);
                let q = [p[0] - t * d[0], p[1] - t * d[1]];
                *n = n.min(q[0] * q[0] + q[1] * q[1]);
            }
        };
        if pts.len() == 1 {
            dab(pts[0], pts[0]);
        }
        pts.windows(2).for_each(|p| dab(p[0], p[1]));
        for (v, &n) in row.iter_mut().zip(&near) {
            if n < r * r {
                let c = (1.0 - smooth(inner, r, n.sqrt())) * s.flow;
                *v = if s.erase { *v * (1.0 - c) } else { *v + c * (1.0 - *v) };
            }
        }
    });
}

impl BrushCache {
    pub(crate) fn raster(&mut self, strokes: &[Stroke], full: (usize, usize)) -> (usize, usize, Vec<f32>) {
        let [w, h] = raster_size(full);
        let Some((last, done)) = strokes.split_last() else {
            return (w, h, vec![0.0; w * h]);
        };
        let known = |e: &BrushEntry| e.w == w && e.h == h && done.starts_with(&e.strokes);
        let i = (0..self.entries.len())
            .filter(|&i| known(&self.entries[i]))
            .max_by_key(|&i| self.entries[i].strokes.len());
        let mut e = i.map(|i| self.entries.remove(i)).unwrap_or(BrushEntry { strokes: vec![], w, h, px: vec![0.0; w * h] });
        for s in &done[e.strokes.len()..] {
            stamp(&mut e.px, w, h, s);
        }
        e.strokes = done.to_vec();
        let mut px = e.px.clone();
        self.entries.insert(0, e);
        self.entries.truncate(8);
        stamp(&mut px, w, h, last);
        (w, h, px)
    }
}

/// Working buffer: the requested area and its margin.
pub(crate) struct Grid {
    pub w: usize,
    pub h: usize,
    /// Left and top margin, in working pixels.
    pub pad: usize,
    /// Center of the first working pixel, and step, in the full-resolution output.
    pub origin: [f32; 2],
    pub step: [f32; 2],
    /// Output → corrected image, in pixels.
    pub affine: [[f32; 3]; 2],
    pub image: (usize, usize),
}

impl Grid {
    pub fn new(frame: &Frame, view: &View, pad: usize) -> Grid {
        let step = [view.w / view.out_w as f32, view.h / view.out_h as f32];
        Grid {
            w: view.out_w + 2 * pad,
            h: view.out_h + 2 * pad,
            pad,
            origin: [view.x + (0.5 - pad as f32) * step[0], view.y + (0.5 - pad as f32) * step[1]],
            step,
            affine: frame.affine,
            image: frame.image,
        }
    }

    #[inline(always)]
    fn to_image(&self, i: usize, j: usize) -> [f32; 2] {
        // In two steps: at 100%, a pixel gets exactly the same coordinates in every strip.
        let (x, y) = (self.origin[0] + i as f32 * self.step[0], self.origin[1] + j as f32 * self.step[1]);
        self.affine.map(|r| r[0] * x + r[1] * y + r[2])
    }

    fn contains(&self, [x, y]: [f32; 2]) -> bool {
        x >= 0.0 && y >= 0.0 && x <= self.image.0 as f32 && y <= self.image.1 as f32
    }
}

/// Size of the rasters: brushes, and areas found by a model.
pub(crate) fn raster_size(image: (usize, usize)) -> [usize; 2] {
    let s = BRUSH_RES as f32 / image.0.max(image.1) as f32;
    [((image.0 as f32 * s) as usize).max(1), ((image.1 as f32 * s) as usize).max(1)]
}

/// A mask drawn point by point, or part of one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Raster {
    /// What the strokes leave: those that erase only remove from the others.
    Strokes(Vec<Stroke>),
    /// Everything they touch, whether they paint or erase.
    Touched(Vec<Stroke>),
    Found(Coverage),
}

impl Raster {
    /// Those a shape needs. Strokes added to an area need both: erasing also removes from it.
    pub fn of(shape: &Shape, adds: bool) -> Vec<Raster> {
        match shape {
            Shape::Brush { strokes } if adds => {
                vec![Raster::Strokes(strokes.clone()), Raster::Touched(strokes.iter().map(|s| Stroke { erase: false, ..s.clone() }).collect())]
            }
            Shape::Brush { strokes } => vec![Raster::Strokes(strokes.clone())],
            Shape::Auto { coverage, .. } => vec![Raster::Found(coverage.clone())],
            _ => vec![],
        }
    }

    pub fn draw(&self, image: (usize, usize), cache: &mut BrushCache) -> Vec<f32> {
        match self {
            Raster::Strokes(s) | Raster::Touched(s) => cache.raster(s, image).2,
            Raster::Found(c) => {
                let [w, h] = raster_size(image);
                if let Some(k) = cache.found.iter().find(|k| k.0 == *c && k.1 == [w, h]) {
                    return k.2.clone();
                }
                let px = c.resized(w, h);
                cache.found.insert(0, (c.clone(), [w, h], px.clone()));
                cache.found.truncate(3);
                px
            }
        }
    }
}

/// Values of a shape on the grid, one plane for each of its rasters.
fn shape_planes(shape: &Shape, adds: bool, g: &Grid, cache: &mut BrushCache) -> Vec<Vec<f32>> {
    let (fw, fh) = (g.image.0 as f32, g.image.1 as f32);
    let long = fw.max(fh);
    let fill = |out: &mut [f32], f: &(dyn Fn(f32, f32) -> f32 + Sync)| {
        out.par_chunks_mut(g.w).enumerate().for_each(|(j, row)| {
            for (i, o) in row.iter_mut().enumerate() {
                let [x, y] = g.to_image(i, j);
                *o = f(x, y);
            }
        });
    };
    let mut out = cache.pool.plane(g.w * g.h);
    match shape {
        Shape::Radial { center, radius, angle, feather } => {
            let (sin, cos) = angle.to_radians().sin_cos();
            fill(&mut out, &|x, y| {
                let (dx, dy) = (x - center[0] * fw, y - center[1] * fh);
                let u = (dx * cos + dy * sin) / (radius[0] * long).max(1.0);
                let v = (-dx * sin + dy * cos) / (radius[1] * long).max(1.0);
                1.0 - smooth((1.0 - feather).min(0.99), 1.0, (u * u + v * v).sqrt())
            });
        }
        Shape::Linear { from, to } => {
            let a = [from[0] * fw, from[1] * fh];
            let d = [to[0] * fw - a[0], to[1] * fh - a[1]];
            let l2 = (d[0] * d[0] + d[1] * d[1]).max(1.0);
            fill(&mut out, &|x, y| 1.0 - smooth(0.0, 1.0, ((x - a[0]) * d[0] + (y - a[1]) * d[1]) / l2));
        }
        Shape::Brush { .. } | Shape::Auto { .. } => {
            let [bw, bh] = raster_size(g.image);
            let mut planes = vec![];
            for (n, r) in Raster::of(shape, adds).into_iter().enumerate() {
                let px = r.draw(g.image, cache);
                let mut plane = if n == 0 { std::mem::take(&mut out) } else { cache.pool.plane(g.w * g.h) };
                fill(&mut plane, &|x, y| {
                    let u = (x / fw * bw as f32 - 0.5).clamp(0.0, (bw - 1) as f32);
                    let v = (y / fh * bh as f32 - 0.5).clamp(0.0, (bh - 1) as f32);
                    let (x0, y0) = (u as usize, v as usize);
                    let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
                    let (fu, fv) = (u - x0 as f32, v - y0 as f32);
                    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
                    l(l(px[y0 * bw + x0], px[y0 * bw + x1], fu), l(px[y1 * bw + x0], px[y1 * bw + x1], fu), fv)
                });
                planes.push(plane);
            }
            return planes;
        }
    }
    vec![out]
}

fn mask_plane(m: &Mask, g: &Grid, cache: &mut BrushCache) -> Vec<f32> {
    let mut out = shape_planes(&m.shape, false, g, cache).swap_remove(0);
    for p in &m.parts {
        let planes = shape_planes(&p.shape, !p.subtract, g, cache);
        let each = |f: &(dyn Fn(f32, usize) -> f32 + Sync), out: &mut [f32]| {
            out.par_chunks_mut(g.w).enumerate().for_each(|(j, row)| row.iter_mut().enumerate().for_each(|(i, o)| *o = f(*o, j * g.w + i)));
        };
        match &planes[..] {
            [a] if p.subtract => each(&|v, i| v * (1.0 - a[i]), &mut out),
            [a] => each(&|v, i| v + a[i] * (1.0 - v), &mut out),
            // As if the strokes had been painted over the area.
            [left, touched] => each(&|v, i| v * (1.0 - touched[i]) + left[i], &mut out),
            _ => unreachable!("one or two planes"),
        }
        planes.into_iter().for_each(|p| cache.pool.give(p));
    }
    if m.invert {
        out.par_iter_mut().for_each(|v| *v = 1.0 - *v);
    }
    out
}

/// Catmull-Rom cubic interpolation weights.
#[inline(always)]
fn cubic(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

/// Reads `N` channels starting at `c0` at a point of the level (pixels, centers at +0.5). Edges are
/// extended. Cubic interpolation over `K` = 4 points, linear over `K` = 2.
#[inline(always)]
fn tap<const N: usize, const K: usize>(l: &Level, p: [f32; 2], c0: usize) -> [f32; N] {
    let (w, h) = (l.w as i32, l.h as i32);
    let x = (p[0] - 0.5).clamp(-1.0, w as f32);
    let y = (p[1] - 0.5).clamp(-1.0, h as f32);
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (x - fx, y - fy);
    let (wx, wy): ([f32; 4], [f32; 4]) =
        if K == 4 { (cubic(tx), cubic(ty)) } else { ([1.0 - tx, tx, 0.0, 0.0], [1.0 - ty, ty, 0.0, 0.0]) };
    let back = (K / 2 - 1) as i32;
    let (x0, y0) = (fx as i32 - back, fy as i32 - back);
    let xs: [usize; K] = std::array::from_fn(|i| (x0 + i as i32).clamp(0, w - 1) as usize);
    let mut out = [0.0f32; N];
    for j in 0..K {
        let row = &l.px[(y0 + j as i32).clamp(0, h - 1) as usize * l.w..][..l.w];
        let mut acc = [0.0f32; N];
        for i in 0..K {
            let px = &row[xs[i]];
            for c in 0..N {
                acc[c] += px[c0 + c] as f32 * wx[i];
            }
        }
        for c in 0..N {
            out[c] += acc[c] * wy[j];
        }
    }
    out.map(|v| (v * (1.0 / 65535.0)).clamp(0.0, 1.0))
}

/// Reduction level that suits `step` (source pixels per working pixel).
pub(crate) fn level_for(src: &Source, step: f32) -> usize {
    ((step.max(1.0).log2() + 1e-3) as usize).min(src.levels.len() - 1)
}

/// Stage 1: sensor values (0 to 1) at the grid points, optics and geometry included.
fn sample(src: &Source, g: &Grid, lens: &LensOps, step: f32, out: &mut [V3]) {
    let k = level_for(src, step);
    let l = &src.levels[k];
    let d = 1.0 / (1u32 << k) as f32;
    let at = |p: [f32; 2], c: usize| lens.source(p, c).map(|v| v * d);
    out.par_chunks_mut(g.w).enumerate().for_each(|(j, row)| {
        for (i, o) in row.iter_mut().enumerate() {
            let p = g.to_image(i, j);
            *o = match (lens.split, k) {
                (false, 0) => tap::<3, 4>(l, at(p, 0), 0),
                (false, _) => tap::<3, 2>(l, at(p, 0), 0),
                (true, 0) => std::array::from_fn(|c| tap::<1, 4>(l, at(p, c), c)[0]),
                (true, _) => std::array::from_fn(|c| tap::<1, 2>(l, at(p, c), c)[0]),
            };
        }
    });
}

/// Stage 3: sensor values → linear working space, exposure included.
pub(crate) struct Develop {
    pub gains: V3,
    pub matrix: M3,
    pub exposure: f32,
}

impl Develop {
    #[inline(always)]
    fn apply(&self, p: V3, gain: f32) -> V3 {
        let mut c = [p[0] * self.gains[0], p[1] * self.gains[1], p[2] * self.gains[2]];
        if p[0].max(p[1]).max(p[2]) > 0.9 {
            // A clipped channel is estimated from the other two; with two or more clipped, the color is
            // unknown and the area becomes neutral.
            let t = p.map(|v| smooth(0.9, 0.995, v));
            let others = [(c[1] + c[2]) * 0.5, (c[0] + c[2]) * 0.5, (c[0] + c[1]) * 0.5];
            let top = c[0].max(c[1]).max(c[2]);
            let two = t[0].min(t[1]).max(t[1].min(t[2])).max(t[0].min(t[2]));
            for i in 0..3 {
                let v = c[i] + (others[i] - c[i]).max(0.0) * t[i];
                c[i] = v + (top - v) * two;
            }
        }
        color::apply(&self.matrix, c).map(|v| v * self.exposure * gain)
    }
}

/// Horizontal moving average, then transposition. The sum uses fixed point: it is exact, hence
/// independent of how the image is cut into strips.
fn box_h_transpose(src: &[f32], out: &mut [f32], tmp: &mut [f32], w: usize, h: usize, r: usize) {
    const ONE: f32 = (1 << 20) as f32;
    let fixed = |v: f32| (v * ONE) as i32 as i64;
    let full = 1.0 / ((2 * r + 1) as f64 * ONE as f64);
    tmp.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
        let mut sum: i64 = s[..r.min(w)].iter().map(|&v| fixed(v)).sum();
        for x in 0..w {
            if x + r < w {
                sum += fixed(s[x + r]);
            }
            if x > r {
                sum -= fixed(s[x - r - 1]);
            }
            let k = if x >= r && x + r < w {
                full
            } else {
                1.0 / (((x + r).min(w - 1) - x.saturating_sub(r) + 1) as f64 * ONE as f64)
            };
            o[x] = (sum as f64 * k) as f32;
        }
    });
    let tmp = &*tmp;
    out.par_chunks_mut(h * 16).enumerate().for_each(|(k, block)| {
        let cols = block.len() / h;
        for y in 0..h {
            let row = &tmp[y * w + k * 16..][..cols];
            for (c, &v) in row.iter().enumerate() {
                block[c * h + y] = v;
            }
        }
    });
}

/// Direct sum for small radii: vectorizes well, and always adds in the same order. Edges extended.
fn small_box_blur(src: &[f32], w: usize, h: usize, r: usize, pool: &mut Scratch) -> Vec<f32> {
    let (mut out, mut mid) = (pool.plane(w * h), pool.plane(w * h));
    let k = 1.0 / (2 * r + 1) as f32;
    mid.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
        let inner = if w > 2 * r { r..w - r } else { 0..0 };
        for x in (0..inner.start).chain(inner.end..w) {
            o[x] = (0..=2 * r).map(|i| s[(x + i).saturating_sub(r).min(w - 1)]).sum::<f32>() * k;
        }
        let n = inner.len();
        let o = &mut o[inner];
        o.copy_from_slice(&s[..n]);
        for i in 1..=2 * r {
            o.iter_mut().zip(&s[i..][..n]).for_each(|(o, v)| *o += v);
        }
        o.iter_mut().for_each(|o| *o *= k);
    });
    let rows = &*mid;
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let row = |i: usize| &rows[(y + i).saturating_sub(r).min(h - 1) * w..][..w];
        o.copy_from_slice(row(0));
        for i in 1..=2 * r {
            o.iter_mut().zip(row(i)).for_each(|(o, v)| *o += v);
        }
        o.iter_mut().for_each(|o| *o *= k);
    });
    pool.give(mid);
    out
}

fn box_blur(src: &[f32], w: usize, h: usize, r: usize, pool: &mut Scratch) -> Vec<f32> {
    if r < 8 {
        return small_box_blur(src, w, h, r, pool);
    }
    let (mut out, mut mid, mut tmp) = (pool.plane(w * h), pool.plane(w * h), pool.plane(w * h));
    box_h_transpose(src, &mut mid, &mut tmp, w, h, r);
    box_h_transpose(&mid, &mut out, &mut tmp, h, w, r);
    pool.give(mid);
    pool.give(tmp);
    out
}

/// Self-guided filter: smooths without creating halos around edges. Its coefficients, which vary
/// slowly, are computed on an image reduced `sub` times, then interpolated.
#[derive(Clone, Copy)]
pub(crate) struct Guided {
    /// Radius, in pixels of the reduced image.
    pub r: usize,
    pub sub: usize,
    pub eps: f32,
}

impl Guided {
    fn new(r: usize, eps: f32) -> Self {
        let sub = if r < 8 { 1 } else { 1 << (r / 4).ilog2().min(4) };
        Guided { r: (r as f32 / sub as f32).round() as usize, sub, eps }
    }

    fn pad(&self) -> usize {
        (2 * self.r + 2) * self.sub
    }

    fn apply(&self, src: &[f32], w: usize, h: usize, pool: &mut Scratch) -> Vec<f32> {
        let s = self.sub;
        let (sw, sh) = (w.div_ceil(s), h.div_ceil(s));
        // Block averages of the value and of its square.
        let (mut small, mut sq) = (pool.plane(sw * sh), pool.plane(sw * sh));
        small.par_chunks_mut(sw).zip(sq.par_chunks_mut(sw)).enumerate().for_each(|(j, (o, q))| {
            o.fill(0.0);
            q.fill(0.0);
            let rows = src[j * s * w..].chunks_exact(w).take(s);
            let n = rows.len() as f32;
            for row in rows {
                for ((v, o), q) in row.chunks(s).zip(o.iter_mut()).zip(q.iter_mut()) {
                    let k = 1.0 / (n * v.len() as f32);
                    *o += v.iter().sum::<f32>() * k;
                    *q += v.iter().map(|v| v * v).sum::<f32>() * k;
                }
            }
        });
        let mut b = box_blur(&small, sw, sh, self.r, pool);
        let mut a = box_blur(&sq, sw, sh, self.r, pool);
        a.par_iter_mut().zip(b.par_iter_mut()).with_min_len(4096).for_each(|(a, m)| {
            let var = (*a - *m * *m).max(0.0);
            *a = var / (var + self.eps);
            *m *= 1.0 - *a;
        });
        let (ma, mb) = (box_blur(&a, sw, sh, self.r, pool), box_blur(&b, sw, sh, self.r, pool));
        [small, sq, a, b].into_iter().for_each(|v| pool.give(v));

        let mut out = pool.plane(w * h);
        let coord = |i: usize, n: usize| {
            let p = ((i as f32 + 0.5) / s as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            let i = p as usize;
            (i, (i + 1).min(n - 1), p - i as f32)
        };
        let xs: Vec<_> = (0..w).map(|i| coord(i, sw)).collect();
        out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
            let line = &src[y * w..][..w];
            if s == 1 {
                let (a, b) = (&ma[y * w..][..w], &mb[y * w..][..w]);
                for (i, o) in o.iter_mut().enumerate() {
                    *o = a[i] * line[i] + b[i];
                }
                return;
            }
            let (y0, y1, t) = coord(y, sh);
            let mix = |m: &[f32]| -> Vec<f32> {
                m[y0 * sw..][..sw].iter().zip(&m[y1 * sw..][..sw]).map(|(p, q)| p + (q - p) * t).collect()
            };
            let (a, b) = (mix(&ma), mix(&mb));
            for ((o, v), &(x0, x1, t)) in o.iter_mut().zip(line).zip(&xs) {
                *o = (a[x0] + (a[x1] - a[x0]) * t) * v + b[x0] + (b[x1] - b[x0]) * t;
            }
        });
        pool.give(ma);
        pool.give(mb);
        out
    }
}

#[inline(always)]
fn lut(t: &[f32], x: f32) -> f32 {
    let p = x.clamp(0.0, 1.0) * (t.len() - 1) as f32;
    let i = (p as usize).min(t.len() - 2);
    t[i] + (t[i + 1] - t[i]) * (p - i as f32)
}

pub(crate) struct ColorOps {
    pub active: bool,
    /// Offsets (hue in degrees, saturation, lightness) per degree of hue; `None` if all neutral.
    pub bands: Option<Vec<[f32; 3]>>,
    /// Offsets on the a and b axes for shadows, midtones and highlights; `None` if all neutral.
    pub grade: Option<[[f32; 2]; 3]>,
    pub vibrance: f32,
}

impl ColorOps {
    fn new(e: &Edit) -> Self {
        let bands = (0..=360)
            .map(|h| {
                let h = h as f32;
                let mut o = [0.0; 3];
                for i in 0..8 {
                    let (a, mut b) = (BAND_HUES[i], BAND_HUES[(i + 1) % 8]);
                    if b < a {
                        b += 360.0;
                    }
                    let x = if h < a { h + 360.0 } else { h };
                    if x >= a && x < b {
                        let t = smooth(a, b, x);
                        let (p, q) = (e.bands[i], e.bands[(i + 1) % 8]);
                        let mix = |u: f32, v: f32| (u + (v - u) * t) / 100.0;
                        o = [mix(p.hue, q.hue) * 35.0, mix(p.sat, q.sat), mix(p.lum, q.lum)];
                    }
                }
                o
            })
            .collect();
        ColorOps {
            active: e.vibrance != 0.0
                || e.tone.saturation != 0.0
                || e.bands != [Band::default(); 8]
                || e.grading.iter().any(|g| g.amount != 0.0)
                || e.masks.iter().any(|m| m.is_active() && m.tone.saturation != 0.0),
            bands: (e.bands != [Band::default(); 8]).then_some(bands),
            grade: e.grading.iter().any(|g| g.amount != 0.0).then(|| e.grading.map(|g| {
                let (s, c) = g.hue.to_radians().sin_cos();
                [c * g.amount / 100.0 * 0.1, s * g.amount / 100.0 * 0.1]
            })),
            vibrance: e.vibrance / 100.0,
        }
    }

    /// `c`: linear sRGB in [0,1]; `saturation` from -1 to 1.
    #[inline(always)]
    fn apply(&self, c: V3, saturation: f32) -> V3 {
        let [mut l, mut a, mut b] = color::oklab(c);
        let ch = (a * a + b * b).sqrt();
        let vib = 1.0 + self.vibrance * (1.0 - smooth(0.03, 0.25, ch));
        let k = vib.max(0.0) * (1.0 + saturation).max(0.0);
        (a, b) = (a * k, b * k);
        if let Some(bands) = &self.bands
            && ch > 1e-5
        {
            let h = color::hue_degrees(a, b);
            let i = (h as usize).min(359);
            let f = h - i as f32;
            let band: V3 = std::array::from_fn(|k| bands[i][k] * (1.0 - f) + bands[i + 1][k] * f);
            let gate = smooth(0.005, 0.06, ch); // greys have no reliable hue
            let k = (1.0 + band[1] * gate).max(0.0);
            // Series for sine and cosine: the angle never exceeds 35 degrees.
            let t = (band[0] * gate).to_radians();
            let t2 = t * t;
            let s = t * (1.0 - t2 / 6.0 * (1.0 - t2 / 20.0));
            let c = 1.0 - t2 / 2.0 * (1.0 - t2 / 12.0 * (1.0 - t2 / 30.0));
            (a, b) = ((a * c - b * s) * k, (a * s + b * c) * k);
            l *= 1.0 + band[2] * 0.35 * gate;
        }
        if let Some(grade) = &self.grade {
            let ws = 1.0 - smooth(0.1, 0.55, l);
            let wh = smooth(0.5, 0.95, l);
            let w = [ws, (1.0 - ws - wh).max(0.0), wh];
            let fade = smooth(0.0, 0.1, l) * (1.0 - smooth(0.95, 1.0, l) * 0.7);
            for (g, w) in grade.iter().zip(w) {
                a += g[0] * w * fade;
                b += g[1] * w * fade;
            }
        }
        // Out of gamut: move towards the grey of same lightness rather than clipping.
        l = l.clamp(0.0, 1.0);
        let grey = l * l * l;
        let c = color::oklab_inv([l, a, b]);
        let k = c.iter().fold(1.0f32, |k, &v| {
            if v < 0.0 {
                k.min(grey / (grey - v))
            } else if v > 1.0 {
                k.min((1.0 - grey) / (v - grey))
            } else {
                k
            }
        });
        c.map(|v| grey + (v - grey) * k)
    }
}

/// Settings brought from -100..100 to -1..1.
fn unit(t: &Tone) -> Tone {
    let mut u = Tone::default();
    u.add_scaled(t, 0.01);
    u
}

/// Effective settings at a point: those of the image plus those of the masks (unit scale).
#[inline(always)]
fn tone_at(base: &Tone, masks: &[Tone], planes: &[Vec<f32>], n: usize) -> Tone {
    let mut t = *base;
    for (m, p) in masks.iter().zip(planes) {
        if p[n] > 0.0 {
            t.add_scaled(m, p[n]);
        }
    }
    if !masks.is_empty() {
        // Beyond 1, these settings could invert tones.
        for v in [&mut t.highlights, &mut t.shadows, &mut t.whites, &mut t.blacks, &mut t.contrast] {
            *v = v.clamp(-1.0, 1.0);
        }
    }
    t
}

/// Everything a render needs that does not depend on the pixel, shared by the CPU and GPU engines.
pub(crate) struct Plan<'a> {
    pub grid: Grid,
    /// Source pixels per working pixel.
    pub step: f32,
    pub lens: LensOps,
    pub noise: Option<denoise::Params>,
    pub develop: Develop,
    /// Enabled masks, and their settings brought to -1..1.
    pub masks: Vec<&'a Mask>,
    pub tones: Vec<Tone>,
    /// The masks change exposure or white balance.
    pub local: bool,
    pub tone: Tone,
    pub base: Option<Guided>,
    pub tex: Option<Guided>,
    /// Blur radius and strength of the sharpening.
    pub sharpen: Option<(usize, f32)>,
    pub look: Vec<f32>,
    /// Curves and encoding merged into one table per channel, read at the square root of the linear
    /// value. The output is encoded, or linear again when color settings follow.
    pub curves: [Vec<f32>; 3],
    pub enc: Vec<f32>,
    pub ops: ColorOps,
    /// Some output points may lie outside the image: they are black.
    pub holes: bool,
}

impl<'a> Plan<'a> {
    pub fn new(src: &Source, e: &'a Edit, view: &View) -> Self {
        let full = src.size();
        let long = full.0.max(full.1) as f32;
        let step = view.w / view.out_w as f32;
        let px = |frac: f32| ((frac * long / step).round() as usize).max(1);

        let masks: Vec<&Mask> = e.masks.iter().filter(|m| m.is_active()).collect();
        let any = |f: fn(&Tone) -> bool| f(&e.tone) || masks.iter().any(|m| f(&m.tone));
        let need_base = any(|t| t.highlights != 0.0 || t.shadows != 0.0 || t.clarity != 0.0);
        let base = need_base.then(|| Guided::new(px(R_BASE), 0.35));
        let tex = any(|t| t.texture != 0.0).then(|| Guided::new(px(R_TEXTURE), 0.6));
        // Sharpening acts on one source pixel, or on one pixel of the reduced preview.
        let strength = e.sharpen / 100.0 * 1.5 / step.max(1.0);
        let sharpen = (strength > 0.01).then(|| (((1.0 / step).round() as usize).max(1), strength));

        let (gains, matrix) = src.color.transform(e.wb);
        let shot = src.color.transform(WhiteBalance::AsShot).0;
        let noise = denoise::Params::new(&src.noise, shot, step, e.noise_luma, e.noise_color);

        // Margin around the area, so that filters see the same neighbors as on the whole image.
        let blur = [base.map(|f| f.pad()), tex.map(|f| f.pad()), sharpen.map(|s| s.0)];
        let blur = blur.into_iter().flatten().max().unwrap_or(0);
        // Multiple of 16, like the export strips: keeps the guided filter's reduction in phase.
        let pad = (blur + noise.map_or(0, |n| n.pad())).next_multiple_of(16);

        let enc: Vec<f32> = (0..LUT_N).map(|i| color::srgb_encode((i as f32 / (LUT_N - 1) as f32).powi(2))).collect();
        let ops = ColorOps::new(e);
        let cv = &e.curves;
        let all = (!cv.rgb.is_identity()).then(|| cv.rgb.lut(LUT_N));
        let curves = [&cv.r, &cv.g, &cv.b].map(|c| {
            let c = (!c.is_identity()).then(|| c.lut(LUT_N));
            let curve = |v: f32| {
                let v = all.as_ref().map_or(v, |t| lut(t, v));
                let v = c.as_ref().map_or(v, |t| lut(t, v));
                if ops.active { color::srgb_decode(v) } else { v }
            };
            enc.iter().map(|&v| curve(v)).collect::<Vec<f32>>()
        });
        Plan {
            grid: Grid::new(&Frame::new(full, &e.geometry), view, pad),
            step,
            lens: LensOps::new(src.lens.as_ref(), &e.lens, full),
            noise,
            develop: Develop { gains, matrix, exposure: e.tone.exposure.exp2() },
            tones: masks.iter().map(|m| unit(&m.tone)).collect(),
            local: masks.iter().any(|m| m.tone.exposure != 0.0 || m.temp != 0.0 || m.tint != 0.0),
            masks,
            tone: unit(&e.tone),
            base,
            tex,
            sharpen,
            look: look_lut(e.look),
            curves,
            enc,
            ops,
            holes: e.geometry.angle != 0.0,
        }
    }
}

/// Renders `view` as encoded sRGB, values in [0,1]. `overlay` tints the given mask in red.
/// Points outside the image (empty corners after straightening) are black.
pub fn render(src: &Source, e: &Edit, view: View, cache: &mut BrushCache, overlay: Option<usize>) -> Vec<V3> {
    let plan = Plan::new(src, e, &view);
    let Plan { grid: g, lens, develop, masks, tones, tone, ops, enc, .. } = &plan;
    let planes: Vec<Vec<f32>> = masks.iter().map(|m| mask_plane(m, g, cache)).collect();
    let over = overlay.and_then(|i| e.masks.get(i)).filter(|m| !m.shapes().any(Shape::is_pending)).map(|m| mask_plane(m, g, cache));

    // 1. Sampling. 2. Noise.
    let pool = &mut cache.pool;
    let mut rgb = pool.color(g.w * g.h);
    sample(src, g, lens, plan.step, &mut rgb);
    if let Some(p) = &plan.noise {
        denoise::apply(&mut rgb, g.w, g.h, p, pool);
    }

    // 3. Sensor → linear working space: vignetting, white balance, exposure, local balance.
    let grey = GREY_EV.exp2();
    let mut lum = pool.plane(g.w * g.h);
    rgb.par_chunks_mut(g.w).zip(lum.par_chunks_mut(g.w)).enumerate().for_each(|(j, (row, ls))| {
        for (i, (p, l)) in row.iter_mut().zip(ls).enumerate() {
            let gain = if lens.gain.is_some() { lens.gain_at(g.to_image(i, j)) } else { 1.0 };
            let mut c = develop.apply(*p, gain);
            if plan.local {
                let (mut ev, mut te, mut ti) = (0.0, 0.0, 0.0);
                for (m, pl) in masks.iter().zip(&planes) {
                    let w = pl[j * g.w + i];
                    ev += m.tone.exposure * w;
                    te += m.temp / 100.0 * w;
                    ti += m.tint / 100.0 * w;
                }
                c = [
                    c[0] * (ev + 0.5 * te + 0.15 * ti).exp2(),
                    c[1] * (ev - 0.35 * ti).exp2(),
                    c[2] * (ev - 0.7 * te + 0.15 * ti).exp2(),
                ];
            }
            let w = color::WORK_LUMA;
            let y = (c[0] * w[0] + c[1] * w[1] + c[2] * w[2]).max(0.0);
            *l = ((y + 1.5e-4) / grey).log2();
            *p = c;
        }
    });

    // 4. Smoothed versions of the luminance (in EV around middle grey).
    let base = plan.base.map(|f| f.apply(&lum, g.w, g.h, pool));
    let tex = plan.tex.map(|f| f.apply(&lum, g.w, g.h, pool));
    let fine = plan.sharpen.map(|(r, k)| (box_blur(&lum, g.w, g.h, r, pool), k));

    // 5. Tone, curves, colors.
    let contrast = (tone.contrast * 0.7).exp2();
    let to_srgb: M3 = color::work_to_srgb();

    let mut out = vec![[0.0f32; 3]; view.out_w * view.out_h];
    out.par_chunks_mut(view.out_w).enumerate().for_each(|(j, row)| {
        for (i, o) in row.iter_mut().enumerate() {
            if plan.holes && !g.contains(g.to_image(i + g.pad, j + g.pad)) {
                continue;
            }
            let n = (j + g.pad) * g.w + i + g.pad;
            let t = tone_at(tone, tones, &planes, n);
            let l0 = lum[n];
            let mut l = l0;
            if let Some(b) = &base {
                let b = b[n];
                l += t.shadows * 1.8 * (1.0 - smooth(-4.5, 0.5, b));
                l += t.highlights * 1.5 * smooth(-0.5, 3.5, b);
                l += t.clarity * 0.8 * (l0 - b) * (1.0 - smooth(1.5, 4.0, b.abs()) * 0.6);
            }
            // Wide enough to reach the tones seen on screen: the look alone already makes the ends
            // of the range white or black. Added to highlights and shadows, the slope stays positive.
            l += t.whites * 1.4 * smooth(-0.5, 4.5, l0);
            l += t.blacks * 1.6 * (1.0 - smooth(-5.5, 0.0, l0));
            if let Some(x) = &tex {
                l += t.texture * 1.2 * (l0 - x[n]).clamp(-1.0, 1.0);
            }
            if let Some((f, sharpen)) = &fine {
                // Less sharpening in deep shadows, where there is only noise.
                l += sharpen * (l0 - f[n]).clamp(-0.6, 0.6) * smooth(-7.0, -3.5, l0);
            }
            l *= if t.contrast == tone.contrast { contrast } else { (t.contrast * 0.7).exp2() };
            let k = (l - l0).exp2();
            let c = rgb[n].map(|v| {
                let x = v.max(0.0) * k;
                lut(&plan.look, x / (x + grey))
            });
            let c = color::apply(&to_srgb, c);
            let mut c: V3 = std::array::from_fn(|i| lut(&plan.curves[i], c[i].max(0.0).sqrt()));
            if ops.active {
                c = ops.apply(c, t.saturation).map(|v| lut(enc, v.max(0.0).sqrt()));
            }
            if let Some(m) = &over {
                let a = m[n] * 0.55;
                c = [c[0] + (0.95 - c[0]) * a, c[1] * (1.0 - a), c[2] * (1.0 - a)];
            }
            *o = c;
        }
    });
    pool.give_color(rgb);
    planes.into_iter().chain([over, base, tex, fine.map(|f| f.0)].into_iter().flatten()).chain([lum]).for_each(|v| pool.give(v));
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::color::CameraColor;
    use crate::export::render_full;
    use crate::lens::LensProfile;

    /// Actual A7 IV profile in daylight.
    fn sony() -> CameraColor {
        CameraColor {
            matrices: vec![(6504.0, [[0.7374, -0.2389, -0.0551], [-0.5435, 1.3162, 0.2519], [-0.1006, 0.1795, 0.6552]])],
            neutral: [0.407, 1.0, 0.619],
        }
    }

    /// Image whose pixels are `f(x, y)`, in already balanced color (1 = green saturation).
    fn source(w: usize, h: usize, f: impl Fn(usize, usize) -> V3) -> Source {
        let c = sony();
        let px = (0..w * h)
            .map(|i| {
                let v = f(i % w, i / w);
                std::array::from_fn(|k| (v[k] * c.neutral[k] * 65535.0).round().clamp(0.0, 65535.0) as u16)
            })
            .collect();
        Source::from_pixels(w, h, px, c)
    }

    pub fn scene(w: usize, h: usize) -> Source {
        let mut s = source(w, h, |x, y| {
            let hash = ((x * 73856093) ^ (y * 19349663)) % 1009;
            let k = if (x / 37 + y / 53) % 2 == 0 { 0.35 } else { 0.02 };
            let k = k * (0.8 + 0.4 * hash as f32 / 1009.0);
            [k * (0.5 + x as f32 / w as f32), k, k * (1.4 - y as f32 / h as f32)]
        });
        s.lens = LensProfile::sony(
            257,
            &[4, 0, 2000, 6000, 11000],
            &[4, -800, -200, 0, -700],
            &[4, 0, 80, 200, 400],
        );
        s
    }

    fn full(s: &Source, e: &Edit) -> Vec<V3> {
        render(s, e, View::full(s, e, usize::MAX), &mut BrushCache::default(), None)
    }

    pub fn with(f: impl FnOnce(&mut Edit)) -> Edit {
        let mut e = Edit::default();
        f(&mut e);
        e
    }

    pub fn everything() -> Edit {
        let mask = |shape, exposure| Mask {
            tone: Tone { exposure, clarity: 30.0, texture: 20.0, ..Default::default() },
            temp: 20.0,
            ..Mask::new("m", shape)
        };
        let stroke = |erase, radius| Stroke {
            points: vec![[0.2, 0.2], [0.7, 0.6], [0.4, 0.9]],
            radius,
            hardness: 0.4,
            flow: 0.8,
            erase,
        };
        with(|e| {
            e.tone = Tone {
                exposure: 0.4,
                contrast: 20.0,
                highlights: -50.0,
                shadows: 60.0,
                whites: 10.0,
                blacks: -20.0,
                texture: 40.0,
                clarity: 30.0,
                saturation: 10.0,
            };
            (e.vibrance, e.sharpen, e.noise_luma, e.noise_color) = (30.0, 50.0, 40.0, 60.0);
            e.bands[3].hue = 20.0;
            e.grading[0] = Grade { hue: 220.0, amount: 20.0 };
            e.curves.rgb = Curve(vec![[0.0, 0.05], [0.5, 0.55], [1.0, 1.0]]);
            e.masks = vec![
                mask(Shape::Radial { center: [0.4, 0.5], radius: [0.3, 0.2], angle: 30.0, feather: 0.5 }, 1.0),
                mask(Shape::Linear { from: [0.5, 0.1], to: [0.5, 0.8] }, -0.7),
                mask(Shape::Brush { strokes: vec![stroke(false, 0.05), stroke(true, 0.02)] }, 0.8),
            ];
        })
    }

    #[test]
    fn strips_match_single_render() {
        let s = scene(420, 2300);
        let geometry = Geometry { turns: 2, angle: 6.0, crop: [0.1, 0.05, 0.9, 0.97] };
        for e in [Edit::default(), everything(), Edit { geometry, ..everything() }] {
            let one = full(&s, &e);
            let strips = render_full(&s, &e);
            assert_eq!(one.len(), strips.len());
            for (i, (a, b)) in one.iter().zip(&strips).enumerate() {
                for c in 0..3 {
                    assert!((a[c] * 65535.0 - b[c] as f32).abs() <= 0.51, "pixel {i}: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn crop_does_not_change_pixels() {
        let s = scene(300, 200);
        let e = everything();
        let mut cut = e.clone();
        cut.geometry.crop = [0.1, 0.25, 0.7, 0.9];
        assert_eq!(output_size(&s, &cut), (180, 130));
        let (a, b) = (full(&s, &e), full(&s, &cut));
        for y in 0..130 {
            for x in 0..180 {
                let (p, q) = (a[(y + 50) * 300 + x + 30], b[y * 180 + x]);
                assert!((0..3).all(|c| (p[c] - q[c]).abs() < 1e-4), "{x},{y}: {p:?} {q:?}");
            }
        }
    }

    #[test]
    fn geometry_round_trip() {
        for turns in 0..4 {
            for angle in [0.0, -12.5, 45.0] {
                let g = Geometry { turns, angle, crop: [0.1, 0.2, 0.8, 0.95] };
                let f = Frame::new((7008, 4672), &g);
                for p in [[0.0, 0.0], [1000.5, 200.25], [f.size.0 as f32, f.size.1 as f32]] {
                    let q = f.from_mask(f.to_mask(p));
                    assert!((p[0] - q[0]).abs() < 0.02 && (p[1] - q[1]).abs() < 0.02, "{g:?} {p:?} {q:?}");
                }
            }
        }
    }

    #[test]
    fn rotation_directions() {
        let frame = |turns, angle| Frame::new((300, 200), &Geometry { turns, angle, ..Default::default() });
        let close = |a: [f32; 2], b: [f32; 2]| assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 0.01, "{a:?} {b:?}");
        // Top left corner of the image after one, two then three clockwise quarter turns.
        assert_eq!(frame(1, 0.0).size, (200, 300));
        close(frame(1, 0.0).from_mask([0.0, 0.0]), [200.0, 0.0]);
        close(frame(2, 0.0).from_mask([0.0, 0.0]), [300.0, 200.0]);
        close(frame(3, 0.0).from_mask([0.0, 0.0]), [0.0, 300.0]);
        // A positive straightening turns clockwise: the middle of the right edge goes down.
        let p = frame(0, 10.0).from_mask([1.0, 0.5]);
        assert!(p[1] > 120.0, "{p:?}");
        // The inscribed crop stays within the image.
        for (turns, angle) in [(0, 8.0), (1, -20.0), (0, 45.0)] {
            let crop = inscribed_crop((300, 200), turns, angle);
            let f = Frame::new((300, 200), &Geometry { turns, angle, crop });
            let (w, h) = (f.size.0 as f32, f.size.1 as f32);
            for p in [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]] {
                let m = f.to_mask(p);
                assert!(m.iter().all(|v| (-0.01..=1.01).contains(v)), "{turns} {angle} {m:?}");
            }
        }
    }

    /// Every kind of shape, added and taken away.
    pub fn composed() -> Mask {
        let px: Vec<f32> = (0..90 * 60).map(|i| if (i % 90) < 50 { 1.0 } else { 0.25 }).collect();
        let stroke = |erase, y: f32| Stroke { points: vec![[0.1, y], [0.9, y + 0.1]], radius: 0.08, hardness: 0.4, flow: 0.7, erase };
        let add = |shape| Part { shape, subtract: false };
        let cut = |shape| Part { shape, subtract: true };
        let mut m = Mask::new("composed", Shape::Auto { target: Area::Sky, coverage: Coverage::new(90, 60, &px) });
        m.parts = vec![
            add(Shape::Radial { center: [0.7, 0.4], radius: [0.2, 0.1], angle: 20.0, feather: 0.5 }),
            cut(Shape::Linear { from: [0.5, 0.0], to: [0.5, 0.6] }),
            add(Shape::Brush { strokes: vec![stroke(false, 0.5), stroke(true, 0.45), stroke(false, 0.3)] }),
            cut(Shape::Brush { strokes: vec![stroke(false, 0.7), stroke(true, 0.75)] }),
            add(m.shape.clone()),
        ];
        m.tone.exposure = 1.0;
        m
    }

    fn plane(m: &Mask, size: (usize, usize)) -> Vec<f32> {
        let s = source(size.0, size.1, |_, _| [0.1; 3]);
        let v = View::full(&s, &Edit::default(), usize::MAX);
        mask_plane(m, &Grid::new(&Frame::new(size, &Geometry::default()), &v, 0), &mut BrushCache::default())
    }

    #[test]
    fn shapes_are_added_and_taken_away() {
        // Covers the left half.
        let half: Vec<f32> = (0..200 * 100).map(|i| if i % 200 < 100 { 1.0 } else { 0.0 }).collect();
        let mut m = Mask::new("m", Shape::Auto { target: Area::Subject, coverage: Coverage::new(200, 100, &half) });
        let at = |m: &Mask, x: usize| plane(m, (200, 100))[50 * 200 + x];
        assert!(at(&m, 30) > 0.99 && at(&m, 170) < 0.01);
        let dab = |x: f32, erase| Stroke { points: vec![[x, 0.5]], radius: 0.1, hardness: 0.9, flow: 1.0, erase };
        // One brush extends the area and corrects it.
        m.parts = vec![Part { shape: Shape::Brush { strokes: vec![dab(0.85, false), dab(0.15, true)] }, subtract: false }];
        assert!(at(&m, 30) < 0.01 && at(&m, 170) > 0.99 && at(&m, 80) > 0.99);
        // Taken away, what it erases comes back.
        m.parts = vec![Part { shape: Shape::Brush { strokes: vec![dab(0.15, false), dab(0.4, false), dab(0.4, true)] }, subtract: true }];
        assert!(at(&m, 30) < 0.01 && at(&m, 80) > 0.99);
        m.invert = true;
        assert!(at(&m, 30) > 0.99 && at(&m, 170) > 0.99 && at(&m, 80) < 0.01);
    }

    #[test]
    fn a_mask_without_its_area_does_nothing() {
        let s = scene(120, 80);
        let mut m = Mask::new("m", Shape::Auto { target: Area::Sky, coverage: Coverage::default() });
        (m.tone.exposure, m.invert) = (2.0, true);
        assert_eq!(full(&s, &with(|e| e.masks.push(m.clone()))), full(&s, &Edit::default()));
        // Nor as a part of another one.
        let mut other = Mask::new("o", Shape::Linear { from: [0.0, 0.0], to: [1.0, 1.0] });
        other.tone.exposure = 1.0;
        other.parts.push(Part { shape: m.shape, subtract: true });
        assert_eq!(full(&s, &with(|e| e.masks.push(other))), full(&s, &Edit::default()));
    }

    #[test]
    fn masks_follow_the_subject() {
        let s = source(300, 200, |_, _| [0.05; 3]);
        let shape = Shape::Radial { center: [0.25, 0.3], radius: [0.05, 0.05], angle: 0.0, feather: 0.2 };
        for g in [
            Geometry::default(),
            Geometry { turns: 1, angle: 5.0, crop: [0.1, 0.1, 1.0, 0.9] },
            Geometry { turns: 3, angle: -9.0, crop: [0.0, 0.2, 0.9, 1.0] },
        ] {
            let mut e = with(|e| e.geometry = g);
            let mut m = Mask::new("m", shape.clone());
            m.tone.exposure = 2.0;
            e.masks.push(m);
            let f = Frame::new(s.size(), &g);
            let px = full(&s, &e);
            let c = f.from_mask([0.25, 0.3]).map(|v| v as usize);
            let at = |x: usize, y: usize| px[y * f.size.0 + x][1];
            assert!(at(c[0], c[1]) > at(c[0] + 25, c[1]) + 0.2, "{g:?}");
            assert_eq!(f.to_mask(f.from_mask([0.25, 0.3])).map(|v| (v * 1000.0).round()), [250.0, 300.0]);
        }
    }

    #[test]
    fn neutral_edit() {
        let s = source(64, 8, |x, _| [x as f32 / 64.0; 3]);
        // Linear: the sensor value, sRGB encoded, without color cast.
        let px = full(&s, &with(|e| e.look = Look::Linear));
        for (x, p) in px.iter().take(64).enumerate() {
            let want = color::srgb_encode(x as f32 / 64.0);
            assert!(p.iter().all(|v| (v - want).abs() < 0.003), "{x}: {p:?} instead of {want}");
        }
        // Every look goes through the same middle grey, and from black to white.
        for look in [Look::Camera, Look::Neutral] {
            let t = look_lut(look);
            let at = |ev: f32| lut(&t, ev.exp2() / (ev.exp2() + GREY_EV.exp2()));
            assert!((color::srgb_encode(at(GREY_EV)) - 0.46).abs() < 0.03, "{look:?} {}", at(GREY_EV));
            assert!(at(-13.0) < 1e-3 && at(0.0) > 0.97, "{look:?} {} {}", at(-13.0), at(0.0));
            assert!(t.windows(2).all(|w| w[1] >= w[0]), "{look:?}");
        }
        // Explicit but neutral settings change nothing.
        let e = with(|e| e.curves.r = Curve(vec![[0.0, 0.0], [0.4, 0.4], [1.0, 1.0]]));
        assert_eq!(full(&s, &e), full(&s, &Edit::default()));
    }

    #[test]
    fn white_balance_picker() {
        let tint = [0.13, 0.1, 0.06];
        let mut s = source(200, 160, |_, _| tint);
        s.lens = scene(200, 160).lens;
        let geometry = Geometry { turns: 1, angle: 4.0, crop: [0.1, 0.1, 0.9, 0.9] };
        let mut e = Edit { geometry, look: Look::Linear, ..Default::default() };
        let (temp, tint) = white_balance_at(&s, &e, [60.0, 70.0]).unwrap();
        e.wb = WhiteBalance::Custom { temp, tint };
        let p = full(&s, &e)[5000];
        assert!((p[0] - p[1]).abs() < 0.004 && (p[2] - p[1]).abs() < 0.004, "{temp} {tint} {p:?}");
        assert!(white_balance_at(&s, &e, [-500.0, 3.0]).is_none());
        let white = source(100, 100, |_, _| [3.0; 3]);
        assert!(white_balance_at(&white, &Edit::default(), [50.0, 50.0]).is_none(), "clipped area");
    }

    #[test]
    fn slider_directions() {
        // Grey ramp, in EV relative to saturation.
        let s = source(120, 4, |x, _| [(x as f32 / 10.0 - 12.0).exp2(); 3]);
        let base = full(&s, &Edit::default());
        let run = |f: fn(&mut Edit)| full(&s, &with(f));
        let (dark, mid, light) = (60, 83, 108);
        let up = |e: &[V3], i: usize| e[i][1] - base[i][1];
        assert!(up(&run(|e| e.tone.exposure = 1.0), mid) > 0.1);
        let c = run(|e| e.tone.contrast = 50.0);
        assert!(up(&c, dark) < -0.01 && up(&c, light) > 0.01 && up(&c, mid).abs() < 0.03);
        let c = run(|e| e.tone.shadows = 80.0);
        assert!(up(&c, dark) > 0.05 && up(&c, light).abs() < 0.01);
        let c = run(|e| e.tone.highlights = -80.0);
        assert!(up(&c, light) < -0.05 && up(&c, dark).abs() < 0.01);
        assert!(up(&run(|e| e.tone.whites = 80.0), light) > 0.01);
        assert!(up(&run(|e| e.tone.blacks = -80.0), 45) < -0.005);
        // White balance: warm = more red, positive tint = magenta.
        let (t, i) = s.color.as_shot();
        let wb = |temp, tint| full(&s, &with(|e| e.wb = WhiteBalance::Custom { temp, tint }))[mid];
        let warm = wb(t + 1500.0, i);
        assert!(warm[0] > warm[1] + 0.02 && warm[2] < warm[1] - 0.02, "{warm:?}");
        let magenta = wb(t, i + 40.0);
        assert!(magenta[0] > magenta[1] + 0.02 && magenta[2] > magenta[1] + 0.02, "{magenta:?}");
        let same = wb(t, i);
        assert!((0..3).all(|c| (same[c] - base[mid][c]).abs() < 0.004), "{same:?} {:?}", base[mid]);
        // Same directions inside a mask.
        let mut m = Mask::new("m", Shape::Radial { center: [0.5, 0.5], radius: [2.0, 2.0], angle: 0.0, feather: 0.1 });
        (m.temp, m.tint) = (0.0, 50.0);
        let p = full(&s, &with(|e| e.masks.push(m.clone())))[mid];
        assert!(p[0] > p[1] + 0.02 && p[2] > p[1] + 0.02, "{p:?}");
        (m.temp, m.tint) = (50.0, 0.0);
        let p = full(&s, &with(|e| e.masks.push(m)))[mid];
        assert!(p[0] > p[1] && p[2] < p[1], "{p:?}");
    }

    #[test]
    fn whites_and_blacks_act_on_visible_tones() {
        // Grey ramp, in EV around middle grey.
        let s = source(120, 4, |x, _| [(x as f32 / 10.0 - 12.0).exp2(); 3]);
        let at = |ev: f32| ((ev + GREY_EV + 12.0) * 10.0).round() as usize;
        let base = full(&s, &Edit::default());
        // Levels out of 255 gained at each tone.
        let gain = |f: &dyn Fn(&mut Edit, f32), v: f32, ev: f32| {
            let mut e = Edit::default();
            f(&mut e, v);
            (full(&s, &e)[at(ev)][1] - base[at(ev)][1]) * 255.0
        };
        let whites = |e: &mut Edit, v: f32| e.tone.whites = v;
        let blacks = |e: &mut Edit, v: f32| e.tone.blacks = v;
        // Light greys, then dark greys: neither is at the end of the range on screen.
        assert!((170.0..225.0).contains(&(base[at(1.5)][1] * 255.0)) && (25.0..60.0).contains(&(base[at(-2.0)][1] * 255.0)));
        for sign in [1.0, -1.0] {
            let v = 100.0 * sign;
            assert!(gain(&whites, v, 1.5) * sign > 12.0, "whites {v}: {}", gain(&whites, v, 1.5));
            assert!(gain(&blacks, v, -2.0) * sign > 6.0, "blacks {v}: {}", gain(&blacks, v, -2.0));
            // Middle grey hardly moves, and each one leaves the other end alone.
            assert!(gain(&whites, v, 0.0).abs() < 5.0 && gain(&blacks, v, 0.0).abs() < 2.0, "middle grey, {v}");
            assert!(gain(&whites, v, -2.0).abs() < 0.5 && gain(&blacks, v, 1.5).abs() < 0.5, "other end, {v}");
        }
    }

    #[test]
    fn never_inverts_tones() {
        // Large flat areas: the smoothed version follows the ramp, which is the worst case.
        let s = source(1300, 8, |x, _| [(x as f32 / 100.0 - 12.0).exp2(); 3]);
        for look in [Look::Camera, Look::Neutral, Look::Linear] {
            for bits in 0..32 {
                let v = |b: i32| if bits >> b & 1 == 1 { 100.0 } else { -100.0 };
                let e = with(|e| {
                    e.look = look;
                    let t = &mut e.tone;
                    (t.shadows, t.highlights, t.whites, t.blacks, t.contrast) = (v(0), v(1), v(2), v(3), v(4));
                });
                let px = full(&s, &e);
                // Brightness: RAW quantization moves each channel separately.
                let y = |x: usize| 0.25 * px[x][0] + 0.65 * px[x][1] + 0.1 * px[x][2];
                for x in 101..1300 {
                    assert!(y(x) >= y(x - 1) - 0.001, "{look:?} {:?} at {x}: {} then {}", e.tone, y(x - 1), y(x));
                }
            }
        }
    }

    #[test]
    fn clipped_highlights() {
        // Neutral ramp up to three times saturation: no color cast, no dip.
        let s = source(400, 4, |x, _| [x as f32 / 130.0; 3]);
        for ev in [0.0, -2.0] {
            let px = full(&s, &with(|e| e.tone.exposure = ev));
            for x in 1..400 {
                let p = px[x];
                assert!(p[1] >= px[x - 1][1] - 0.002, "dip at {x}");
                assert!((p[0] - p[1]).abs() < 0.012 && (p[2] - p[1]).abs() < 0.012, "color cast at {x}: {p:?}");
            }
        }
    }

    #[test]
    fn reduced_preview_is_consistent() {
        // A noisy flat area keeps its brightness and color whatever the reduction.
        let s = scene(1600, 1200);
        let e = everything();
        let mean = |long: usize| {
            let px = render(&s, &e, View::full(&s, &e, long), &mut BrushCache::default(), None);
            let n = px.len() as f32;
            px.iter().fold([0.0; 3], |a: V3, p| std::array::from_fn(|c| a[c] + p[c] / n))
        };
        let (a, b) = (mean(1600), mean(500));
        assert!((0..3).all(|c| (a[c] - b[c]).abs() < 0.02), "{a:?} {b:?}");
    }

    /// Real photo: `CN_ARW=file.ARW cargo test`. Without it, the test checks nothing.
    #[test]
    fn real_photo() {
        let Some(p) = std::env::var_os("CN_ARW") else { return };
        let s = crate::raw::load(p.as_ref()).unwrap();
        let (t, i) = s.color.as_shot();
        assert!((2000.0..12000.0).contains(&t) && i.abs() < 60.0, "{t} {i}");
        assert!(s.lens.is_some() && !s.info.lens.is_empty() && s.noise.gain > 0.0);
        let px = render(&s, &Edit::default(), View::full(&s, &Edit::default(), 1024), &mut BrushCache::default(), None);
        assert!(px.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
    }
}
