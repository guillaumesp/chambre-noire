//! Radial optical corrections, independent of their source: embedded Sony data today, Lensfun
//! later. Radius 1 = image corner, optical center = image center.
use crate::params::LensCorrection;

/// Tables go slightly beyond the corner, so that interpolation stays defined there.
pub const R_MAX: f32 = 1.1;
pub const SAMPLES: usize = 256;

/// Function of the radius, evenly sampled from 0 to `R_MAX`.
#[derive(Clone, Debug, PartialEq)]
pub struct Radial(pub Vec<f32>);

impl Radial {
    pub fn from_fn(f: impl Fn(f32) -> f32) -> Self {
        Radial((0..SAMPLES).map(|i| f(i as f32 * R_MAX / (SAMPLES - 1) as f32)).collect())
    }

    /// Linear interpolation between increasing `(radius, value)` knots, constant beyond them.
    pub fn from_knots(k: &[(f32, f32)]) -> Self {
        Self::from_fn(|r| {
            let i = k.partition_point(|p| p.0 <= r);
            match (i.checked_sub(1).map(|j| k[j]), k.get(i)) {
                (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (r - a.0) / (b.0 - a.0),
                (None, Some(p)) => p.1,
                (Some(p), None) => p.1,
                (None, None) => 1.0,
            }
        })
    }

    #[inline(always)]
    pub fn at(&self, r: f32) -> f32 {
        let p = (r * ((SAMPLES - 1) as f32 / R_MAX)).clamp(0.0, (SAMPLES - 1) as f32);
        let i = (p as usize).min(SAMPLES - 2);
        self.0[i] + (self.0[i + 1] - self.0[i]) * (p - i as f32)
    }
}

/// Corrections available for a shot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LensProfile {
    /// Radius in the source image / radius in the corrected image.
    pub distortion: Option<Radial>,
    /// Same ratio, specific to red and blue, with green as the reference.
    pub chromatic: Option<[Radial; 2]>,
    /// Gain to apply, by radius in the source image.
    pub vignetting: Option<Radial>,
}

impl LensProfile {
    /// Sony arrays of the RAW SubIFD: number of values, then coefficients from center to corner.
    /// Interpreted as in darktable and RawTherapee; knots at radii (i + 0.5) / (n - 1).
    ///
    /// `state` (0x7031): 256 and 257 leave vignetting in the RAW. With bit 0x10 (272, recent
    /// bodies), the RAW data has already been compensated by the camera.
    pub fn sony(state: u32, vignetting: &[i32], chromatic: &[i32], distortion: &[i32]) -> Option<Self> {
        let values = |t: &[i32]| -> Option<Vec<i32>> {
            let n = usize::try_from(*t.first()?).ok()?;
            Some(t.get(1..=n)?.to_vec())
        };
        let table = |v: &[i32], f: &dyn Fn(f32) -> f32| {
            let step = 1.0 / (v.len() - 1) as f32;
            Radial::from_knots(
                &v.iter().enumerate().map(|(i, &v)| ((i as f32 + 0.5) * step, f(v as f32))).collect::<Vec<_>>(),
            )
        };
        let usable = |v: &Vec<i32>| v.len() >= 2 && v.iter().any(|&v| v != 0);
        let p = LensProfile {
            distortion: values(distortion).filter(usable).map(|v| table(&v, &|v| 1.0 + v / 16384.0)),
            chromatic: values(chromatic).filter(|v| usable(v) && v.len() >= 4 && v.len() % 2 == 0).map(|v| {
                let (r, b) = v.split_at(v.len() / 2);
                [r, b].map(|v| table(v, &|v| 1.0 + v / 2097152.0))
            }),
            vignetting: values(vignetting)
                .filter(|v| usable(v) && state & 0x10 == 0)
                .map(|v| table(&v, &|v| ((v / 8192.0 - 1.0).exp2() - 0.5).exp2())),
        };
        (p != LensProfile::default()).then_some(p)
    }
}

/// Corrections selected for a render, merged into one table per channel.
#[derive(Clone, Debug)]
pub struct LensOps {
    pub center: [f32; 2],
    pub inv_radius: f32,
    /// Source radius / corrected radius - 1, for R, G and B. `None`: nothing moves. The ratio is
    /// close to 1 and multiplies hundreds of pixels: without the 1, rounding does not show, even
    /// with the fast arithmetic of Metal.
    pub radial: Option<[Radial; 3]>,
    pub gain: Option<Radial>,
    /// Red and blue move separately from green.
    pub split: bool,
}

impl LensOps {
    pub fn new(profile: Option<&LensProfile>, on: &LensCorrection, size: (usize, usize)) -> Self {
        let half = [size.0 as f32 * 0.5, size.1 as f32 * 0.5];
        let corner = half[0].hypot(half[1]).max(1.0);
        let p = profile.cloned().unwrap_or_default();
        let dist = p.distortion.filter(|_| on.distortion);
        let ca = p.chromatic.filter(|_| on.chromatic);
        let f = |c: usize, r: f32| {
            let k = dist.as_ref().map_or(1.0, |d| d.at(r));
            match (c, &ca) {
                (0, Some(t)) => k * t[0].at(r),
                (2, Some(t)) => k * t[1].at(r),
                _ => k,
            }
        };
        // Scale that keeps the corrected image fully covered, edges included.
        let mut scale = 1.0;
        if dist.is_some() {
            let short = half[0].min(half[1]) / corner;
            for _ in 0..8 {
                scale = (0..64)
                    .flat_map(|i| (0..3).map(move |c| (c, short + (1.0 - short) * i as f32 / 63.0)))
                    .map(|(c, r)| f(c, r / scale))
                    .fold(0.0, f32::max);
            }
        }
        LensOps {
            center: half,
            inv_radius: 1.0 / corner,
            radial: (dist.is_some() || ca.is_some())
                .then(|| std::array::from_fn(|c| Radial::from_fn(|r| f(c, r / scale) / scale - 1.0))),
            gain: p.vignetting.filter(|_| on.vignetting),
            split: ca.is_some(),
        }
    }

    /// Point of the corrected image → point of the source image, for channel `c` (in pixels).
    #[inline(always)]
    pub fn source(&self, p: [f32; 2], c: usize) -> [f32; 2] {
        let Some(t) = &self.radial else { return p };
        let d = [p[0] - self.center[0], p[1] - self.center[1]];
        let k = t[c].at((d[0] * d[0] + d[1] * d[1]).sqrt() * self.inv_radius);
        [p[0] + d[0] * k, p[1] + d[1] * k]
    }

    /// Vignetting gain at a point of the corrected image.
    #[inline(always)]
    pub fn gain_at(&self, p: [f32; 2]) -> f32 {
        let Some(g) = &self.gain else { return 1.0 };
        let s = self.source(p, 1);
        g.at((s[0] - self.center[0]).hypot(s[1] - self.center[1]) * self.inv_radius)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIST: [i32; 17] = [16, -1, 1, 7, 17, 31, 49, 69, 93, 121, 154, 189, 227, 269, 313, 360, 410];
    const VIG: [i32; 5] = [4, 0, 2000, 6000, 11000];

    #[test]
    fn sony_image_covered_and_bounded() {
        let p = LensProfile::sony(257, &VIG, &[4, -800, -200, 0, -700], &DIST).unwrap();
        let ops = LensOps::new(Some(&p), &LensCorrection::default(), (7008, 4672));
        let corner = ops.source([0.0, 0.0], 1);
        assert!(corner[0] >= -0.01 && corner[0] < 2.0, "{corner:?}");
        for c in 0..3 {
            for i in 0..=100 {
                let t = i as f32 / 100.0;
                for q in [[7008.0 * t, 0.0], [7008.0, 4672.0 * t]] {
                    let s = ops.source(q, c);
                    assert!(s[0] >= -0.05 && s[1] >= -0.05 && s[0] <= 7008.05 && s[1] <= 4672.05, "{q:?} {s:?}");
                }
            }
        }
        // Red comes from closer to the center when its coefficient is negative.
        assert!(ops.source([7000.0, 4600.0], 0)[0] < ops.source([7000.0, 4600.0], 1)[0]);
        assert!(ops.gain_at([3504.0, 2336.0]) < 1.01 && ops.gain_at([10.0, 10.0]) > 1.4);
    }

    #[test]
    fn sony_vignetting_already_applied() {
        let p = LensProfile::sony(272, &VIG, &[4, 1, 1, 1, 1], &DIST).unwrap();
        assert!(p.vignetting.is_none() && p.distortion.is_some());
        assert!(LensProfile::sony(257, &[], &[], &[16, 1]).is_none(), "truncated array");
        assert!(LensProfile::sony(257, &[4, 0, 0, 0, 0], &[-3], &[0]).is_none());
    }

    #[test]
    fn nothing_moves_without_profile() {
        let ops = LensOps::new(None, &LensCorrection::default(), (300, 200));
        assert_eq!(ops.source([12.5, 7.5], 0), [12.5, 7.5]);
        assert_eq!(ops.gain_at([0.0, 0.0]), 1.0);
    }
}
