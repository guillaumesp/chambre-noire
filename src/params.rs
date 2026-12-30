//! Edit settings: everything is serializable (sidecar file and presets).
use crate::coverage::Coverage;
use crate::sidecar::Sidecar;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub enum WhiteBalance {
    #[default]
    AsShot,
    Custom { temp: f32, tint: f32 },
}

/// Control points in [0,1]², sorted by x.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve(pub Vec<[f32; 2]>);

impl Default for Curve {
    fn default() -> Self {
        Curve(vec![[0.0, 0.0], [1.0, 1.0]])
    }
}

impl Curve {
    pub fn is_identity(&self) -> bool {
        self.0.iter().all(|p| (p[0] - p[1]).abs() < 1e-5)
            && self.0.first().is_some_and(|p| p[0] <= 0.0)
            && self.0.last().is_some_and(|p| p[0] >= 1.0)
    }

    /// Monotone cubic interpolation (Fritsch-Carlson): no overshoot between points.
    pub fn lut(&self, n: usize) -> Vec<f32> {
        let p = &self.0;
        let m = p.len();
        if m < 2 {
            let y = p.first().map(|p| p[1]);
            return (0..n).map(|i| y.unwrap_or(i as f32 / (n - 1) as f32)).collect();
        }
        let d: Vec<f32> = p
            .windows(2)
            .map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0]).max(1e-5))
            .collect();
        let mut t = vec![0.0; m];
        t[0] = d[0];
        t[m - 1] = d[m - 2];
        for i in 1..m - 1 {
            t[i] = if d[i - 1] * d[i] <= 0.0 {
                0.0
            } else {
                2.0 * d[i - 1] * d[i] / (d[i - 1] + d[i])
            };
        }
        let mut k = 0;
        (0..n)
            .map(|i| {
                let x = i as f32 / (n - 1) as f32;
                if x <= p[0][0] {
                    return p[0][1];
                }
                if x >= p[m - 1][0] {
                    return p[m - 1][1];
                }
                while x > p[k + 1][0] {
                    k += 1;
                }
                let h = (p[k + 1][0] - p[k][0]).max(1e-5);
                let u = (x - p[k][0]) / h;
                let (u2, u3) = (u * u, u * u * u);
                let y = (2.0 * u3 - 3.0 * u2 + 1.0) * p[k][1]
                    + (u3 - 2.0 * u2 + u) * h * t[k]
                    + (-2.0 * u3 + 3.0 * u2) * p[k + 1][1]
                    + (u3 - u2) * h * t[k + 1];
                y.clamp(0.0, 1.0)
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub rgb: Curve,
    pub r: Curve,
    pub g: Curve,
    pub b: Curve,
}

pub const BAND_NAMES: [&str; 8] =
    ["Rouge", "Orange", "Jaune", "Vert", "Cyan", "Bleu", "Violet", "Magenta"];
/// Band centre hues, in OKLCh degrees.
pub const BAND_HUES: [f32; 8] = [29.0, 60.0, 105.0, 142.0, 195.0, 255.0, 300.0, 345.0];

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Band {
    pub hue: f32,
    pub sat: f32,
    pub lum: f32,
}

/// Colour grading of one tonal zone (hue in degrees, amount 0..100).
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Grade {
    pub hue: f32,
    pub amount: f32,
}

/// Settings shared by the whole image and the masks. Units: -100..100, exposure in EV.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub texture: f32,
    pub clarity: f32,
    pub saturation: f32,
}

impl Tone {
    pub fn add_scaled(&mut self, o: &Tone, w: f32) {
        self.exposure += o.exposure * w;
        self.contrast += o.contrast * w;
        self.highlights += o.highlights * w;
        self.shadows += o.shadows * w;
        self.whites += o.whites * w;
        self.blacks += o.blacks * w;
        self.texture += o.texture * w;
        self.clarity += o.clarity * w;
        self.saturation += o.saturation * w;
    }
}

/// A brush stroke. Points as fractions of width/height, radius as a fraction of the long side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub points: Vec<[f32; 2]>,
    pub radius: f32,
    /// 0 = very soft edge, 1 = hard edge.
    pub hardness: f32,
    pub flow: f32,
    pub erase: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    /// Full effect at the centre, none beyond the ellipse.
    Radial { center: [f32; 2], radius: [f32; 2], angle: f32, feather: f32 },
    /// Full effect at `from`, none at `to`.
    Linear { from: [f32; 2], to: [f32; 2] },
    Brush { strokes: Vec<Stroke> },
    /// Found by a model on the photo itself.
    Auto {
        target: Area,
        /// Empty until the model has run, e.g. after the mask was copied from another photo.
        #[serde(default, skip_serializing_if = "Coverage::is_empty")]
        coverage: Coverage,
    },
}

/// What a model can find.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Area {
    Subject,
    Sky,
}

impl Area {
    pub fn name(self) -> &'static str {
        match self {
            Area::Subject => "Sujet",
            Area::Sky => "Ciel",
        }
    }
}

impl Shape {
    /// In French, for the user.
    pub fn name(&self) -> &'static str {
        match self {
            Shape::Radial { .. } => "Radial",
            Shape::Linear { .. } => "Linéaire",
            Shape::Brush { .. } => "Pinceau",
            Shape::Auto { target, .. } => target.name(),
        }
    }

    /// Still to be computed on this photo.
    pub fn is_pending(&self) -> bool {
        matches!(self, Shape::Auto { coverage, .. } if coverage.pixels().is_none())
    }
}

/// Shape that changes the area of a mask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub shape: Shape,
    /// Taken away from the area instead of added.
    #[serde(default)]
    pub subtract: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub name: String,
    pub shape: Shape,
    /// Applied to `shape` one after the other, before `invert`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
    pub enabled: bool,
    pub invert: bool,
    pub tone: Tone,
    /// Relative white balance, -100..100.
    pub temp: f32,
    pub tint: f32,
}

impl Mask {
    pub fn new(name: impl Into<String>, shape: Shape) -> Self {
        Mask {
            name: name.into(),
            shape,
            parts: vec![],
            enabled: true,
            invert: false,
            tone: Tone::default(),
            temp: 0.0,
            tint: 0.0,
        }
    }

    /// The first shape, then those of the parts.
    pub fn shapes(&self) -> impl Iterator<Item = &Shape> {
        std::iter::once(&self.shape).chain(self.parts.iter().map(|p| &p.shape))
    }

    pub fn shapes_mut(&mut self) -> impl Iterator<Item = &mut Shape> {
        std::iter::once(&mut self.shape).chain(self.parts.iter_mut().map(|p| &mut p.shape))
    }

    /// Whether it acts: without all its areas it would change the wrong part of the photo.
    pub fn is_active(&self) -> bool {
        self.enabled && !self.shapes().any(Shape::is_pending)
    }

    /// Removes a shape, 0 being the first one. False if nothing would be left to add.
    pub fn remove_shape(&mut self, i: usize) -> bool {
        if i > 0 {
            self.parts.remove(i - 1);
            return true;
        }
        let Some(next) = self.parts.iter().position(|p| !p.subtract) else { return false };
        // What was taken away before it no longer has anything to be taken from.
        self.shape = self.parts.drain(..=next).next_back().expect("a part").shape;
        true
    }

    /// For another photo: what a model found on this one means nothing there.
    pub fn for_another_photo(mut self) -> Mask {
        for s in self.shapes_mut() {
            if let Shape::Auto { coverage, .. } = s {
                *coverage = Coverage::default();
            }
        }
        self
    }
}

/// Starting look, before any edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Look {
    /// Close to the in-camera JPEG.
    #[default]
    Camera,
    Neutral,
    /// No tone curve: linear, then sRGB gamma.
    Linear,
}

/// Lens corrections to apply when a profile is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LensCorrection {
    pub distortion: bool,
    pub vignetting: bool,
    pub chromatic: bool,
}

impl Default for LensCorrection {
    fn default() -> Self {
        LensCorrection { distortion: true, vignetting: true, chromatic: true }
    }
}

/// Applied in this order, after distortion correction: quarter turns, rotation by
/// `angle` around the image centre, then crop.
/// Masks stay expressed in the corrected image frame, before this geometry, so they
/// follow the subject when cropping or rotating.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    /// Clockwise quarter turns, 0..=3.
    pub turns: u8,
    /// Straightening in degrees, clockwise, -45..45.
    pub angle: f32,
    /// [x0, y0, x1, y1] as fractions of the frame after quarter turns.
    pub crop: [f32; 4],
}

impl Default for Geometry {
    fn default() -> Self {
        Geometry { turns: 0, angle: 0.0, crop: [0.0, 0.0, 1.0, 1.0] }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    pub look: Look,
    /// Selected `.dcp` profile (path); `None`: rawler matrices.
    pub camera_profile: Option<PathBuf>,
    pub lens: LensCorrection,
    pub geometry: Geometry,
    /// Noise reduction, 0..100.
    pub noise_luma: f32,
    pub noise_color: f32,
    pub wb: WhiteBalance,
    pub tone: Tone,
    pub vibrance: f32,
    pub sharpen: f32,
    pub curves: Curves,
    pub bands: [Band; 8],
    /// Shadows, midtones, highlights.
    pub grading: [Grade; 3],
    pub masks: Vec<Mask>,
}

pub fn sidecar_path(raw: &Path) -> PathBuf {
    let mut s = raw.as_os_str().to_owned();
    s.push(".cn.json");
    s.into()
}

/// Atomic write: a crash never leaves a half-written file.
pub fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    let res = write(&tmp).and_then(|_| Ok(std::fs::rename(&tmp, path)?));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.with_context(|| format!("écriture de {}", path.display()))
}

impl Edit {
    /// Active version of the sidecar. `Ok(None)` if no edit is saved.
    pub fn load_sidecar(raw: &Path) -> Result<Option<Edit>> {
        Ok(Sidecar::load(raw)?.map(|s| s.edit()).transpose()?.flatten().map(|e| e.0))
    }

    /// Saves a manual edit; the rest of the sidecar (rating, other versions) is kept.
    pub fn save_sidecar(&self, raw: &Path) -> Result<()> {
        let mut s = Sidecar::load(raw)?.unwrap_or_default();
        s.set_edit(Some((self, false)))?;
        s.save(raw)
    }
}

/// A single setting a partial preset may carry. Indices follow `BAND_NAMES` for bands,
/// and shadows, midtones, highlights for grading; out of range ones are ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Setting {
    Look,
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Whites,
    Blacks,
    Texture,
    Clarity,
    Saturation,
    Vibrance,
    Sharpen,
    NoiseLuma,
    NoiseColor,
    CurveRgb,
    CurveR,
    CurveG,
    CurveB,
    BandHue(u8),
    BandSat(u8),
    BandLum(u8),
    GradeHue(u8),
    GradeAmount(u8),
}

impl Setting {
    pub fn copy(self, from: &Edit, to: &mut Edit) {
        use Setting::*;
        fn at<T: Copy>(from: &[T], to: &mut [T], i: u8, set: impl Fn(&mut T, T)) {
            if let (Some(a), Some(b)) = (from.get(i as usize), to.get_mut(i as usize)) {
                set(b, *a);
            }
        }
        match self {
            Look => to.look = from.look,
            Exposure => to.tone.exposure = from.tone.exposure,
            Contrast => to.tone.contrast = from.tone.contrast,
            Highlights => to.tone.highlights = from.tone.highlights,
            Shadows => to.tone.shadows = from.tone.shadows,
            Whites => to.tone.whites = from.tone.whites,
            Blacks => to.tone.blacks = from.tone.blacks,
            Texture => to.tone.texture = from.tone.texture,
            Clarity => to.tone.clarity = from.tone.clarity,
            Saturation => to.tone.saturation = from.tone.saturation,
            Vibrance => to.vibrance = from.vibrance,
            Sharpen => to.sharpen = from.sharpen,
            NoiseLuma => to.noise_luma = from.noise_luma,
            NoiseColor => to.noise_color = from.noise_color,
            CurveRgb => to.curves.rgb = from.curves.rgb.clone(),
            CurveR => to.curves.r = from.curves.r.clone(),
            CurveG => to.curves.g = from.curves.g.clone(),
            CurveB => to.curves.b = from.curves.b.clone(),
            BandHue(i) => at(&from.bands, &mut to.bands, i, |b, a| b.hue = a.hue),
            BandSat(i) => at(&from.bands, &mut to.bands, i, |b, a| b.sat = a.sat),
            BandLum(i) => at(&from.bands, &mut to.bands, i, |b, a| b.lum = a.lum),
            GradeHue(i) => at(&from.grading, &mut to.grading, i, |b, a| b.hue = a.hue),
            GradeAmount(i) => at(&from.grading, &mut to.grading, i, |b, a| b.amount = a.amount),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    #[serde(default)]
    pub include_wb: bool,
    #[serde(default)]
    pub include_masks: bool,
    /// Settings carried by the preset; the others keep the image's value. `None`: all of
    /// them. White balance and masks only depend on `include_wb` and `include_masks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<Setting>>,
    pub edit: Edit,
}

impl Preset {
    /// Replaces the settings. Geometry, lens corrections and camera profile stay those
    /// of the image; so do white balance and masks, unless the preset includes them.
    pub fn apply(&self, current: &Edit) -> Edit {
        let mut e = self.edit.clone();
        if let Some(only) = &self.only {
            e = current.clone();
            e.wb = self.edit.wb;
            e.masks = self.edit.masks.clone();
            only.iter().for_each(|s| s.copy(&self.edit, &mut e));
        }
        e.geometry = current.geometry;
        e.lens = current.lens;
        e.camera_profile = current.camera_profile.clone();
        if !self.include_wb {
            e.wb = current.wb;
        }
        e.masks = if self.include_masks { e.masks.into_iter().map(Mask::for_another_photo).collect() } else { current.masks.clone() };
        e
    }

    pub fn dir() -> PathBuf {
        let own = dirs::config_dir().unwrap_or_else(|| ".".into()).join("chambre-noire");
        // Beside the catalogue on macOS, see `catalog::default_dir`.
        if cfg!(target_os = "macos") { own.join("preferences").join("presets") } else { own.join("presets") }
    }

    fn path(&self) -> PathBuf {
        let f: String =
            self.name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
        Self::dir().join(format!("{f}.json"))
    }

    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(Self::dir())?;
        write_atomic(&self.path(), |t| Ok(std::fs::write(t, serde_json::to_vec_pretty(self)?)?))
    }

    pub fn delete(&self) -> Result<()> {
        Ok(std::fs::remove_file(self.path())?)
    }

    pub fn load(path: &Path) -> Result<Preset> {
        serde_json::from_slice(&std::fs::read(path)?)
            .with_context(|| format!("preset {} illisible", path.display()))
    }

    pub fn load_user() -> Vec<Preset> {
        let mut v: Vec<Preset> = std::fs::read_dir(Self::dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Self::load(&e.path()).map_err(|e| eprintln!("{e:#}")).ok())
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn builtin() -> Vec<Preset> {
        let mk = |name: &str, edit: Edit| Preset {
            name: name.into(),
            include_wb: false,
            include_masks: false,
            only: None,
            edit,
        };
        let s = |v: &[[f32; 2]]| Curve(v.to_vec());
        vec![
            mk("Naturel +", Edit {
                tone: Tone { contrast: 8.0, highlights: -20.0, shadows: 15.0, texture: 10.0, clarity: 8.0, ..Default::default() },
                vibrance: 15.0,
                sharpen: 30.0,
                ..Default::default()
            }),
            mk("Animalier", Edit {
                tone: Tone { contrast: 10.0, highlights: -35.0, shadows: 30.0, blacks: -10.0, texture: 35.0, clarity: 15.0, ..Default::default() },
                vibrance: 18.0,
                sharpen: 50.0,
                ..Default::default()
            }),
            mk("Paysage", Edit {
                tone: Tone { contrast: 15.0, highlights: -50.0, shadows: 35.0, whites: 15.0, blacks: -15.0, texture: 15.0, clarity: 25.0, ..Default::default() },
                vibrance: 30.0,
                sharpen: 40.0,
                ..Default::default()
            }),
            mk("Argentique doux", Edit {
                tone: Tone { contrast: -10.0, highlights: -20.0, saturation: -12.0, ..Default::default() },
                curves: Curves { rgb: s(&[[0.0, 0.06], [0.25, 0.25], [0.75, 0.77], [1.0, 0.97]]), ..Default::default() },
                grading: [Grade { hue: 220.0, amount: 15.0 }, Grade::default(), Grade { hue: 75.0, amount: 15.0 }],
                ..Default::default()
            }),
            mk("Noir et blanc", Edit {
                tone: Tone { contrast: 25.0, clarity: 20.0, saturation: -100.0, ..Default::default() },
                sharpen: 30.0,
                ..Default::default()
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_shape_can_go() {
        let line = |x: f32| Shape::Linear { from: [x, 0.0], to: [x, 1.0] };
        let part = |x, subtract| Part { shape: line(x), subtract };
        let mut m = Mask::new("m", line(0.0));
        assert!(!m.remove_shape(0));
        m.parts = vec![part(0.1, true)];
        assert!(!m.remove_shape(0), "only what is taken away would be left");
        m.parts = vec![part(0.1, true), part(0.2, false), part(0.3, true)];
        assert!(m.remove_shape(0));
        assert_eq!((m.shape.clone(), m.parts.clone()), (line(0.2), vec![part(0.3, true)]));
        assert!(m.remove_shape(1) && m.parts.is_empty());
        // Masks of the previous versions are read as they are, and written the same way.
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains("parts") && serde_json::from_str::<Mask>(&json).unwrap() == m);
    }
}
