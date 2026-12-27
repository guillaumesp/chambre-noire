//! Colorimetry: white balance, matrices, OKLab, sRGB gamma.
pub type M3 = [[f32; 3]; 3];
pub type V3 = [f32; 3];

pub const XYZ_TO_SRGB: M3 = [
    [3.2404542, -1.5371385, -0.4985314],
    [-0.969266, 1.8760108, 0.041556],
    [0.0556434, -0.2040259, 1.0572252],
];
/// Working space: linear Rec.2020, D65.
pub const XYZ_TO_WORK: M3 = [
    [1.7166512, -0.3556708, -0.2533663],
    [-0.6666844, 1.6164812, 0.0157685],
    [0.0176399, -0.0427706, 0.9421031],
];
/// Luminance in the working space.
pub const WORK_LUMA: V3 = [0.2627, 0.678, 0.0593];
const D65: V3 = [0.95047, 1.0, 1.08883];

pub fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

#[inline(always)]
pub fn apply(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub fn invert(m: &M3) -> M3 {
    let c = |a: usize, b: usize, c: usize, d: usize| m[a][b] * m[c][d] - m[a][d] * m[c][b];
    let det = m[0][0] * c(1, 1, 2, 2) - m[0][1] * c(1, 0, 2, 2) + m[0][2] * c(1, 0, 2, 1);
    let s = 1.0 / det;
    [
        [c(1, 1, 2, 2) * s, -c(0, 1, 2, 2) * s, c(0, 1, 1, 2) * s],
        [-c(1, 0, 2, 2) * s, c(0, 0, 2, 2) * s, -c(0, 0, 1, 2) * s],
        [c(1, 0, 2, 1) * s, -c(0, 0, 2, 1) * s, c(0, 0, 1, 1) * s],
    ]
}

/// Cube root of a positive number: estimate from the exponent, then two Halley steps.
#[inline(always)]
fn cbrt(x: f32) -> f32 {
    let y = f32::from_bits(x.to_bits() / 3 + 0x2a51_37a0);
    let step = |y: f32| {
        let c = y * y * y;
        y * (c + 2.0 * x) / (2.0 * c + x + 1e-30)
    };
    if x < 1e-12 { 0.0 } else { step(step(y)) }
}

/// Angle of (a, b) in degrees, 0..360, accurate to 0.02°.
#[inline(always)]
pub fn hue_degrees(a: f32, b: f32) -> f32 {
    let (x, y) = (a.abs(), b.abs());
    let t = x.min(y) / x.max(y).max(1e-20);
    let s = t * t;
    let r = (((-0.046496473 * s + 0.15931422) * s - 0.32762277) * s * t + t).to_degrees();
    let r = if y > x { 90.0 - r } else { r };
    let r = if a < 0.0 { 180.0 - r } else { r };
    let r = if b < 0.0 { 360.0 - r } else { r };
    if r >= 360.0 { 0.0 } else { r }
}

fn scale_rows_to_one(mut m: M3) -> M3 {
    for r in &mut m {
        let s: f32 = r.iter().sum();
        r.iter_mut().for_each(|v| *v /= s);
    }
    m
}

/// Bradford chromatic adaptation.
fn bradford(from: V3, to: V3) -> M3 {
    const B: M3 =
        [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let (a, b) = (apply(&B, from), apply(&B, to));
    let d = [[b[0] / a[0], 0., 0.], [0., b[1] / a[1], 0.], [0., 0., b[2] / a[2]]];
    mul(&invert(&B), &mul(&d, &B))
}

/// Planckian locus in CIE 1960 (Krystek's approximation).
fn planck_uv(t: f32) -> [f32; 2] {
    let t2 = t * t;
    [
        (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t2)
            / (1.0 + 8.42420235e-4 * t + 7.08145163e-7 * t2),
        (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t2)
            / (1.0 - 2.89741816e-5 * t + 1.61456053e-7 * t2),
    ]
}

/// Unit normal to the Planckian locus, pointing towards green.
fn planck_normal(t: f32) -> [f32; 2] {
    let (a, b) = (planck_uv(t * 0.995), planck_uv(t * 1.005));
    let d = [b[0] - a[0], b[1] - a[1]];
    let n = d[0].hypot(d[1]);
    let v = [-d[1] / n, d[0] / n];
    if v[1] < 0.0 { [-v[0], -v[1]] } else { v }
}

const TINT_SCALE: f32 = 3000.0;
pub const TEMP_MIN: f32 = 2000.0;
pub const TEMP_MAX: f32 = 14000.0;

/// Positive tint = lighting assumed greener, hence a more magenta image.
pub fn white_xyz(temp: f32, tint: f32) -> V3 {
    let (p, n) = (planck_uv(temp), planck_normal(temp));
    let k = tint / TINT_SCALE;
    let (u, v) = (p[0] + n[0] * k, p[1] + n[1] * k);
    let d = 2.0 * u - 8.0 * v + 4.0;
    let (x, y) = (3.0 * u / d, 2.0 * v / d);
    [x / y, 1.0, (1.0 - x - y) / y]
}

pub fn temp_tint(xyz: V3) -> (f32, f32) {
    let d = xyz[0] + 15.0 * xyz[1] + 3.0 * xyz[2];
    let (u, v) = (4.0 * xyz[0] / d, 6.0 * xyz[1] / d);
    let dist = |mired: f32| {
        let p = planck_uv(1e6 / mired);
        (p[0] - u).hypot(p[1] - v)
    };
    let (mut lo, mut hi) = (1e6 / TEMP_MAX, 1e6 / TEMP_MIN);
    for _ in 0..50 {
        let (a, b) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
        if dist(a) < dist(b) { hi = b } else { lo = a }
    }
    let t = 2e6 / (lo + hi);
    let (p, n) = (planck_uv(t), planck_normal(t));
    (t, ((u - p[0]) * n[0] + (v - p[1]) * n[1]) * TINT_SCALE)
}

/// Camera color profile: XYZ → sensor matrices, by illuminant temperature.
#[derive(Clone, Debug)]
pub struct CameraColor {
    pub matrices: Vec<(f32, M3)>,
    /// Sensor response to white, as shot.
    pub neutral: V3,
}

impl CameraColor {
    fn matrix(&self, t: f32) -> M3 {
        let m = &self.matrices;
        if m.len() < 2 || t <= m[0].0 {
            return m[0].1;
        }
        let l = m[m.len() - 1];
        if t >= l.0 {
            return l.1;
        }
        let (a, b) = (m[0], l);
        let w = (1.0 / t - 1.0 / b.0) / (1.0 / a.0 - 1.0 / b.0);
        std::array::from_fn(|i| std::array::from_fn(|j| a.1[i][j] * w + b.1[i][j] * (1.0 - w)))
    }

    /// Temperature and tint of a sensor color assumed neutral.
    pub fn temp_tint_of(&self, neutral: V3) -> (f32, f32) {
        let mut r = (5500.0, 0.0);
        for _ in 0..12 {
            r = temp_tint(apply(&invert(&self.matrix(r.0)), neutral));
        }
        r
    }

    pub fn as_shot(&self) -> (f32, f32) {
        self.temp_tint_of(self.neutral)
    }

    pub fn neutral_for(&self, temp: f32, tint: f32) -> V3 {
        apply(&self.matrix(temp), white_xyz(temp, tint))
    }

    /// White balance gains (the smallest is 1) and matrix to the working space.
    pub fn transform(&self, wb: crate::params::WhiteBalance) -> (V3, M3) {
        let (n, t) = match wb {
            crate::params::WhiteBalance::AsShot => (self.neutral, self.as_shot().0),
            crate::params::WhiteBalance::Custom { temp, tint } => (self.neutral_for(temp, tint), temp),
        };
        let n = n.map(|v| v.max(1e-3));
        let max = n[0].max(n[1]).max(n[2]);
        let inv = invert(&self.matrix(t));
        let adapt = bradford(apply(&inv, n), D65);
        let m = mul(&XYZ_TO_WORK, &mul(&adapt, &inv));
        let m = scale_rows_to_one(std::array::from_fn(|i| std::array::from_fn(|j| m[i][j] * n[j])));
        (n.map(|v| max / v), m)
    }
}

pub fn work_to_srgb() -> M3 {
    scale_rows_to_one(mul(&XYZ_TO_SRGB, &invert(&XYZ_TO_WORK)))
}

pub fn srgb_encode(x: f32) -> f32 {
    if x <= 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

pub fn srgb_decode(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Linear sRGB → OKLab.
#[inline(always)]
pub fn oklab(c: V3) -> V3 {
    let l = (0.41222147 * c[0] + 0.53633254 * c[1] + 0.05144599 * c[2]).max(0.0);
    let m = (0.2119035 * c[0] + 0.6806995 * c[1] + 0.10739696 * c[2]).max(0.0);
    let s = (0.08830246 * c[0] + 0.28171884 * c[1] + 0.6299787 * c[2]).max(0.0);
    let (l, m, s) = (cbrt(l), cbrt(m), cbrt(s));
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

#[inline(always)]
pub fn oklab_inv(c: V3) -> V3 {
    let l = (c[0] + 0.39633778 * c[1] + 0.21580376 * c[2]).powi(3);
    let m = (c[0] - 0.10556135 * c[1] - 0.06385417 * c[2]).powi(3);
    let s = (c[0] - 0.08948418 * c[1] - 1.2914855 * c[2]).powi(3);
    [
        4.0767417 * l - 3.3077116 * m + 0.23096994 * s,
        -1.268438 * l + 2.6097574 * m - 0.34131938 * s,
        -0.0041960863 * l - 0.7034186 * m + 1.7076147 * s,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::WhiteBalance;

    #[test]
    fn temperature_round_trip() {
        for t in [2300.0, 3200.0, 5000.0, 6500.0, 11000.0] {
            for i in [-60.0, 0.0, 35.0] {
                let (a, b) = temp_tint(white_xyz(t, i));
                assert!((a / t - 1.0).abs() < 0.004 && (b - i).abs() < 0.5, "{t} {i} -> {a} {b}");
            }
        }
    }

    /// Kelvin matrices and presets (R and B gains) written by a Sony A7 V.
    fn a7v() -> CameraColor {
        CameraColor {
            matrices: vec![
                (2856.0, [[1.1168, -0.6826, 0.0991], [-0.3276, 1.0617, 0.308], [-0.005, 0.046, 0.7113]]),
                (6504.0, [[0.9089, -0.3577, -0.0787], [-0.3563, 1.1326, 0.2557], [-0.0114, 0.0928, 0.5904]]),
            ],
            neutral: [1024.0 / 2532.0, 1.0, 1024.0 / 1703.0],
        }
    }

    #[test]
    fn camera_temperatures() {
        let c = a7v();
        for (t, r, b) in [(2500.0, 1251.0, 3520.0), (3200.0, 1594.0, 2619.0), (4500.0, 2061.0, 1938.0), (6000.0, 2434.0, 1626.0)] {
            let (got, tint) = c.temp_tint_of([1024.0 / r, 1.0, 1024.0 / b]);
            assert!((got / t - 1.0).abs() < 0.06 && tint.abs() < 15.0, "{t} -> {got} {tint}");
        }
    }

    #[test]
    fn explicit_white_equals_as_shot() {
        let c = a7v();
        let (temp, tint) = c.as_shot();
        let (g0, m0) = c.transform(WhiteBalance::AsShot);
        let (g1, m1) = c.transform(WhiteBalance::Custom { temp, tint });
        for i in 0..3 {
            assert!((g0[i] / g1[i] - 1.0).abs() < 0.005, "{g0:?} {g1:?}");
            assert!((0..3).all(|j| (m0[i][j] - m1[i][j]).abs() < 0.01));
            assert!((m0[i].iter().sum::<f32>() - 1.0).abs() < 1e-5, "grey must stay grey");
        }
    }

    #[test]
    fn accurate_approximations() {
        for i in 1..5000 {
            let x = i as f32 / 5000.0;
            assert!((cbrt(x) / x.cbrt() - 1.0).abs() < 2e-6, "{x}");
            let (s, c) = (x * std::f32::consts::TAU).sin_cos();
            let d = (hue_degrees(c, s) - x * 360.0 + 180.0).rem_euclid(360.0) - 180.0;
            assert!(d.abs() < 0.03, "{x}: {d}");
        }
        let c = [0.2, 0.5, 0.9];
        let back = oklab_inv(oklab(c));
        assert!((0..3).all(|i| (back[i] - c[i]).abs() < 1e-4), "{back:?}");
    }
}
