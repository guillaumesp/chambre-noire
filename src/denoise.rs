//! Noise reduction with "à trous" wavelets, luminance and color separated.
//!
//! Works on sensor values after a square root that makes noise uniform: a single threshold per
//! scale is enough, whatever the brightness.
use crate::color::V3;
use crate::scratch::Scratch;
use rayon::prelude::*;

pub const SCALES: usize = 5;

/// Sensor noise: variance = `gain` * signal + `floor` (signal from 0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Noise {
    pub gain: f32,
    pub floor: f32,
}

impl Default for Noise {
    fn default() -> Self {
        Noise { gain: 1e-4, floor: 0.0 }
    }
}

impl Noise {
    /// Estimates it on the flattest blocks of a `w` x `h` plane, read through `at(x, y)`.
    pub fn estimate(w: usize, h: usize, at: impl Fn(usize, usize) -> f32 + Sync) -> Noise {
        const B: usize = 16;
        let step = ((w * h) as f32 / (B * B) as f32 / 20000.0).sqrt().max(1.0) * B as f32;
        let (nx, ny) = ((w / B * B) as f32 / step, (h / B * B) as f32 / step);
        // Variance from a horizontal Laplacian: insensitive to gradients.
        let blocks: Vec<(f32, f32)> = (0..ny as usize)
            .into_par_iter()
            .flat_map_iter(|j| (0..nx as usize).map(move |i| ((i as f32 * step) as usize, (j as f32 * step) as usize)))
            .filter_map(|(x0, y0)| {
                let mut d = [0.0f32; B * (B - 2)];
                let (mut sum, mut top) = (0.0, 0.0f32);
                for y in 0..B {
                    let row: [f32; B] = std::array::from_fn(|x| at(x0 + x, y0 + y));
                    sum += row.iter().sum::<f32>();
                    top = row.iter().fold(top, |a, &v| a.max(v));
                    for x in 1..B - 1 {
                        d[y * (B - 2) + x - 1] = (row[x - 1] - 2.0 * row[x] + row[x + 1]).abs();
                    }
                }
                let mean = sum / (B * B) as f32;
                let n = d.len() / 2;
                let mad = *d.select_nth_unstable_by(n, f32::total_cmp).1 / 0.6745;
                (top < 0.95 && mean > 5e-4 && mad > 0.0).then_some((mean, mad * mad / 6.0))
            })
            .collect();
        let mut bins: Vec<Vec<(f32, f32)>> = vec![vec![]; 24];
        for b in blocks {
            bins[((-b.0.log2() * 2.0) as usize).min(23)].push(b);
        }
        // For each brightness level, the least textured blocks.
        let pts: Vec<(f32, f32)> = bins
            .iter_mut()
            .filter(|b| b.len() >= 20)
            .map(|b| {
                let n = b.len() / 10;
                *b.select_nth_unstable_by(n, |a, b| (a.1 / a.0).total_cmp(&(b.1 / b.0))).1
            })
            .collect();
        if pts.is_empty() {
            return Noise::default();
        }
        // `floor / gain` by sweep, `gain` by median: robust to textured levels.
        let fit = |offset: f32| {
            let mut g: Vec<f32> = pts.iter().map(|p| p.1 / (p.0 + offset)).collect();
            g.sort_by(f32::total_cmp);
            let gain = g[g.len() / 2];
            (g.iter().map(|v| (v / gain).ln().abs()).sum::<f32>(), Noise { gain, floor: gain * offset })
        };
        std::iter::once(0.0)
            .chain((0..=20).map(|i| (i as f32 * 0.5 - 15.0).exp2()))
            .map(fit)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or_else(Noise::default, |r| r.1)
    }
}

/// Noise standard deviation per scale, for unit noise before demosaicing. One row per reduction
/// (1, 1/2, 1/4), measured by simulation (test `noise_table`).
const LUMA: [[f32; SCALES]; 3] = [
    [0.551, 0.2146, 0.1031, 0.0512, 0.0261],
    [0.4086, 0.1172, 0.0526, 0.0263, 0.0128],
    [0.2421, 0.0608, 0.0271, 0.0129, 0.0063],
];
const CHROMA: [[f32; SCALES]; 3] = [
    [0.805, 0.4725, 0.2627, 0.1365, 0.0697],
    [0.792, 0.2937, 0.1401, 0.0701, 0.0353],
    [0.567, 0.159, 0.0721, 0.0354, 0.0179],
];

fn sigma(table: &[[f32; SCALES]; 3], step: f32, scale: usize) -> f32 {
    let s = step.max(1.0).log2();
    let (i, over) = ((s as usize).min(1), (s - 2.0).max(0.0));
    let t = (s - i as f32).min(1.0);
    (table[i][scale].ln() * (1.0 - t) + table[i + 1][scale].ln() * t).exp() * (-over).exp2()
}

/// Parameters ready for the per-pixel loop (and for a shader).
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub offset: f32,
    /// Square root of the as-shot white balance gains.
    pub weight: V3,
    /// Thresholds to the fourth power, per scale; 0 = plane left untouched.
    pub luma: [f32; SCALES],
    pub chroma: [f32; SCALES],
    /// Useful scales: a reduced preview has already lost the finest ones.
    pub scales: usize,
}

impl Params {
    /// `step`: source pixels per working pixel. `None` if both settings are zero.
    pub fn new(noise: &Noise, gains: V3, step: f32, luma: f32, color: f32) -> Option<Self> {
        if luma <= 0.0 && color <= 0.0 {
            return None;
        }
        let unit = 0.5 * noise.gain.max(1e-9).sqrt();
        let t = |table, k: f32| std::array::from_fn(|i| (sigma(table, step, i) * unit * k).powi(4));
        Some(Params {
            offset: noise.floor / noise.gain.max(1e-9) + 1e-6,
            weight: gains.map(f32::sqrt),
            luma: t(&LUMA, luma / 100.0 * 3.0),
            chroma: t(&CHROMA, color / 100.0 * 6.0),
            scales: SCALES - (step.max(1.0).log2() as usize).min(SCALES - 2),
        })
    }

    /// Margin needed around an area, in working pixels.
    pub fn pad(&self) -> usize {
        2 * ((1 << self.scales) - 1)
    }
}

/// B3 kernel [1 4 6 4 1] / 16, spaced by `d` pixels, from `src` to `out`.
fn smooth(src: &[f32], out: &mut [f32], tmp: &mut [f32], w: usize, h: usize, d: usize) {
    tmp.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
        let edge = |x: usize| {
            let at = |k: isize| s[(x as isize + k * d as isize).clamp(0, w as isize - 1) as usize];
            (at(-2) + at(2)) * 0.0625 + (at(-1) + at(1)) * 0.25 + s[x] * 0.375
        };
        let m = (2 * d).min(w);
        (0..m).chain(w.saturating_sub(2 * d).max(m)..w).for_each(|x| o[x] = edge(x));
        if w > 4 * d {
            let n = w - 4 * d;
            let (a, b, c, e, f) = (&s[..n], &s[d..][..n], &s[2 * d..][..n], &s[3 * d..][..n], &s[4 * d..][..n]);
            for (x, o) in o[2 * d..][..n].iter_mut().enumerate() {
                *o = (a[x] + f[x]) * 0.0625 + (b[x] + e[x]) * 0.25 + c[x] * 0.375;
            }
        }
    });
    let tmp = &*tmp;
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let row = |k: isize| {
            let y = (y as isize + k * d as isize).clamp(0, h as isize - 1) as usize;
            &tmp[y * w..][..w]
        };
        let (a, b, c, e, f) = (row(-2), row(-1), row(0), row(1), row(2));
        for (x, o) in o.iter_mut().enumerate() {
            *o = (a[x] + f[x]) * 0.0625 + (b[x] + e[x]) * 0.25 + c[x] * 0.375;
        }
    });
}

/// Attenuates details of the order of the noise and keeps sharp edges.
fn shrink(plane: &mut Vec<f32>, w: usize, h: usize, thresholds: &[f32], pool: &mut Scratch) {
    if thresholds[0] <= 0.0 {
        return;
    }
    let (mut low, mut tmp, mut acc) = (pool.plane(w * h), pool.plane(w * h), pool.plane(w * h));
    for (i, &t) in thresholds.iter().enumerate() {
        smooth(plane, &mut low, &mut tmp, w, h, 1 << i);
        acc.par_chunks_mut(w).zip(plane.par_chunks(w)).zip(low.par_chunks(w)).for_each(|((a, p), l)| {
            for ((a, p), l) in a.iter_mut().zip(p).zip(l) {
                let d = p - l;
                let d4 = (d * d) * (d * d);
                let before = if i == 0 { 0.0 } else { *a };
                *a = before + d * (d4 / (d4 + t));
            }
        });
        std::mem::swap(plane, &mut low);
    }
    plane.par_chunks_mut(w).zip(acc.par_chunks(w)).for_each(|(p, a)| p.iter_mut().zip(a).for_each(|(p, a)| *p += a));
    [low, tmp, acc].into_iter().for_each(|v| pool.give(v));
}

/// Luminance and two color differences, in the uniform-noise domain.
fn split(px: &[V3], w: usize, p: &Params, pool: &mut Scratch) -> [Vec<f32>; 3] {
    let [mut y, mut u, mut v] = [0; 3].map(|_| pool.plane(px.len()));
    let rows = y.par_chunks_mut(w).zip(u.par_chunks_mut(w)).zip(v.par_chunks_mut(w));
    rows.zip(px.par_chunks(w)).for_each(|(((y, u), v), px)| {
        for (((y, u), v), c) in y.iter_mut().zip(u).zip(v).zip(px) {
            let c: V3 = std::array::from_fn(|i| (c[i].max(0.0) + p.offset).sqrt() * p.weight[i]);
            (*y, *u, *v) = ((c[0] + 2.0 * c[1] + c[2]) * 0.25, c[0] - c[1], c[2] - c[1]);
        }
    });
    [y, u, v]
}

/// Processes an area of sensor values in place (0 to 1, before white balance).
pub fn apply(px: &mut [V3], w: usize, h: usize, p: &Params, pool: &mut Scratch) {
    let [mut y, mut u, mut v] = split(px, w, p, pool);
    shrink(&mut y, w, h, &p.luma[..p.scales], pool);
    shrink(&mut u, w, h, &p.chroma[..p.scales], pool);
    shrink(&mut v, w, h, &p.chroma[..p.scales], pool);
    px.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        let (y, u, v) = (&y[j * w..][..w], &u[j * w..][..w], &v[j * w..][..w]);
        for (i, c) in row.iter_mut().enumerate() {
            let g = y[i] - (u[i] + v[i]) * 0.25;
            let t = [g + u[i], g, g + v[i]];
            *c = std::array::from_fn(|k| ((t[k] / p.weight[k]).max(0.0).powi(2) - p.offset).max(0.0));
        }
    });
    [y, u, v].into_iter().for_each(|v| pool.give(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic Gaussian noise.
    pub fn gauss(n: usize, mut seed: u64) -> Vec<f32> {
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        (0..n).map(|_| (0..12).map(|_| next()).sum::<f32>() - 6.0).collect()
    }

    fn std(v: impl Iterator<Item = f32> + Clone) -> f32 {
        let n = v.clone().count() as f32;
        let m = v.clone().sum::<f32>() / n;
        (v.map(|x| (x - m).powi(2)).sum::<f32>() / n).sqrt()
    }

    /// Uniform noisy grey plane, demosaiced then reduced like a real photo.
    fn noisy(n: usize, mean: f32, noise: Noise) -> Vec<(usize, Vec<V3>)> {
        use rawler::{cfa::{CFA, PlaneColor}, imgop::{Point, Rect, Dim2, sensor::{Demosaic, bayer::ppg::PPGDemosaic}}, pixarray::PixF32};
        let g = gauss(n * n, 0x9e3779b97f4a7c15);
        let gains = [2.4, 1.0, 1.65];
        let cfa = CFA::new("RGGB");
        let s = (noise.gain * mean + noise.floor).sqrt();
        let px = (0..n * n).map(|i| (mean + g[i] * s) * gains[cfa.color_at(i / n, i % n)]).collect();
        let rgb = PPGDemosaic::new().demosaic(&PixF32::new_with(px, n, n), &cfa, &PlaneColor::default(), Rect::new(Point::zero(), Dim2::new(n, n)));
        let mut l: Vec<V3> = rgb.into_inner().iter().map(|c| std::array::from_fn(|i| c[i] / gains[i])).collect();
        let mut out = vec![(n, l.clone())];
        let mut n = n;
        for _ in 0..2 {
            let m = n / 2;
            l = (0..m * m)
                .map(|i| {
                    let (x, y) = (i % m * 2, i / m * 2);
                    std::array::from_fn(|c| (l[y * n + x][c] + l[y * n + x + 1][c] + l[(y + 1) * n + x][c] + l[(y + 1) * n + x + 1][c]) / 4.0)
                })
                .collect();
            n = m;
            out.push((n, l.clone()));
        }
        out
    }

    #[test]
    fn noise_table() {
        let noise = Noise { gain: 1e-4, floor: 0.0 };
        let p = Params::new(&noise, [2.4, 1.0, 1.65], 1.0, 1.0, 1.0).unwrap();
        for (k, (n, px)) in noisy(1024, 0.2, noise).into_iter().enumerate() {
            let [y, u, v] = split(&px, n, &p, &mut Scratch::default());
            let measure = |mut a: Vec<f32>| -> [f32; SCALES] {
                std::array::from_fn(|i| {
                    let (mut l, mut tmp) = (vec![0.0; n * n], vec![0.0; n * n]);
                    smooth(&a, &mut l, &mut tmp, n, n, 1 << i);
                    let s = std(a.iter().zip(&l).map(|(a, b)| a - b)) / (0.5 * noise.gain.sqrt());
                    a = l;
                    s
                })
            };
            let (y, u, v) = (measure(y), measure(u), measure(v));
            println!("reduction {k}: luma {y:.4?} red {u:.4?} blue {v:.4?}");
            if std::env::var_os("CN_TABLE").is_some() {
                continue; // only prints the values, to recompute the tables
            }
            for i in 0..SCALES {
                assert!((y[i] / LUMA[k][i] - 1.0).abs() < 0.1, "luma {k} {i}: {}", y[i]);
                let c = ((u[i] * u[i] + v[i] * v[i]) * 0.5).sqrt();
                assert!((c / CHROMA[k][i] - 1.0).abs() < 0.1, "color {k} {i}: {c}");
            }
        }
    }

    #[test]
    fn noise_estimation() {
        let (w, h) = (1536, 512);
        let truth = Noise { gain: 2e-4, floor: 2e-7 };
        let g = gauss(w * h, 42);
        let px: Vec<f32> = (0..w * h)
            .map(|i| {
                let m = 0.002 * 200f32.powf((i % w) as f32 / w as f32);
                m + g[i] * (truth.gain * m + truth.floor).sqrt()
            })
            .collect();
        let n = Noise::estimate(w, h, |x, y| px[y * w + x]);
        assert!((n.gain / truth.gain - 1.0).abs() < 0.25, "{n:?}");
    }

    #[test]
    fn reduces_noise_and_keeps_edges() {
        let noise = Noise { gain: 4e-4, floor: 0.0 };
        for (k, (n, px)) in noisy(512, 0.1, noise).into_iter().enumerate() {
            let p = Params::new(&noise, [2.4, 1.0, 1.65], (1 << k) as f32, 100.0, 100.0).unwrap();
            let mut q = px.clone();
            apply(&mut q, n, n, &p, &mut Scratch::default());
            for c in 0..3 {
                let (a, b) = (std(px.iter().map(|v| v[c])), std(q.iter().map(|v| v[c])));
                assert!(b < a * 0.35, "reduction {k}, channel {c}: {a} -> {b}");
            }
        }
        let n = 128;
        let edge: Vec<V3> = (0..n * n).map(|i| [if i % n < 64 { 0.02 } else { 0.3 }; 3]).collect();
        let mut q = edge.clone();
        apply(&mut q, n, n, &Params::new(&noise, [1.0; 3], 1.0, 100.0, 100.0).unwrap(), &mut Scratch::default());
        let worst = q.iter().zip(&edge).map(|(a, b)| (a[1] / b[1] - 1.0).abs()).fold(0.0, f32::max);
        assert!(worst < 0.07, "edge altered by {worst}");
    }
}
