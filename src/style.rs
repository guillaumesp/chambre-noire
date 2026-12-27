//! Learning from the user's edits: a suggestion for a photo, and a summary of habits.
//!
//! Nearest neighbours, on purpose: the photos a suggestion comes from can be shown, and
//! every number can be explained. Each setting is the weighted median of the closest
//! edited photos; confidence says how many there are and how much they agree.
//! Crop and masks depend on the subject: they are never suggested.
use crate::core::Id;
use crate::media::{Context, Shot};
use crate::params::{BAND_NAMES, Edit, Look, WhiteBalance};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// An edit chosen or approved by the user, with the state of the photo before it.
#[derive(Clone, Debug, PartialEq)]
pub struct Example {
    pub photo: Id,
    pub name: String,
    pub shot: Shot,
    pub context: Context,
    pub edit: Edit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoubtKind {
    FewExamples,
    Contradictory,
    Unusual,
    AlreadyEdited,
    /// Nothing in past edits can tell whether a crop or a mask suits the subject.
    CropOrMask,
}

/// A reason to ask the user. `message` is for them, in French.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Doubt {
    pub kind: DoubtKind,
    /// From 0 to 1; a doubt is raised below the threshold.
    pub score: f32,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Neighbour {
    pub photo: Id,
    pub name: String,
    /// 0: same conditions; beyond [`COMPARABLE`], too different to count.
    pub distance: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub photo: Id,
    pub edit: Edit,
    /// Score of the weakest of the signals, 0 to 1.
    pub confidence: f32,
    pub doubts: Vec<Doubt>,
    pub examples: Vec<Neighbour>,
}

/// Distance up to which two photos count as taken in similar conditions.
pub const COMPARABLE: f32 = 1.5;
const NEIGHBOURS: usize = 9;

// ---------------------------------------------------------------- conditions

/// Light level (EV at ISO 100) from the exposure settings.
pub fn light(s: &Shot) -> Option<f32> {
    let (n, t, iso) = (s.aperture?, s.shutter?, s.iso?);
    Some(((n * n / t).log2() - (iso as f64 / 100.0).log2()) as f32)
}

const CONDITIONS: usize = 10;

/// Conditions of a photo, each divided by the difference that starts to matter.
fn conditions(s: &Shot, c: &Context) -> [Option<f32>; CONDITIONS] {
    [
        s.iso.map(|i| (i as f32).log2() / 2.0),
        light(s).map(|l| l / 3.0),
        s.focal.map(|f| f.log2() as f32 / 1.5),
        Some(1e6 / c.temp.max(1000.0) / 40.0),
        Some(c.tint / 20.0),
        Some(c.luma_ev[3] / 1.5),                  // exposure
        Some((c.luma_ev[5] - c.luma_ev[1]) / 2.5), // contrast
        Some(c.clipped.sqrt() / 0.2),
        Some(c.chroma / 0.05),
        Some((c.mean_a - c.mean_b) / 0.06), // dominant colour: foliage, sky, skin
    ]
}

// ---------------------------------------------------------------- settings

/// A setting expressed as one number. `step`: difference that starts to be noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Knob {
    Tone(usize),
    Vibrance,
    Sharpen,
    NoiseLuma,
    NoiseColor,
    /// Shift from the white balance as shot, in mired; positive is warmer.
    Warmth,
    Tint,
    Band(usize, usize),
}

const TONES: [(&str, f32); 9] = [
    ("exposure", 0.35),
    ("contrast", 12.0),
    ("highlights", 20.0),
    ("shadows", 20.0),
    ("whites", 15.0),
    ("blacks", 15.0),
    ("texture", 15.0),
    ("clarity", 12.0),
    ("saturation", 10.0),
];

fn knobs() -> Vec<Knob> {
    use Knob::*;
    let mut v: Vec<Knob> = (0..9).map(Tone).collect();
    v.extend([Vibrance, Sharpen, NoiseLuma, NoiseColor, Warmth, Tint]);
    v.extend((0..24).map(|i| Band(i / 3, i % 3)));
    v
}

impl Knob {
    fn name(self) -> String {
        const BANDS: [&str; 8] = ["red", "orange", "yellow", "green", "cyan", "blue", "purple", "magenta"];
        match self {
            Knob::Tone(i) => TONES[i].0.into(),
            Knob::Vibrance => "vibrance".into(),
            Knob::Sharpen => "sharpen".into(),
            Knob::NoiseLuma => "noise_luma".into(),
            Knob::NoiseColor => "noise_color".into(),
            Knob::Warmth => "warmth_mired".into(),
            Knob::Tint => "tint_shift".into(),
            Knob::Band(b, c) => format!("{}.{}", BANDS[b], ["hue", "sat", "lum"][c]),
        }
    }

    /// For the user.
    fn french(self) -> String {
        const TONES: [&str; 9] = [
            "exposition", "contraste", "hautes lumières", "ombres", "blancs", "noirs", "texture", "clarté", "saturation",
        ];
        match self {
            Knob::Tone(i) => TONES[i].into(),
            Knob::Vibrance => "vibrance".into(),
            Knob::Sharpen => "netteté".into(),
            Knob::NoiseLuma => "bruit de luminance".into(),
            Knob::NoiseColor => "bruit de couleur".into(),
            Knob::Warmth => "température".into(),
            Knob::Tint => "teinte de la balance des blancs".into(),
            Knob::Band(b, c) => {
                format!("{} ({})", ["teinte", "saturation", "luminance"][c], BAND_NAMES[b].to_lowercase())
            }
        }
    }

    fn step(self) -> f32 {
        match self {
            Knob::Tone(i) => TONES[i].1,
            Knob::Vibrance => 12.0,
            Knob::Warmth => 15.0,
            Knob::Tint => 8.0,
            Knob::Sharpen | Knob::NoiseLuma | Knob::NoiseColor => 20.0,
            Knob::Band(..) => 12.0,
        }
    }

    fn get(self, e: &Edit, c: &Context) -> f32 {
        let t = &e.tone;
        match self {
            Knob::Tone(i) => {
                [t.exposure, t.contrast, t.highlights, t.shadows, t.whites, t.blacks, t.texture, t.clarity, t.saturation][i]
            }
            Knob::Vibrance => e.vibrance,
            Knob::Sharpen => e.sharpen,
            Knob::NoiseLuma => e.noise_luma,
            Knob::NoiseColor => e.noise_color,
            Knob::Warmth => match e.wb {
                WhiteBalance::AsShot => 0.0,
                // Assuming a warmer light gives a cooler image, and conversely.
                WhiteBalance::Custom { temp, .. } => 1e6 / c.temp.max(1000.0) - 1e6 / temp.max(1000.0),
            },
            Knob::Tint => match e.wb {
                WhiteBalance::AsShot => 0.0,
                WhiteBalance::Custom { tint, .. } => tint - c.tint,
            },
            Knob::Band(b, k) => [e.bands[b].hue, e.bands[b].sat, e.bands[b].lum][k],
        }
    }

    fn set(self, e: &mut Edit, c: &Context, v: f32) {
        // White balance: only through both of its knobs, warmth first.
        let custom = |e: &Edit| match e.wb {
            WhiteBalance::AsShot => (c.temp, c.tint),
            WhiteBalance::Custom { temp, tint } => (temp, tint),
        };
        let t = &mut e.tone;
        match self {
            Knob::Tone(i) => {
                *[
                    &mut t.exposure, &mut t.contrast, &mut t.highlights, &mut t.shadows, &mut t.whites, &mut t.blacks,
                    &mut t.texture, &mut t.clarity, &mut t.saturation,
                ][i] = v
            }
            Knob::Vibrance => e.vibrance = v,
            Knob::Sharpen => e.sharpen = v,
            Knob::NoiseLuma => e.noise_luma = v,
            Knob::NoiseColor => e.noise_color = v,
            Knob::Warmth if v != 0.0 => {
                let mired = (1e6 / c.temp.max(1000.0) - v).clamp(1e6 / 14000.0, 1e6 / 2000.0);
                e.wb = WhiteBalance::Custom { temp: (1e6 / mired).round(), tint: custom(e).1 };
            }
            Knob::Tint if v != 0.0 => e.wb = WhiteBalance::Custom { temp: custom(e).0, tint: c.tint + v },
            Knob::Warmth | Knob::Tint => {}
            Knob::Band(b, k) => {
                let b = &mut e.bands[b];
                *[&mut b.hue, &mut b.sat, &mut b.lum][k] = v;
            }
        }
    }
}

/// Value below which half of the weight lies.
fn weighted_median(mut v: Vec<(f32, f32)>) -> f32 {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = v.iter().map(|x| x.1).sum::<f32>() / 2.0;
    let mut sum = 0.0;
    for (x, w) in &v {
        sum += w;
        if sum >= half {
            return *x;
        }
    }
    0.0
}

fn quantile(sorted: &[f32], q: f32) -> f32 {
    sorted.get(((sorted.len().max(1) - 1) as f32 * q).round() as usize).copied().unwrap_or(0.0)
}

/// Largest gap between the curves of two edits, 0 to 1.
fn curve_gap(a: &Edit, b: &Edit) -> f32 {
    let (a, b) = (&a.curves, &b.curves);
    if a == b {
        return 0.0;
    }
    let gap = |a: &crate::params::Curve, b: &crate::params::Curve| {
        a.lut(33).iter().zip(b.lut(33)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    };
    gap(&a.rgb, &b.rgb).max(gap(&a.r, &b.r)).max(gap(&a.g, &b.g)).max(gap(&a.b, &b.b))
}
const CURVE_STEP: f32 = 0.06;

fn grading_gap(a: &Edit, b: &Edit) -> f32 {
    a.grading.iter().zip(&b.grading).map(|(a, b)| {
        let ((ay, ax), (by, bx)) = (a.hue.to_radians().sin_cos(), b.hue.to_radians().sin_cos());
        (a.amount * ax - b.amount * bx).hypot(a.amount * ay - b.amount * by)
    }).fold(0.0, f32::max)
}
const GRADING_STEP: f32 = 12.0;

// ---------------------------------------------------------------- model

pub struct Style {
    examples: Vec<Example>,
    conditions: Vec<[Option<f32>; CONDITIONS]>,
    knobs: Vec<Knob>,
}

/// Neighbour of a photo: distance and index of the example.
type Near = (f32, usize);

impl Style {
    pub fn new(examples: Vec<Example>) -> Style {
        let conditions = examples.iter().map(|e| conditions(&e.shot, &e.context)).collect();
        Style { examples, conditions, knobs: knobs() }
    }

    pub fn len(&self) -> usize {
        self.examples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.examples.is_empty()
    }

    fn near(&self, shot: &Shot, c: &Context, allowed: impl Fn(&Example) -> bool) -> Vec<Near> {
        let mine = conditions(shot, c);
        let mut v: Vec<Near> = self
            .examples
            .iter()
            .zip(&self.conditions)
            .enumerate()
            .filter(|(_, (e, _))| allowed(e))
            .map(|(i, (e, theirs))| {
                let mut d = 0.0;
                for (a, b) in mine.iter().zip(theirs) {
                    d += match (a, b) {
                        (Some(a), Some(b)) => (a - b) * (a - b),
                        (None, None) => 0.0,
                        _ => 0.5,
                    };
                }
                d += 0.25 * f32::from(e.shot.camera != shot.camera) + 0.25 * f32::from(e.shot.lens != shot.lens);
                (d.sqrt(), i)
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.truncate(NEIGHBOURS);
        v
    }

    fn weight(d: f32) -> f32 {
        1.0 / (0.15 + d * d)
    }

    fn values(&self, near: &[Near], k: Knob) -> Vec<(f32, f32)> {
        near.iter().map(|&(d, i)| (k.get(&self.examples[i].edit, &self.examples[i].context), Self::weight(d))).collect()
    }

    /// Example whose curves (or look, or grading) are the most central.
    fn central(&self, near: &[Near], gap: impl Fn(&Edit, &Edit) -> f32) -> Option<&Edit> {
        let cost = |i: usize| -> f32 {
            near.iter().map(|&(d, j)| Self::weight(d) * gap(&self.examples[i].edit, &self.examples[j].edit)).sum()
        };
        let best = near.iter().map(|&(_, i)| (cost(i), i)).min_by(|a, b| a.0.total_cmp(&b.0))?;
        Some(&self.examples[best.1].edit)
    }

    /// Settings for a photo; geometry, masks, lens corrections and profile stay `current`.
    fn predict(&self, near: &[Near], c: &Context, current: &Edit) -> Edit {
        let mut e = Edit {
            geometry: current.geometry,
            masks: current.masks.clone(),
            lens: current.lens,
            camera_profile: current.camera_profile.clone(),
            look: current.look,
            ..Default::default()
        };
        for &k in &self.knobs {
            let v = weighted_median(self.values(near, k));
            // Exposure in hundredths, the rest in whole units, as the sliders show them.
            let unit = if k == Knob::Tone(0) { 100.0 } else { 1.0 };
            k.set(&mut e, c, (v * unit).round() / unit);
        }
        if let Some(x) = self.central(near, |a, b| f32::from(a.look != b.look)) {
            e.look = x.look;
        }
        if let Some(x) = self.central(near, curve_gap) {
            e.curves = x.curves.clone();
        }
        if let Some(x) = self.central(near, grading_gap) {
            e.grading = x.grading;
        }
        e
    }

    /// `None` without any example.
    pub fn suggest(&self, photo: Id, shot: &Shot, c: &Context, current: &Edit, threshold: f32) -> Option<Suggestion> {
        let near = self.near(shot, c, |e| e.photo != photo);
        if near.is_empty() {
            return None;
        }
        let edit = self.predict(&near, c, current);
        let (confidence, doubts) = self.judge(&near, c, &edit, threshold);
        Some(Suggestion { photo, edit, confidence, doubts, examples: self.shown(&near) })
    }

    /// Confidence in settings coming from elsewhere, against what the user did with
    /// similar photos.
    pub fn check(&self, photo: Id, shot: &Shot, c: &Context, edit: &Edit, threshold: f32) -> (f32, Vec<Doubt>, Vec<Neighbour>) {
        let near = self.near(shot, c, |e| e.photo != photo);
        let (confidence, doubts) = self.judge(&near, c, edit, threshold);
        (confidence, doubts, self.shown(&near))
    }

    fn shown(&self, near: &[Near]) -> Vec<Neighbour> {
        let show = |&(distance, i): &Near| {
            let e = &self.examples[i];
            Neighbour { photo: e.photo, name: e.name.clone(), distance }
        };
        near.iter().take_while(|n| n.0 <= COMPARABLE).map(show).collect()
    }

    /// Three signals, each from 0 to 1. The threshold reads directly: at 0.5, at least
    /// 3 comparable photos, which differ by a noticeable step at most, and settings at
    /// most one step beyond what the user did.
    fn judge(&self, near: &[Near], c: &Context, edit: &Edit, threshold: f32) -> (f32, Vec<Doubt>) {
        let close: Vec<Near> = near.iter().copied().filter(|n| n.0 <= COMPARABLE).collect();
        let few = (close.len() as f32 / 6.0).min(1.0);

        // Disagreement: mean gap to the weighted median, for the worst setting.
        let used = if close.is_empty() { near } else { &close };
        let mut worst = (0.0, String::new());
        let mut disagree = |gaps: Vec<(f32, f32)>, step: f32, name: &dyn Fn() -> String| {
            let w: f32 = gaps.iter().map(|g| g.1).sum();
            let s = gaps.iter().map(|g| g.0 * g.1).sum::<f32>() / w.max(1e-6) / step;
            if s > worst.0 {
                worst = (s, name());
            }
        };
        for &k in &self.knobs {
            let v = self.values(used, k);
            let m = weighted_median(v.clone());
            disagree(v.iter().map(|&(x, w)| ((x - m).abs(), w)).collect(), k.step(), &|| k.french());
        }
        let block = |gap: &dyn Fn(&Edit, &Edit) -> f32| -> Vec<(f32, f32)> {
            let Some(m) = self.central(used, gap) else { return vec![] };
            used.iter().map(|&(d, i)| (gap(m, &self.examples[i].edit), Self::weight(d))).collect()
        };
        disagree(block(&curve_gap), CURVE_STEP, &|| "courbes".into());
        disagree(block(&grading_gap), GRADING_STEP, &|| "virage par zone".into());
        disagree(block(&|a, b| f32::from(a.look != b.look)), 0.4, &|| "rendu de départ".into());
        let agree = 1.0 / (1.0 + worst.0 * worst.0);

        // Beyond habits: with enough comparable photos, theirs; otherwise all of them.
        let everyone: Vec<Near>;
        let reference: &[Near] = if close.len() >= 3 {
            &close
        } else {
            everyone = (0..self.examples.len()).map(|i| (0.0, i)).collect();
            &everyone
        };
        let mut beyond = (0.0, String::new());
        let mut exceed = |s: f32, name: &dyn Fn() -> String| {
            if s > beyond.0 {
                beyond = (s, name());
            }
        };
        if !reference.is_empty() {
            for &k in &self.knobs {
                let v = k.get(edit, c);
                let theirs = reference.iter().map(|&(_, i)| k.get(&self.examples[i].edit, &self.examples[i].context));
                let (lo, hi) = theirs.fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
                // Rounding of the suggestion is no departure from habits.
                exceed(((lo - v).max(v - hi) / k.step() - 0.1).max(0.0), &|| k.french());
            }
            let closest = |gap: &dyn Fn(&Edit, &Edit) -> f32| {
                reference.iter().map(|&(_, i)| gap(edit, &self.examples[i].edit)).fold(f32::MAX, f32::min)
            };
            exceed(closest(&curve_gap) / CURVE_STEP, &|| "courbes".into());
            exceed(closest(&grading_gap) / GRADING_STEP, &|| "virage par zone".into());
            exceed(closest(&|a, b| f32::from(a.look != b.look)) * 1.2, &|| "rendu de départ".into());
        }
        let usual = 1.0 / (1.0 + beyond.0 * beyond.0);

        let mut doubts = vec![];
        let mut raise = |kind, score: f32, message: String| {
            if score < threshold {
                doubts.push(Doubt { kind, score, message });
            }
        };
        raise(DoubtKind::FewExamples, few, match close.len() {
            0 => "Aucune retouche comparable.".into(),
            1 => "Une seule retouche comparable.".into(),
            n => format!("Seulement {n} retouches comparables."),
        });
        raise(DoubtKind::Contradictory, agree, format!("Retouches comparables contradictoires, surtout : {}.", worst.1));
        raise(DoubtKind::Unusual, usual, format!("Réglage loin de vos habitudes : {}.", beyond.1));
        (few.min(agree).min(usual), doubts)
    }
}

// ---------------------------------------------------------------- habits

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Typical {
    pub setting: String,
    pub median: f32,
    /// Half of the values lie between these.
    pub low: f32,
    pub high: f32,
    /// Share of the photos where it is not zero.
    pub used: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// For example `light: overcast or shade`.
    pub context: String,
    pub photos: usize,
    /// Settings used in at least a quarter of the photos, most used first.
    pub settings: Vec<Typical>,
    /// Shares of the photos.
    pub custom_curves: f32,
    pub colour_grading: f32,
    pub black_and_white: f32,
    pub looks: Vec<(Look, f32)>,
}

impl Style {
    /// Typical settings overall, then by light, colour of the light, ISO, camera and lens.
    /// Groups of fewer than 3 photos say nothing of habits and are left out.
    pub fn habits(&self) -> Vec<Group> {
        type Key = fn(&Example) -> Option<String>;
        let dimensions: [Key; 6] = [
            |_| Some("all photos".into()),
            |e| {
                let name = match light(&e.shot)? {
                    l if l >= 13.0 => "bright daylight",
                    l if l >= 9.0 => "overcast or shade",
                    l if l >= 5.0 => "dim or indoors",
                    _ => "night",
                };
                Some(format!("light: {name}"))
            },
            |e| {
                let name = match e.context.temp {
                    t if t < 3800.0 => "warm artificial (below 3800 K)",
                    t if t < 6000.0 => "neutral (3800 to 6000 K)",
                    _ => "cool (above 6000 K)",
                };
                Some(format!("light colour: {name}"))
            },
            |e| {
                let name = match e.shot.iso? {
                    ..=400 => "up to 400",
                    401..=1600 => "401 to 1600",
                    1601..=6400 => "1601 to 6400",
                    _ => "above 6400",
                };
                Some(format!("ISO: {name}"))
            },
            |e| Some(format!("camera: {}", e.shot.camera)),
            |e| Some(format!("lens: {}", e.shot.lens)),
        ];
        let mut out = vec![];
        for key in dimensions {
            let mut groups = std::collections::BTreeMap::<String, Vec<&Example>>::new();
            for e in &self.examples {
                if let Some(k) = key(e) {
                    groups.entry(k).or_default().push(e);
                }
            }
            let mut groups: Vec<_> = groups.into_iter().filter(|g| g.1.len() >= 3).collect();
            groups.sort_by_key(|g| std::cmp::Reverse(g.1.len()));
            groups.truncate(8);
            out.extend(groups.into_iter().map(|(context, e)| self.group(context, &e)));
        }
        out
    }

    fn group(&self, context: String, e: &[&Example]) -> Group {
        let n = e.len() as f32;
        let share = |f: &dyn Fn(&Edit) -> bool| e.iter().filter(|e| f(&e.edit)).count() as f32 / n;
        let mut settings: Vec<Typical> = self
            .knobs
            .iter()
            .filter_map(|k| {
                let mut v: Vec<f32> = e.iter().map(|e| k.get(&e.edit, &e.context)).collect();
                let used = v.iter().filter(|x| x.abs() > 0.01 * k.step()).count() as f32 / n;
                v.sort_by(f32::total_cmp);
                let [low, median, high] = [0.25, 0.5, 0.75].map(|q| quantile(&v, q));
                (used >= 0.25).then(|| Typical { setting: k.name(), median, low, high, used })
            })
            .collect();
        settings.sort_by(|a, b| b.used.total_cmp(&a.used));
        let looks = [Look::Camera, Look::Neutral, Look::Linear].map(|l| (l, share(&|e| e.look == l)));
        Group {
            context,
            photos: e.len(),
            settings,
            custom_curves: share(&|e| curve_gap(e, &Edit::default()) > 0.005),
            colour_grading: share(&|e| grading_gap(e, &Edit::default()) > 1.0),
            black_and_white: share(&|e| e.tone.saturation <= -99.0),
            looks: looks.into_iter().filter(|l| l.1 > 0.0).collect(),
        }
    }
}

// ---------------------------------------------------------------- evaluation

/// Mean gaps to what the user chose, in noticeable steps per setting: 0 is perfect.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gaps {
    pub photos: usize,
    pub suggestion: f32,
    /// Baseline: photo left unedited.
    pub no_edit: f32,
    /// Baseline: the user's median settings, the same for every photo.
    pub median_edit: f32,
    /// Mean error on the exposure, in EV, in the same order.
    pub exposure_ev: [f32; 3],
}

/// Each edited photo is predicted from the others, then compared with the user's choice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    /// Every other photo may serve as an example.
    pub all: Gaps,
    /// Photos of the same moment (30 minutes) left out as well: shots of a burst look
    /// alike and are edited alike, which flatters the figure above.
    pub without_same_moment: Gaps,
    /// Part of `without_same_moment` that raised no doubt, and the part that did.
    pub sure: Gaps,
    pub doubtful: Gaps,
}

/// Day and minute of the day.
fn moment(s: &Shot) -> Option<(&str, i32)> {
    let t = s.taken.as_deref()?;
    let minute = t.get(11..13)?.parse::<i32>().ok()? * 60 + t.get(14..16)?.parse::<i32>().ok()?;
    Some((t.get(..10)?, minute))
}

fn same_moment(a: &Shot, b: &Shot) -> bool {
    matches!((moment(a), moment(b)), (Some(a), Some(b)) if a.0 == b.0 && (a.1 - b.1).abs() <= 30)
}

impl Style {
    /// Limited to the 2,000 first examples, the most recent ones.
    pub fn evaluate(&self, threshold: f32) -> Evaluation {
        // Settings the user never touches would only dilute the differences.
        let knobs: Vec<Knob> =
            self.knobs.iter().copied().filter(|k| self.examples.iter().any(|e| k.get(&e.edit, &e.context).abs() > 0.05 * k.step())).collect();
        let run = |apart: bool| -> Vec<(bool, [f32; 3], [f32; 3])> {
            (0..self.examples.len().min(2000))
                .into_par_iter()
                .filter_map(|i| {
                    let me = &self.examples[i];
                    let allowed = |e: &Example| e.photo != me.photo && !(apart && same_moment(&e.shot, &me.shot));
                    let near = self.near(&me.shot, &me.context, allowed);
                    if near.is_empty() {
                        return None;
                    }
                    let guess = self.predict(&near, &me.context, &Edit::default());
                    let sure = self.judge(&near, &me.context, &guess, threshold).1.is_empty();
                    let others: Vec<&Example> = self.examples.iter().filter(|e| allowed(e)).collect();
                    let (mut gaps, mut ev) = ([0.0; 3], [0.0; 3]);
                    for &k in &knobs {
                        let truth = k.get(&me.edit, &me.context);
                        let mut v: Vec<f32> = others.iter().map(|e| k.get(&e.edit, &e.context)).collect();
                        let mid = v.len() / 2;
                        let median = *v.select_nth_unstable_by(mid, f32::total_cmp).1;
                        let g = [k.get(&guess, &me.context), 0.0, median].map(|x| (x - truth).abs());
                        for (sum, g) in gaps.iter_mut().zip(g) {
                            *sum += g / k.step() / knobs.len() as f32;
                        }
                        if k == Knob::Tone(0) {
                            ev = g;
                        }
                    }
                    Some((sure, gaps, ev))
                })
                .collect()
        };
        let mean = |v: &[(bool, [f32; 3], [f32; 3])], keep: &dyn Fn(bool) -> bool| -> Gaps {
            let v: Vec<_> = v.iter().filter(|x| keep(x.0)).collect();
            let n = v.len().max(1) as f32;
            let m = |f: &dyn Fn(&(bool, [f32; 3], [f32; 3])) -> f32| v.iter().map(|x| f(x)).sum::<f32>() / n + 0.0;
            Gaps {
                photos: v.len(),
                suggestion: m(&|x| x.1[0]),
                no_edit: m(&|x| x.1[1]),
                median_edit: m(&|x| x.1[2]),
                exposure_ev: std::array::from_fn(|i| m(&|x| x.2[i])),
            }
        };
        let (all, apart) = (run(false), run(true));
        Evaluation {
            all: mean(&all, &|_| true),
            without_same_moment: mean(&apart, &|_| true),
            sure: mean(&apart, &|s| s),
            doubtful: mean(&apart, &|s| !s),
        }
    }
}
