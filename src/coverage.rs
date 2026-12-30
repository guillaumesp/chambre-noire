//! Area of a photo found by a model: how much each point belongs to it. Kept inside the
//! settings, so that a mask never depends on the model being there.
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::{ExtendedColorType, ImageDecoder, ImageEncoder, Limits};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io::Cursor;
use std::sync::{Arc, OnceLock};

/// Long side of what is kept.
pub const LONG: usize = 1536;
/// The settings are copied at each change: fewer levels make them much smaller, and the
/// steps stay below what shows.
const LEVELS: f32 = 63.0;
const MAX_SIDE: u32 = 4096;

pub struct Pixels {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

#[derive(Default)]
struct Data {
    /// Grey PNG in base 64. Empty: not computed yet.
    text: String,
    pixels: OnceLock<Option<Pixels>>,
}

/// Cheap to clone. Empty until the model has run on this photo.
#[derive(Clone, Default)]
pub struct Coverage(Arc<Data>);

impl Coverage {
    /// `px`: values between 0 and 1.
    pub fn new(w: usize, h: usize, px: &[f32]) -> Coverage {
        assert_eq!(px.len(), w * h);
        let grey: Vec<u8> = px.iter().map(|v| ((v.clamp(0.0, 1.0) * LEVELS).round() * 255.0 / LEVELS).round() as u8).collect();
        let mut png = vec![];
        PngEncoder::new_with_quality(&mut png, CompressionType::Best, FilterType::Adaptive)
            .write_image(&grey, w as u32, h as u32, ExtendedColorType::L8)
            .expect("a PNG in memory");
        let pixels = OnceLock::from(Some(Pixels { w, h, px: grey }));
        Coverage(Arc::new(Data { text: STANDARD.encode(png), pixels }))
    }

    /// Not computed yet.
    pub fn is_empty(&self) -> bool {
        self.0.text.is_empty()
    }

    /// Size once written, in bytes.
    pub fn bytes(&self) -> usize {
        self.0.text.len()
    }

    /// `None` if it is still to be computed, or damaged.
    pub fn pixels(&self) -> Option<&Pixels> {
        self.0.pixels.get_or_init(|| decode(&self.0.text)).as_ref()
    }

    /// Values at another size, between 0 and 1; zeros if there is nothing.
    pub fn resized(&self, w: usize, h: usize) -> Vec<f32> {
        let Some(p) = self.pixels() else { return vec![0.0; w * h] };
        let px: Vec<f32> = p.px.iter().map(|&v| f32::from(v) / 255.0).collect();
        resize(&px, [p.w, p.h], [w, h])
    }
}

/// Linear interpolation, for enlarging.
pub fn resize(px: &[f32], [w, h]: [usize; 2], to: [usize; 2]) -> Vec<f32> {
    if [w, h] == to {
        return px.to_vec();
    }
    // Neighbours, and weight of the second one.
    let axis = |n: usize, out: usize| -> Vec<(usize, usize, f32)> {
        (0..out)
            .map(|i| {
                let x = ((i as f32 + 0.5) * n as f32 / out as f32 - 0.5).clamp(0.0, (n - 1) as f32);
                (x as usize, (x as usize + 1).min(n - 1), x.fract())
            })
            .collect()
    };
    let (xs, ys) = (axis(w, to[0]), axis(h, to[1]));
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let mut out = Vec::with_capacity(to[0] * to[1]);
    for &(y0, y1, fy) in &ys {
        let (a, b) = (&px[y0 * w..][..w], &px[y1 * w..][..w]);
        out.extend(xs.iter().map(|&(x0, x1, fx)| mix(mix(a[x0], a[x1], fx), mix(b[x0], b[x1], fx), fy)));
    }
    out
}

fn decode(text: &str) -> Option<Pixels> {
    let png = STANDARD.decode(text).ok().filter(|b| !b.is_empty())?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(MAX_SIDE), Some(MAX_SIDE));
    let d = PngDecoder::with_limits(Cursor::new(png), limits).ok()?;
    let (w, h) = d.dimensions();
    if w == 0 || h == 0 || w.max(h) > MAX_SIDE || d.color_type() != image::ColorType::L8 {
        return None;
    }
    let mut px = vec![0; w as usize * h as usize];
    d.read_image(&mut px).ok()?;
    Some(Pixels { w: w as usize, h: h as usize, px })
}

impl PartialEq for Coverage {
    fn eq(&self, o: &Coverage) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || self.0.text == o.0.text
    }
}

impl std::fmt::Debug for Coverage {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Coverage({} bytes)", self.bytes())
    }
}

impl Serialize for Coverage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.text)
    }
}

impl<'de> Deserialize<'de> for Coverage {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Coverage(Arc::new(Data { text: String::deserialize(d)?, pixels: OnceLock::new() })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_the_settings() {
        let px: Vec<f32> = (0..60 * 40).map(|i| (i % 60) as f32 / 59.0).collect();
        let c = Coverage::new(60, 40, &px);
        let back: Coverage = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(back == c && back.pixels().is_some());
        assert!(back.resized(60, 40).iter().zip(&px).all(|(a, b)| (a - b).abs() < 0.01));
        // Enlarged, it still goes from one edge to the other.
        let big = back.resized(240, 160);
        assert!(big[0] < 0.01 && big[239] > 0.99 && (big[120] - 0.5).abs() < 0.02);
    }

    #[test]
    fn empty_or_damaged_covers_nothing() {
        for text in ["", "???", "AAAA"] {
            let c: Coverage = serde_json::from_str(&format!("{text:?}")).unwrap();
            assert!(c.pixels().is_none() && c.resized(3, 2) == [0.0; 6], "{text}");
        }
        assert!(Coverage::default().pixels().is_none());
    }
}
