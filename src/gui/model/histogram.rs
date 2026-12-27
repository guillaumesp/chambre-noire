//! Histogram of the rendered image, and clipping.
use rayon::prelude::*;

pub const BINS: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    /// Red, green, blue; heights from 0 to 1.
    pub channels: [Vec<f32>; 3],
    /// Fraction of pixels with a channel at its maximum, or with all of them at zero.
    pub clipped: f32,
    pub crushed: f32,
}

pub fn is_clipped(c: [u16; 3]) -> bool {
    c.iter().any(|&v| v >= 65407) // 255 once in 8 bits
}

pub fn is_crushed(c: [u16; 3]) -> bool {
    c.iter().all(|&v| v < 129) // 0 once in 8 bits
}

impl Histogram {
    pub fn measure(px: &[[u16; 3]]) -> Histogram {
        let mut n = [[0u32; BINS]; 3];
        let (mut hi, mut lo) = (0usize, 0usize);
        for c in px {
            for k in 0..3 {
                n[k][(c[k] >> 8) as usize] += 1;
            }
            hi += is_clipped(*c) as usize;
            lo += is_crushed(*c) as usize;
        }
        // The scale ignores both ends: a clipped sky must not flatten everything else.
        let top = n.iter().flat_map(|c| &c[2..BINS - 2]).copied().max().unwrap_or(0).max(1) as f32;
        let total = px.len().max(1) as f32;
        Histogram {
            channels: n.map(|c| c.iter().map(|&v| (v as f32 / top).min(1.0).powf(0.6)).collect()),
            clipped: hi as f32 / total,
            crushed: lo as f32 / total,
        }
    }
}

/// Opaque RGBA pixels, with clipped areas in red and crushed ones in blue.
pub fn mark_clipping(px: &[[u16; 3]]) -> Vec<u8> {
    px.par_iter()
        .flat_map_iter(|&c| {
            if is_clipped(c) {
                [255, 40, 40, 255]
            } else if is_crushed(c) {
                [50, 90, 255, 255]
            } else {
                let [r, g, b] = c.map(crate::export::to_8_bits);
                [r, g, b, 255]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_matches_8_bit_output() {
        use crate::export::to_8_bits;
        for v in 0..=65535u16 {
            assert_eq!(is_clipped([v, 0, 0]), to_8_bits(v) == 255, "{v}");
            assert_eq!(is_crushed([v; 3]), to_8_bits(v) == 0, "{v}");
        }
    }

    #[test]
    fn measures_and_marks() {
        let px = [vec![[30000; 3]; 90], vec![[65535, 20000, 20000]; 6], vec![[0; 3]; 4]].concat();
        let h = Histogram::measure(&px);
        assert_eq!((h.clipped, h.crushed), (0.06, 0.04));
        assert_eq!(h.channels[1][30000 >> 8], 1.0);
        let m = mark_clipping(&px);
        assert_eq!((&m[..4], &m[90 * 4..][..2], &m[96 * 4..][..3]), (&[117, 117, 117, 255][..], &[255, 40][..], &[50, 90, 255][..]));
    }
}
