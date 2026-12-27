//! Exchange with Lightroom / Camera Raw in XMP format (`crs`).
//!
//! The translation is approximate: sliders share the same names and units, but the
//! two rendering engines differ. Exact settings travel separately, as JSON, in
//! Chambre noire's own namespace.
use crate::params::{Curve, Edit, Geometry, Grade, Preset, Setting, WhiteBalance};
use anyhow::{Context, Result, anyhow, bail};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::ops::Range;
use std::path::Path;

pub const NS_CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
/// Namespace of the complete Chambre noire settings.
pub const NS_CN: &str = "https://chambre-noire.invalid/ns/1.0/";
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NS_TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
/// Format version of the embedded settings.
const EDIT_VERSION: u32 = 1;

/// Lightroom color bands, in the order of `params::BAND_NAMES`.
const BANDS: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];
/// Color grading hue and saturation: shadows, midtones, highlights.
const GRADES: [[&str; 2]; 3] = [
    ["SplitToningShadowHue", "SplitToningShadowSaturation"],
    ["ColorGradeMidtoneHue", "ColorGradeMidtoneSat"],
    ["SplitToningHighlightHue", "SplitToningHighlightSaturation"],
];
const CURVES: [&str; 4] = ["ToneCurvePV2012", "ToneCurvePV2012Red", "ToneCurvePV2012Green", "ToneCurvePV2012Blue"];

const TEMP_RANGE: (f32, f32) = (2000.0, 14000.0);

type NumField = (&'static str, f32, f32, Setting, fn(&mut Edit) -> &mut f32);
/// Settings carried over as is: crs key, bounds, setting, field.
const DIRECT: [NumField; 13] = [
    ("Exposure2012", -5.0, 5.0, Setting::Exposure, |e| &mut e.tone.exposure),
    ("Contrast2012", -100.0, 100.0, Setting::Contrast, |e| &mut e.tone.contrast),
    ("Highlights2012", -100.0, 100.0, Setting::Highlights, |e| &mut e.tone.highlights),
    ("Shadows2012", -100.0, 100.0, Setting::Shadows, |e| &mut e.tone.shadows),
    ("Whites2012", -100.0, 100.0, Setting::Whites, |e| &mut e.tone.whites),
    ("Blacks2012", -100.0, 100.0, Setting::Blacks, |e| &mut e.tone.blacks),
    ("Texture", -100.0, 100.0, Setting::Texture, |e| &mut e.tone.texture),
    ("Clarity2012", -100.0, 100.0, Setting::Clarity, |e| &mut e.tone.clarity),
    ("Vibrance", -100.0, 100.0, Setting::Vibrance, |e| &mut e.vibrance),
    ("Saturation", -100.0, 100.0, Setting::Saturation, |e| &mut e.tone.saturation),
    // Lightroom goes up to 150, Chambre noire stops at 100.
    ("Sharpness", 0.0, 100.0, Setting::Sharpen, |e| &mut e.sharpen),
    ("LuminanceSmoothing", 0.0, 100.0, Setting::NoiseLuma, |e| &mut e.noise_luma),
    ("ColorNoiseReduction", 0.0, 100.0, Setting::NoiseColor, |e| &mut e.noise_color),
];

/// Settings without an equivalent, reported when they differ from their neutral value.
const UNSUPPORTED: [(&str, &[(&str, f32)]); 17] = [
    ("Courbe paramétrique", &[
        ("ParametricShadows", 0.0),
        ("ParametricDarks", 0.0),
        ("ParametricLights", 0.0),
        ("ParametricHighlights", 0.0),
    ]),
    ("Réglages fins du virage (balance, fusion, luminance, virage global)", &[
        ("SplitToningBalance", 0.0),
        ("ColorGradeBlending", 50.0),
        ("ColorGradeShadowLum", 0.0),
        ("ColorGradeMidtoneLum", 0.0),
        ("ColorGradeHighlightLum", 0.0),
        ("ColorGradeGlobalSat", 0.0),
        ("ColorGradeGlobalLum", 0.0),
    ]),
    ("Réglages fins de la netteté (rayon, détail, masquage)", &[
        ("SharpenRadius", 1.0),
        ("SharpenDetail", 25.0),
        ("SharpenEdgeMasking", 0.0),
    ]),
    ("Réglages fins de la réduction du bruit", &[
        ("LuminanceNoiseReductionDetail", 50.0),
        ("LuminanceNoiseReductionContrast", 0.0),
        ("ColorNoiseReductionDetail", 50.0),
        ("ColorNoiseReductionSmoothness", 50.0),
    ]),
    ("Correction du voile", &[("Dehaze", 0.0)]),
    ("Grain", &[("GrainAmount", 0.0)]),
    ("Vignettage après recadrage", &[("PostCropVignetteAmount", 0.0)]),
    ("Vignettage et distorsion manuels", &[("VignetteAmount", 0.0), ("LensManualDistortionAmount", 0.0)]),
    ("Suppression manuelle des franges", &[("DefringePurpleAmount", 0.0), ("DefringeGreenAmount", 0.0)]),
    ("Perspective", &[
        ("PerspectiveUpright", 0.0),
        ("PerspectiveVertical", 0.0),
        ("PerspectiveHorizontal", 0.0),
        ("PerspectiveRotate", 0.0),
        ("PerspectiveAspect", 0.0),
        ("PerspectiveScale", 100.0),
        ("PerspectiveX", 0.0),
        ("PerspectiveY", 0.0),
    ]),
    ("Étalonnage des primaires", &[
        ("ShadowTint", 0.0),
        ("RedHue", 0.0),
        ("RedSaturation", 0.0),
        ("GreenHue", 0.0),
        ("GreenSaturation", 0.0),
        ("BlueHue", 0.0),
        ("BlueSaturation", 0.0),
    ]),
    ("Mode HDR", &[("HDREditMode", 0.0)]),
    ("Saturation de la courbe", &[("CurveRefineSaturation", 100.0)]),
    ("Balance des blancs relative (images non RAW)", &[("IncrementalTemperature", 0.0), ("IncrementalTint", 0.0)]),
    ("Corrections optiques (réglées image par image dans Chambre noire)", &[
        ("LensProfileEnable", 0.0),
        ("AutoLateralCA", 0.0),
    ]),
    ("Réglages automatiques", &[("AutoExposure", 0.0), ("AutoTone", 0.0)]),
    // 2003 and 2010 processes, superseded by the "2012" keys.
    ("Réglages d'un ancien processus Lightroom", &[
        ("Exposure", 0.0),
        ("Contrast", 0.0),
        ("Shadows", 0.0),
        ("Brightness", 0.0),
        ("FillLight", 0.0),
        ("HighlightRecovery", 0.0),
        ("Clarity", 0.0),
    ]),
];

/// Local correction lists, reported as soon as they hold an item.
const LOCAL: [(&str, &str); 8] = [
    ("MaskGroupBasedCorrections", "Masques"),
    ("GradientBasedCorrections", "Filtres gradués"),
    ("CircularGradientBasedCorrections", "Filtres radiaux"),
    ("PaintBasedCorrections", "Pinceaux de retouche"),
    ("RetouchAreas", "Corrections de défauts"),
    ("RetouchInfo", "Corrections de défauts"),
    ("RedEyeInfo", "Yeux rouges"),
    ("RangeMaskMapInfo", "Masques par plage"),
];

/// Descriptive or secondary keys: nothing to report.
const KNOWN: [&str; 25] = [
    "Version", "CompatibleVersion", "ProcessVersion", "UUID", "Cluster", "HasSettings", "AlreadyApplied",
    "AllowFilters", "RawFileName", "ParametricShadowSplit", "ParametricMidtoneSplit", "ParametricHighlightSplit",
    "ColorGradeGlobalHue", "GrainSize", "GrainFrequency", "HDRMaxValue", "SDRBrightness", "SDRContrast", "SDRClarity",
    "SDRHighlights", "SDRShadows", "SDRWhites", "SDRBlend", "Temperature", "Tint",
];
const KNOWN_PREFIXES: [&str; 12] = [
    "Supports", "Requires", "ShowIn", "Crop", "DefringePurpleHue", "DefringeGreenHue", "PostCropVignette", "Vignette",
    "Upright", "LensProfile", "Override", "GrayMixer",
];

// ---------------------------------------------------------------- reading

#[derive(Default)]
struct Props<'a, 'i> {
    text: BTreeMap<&'a str, String>,
    nodes: BTreeMap<&'a str, Node<'a, 'i>>,
}

fn is(n: Node, ns: &str, name: &str) -> bool {
    n.tag_name().namespace() == Some(ns) && n.tag_name().name() == name
}

/// Top-level `rdf:Description` blocks.
fn descriptions<'a, 'i>(doc: &'a Document<'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    doc.descendants()
        .find(|n| is(*n, NS_RDF, "RDF"))
        .into_iter()
        .flat_map(|r| r.children().filter(|n| is(*n, NS_RDF, "Description")))
}

fn items<'a, 'i>(n: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    n.descendants().filter(|n| is(*n, NS_RDF, "li"))
}

impl<'a, 'i> Props<'a, 'i> {
    fn read(doc: &'a Document<'i>, ns: &str) -> Self {
        let mut p = Props::default();
        for d in descriptions(doc) {
            for a in d.attributes().filter(|a| a.namespace() == Some(ns)) {
                p.text.insert(a.name(), a.value().trim().into());
            }
            for c in d.children().filter(|c| c.is_element() && c.tag_name().namespace() == Some(ns)) {
                if !c.children().any(|x| x.is_element()) {
                    // Text may be split into several nodes by a comment or a CDATA section.
                    let t: String = c.children().filter_map(|x| x.is_text().then(|| x.text()).flatten()).collect();
                    p.text.insert(c.tag_name().name(), t.trim().into());
                }
                p.nodes.insert(c.tag_name().name(), c);
            }
        }
        p
    }

    fn get(&self, k: &str) -> Option<&str> {
        self.text.get(k).map(String::as_str).filter(|s| !s.is_empty())
    }

    fn flag(&self, k: &str) -> bool {
        self.get(k).is_some_and(truthy)
    }

    /// Value, or first item of a language alternative.
    fn label(&self, k: &str) -> Option<String> {
        let s = match self.get(k) {
            Some(s) => s.to_owned(),
            None => items(*self.nodes.get(k)?).find_map(|l| l.text())?.trim().to_owned(),
        };
        (!s.is_empty()).then_some(s)
    }

    /// `None` if the setting is missing or unreadable; the latter is reported.
    fn num(&self, k: &str, warn: &mut Vec<String>) -> Option<f32> {
        let s = self.get(k)?;
        match s.parse::<f32>() {
            Ok(v) if v.is_finite() => Some(v),
            _ => {
                let short: String = s.chars().take(40).collect();
                warn.push(format!("Valeur invalide ignorée : {k} = « {short} »."));
                None
            }
        }
    }

    fn ranged(&self, k: &str, lo: f32, hi: f32, warn: &mut Vec<String>) -> Option<f32> {
        let v = self.num(k, warn)?;
        let c = v.clamp(lo, hi);
        if c != v {
            warn.push(format!("Valeur hors limites ramenée à {c} : {k} = {v}."));
        }
        Some(c)
    }
}

fn truthy(s: &str) -> bool {
    s.eq_ignore_ascii_case("true") || s == "1"
}

/// Reads a Lightroom preset or `.xmp` sidecar. The list describes, in French for
/// the end user, what is ignored or approximated.
pub fn import_preset(path: &Path) -> Result<(Preset, Vec<String>)> {
    let bytes = std::fs::read(path).with_context(|| format!("lecture de {}", path.display()))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| anyhow!("{} n'est pas un XMP en UTF-8", path.display()))?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    import_str(text, &stem).with_context(|| format!("import de {}", path.display()))
}

/// Like [`import_preset`], from XMP text; `fallback_name` is used if the preset has no name.
pub fn import_str(xmp: &str, fallback_name: &str) -> Result<(Preset, Vec<String>)> {
    let doc = Document::parse(clean(xmp)).context("XML invalide")?;
    let p = Props::read(&doc, NS_CRS);
    if p.text.is_empty() && p.nodes.is_empty() {
        bail!("ce fichier ne contient aucun réglage Lightroom");
    }
    let mut warn = vec![];
    let r = interpret(&p, &mut warn);
    if p.flag("HasCrop") {
        warn.push("Recadrage : ignoré à l'import.".into());
    }
    let name = p.label("Name").unwrap_or_else(|| fallback_name.to_owned());
    let preset = Preset { name, include_wb: r.has_wb, include_masks: false, only: Some(r.present), edit: r.edit };
    Ok((preset, warn))
}

/// crs settings translated into ours; those missing from the XMP are neutral in `edit`.
struct Translated {
    edit: Edit,
    present: Vec<Setting>,
    has_wb: bool,
}

fn interpret(p: &Props, warn: &mut Vec<String>) -> Translated {
    let mut e = Edit::default();
    let mut present = vec![];
    let gray = p.flag("ConvertToGrayscale");

    for (key, lo, hi, setting, field) in &DIRECT {
        if let Some(v) = p.ranged(key, *lo, *hi, warn) {
            *field(&mut e) = v;
            present.push(*setting);
        }
    }

    for (i, name) in BANDS.iter().enumerate() {
        let mut read = |key: String, to: &mut f32, s: Setting| {
            if let Some(v) = p.ranged(&key, -100.0, 100.0, warn) {
                *to = v;
                present.push(s);
            }
        };
        let (b, n) = (&mut e.bands[i], i as u8);
        read(format!("HueAdjustment{name}"), &mut b.hue, Setting::BandHue(n));
        read(format!("SaturationAdjustment{name}"), &mut b.sat, Setting::BandSat(n));
        // In black and white, Lightroom replaces the color luminances with its gray mixer.
        let lum = if gray { format!("GrayMixer{name}") } else { format!("LuminanceAdjustment{name}") };
        read(lum, &mut b.lum, Setting::BandLum(n));
    }

    for (i, [hue, sat]) in GRADES.into_iter().enumerate() {
        let amount = p.ranged(sat, 0.0, 100.0, warn);
        let h = p.ranged(hue, 0.0, 360.0, warn);
        // The hue of a null grade is meaningless.
        let h = h.filter(|_| amount != Some(0.0));
        e.grading[i] = Grade { hue: h.map_or(0.0, hue_from_lr), amount: amount.unwrap_or(0.0) };
        present.extend(h.map(|_| Setting::GradeHue(i as u8)));
        present.extend(amount.map(|_| Setting::GradeAmount(i as u8)));
    }
    if e.grading.iter().any(|g| g.amount != 0.0) {
        warn.push("Virage approché : teintes converties, étendue des zones tonales différente.".into());
    }

    let cv = &mut e.curves;
    let curves = [
        (&mut cv.rgb, Setting::CurveRgb),
        (&mut cv.r, Setting::CurveR),
        (&mut cv.g, Setting::CurveG),
        (&mut cv.b, Setting::CurveB),
    ];
    for (key, (c, setting)) in CURVES.iter().zip(curves) {
        let read = match p.nodes.get(key) {
            Some(n) => read_curve(key, *n, warn),
            None if setting == Setting::CurveRgb => match p.get("ToneCurveName2012") {
                Some("Linear") => Some(Curve::default()),
                Some("Medium Contrast") => Some(curve255(&[[32, 22], [64, 56], [128, 128], [192, 196]])),
                Some("Strong Contrast") => Some(curve255(&[[32, 16], [64, 50], [128, 128], [192, 202]])),
                _ => None,
            },
            None => None,
        };
        if let Some(v) = read {
            *c = v;
            present.push(setting);
        }
    }

    let has_wb = read_wb(p, &mut e, warn);

    if gray {
        e.tone.saturation = -100.0;
        if !present.contains(&Setting::Saturation) {
            present.push(Setting::Saturation);
        }
        warn.push(
            "Noir et blanc approché : saturation à -100, mélangeur de gris converti en luminosité des plages.".into(),
        );
    }

    report_unsupported(p, warn);
    Translated { edit: e, present, has_wb }
}

/// Returns true if the preset sets a white balance.
fn read_wb(p: &Props, e: &mut Edit, warn: &mut Vec<String>) -> bool {
    let mode = p.get("WhiteBalance");
    // "As Shot" wins: Lightroom sometimes adds the temperature read from the original image.
    if mode == Some("As Shot") {
        e.wb = WhiteBalance::AsShot;
        return true;
    }
    if mode == Some("Auto") && p.get("Temperature").is_none() {
        warn.push("Balance des blancs automatique ignorée : elle dépend de l'image.".into());
        return false;
    }
    let temp = p.ranged("Temperature", TEMP_RANGE.0, TEMP_RANGE.1, warn);
    let tint = p.ranged("Tint", -150.0, 150.0, warn);
    let named = match mode {
        Some("Daylight") => Some((5500.0, 10.0)),
        Some("Cloudy") => Some((6500.0, 10.0)),
        Some("Shade") => Some((7500.0, 10.0)),
        Some("Tungsten") => Some((2850.0, 0.0)),
        Some("Fluorescent") => Some((3800.0, 21.0)),
        Some("Flash") => Some((5500.0, 0.0)),
        _ => None,
    };
    let (temp, tint) = match (temp, named) {
        (Some(t), _) => {
            if tint.is_none() {
                warn.push("Température sans teinte : teinte mise à 0.".into());
            }
            (t, tint.unwrap_or(0.0))
        }
        (None, Some(n)) => n,
        (None, None) => {
            if tint.is_some() || mode.is_some() {
                warn.push("Balance des blancs incomplète (sans température) : ignorée.".into());
            }
            return false;
        }
    };
    e.wb = WhiteBalance::Custom { temp, tint };
    warn.push("Balance des blancs approchée : l'échelle de Lightroom dépend de son profil d'appareil.".into());
    true
}

fn curve255(mid: &[[u8; 2]]) -> Curve {
    let mid = mid.iter().map(|p| p.map(|v| v as f32 / 255.0));
    Curve(std::iter::once([0.0, 0.0]).chain(mid).chain([[1.0, 1.0]]).collect())
}

fn read_curve(key: &str, n: Node, warn: &mut Vec<String>) -> Option<Curve> {
    let mut bad = 0;
    let mut pts: Vec<[f32; 2]> = vec![];
    for li in items(n) {
        let v: Vec<f32> = li.text().unwrap_or("").split(',').filter_map(|s| s.trim().parse().ok()).collect();
        match v[..] {
            [x, y] if x.is_finite() && y.is_finite() => {
                if !(0.0..=255.0).contains(&x) || !(0.0..=255.0).contains(&y) {
                    bad += 1;
                }
                pts.push([x.clamp(0.0, 255.0) / 255.0, y.clamp(0.0, 255.0) / 255.0]);
            }
            _ => bad += 1,
        }
    }
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
    pts.dedup_by(|b, a| a[0] == b[0]);
    if bad > 0 {
        warn.push(format!("Courbe {key} : {bad} point(s) invalide(s) ou hors limites."));
    }
    if pts.len() < 2 {
        warn.push(format!("Courbe {key} inexploitable : ignorée."));
        return None;
    }
    Some(Curve(pts))
}

fn has_active(p: &Props, k: &str) -> bool {
    p.nodes.get(k).is_some_and(|n| n.descendants().any(|d| d.attribute((NS_CRS, "Active")).is_some_and(truthy)))
}

fn has_point_color(p: &Props) -> bool {
    // -1 means "empty slot".
    p.nodes.get("PointColors").is_some_and(|n| {
        items(*n).any(|l| l.text().unwrap_or("").split(',').any(|v| v.trim().parse::<f32>().is_ok_and(|v| v != -1.0)))
    })
}

fn report_unsupported(p: &Props, warn: &mut Vec<String>) {
    let mut known: BTreeSet<&str> = KNOWN.into_iter().collect();
    known.extend(DIRECT.iter().map(|d| d.0));
    known.extend(GRADES.iter().flatten());
    for (label, keys) in UNSUPPORTED {
        let mut set = vec![];
        for (k, neutral) in keys {
            known.insert(k);
            let on = match p.get(k) {
                None => false,
                Some(s) => s.parse::<f32>().map_or(truthy(s), |v| v != *neutral),
            };
            if on {
                set.push(format!("{k} = {}", p.get(k).unwrap_or_default()));
            }
        }
        if !set.is_empty() {
            warn.push(format!("{label} : ignoré ({}).", set.join(", ")));
        }
    }

    let mut seen = BTreeSet::new();
    for (k, label) in LOCAL {
        let n = p.nodes.get(k).map_or(0, |n| n.descendants().filter(|x| is(*x, NS_RDF, "li")).count());
        if n > 0 && seen.insert(label) {
            warn.push(format!("{label} Lightroom : ignorés."));
        }
    }
    let has_table = |k: &&str| k.starts_with("Table_") || matches!(*k, "RGBTable" | "LookTable");
    if p.nodes.get("FilterList").is_some_and(|n| items(*n).next().is_some()) || p.text.keys().any(|k| has_table(k)) {
        warn.push("Filtre compressé propre à Adobe (FilterList / Table_*) : ignoré, format non documenté.".into());
    }
    if has_active(p, "LensBlur") {
        warn.push("Flou de l'objectif simulé : ignoré.".into());
    }
    if has_point_color(p) {
        warn.push("Couleur ponctuelle (PointColors) : ignorée.".into());
    }
    if let Some(look) = p.nodes.get("Look") {
        let name = look.descendants().find_map(|d| {
            d.attribute((NS_CRS, "Name")).map(str::to_owned).or_else(|| {
                let n = d.children().find(|c| is(*c, NS_CRS, "Name"))?;
                n.descendants().filter_map(|t| t.text()).map(str::trim).find(|t| !t.is_empty()).map(str::to_owned)
            })
        });
        if let Some(n) = name {
            warn.push(format!("Profil « {n} » non repris : le rendu de départ de Chambre noire est différent."));
        }
    }
    if let Some(n) = p.get("CameraProfile") {
        warn.push(format!("Profil d'appareil « {n} » non repris."));
    }

    let unknown: Vec<&str> = p
        .text
        .iter()
        .filter(|(k, v)| {
            !known.contains(**k)
                && !has_table(k)
                && !k.contains("Adjustment")
                && !KNOWN_PREFIXES.iter().any(|x| k.starts_with(x))
                && v.parse::<f32>().is_ok_and(|v| v != 0.0)
        })
        .map(|(k, _)| *k)
        .collect();
    if !unknown.is_empty() {
        warn.push(format!("Réglages non reconnus, ignorés : {}.", unknown.join(", ")));
    }
}

/// Lightroom hue (RGB wheel, degrees) and OKLCh hue of the matching pure colors.
const HUES: [[f32; 2]; 7] = [
    [0.0, 29.23],
    [60.0, 109.77],
    [120.0, 142.5],
    [180.0, 194.77],
    [240.0, 264.05],
    [300.0, 328.36],
    [360.0, 389.23],
];

fn lerp_hue(x: f32, from: usize) -> f32 {
    let to = 1 - from;
    let w = HUES.windows(2).find(|w| x <= w[1][from]).unwrap_or(&HUES[5..7]);
    let t = (x - w[0][from]) / (w[1][from] - w[0][from]);
    (w[0][to] + t * (w[1][to] - w[0][to])).rem_euclid(360.0)
}

fn hue_from_lr(h: f32) -> f32 {
    lerp_hue(h.rem_euclid(360.0), 0)
}

fn hue_to_lr(h: f32) -> f32 {
    let h = h.rem_euclid(360.0);
    lerp_hue(if h < HUES[0][1] { h + 360.0 } else { h }, 1)
}

// ---------------------------------------------------------------- writing

/// Image the crop refers to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Useful RAW dimensions, in sensor orientation (before EXIF orientation).
    pub w: u32,
    pub h: u32,
    /// EXIF orientation, 1..=8.
    pub orientation: u16,
}

/// Writing context; `Default` suits a sidecar without crop.
#[derive(Clone, Copy, Debug, Default)]
pub struct Target {
    pub frame: Option<Frame>,
    /// The DNG already holds the lens corrections (OpcodeList): do not ask
    /// Lightroom for them again.
    pub optics_embedded: bool,
}

/// Complete XMP without the crs geometry, which requires knowing the image: see
/// [`to_xmp_for`]. The exact settings, geometry included, are always there.
pub fn to_xmp(e: &Edit) -> String {
    wrap(&format!("<rdf:RDF xmlns:rdf=\"{NS_RDF}\">\n{}</rdf:RDF>", description(e, &Target::default(), "")))
}

/// Complete XMP for a given image, crop included.
pub fn to_xmp_for(e: &Edit, c: &Target) -> String {
    wrap(&format!("<rdf:RDF xmlns:rdf=\"{NS_RDF}\">\n{}</rdf:RDF>", description(e, c, "")))
}

fn wrap(rdf: &str) -> String {
    packet(&format!("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Chambre noire\">\n{rdf}\n</x:xmpmeta>"))
}

/// The trailing padding lets other software edit the XMP in place.
fn packet(body: &str) -> String {
    let pad = format!("{}\n", " ".repeat(99)).repeat(20);
    format!("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n{body}\n{pad}<?xpacket end=\"w\"?>")
}

/// Replaces the develop settings of an existing XMP and keeps the rest (keywords,
/// rating, author...). `None` if the original XMP is unreadable.
pub fn merge(old: &str, e: &Edit, c: &Target) -> Option<String> {
    let old = clean(old);
    let doc = Document::parse(old).ok()?;
    let rdf = doc.descendants().find(|n| is(*n, NS_RDF, "RDF"))?;
    let new_orientation = tiff_orientation(e, c).is_some();
    let ours = |ns: Option<&str>, name: &str| {
        matches!(ns, Some(NS_CRS | NS_CN)) || (new_orientation && ns == Some(NS_TIFF) && name == "Orientation")
    };
    let mut cuts: Vec<Range<usize>> = vec![];
    let mut about = "";
    for d in descriptions(&doc) {
        about = d.attribute((NS_RDF, "about")).unwrap_or(about);
        let other = |ns: Option<&str>, name: &str| !ours(ns, name) && (ns, name) != (Some(NS_RDF), "about");
        let keep = d.attributes().any(|a| other(a.namespace(), a.name()))
            || d.children().any(|n| n.is_element() && other(n.tag_name().namespace(), n.tag_name().name()));
        if !keep {
            // Block fully replaced: drop its line too, so that the XMP does not grow.
            let r = d.range();
            let start = old[..r.start].trim_end_matches([' ', '\t']).len();
            let end = r.end + old[r.end..].starts_with('\n') as usize;
            cuts.push(start..end);
            continue;
        }
        cuts.extend(d.attributes().filter(|a| ours(a.namespace(), a.name())).map(|a| a.range()));
        cuts.extend(
            d.children()
                .filter(|n| n.is_element() && ours(n.tag_name().namespace(), n.tag_name().name()))
                .map(|n| n.range()),
        );
    }
    let root = doc.root_element().range();
    let rdf = rdf.range();
    let end = rdf.start + old[rdf].rfind("</")?;
    cuts.push(end..end); // insertion point
    cuts.sort_by_key(|r| (r.start, r.end));
    let mut out = String::new();
    let mut at = root.start;
    for r in cuts {
        out.push_str(old.get(at..r.start)?);
        if r.is_empty() {
            out.push_str(&description(e, c, about));
        }
        at = r.end;
    }
    out.push_str(old.get(at..root.end)?);
    Document::parse(&out).ok()?;
    Some(packet(&out))
}

/// The settings as embedded in shared files: the camera profile is reduced to its file
/// name, as its full path may reveal the user name and means nothing elsewhere.
pub fn portable(e: &Edit) -> Edit {
    let mut e = e.clone();
    e.camera_profile = e.camera_profile.and_then(|p| {
        // Paths may come from either system.
        let s = p.to_string_lossy();
        s.rsplit(['/', '\\']).find(|s| !s.is_empty()).map(Into::into)
    });
    e
}

/// Reads back the complete Chambre noire settings; `Ok(None)` if there are none.
/// `camera_profile` only holds a file name there, see [`portable`].
pub fn from_xmp_embedded(xmp: &str) -> Result<Option<Edit>> {
    let xmp = clean(xmp);
    if !xmp.contains(NS_CN) {
        return Ok(None);
    }
    let doc = Document::parse(xmp).context("XMP invalide")?;
    let p = Props::read(&doc, NS_CN);
    let Some(json) = p.get("Edit") else { return Ok(None) };
    let v: u32 = p.get("EditVersion").and_then(|v| v.parse().ok()).unwrap_or(1);
    if v > EDIT_VERSION {
        bail!("réglages enregistrés par une version plus récente de Chambre noire");
    }
    Ok(Some(serde_json::from_str(json).context("réglages Chambre noire illisibles")?))
}

/// Develop settings changed by other software since we wrote the XMP.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalEdit {
    /// Our settings, with those that changed taken from the current crs values.
    pub edit: Edit,
    /// What could not be translated, in French for the end user.
    pub warnings: Vec<String>,
}

/// Compares the current crs settings with those written along with `ours`. Values are
/// compared, not text: a rewritten XMP or a new rating is not a change. `Ok(None)` if
/// nothing changed, or if the XMP does not record what we wrote.
pub fn external_edit(xmp: &str, ours: &Edit, frame: Option<&Frame>) -> Result<Option<ExternalEdit>> {
    let doc = Document::parse(clean(xmp)).context("XMP invalide")?;
    let cn = Props::read(&doc, NS_CN);
    let Some(written) = cn.get("Written") else { return Ok(None) };
    let old_doc = Document::parse(written).context("réglages Lightroom enregistrés illisibles")?;
    let (old, new) = (Props::read(&old_doc, NS_CRS), Props::read(&doc, NS_CRS));

    let mut warnings = vec![];
    let a = interpret(&old, &mut vec![]).edit;
    let b = interpret(&new, &mut warnings).edit;
    let mut edit = ours.clone();
    let mut changed = false;
    let differs = |s: Setting| {
        let mut t = a.clone();
        s.copy(&b, &mut t);
        t != a
    };
    use Setting::*;
    let direct = DIRECT.iter().map(|d| d.3).chain([CurveRgb, CurveR, CurveG, CurveB]);
    let bands = (0..8).flat_map(|i| [BandHue(i), BandSat(i), BandLum(i)]);
    let grades = (0..3).flat_map(|i| [GradeHue(i), GradeAmount(i)]);
    for s in direct.chain(bands).chain(grades).filter(|s| differs(*s)) {
        s.copy(&b, &mut edit);
        changed = true;
    }
    if a.wb != b.wb {
        edit.wb = b.wb;
        changed = true;
    }

    // Lens corrections, and everything we cannot translate.
    let (x, y) = (untranslated(&old), untranslated(&new));
    changed |= x != y;
    let on = |m: &BTreeMap<String, String>, k: &str| m.contains_key(k);
    if on(&x, "LensProfileEnable") != on(&y, "LensProfileEnable") {
        edit.lens.distortion = on(&y, "LensProfileEnable");
        edit.lens.vignetting = edit.lens.distortion;
    }
    if on(&x, "AutoLateralCA") != on(&y, "AutoLateralCA") {
        edit.lens.chromatic = on(&y, "AutoLateralCA");
    }

    let (p, q) = (read_crop(&old), read_crop(&new));
    let same = match (&p, &q) {
        (None, None) => true,
        (Some((p, a)), Some((q, b))) => p.iter().zip(q).all(|(p, q)| (p - q).abs() < 1e-4) && (a - b).abs() < 1e-2,
        _ => false,
    };
    if !same {
        changed = true;
        let full = Geometry { turns: ours.geometry.turns, ..Default::default() };
        match q {
            None => edit.geometry = full,
            Some((c, angle)) => match frame.and_then(|f| from_lr_crop(c, angle, f, full.turns)) {
                Some(g) => edit.geometry = g,
                None => warnings.push("Recadrage Lightroom non convertible : l'ancien est conservé.".into()),
            },
        }
    }
    Ok(changed.then_some(ExternalEdit { edit, warnings }))
}

/// Active settings without an equivalent, in a comparable form.
fn untranslated(p: &Props) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    // The last group belongs to older processes, which current settings override.
    for (k, neutral) in UNSUPPORTED[..UNSUPPORTED.len() - 1].iter().flat_map(|g| g.1) {
        let Some(s) = p.get(k) else { continue };
        let v = s.parse::<f32>().unwrap_or(if truthy(s) { 1.0 } else { 0.0 });
        if v != *neutral {
            m.insert(k.to_string(), v.to_string());
        }
    }
    // We never write any of these: their mere presence is a change.
    for k in LOCAL.iter().map(|l| l.0).chain(["FilterList"]) {
        if p.nodes.get(k).is_some_and(|n| items(*n).next().is_some()) {
            m.insert(k.into(), "1".into());
        }
    }
    if has_point_color(p) {
        m.insert("PointColors".into(), "1".into());
    }
    if has_active(p, "LensBlur") {
        m.insert("LensBlur".into(), "1".into());
    }
    if p.get("WhiteBalance") == Some("Auto") && p.get("Temperature").is_none() {
        m.insert("WhiteBalance".into(), "Auto".into());
    }
    m
}

/// Corners and angle of the Lightroom crop; `None` if it keeps the whole image.
fn read_crop(p: &Props) -> Option<([f64; 4], f64)> {
    if !p.flag("HasCrop") {
        return None;
    }
    let get = |k: &str| p.get(k)?.parse::<f64>().ok().filter(|v| v.is_finite());
    let c = [
        get("CropLeft").unwrap_or(0.0),
        get("CropTop").unwrap_or(0.0),
        get("CropRight").unwrap_or(1.0),
        get("CropBottom").unwrap_or(1.0),
    ];
    let angle = get("CropAngle").unwrap_or(0.0);
    (c != [0.0, 0.0, 1.0, 1.0] || angle != 0.0).then_some((c, angle))
}

/// Strips null or blank padding around the document.
fn clean(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\0' || c == '\u{feff}' || c.is_whitespace())
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' | '\r' => write!(o, "&#{};", c as u32).unwrap(),
            // Forbidden in XML 1.0, even escaped.
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => o.push('\u{fffd}'),
            _ => o.push(c),
        }
    }
    o
}

/// JSON whose XML-forbidden characters are written as `\uXXXX`, hence lossless.
fn json(e: &Edit) -> String {
    let s = serde_json::to_string(e).unwrap_or_default();
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{fffe}' | '\u{ffff}' | '\u{7f}'..='\u{9f}' => write!(o, "\\u{:04x}", c as u32).unwrap(),
            _ => o.push(c),
        }
    }
    o
}

/// Signed number the Lightroom way: "+21", "-7", "0".
fn signed(v: f32, lo: f32, hi: f32, dec: usize) -> String {
    let v = if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
    let s = format!("{v:+.dec$}");
    if s[1..].chars().all(|c| c == '0' || c == '.') { s[1..].into() } else { s }
}

fn description(e: &Edit, c: &Target, about: &str) -> String {
    let mut a: Vec<(String, String)> = vec![];
    let mut put = |k: &str, v: String| a.push((k.into(), v));
    put("Version", "15.4".into());
    put("ProcessVersion", "15.4".into());
    match e.wb {
        WhiteBalance::AsShot => put("WhiteBalance", "As Shot".into()),
        WhiteBalance::Custom { temp, tint } => {
            put("WhiteBalance", "Custom".into());
            put("Temperature", format!("{:.0}", if temp.is_finite() { temp.clamp(2000.0, 50000.0) } else { 5500.0 }));
            put("Tint", signed(tint, -150.0, 150.0, 0));
        }
    }
    let mut copy = e.clone();
    for (k, lo, hi, _, field) in DIRECT {
        let v = signed(*field(&mut copy), lo, hi, if k == "Exposure2012" { 2 } else { 0 });
        put(k, if lo == 0.0 { v.trim_start_matches('+').into() } else { v });
    }
    for (b, n) in e.bands.iter().zip(BANDS) {
        for (kind, v) in [("Hue", b.hue), ("Saturation", b.sat), ("Luminance", b.lum)] {
            put(&format!("{kind}Adjustment{n}"), signed(v, -100.0, 100.0, 0));
        }
    }
    for (g, [hue, sat]) in e.grading.iter().zip(GRADES) {
        let on = g.hue.is_finite() && g.amount.is_finite();
        let (h, s) = if on { (hue_to_lr(g.hue), g.amount.clamp(0.0, 100.0)) } else { (0.0, 0.0) };
        put(hue, format!("{:.0}", if s > 0.0 { h } else { 0.0 }));
        put(sat, format!("{s:.0}"));
    }
    put("SplitToningBalance", "0".into());
    put("ColorGradeBlending", "50".into());
    put("ConvertToGrayscale", "False".into());
    let optics = !c.optics_embedded;
    put("LensProfileEnable", if optics && (e.lens.distortion || e.lens.vignetting) { "1" } else { "0" }.into());
    put("AutoLateralCA", if optics && e.lens.chromatic { "1" } else { "0" }.into());
    match c.frame.and_then(|f| lr_crop(e, &f)) {
        Some((crop, angle)) => {
            put("HasCrop", "True".into());
            for (k, v) in ["CropLeft", "CropTop", "CropRight", "CropBottom"].iter().zip(crop) {
                put(k, format!("{v:.6}"));
            }
            put("CropAngle", format!("{angle:.6}"));
            put("CropConstrainToWarp", "0".into());
        }
        None => put("HasCrop", "False".into()),
    }
    put("ToneCurveName2012", if e.curves.rgb.is_identity() { "Linear" } else { "Custom" }.into());
    put("HasSettings", "True".into());

    let mut s = format!(
        " <rdf:Description xmlns:rdf=\"{NS_RDF}\" rdf:about=\"{}\"\n  xmlns:crs=\"{NS_CRS}\"\n  xmlns:cn=\"{NS_CN}\"",
        escape(about)
    );
    if let Some(o) = tiff_orientation(e, c) {
        write!(s, "\n  xmlns:tiff=\"{NS_TIFF}\"\n  tiff:Orientation=\"{o}\"").unwrap();
    }
    write!(s, "\n  cn:EditVersion=\"{EDIT_VERSION}\"").unwrap();
    let mut crs = String::new();
    for (k, v) in a {
        write!(crs, "\n  crs:{k}=\"{}\"", escape(&v)).unwrap();
    }
    crs.push_str(">\n");
    let cv = &e.curves;
    for (k, c) in CURVES.iter().zip([&cv.rgb, &cv.r, &cv.g, &cv.b]) {
        write!(crs, "  <crs:{k}>\n   <rdf:Seq>\n").unwrap();
        for [x, y] in curve_points(c) {
            writeln!(crs, "    <rdf:li>{x}, {y}</rdf:li>").unwrap();
        }
        write!(crs, "   </rdf:Seq>\n  </crs:{k}>\n").unwrap();
    }
    // Copy of the crs settings, to find out later whether other software changed them.
    let written = format!(
        "<rdf:RDF xmlns:rdf=\"{NS_RDF}\"><rdf:Description xmlns:crs=\"{NS_CRS}\"{crs}</rdf:Description></rdf:RDF>"
    );
    let written = written.split_whitespace().collect::<Vec<_>>().join(" ");
    s.push_str(&crs);
    write!(s, "  <cn:Written>{}</cn:Written>\n", escape(&written)).unwrap();
    write!(s, "  <cn:Edit>{}</cn:Edit>\n </rdf:Description>\n", escape(&json(&portable(e)))).unwrap();
    s
}

/// Points in 0..255, with strictly increasing abscissas.
fn curve_points(c: &Curve) -> Vec<[u8; 2]> {
    let mut v: Vec<[u8; 2]> = vec![];
    for p in c.0.iter().filter(|p| p[0].is_finite() && p[1].is_finite()) {
        let q = p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        if v.last().is_none_or(|l| q[0] > l[0]) {
            v.push(q);
        }
    }
    if v.len() < 2 { vec![[0, 0], [255, 255]] } else { v }
}

// ---------------------------------------------------------------- geometry

/// (axis swap, x mirror, y mirror): sensor pixel read for a displayed pixel.
pub(crate) fn flips(orientation: u16) -> (bool, bool, bool) {
    match orientation {
        2 => (false, true, false),
        3 => (false, true, true),
        4 => (false, false, true),
        5 => (true, false, false),
        6 => (true, false, true),
        7 => (true, true, true),
        8 => (true, true, false),
        _ => (false, false, false),
    }
}

/// Displayed orientation after `turns` extra clockwise quarter turns.
fn turned(orientation: u16, turns: u8) -> u16 {
    let next = |o: u16| match o {
        1 => 6,
        6 => 3,
        3 => 8,
        8 => 1,
        2 => 7,
        7 => 4,
        4 => 5,
        5 => 2,
        _ => 6,
    };
    (0..turns % 4).fold(if (1..=8).contains(&orientation) { orientation } else { 1 }, |o, _| next(o))
}

fn tiff_orientation(e: &Edit, c: &Target) -> Option<u16> {
    let f = c.frame?;
    (e.geometry.turns % 4 != 0).then(|| turned(f.orientation, e.geometry.turns))
}

/// Lightroom crop: top-left and bottom-right corners of the tilted frame, as fractions
/// of the image in sensor orientation, and clockwise angle of the frame.
/// A tilted frame that overflows is shrunk around its center, since Lightroom does
/// not allow areas outside the image. `None` without crop or straightening.
fn lr_crop(e: &Edit, f: &Frame) -> Option<([f64; 4], f64)> {
    let g = &e.geometry;
    if (g.angle == 0.0 && g.crop == [0.0, 0.0, 1.0, 1.0]) || f.w == 0 || f.h == 0 {
        return None;
    }
    if !g.angle.is_finite() || g.crop.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let (swap, fx, fy) = flips(turned(f.orientation, g.turns));
    // Displayed corners, brought back to sensor space (rotation not applied).
    let to_sensor = |x: f32, y: f32| {
        let (x, y) = if swap { (y, x) } else { (x, y) };
        (if fx { 1.0 - x } else { x } as f64, if fy { 1.0 - y } else { y } as f64)
    };
    let c = g.crop.map(|v| v.clamp(0.0, 1.0));
    let (a, b) = (to_sensor(c[0], c[1]), to_sensor(c[2], c[3]));
    let (w, h) = (f.w as f64, f.h as f64);
    // Half dimensions and center, in pixels from the image center.
    let (hw, hh) = ((a.0 - b.0).abs() * w / 2.0, (a.1 - b.1).abs() * h / 2.0);
    if hw < 0.5 || hh < 0.5 {
        return None;
    }
    let (cx, cy) = (((a.0 + b.0) / 2.0 - 0.5) * w, ((a.1 + b.1) / 2.0 - 0.5) * h);
    // Straightening the image clockwise amounts to tilting the frame the other way;
    // a mirror reverses the direction of rotation.
    let mirrored = swap ^ fx ^ fy;
    let angle = if mirrored { g.angle } else { -g.angle } as f64;
    let (s, k) = angle.to_radians().sin_cos();
    let (mx, my) = (cx * k - cy * s, cx * s + cy * k);
    // Extent of the tilted frame around its center.
    let (ex, ey) = (hw * k + hh * s.abs(), hw * s.abs() + hh * k);
    let (rx, ry) = (w / 2.0 - mx.abs(), h / 2.0 - my.abs());
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let z = (rx / ex).min(ry / ey).min(1.0);
    let (hw, hh) = (hw * z, hh * z);
    let corner = |x: f64, y: f64| {
        let v = [(mx + x * k - y * s) / w + 0.5, (my + x * s + y * k) / h + 0.5];
        v.map(|v| v.clamp(0.0, 1.0))
    };
    let (p, q) = (corner(-hw, -hh), corner(hw, hh));
    Some(([p[0], p[1], q[0], q[1]], angle))
}

/// Inverse of [`lr_crop`].
fn from_lr_crop(c: [f64; 4], angle: f64, f: &Frame, turns: u8) -> Option<Geometry> {
    let (w, h) = (f.w as f64, f.h as f64);
    let (s, k) = angle.to_radians().sin_cos();
    let (swap, fx, fy) = flips(turned(f.orientation, turns));
    let level = |x: f64, y: f64| {
        let (x, y) = ((x - 0.5) * w, (y - 0.5) * h);
        let (x, y) = ((x * k + y * s) / w + 0.5, (y * k - x * s) / h + 0.5);
        (x, y)
    };
    let (p, q) = (level(c[0], c[1]), level(c[2], c[3]));
    if !(q.0 > p.0 && q.1 > p.1) || angle.abs() > 45.0 {
        return None;
    }
    let shown = |(x, y): (f64, f64)| {
        let (x, y) = (if fx { 1.0 - x } else { x }, if fy { 1.0 - y } else { y });
        if swap { (y, x) } else { (x, y) }
    };
    let (p, q) = (shown(p), shown(q));
    let crop = [p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)].map(|v| v.clamp(0.0, 1.0) as f32);
    let angle = if swap ^ fx ^ fy { angle } else { -angle } as f32;
    Some(Geometry { turns, angle, crop })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::Geometry;

    fn edit(turns: u8, angle: f32, crop: [f32; 4]) -> Edit {
        Edit { geometry: Geometry { turns, angle, crop }, ..Default::default() }
    }

    fn close(a: [f64; 4], b: [f64; 4]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4), "{a:?} != {b:?}");
    }

    #[test]
    fn crop_without_angle() {
        let f = Frame { w: 6000, h: 4000, orientation: 1 };
        let c = [0.1, 0.2, 0.6, 0.9];
        close(lr_crop(&edit(0, 0.0, c), &f).unwrap().0, [0.1, 0.2, 0.6, 0.9]);
        // Orientation 6: the top of the displayed photo is the left side of the sensor.
        let f6 = Frame { orientation: 6, ..f };
        close(lr_crop(&edit(0, 0.0, c), &f6).unwrap().0, [0.2, 0.4, 0.9, 0.9]);
        // A manual quarter turn is equivalent to the matching orientation.
        assert_eq!(lr_crop(&edit(1, 0.0, c), &f), lr_crop(&edit(0, 0.0, c), &f6));
        assert_eq!(tiff_orientation(&edit(1, 0.0, c), &Target { frame: Some(f), ..Default::default() }), Some(6));
        assert!(lr_crop(&Edit::default(), &f).is_none());
    }

    #[test]
    fn quarter_turns() {
        for o in 1..=8 {
            assert_eq!(turned(o, 4), o);
            assert_eq!((0..4).fold(o, |o, _| turned(o, 1)), o);
            // Direct check: the pixel displayed at (x, y) after a clockwise quarter turn
            // comes from the pixel displayed at (y, h-1-x) before it.
            let read = |o: u16, x: f32, y: f32| {
                let (s, fx, fy) = flips(o);
                let (x, y) = if s { (y, x) } else { (x, y) };
                (if fx { 1.0 - x } else { x }, if fy { 1.0 - y } else { y })
            };
            assert_eq!(read(turned(o, 1), 0.25, 0.125), read(o, 0.125, 1.0 - 0.25), "orientation {o}");
        }
    }

    /// Independent reading: leveling the Lightroom corners must give back the
    /// original rectangle.
    #[test]
    fn tilted_crop() {
        let f = Frame { w: 6000, h: 4000, orientation: 1 };
        let ([l, t, r, b], a) = lr_crop(&edit(0, 10.0, [0.3, 0.3, 0.7, 0.6]), &f).unwrap();
        assert_eq!(a, -10.0);
        let rot = |x: f64, y: f64| {
            let (x, y) = ((x - 0.5) * 6000.0, (y - 0.5) * 4000.0);
            let (s, c) = (-a).to_radians().sin_cos();
            ((x * c - y * s) / 6000.0 + 0.5, (x * s + y * c) / 4000.0 + 0.5)
        };
        let (p, q) = (rot(l, t), rot(r, b));
        close([p.0, p.1, q.0, q.1], [0.3, 0.3, 0.7, 0.6]);
    }

    #[test]
    fn overflowing_tilted_crop_is_shrunk() {
        let f = Frame { w: 6000, h: 4000, orientation: 1 };
        for angle in [-30.0, -2.0, 5.0, 45.0] {
            let (c, a) = lr_crop(&edit(0, angle, [0.0, 0.0, 1.0, 1.0]), &f).unwrap();
            let (dx, dy) = ((c[2] - c[0]) * 6000.0, (c[3] - c[1]) * 4000.0);
            let (s, k) = a.to_radians().sin_cos();
            let (w, h) = (dx * k + dy * s, dy * k - dx * s);
            assert!((w / h - 1.5).abs() < 1e-3, "aspect ratio lost: {}", w / h);
            assert!(c.iter().all(|v| (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn crop_round_trip() {
        for orientation in 1..=8 {
            for turns in 0..4 {
                let f = Frame { w: 6000, h: 4000, orientation };
                let e = edit(turns, 4.0, [0.3, 0.35, 0.6, 0.7]);
                let (c, a) = lr_crop(&e, &f).unwrap();
                let g = from_lr_crop(c, a, &f, turns).unwrap();
                assert_eq!((g.turns, g.angle), (turns, 4.0));
                close(g.crop.map(f64::from), e.geometry.crop.map(f64::from));
            }
        }
    }

    #[test]
    fn hues_are_reversible() {
        for h in 0..360 {
            let d = (hue_to_lr(hue_from_lr(h as f32)) - h as f32).abs();
            assert!(d < 0.01 || (d - 360.0).abs() < 0.01, "{h}: {d}");
        }
    }
}
