//! Parameters of the tools. Descriptions are read by the assistant.
use crate::core::{Destination, Filter, Id, Sort, Target};
use crate::params::Setting;
use crate::sidecar::{Flag, Label};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// ---------------------------------------------------------------- settings

macro_rules! partial {
    ($(#[$doc:meta])* $name:ident { $($(#[$field_doc:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$field_doc])* #[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>,)*
        }
    };
}

partial! {
    /// Tone settings, -100 to 100 except exposure. 0 is neutral.
    ToneChanges {
        /// In EV, -5 to 5.
        exposure: f64,
        contrast: f64,
        highlights: f64,
        shadows: f64,
        whites: f64,
        blacks: f64,
        texture: f64,
        clarity: f64,
        /// -100 gives black and white.
        saturation: f64,
    }
}
partial! {
    /// One colour range, -100 to 100 each.
    BandChanges { hue: f64, sat: f64, lum: f64 }
}
partial! {
    BandsChanges {
        red: BandChanges, orange: BandChanges, yellow: BandChanges, green: BandChanges,
        cyan: BandChanges, blue: BandChanges, purple: BandChanges, magenta: BandChanges,
    }
}
partial! {
    /// Colour tint of a tonal zone.
    GradeChanges {
        /// Degrees, 0 to 360.
        hue: f64,
        /// 0 to 100.
        amount: f64,
    }
}
partial! {
    GradingChanges { shadows: GradeChanges, midtones: GradeChanges, highlights: GradeChanges }
}
partial! {
    /// Tone curves: 2 to 32 points [input, output] from 0 to 1, by increasing input.
    /// [[0,0],[1,1]] is neutral.
    CurvesChanges { rgb: Vec<[f64; 2]>, r: Vec<[f64; 2]>, g: Vec<[f64; 2]>, b: Vec<[f64; 2]> }
}
partial! {
    GeometryChanges {
        /// Clockwise quarter turns, 0 to 3.
        turns: u8,
        /// Straightening in degrees, clockwise, -45 to 45.
        angle: f64,
        /// [left, top, right, bottom] as fractions of the image; [0,0,1,1] is uncropped.
        crop: [f64; 4],
    }
}
partial! {
    LensChanges { distortion: bool, vignetting: bool, chromatic: bool }
}
partial! {
    /// Settings to change; absent ones stay as they are.
    Changes {
        look: LookChange,
        wb: WhiteBalanceChange,
        tone: ToneChanges,
        /// -100 to 100.
        vibrance: f64,
        /// 0 to 100.
        sharpen: f64,
        /// Luminance noise reduction, 0 to 100.
        noise_luma: f64,
        /// Colour noise reduction, 0 to 100.
        noise_color: f64,
        curves: CurvesChanges,
        bands: BandsChanges,
        grading: GradingChanges,
        geometry: GeometryChanges,
        lens: LensChanges,
        /// Local adjustments: replaces the whole list. To add one, send the existing ones too.
        masks: Vec<MaskChange>,
    }
}

/// Starting look, before any setting.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub enum LookChange {
    /// Close to the in-camera JPEG.
    Camera,
    Neutral,
    Linear,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub enum WhiteBalanceChange {
    AsShot,
    Custom {
        /// Kelvin, 2000 to 14000. Higher makes the image warmer.
        temp: f64,
        /// -150 to 150. Higher makes the image more magenta.
        tint: f64,
    },
}

/// Coordinates are fractions of the uncropped image: [0,0] top left, [1,1] bottom right.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub enum ShapeChange {
    /// Full effect at the centre, none beyond the ellipse.
    Radial {
        center: [f64; 2],
        radius: [f64; 2],
        /// Degrees.
        angle: f64,
        /// 0 (hard edge) to 1.
        feather: f64,
    },
    /// Full effect at `from`, none at `to`.
    Linear { from: [f64; 2], to: [f64; 2] },
    Brush { strokes: Vec<StrokeChange> },
    /// Found by the application on the photo itself. One the photo already has is kept; a new
    /// one has no effect until the user opens the photo.
    Auto { target: AreaChange },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub enum AreaChange {
    Subject,
    Sky,
}

/// Shape that changes the area of a mask.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartChange {
    pub shape: ShapeChange,
    /// Takes the shape away from the area instead of adding it.
    #[serde(default)]
    pub subtract: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StrokeChange {
    pub points: Vec<[f64; 2]>,
    /// Fraction of the long side.
    pub radius: f64,
    /// 0 to 1.
    pub hardness: f64,
    /// 0 to 1.
    pub flow: f64,
    pub erase: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskChange {
    /// Shown to the user, in French.
    pub name: String,
    pub shape: ShapeChange,
    /// Applied to `shape` one after the other, before `invert`.
    #[serde(default)]
    pub parts: Vec<PartChange>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub tone: ToneChanges,
    /// Relative white balance, -100 to 100.
    #[serde(default)]
    pub temp: f64,
    #[serde(default)]
    pub tint: f64,
}

/// The complete schema is long: it is given once.
fn same_changes(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "object", "description": "Same format as `changes` in edit_photos."})
}

fn yes() -> bool {
    true
}

/// The settings a preset made of these changes carries.
pub fn settings_in(c: &Changes) -> Vec<Setting> {
    use Setting::*;
    let mut v = vec![];
    let mut add = |given: bool, s: Setting| {
        if given {
            v.push(s);
        }
    };
    add(c.look.is_some(), Look);
    if let Some(t) = &c.tone {
        add(t.exposure.is_some(), Exposure);
        add(t.contrast.is_some(), Contrast);
        add(t.highlights.is_some(), Highlights);
        add(t.shadows.is_some(), Shadows);
        add(t.whites.is_some(), Whites);
        add(t.blacks.is_some(), Blacks);
        add(t.texture.is_some(), Texture);
        add(t.clarity.is_some(), Clarity);
        add(t.saturation.is_some(), Saturation);
    }
    add(c.vibrance.is_some(), Vibrance);
    add(c.sharpen.is_some(), Sharpen);
    add(c.noise_luma.is_some(), NoiseLuma);
    add(c.noise_color.is_some(), NoiseColor);
    if let Some(k) = &c.curves {
        add(k.rgb.is_some(), CurveRgb);
        add(k.r.is_some(), CurveR);
        add(k.g.is_some(), CurveG);
        add(k.b.is_some(), CurveB);
    }
    if let Some(b) = &c.bands {
        for (i, b) in [&b.red, &b.orange, &b.yellow, &b.green, &b.cyan, &b.blue, &b.purple, &b.magenta].into_iter().enumerate() {
            let b = b.clone().unwrap_or_default();
            add(b.hue.is_some(), BandHue(i as u8));
            add(b.sat.is_some(), BandSat(i as u8));
            add(b.lum.is_some(), BandLum(i as u8));
        }
    }
    if let Some(g) = &c.grading {
        for (i, g) in [&g.shadows, &g.midtones, &g.highlights].into_iter().enumerate() {
            let g = g.clone().unwrap_or_default();
            add(g.hue.is_some(), GradeHue(i as u8));
            add(g.amount.is_some(), GradeAmount(i as u8));
        }
    }
    v
}

// ---------------------------------------------------------------- tools

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchPhotos {
    /// Rejected photos are left out unless `flags` asks for them.
    #[serde(default)]
    pub filter: Filter,
    #[serde(default)]
    pub sort: Sort,
    #[serde(default)]
    pub offset: usize,
    /// 50 by default, 200 at most.
    pub limit: Option<usize>,
    /// Adds the full path of each photo. Reveals the user's folders: only when needed.
    #[serde(default)]
    pub include_paths: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnePhoto {
    pub photo: Id,
    /// Adds the full path. Reveals the user's folders: only when needed.
    #[serde(default)]
    pub include_path: bool,
}

/// Absent fields are left as they are.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MarkPhotos {
    pub photos: Target,
    /// 0 to 5.
    pub rating: Option<u8>,
    pub flag: Option<Flag>,
    pub label: Option<Label>,
    #[serde(default)]
    pub add_keywords: Vec<String>,
    #[serde(default)]
    pub remove_keywords: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeCollections {
    pub operation: CollectionOperation,
}

/// `node`: a collection or a group. `parent`: a group; the top without it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CollectionOperation {
    CreateGroup { name: String, parent: Option<Id> },
    /// Photos given by a filter are those that match now: the collection does not update
    /// itself.
    CreateCollection { name: String, parent: Option<Id>, photos: Option<Target> },
    Rename { node: Id, name: String },
    /// Puts it before a sibling, or last. Without `to`, stays in the same place and only
    /// its rank changes.
    Move { node: Id, to: Option<Destination>, before: Option<Id> },
    /// A group goes with all its contents. The photos stay in the library.
    Delete {
        node: Id,
        /// Set it once the user agreed to lose the contents of the group.
        #[serde(default)]
        confirm: bool,
    },
    AddPhotos { collection: Id, photos: Target },
    RemovePhotos { collection: Id, photos: Target },
    /// Moves photos before another one, or to the end.
    OrderPhotos { collection: Id, photos: Vec<Id>, before: Option<Id> },
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportPhotos {
    /// Full path of the folder, given by the user. Its files are only read.
    pub folder: PathBuf,
    /// Copies the photos, e.g. from a memory card, to the folder chosen in the
    /// application. False: they are added where they are.
    #[serde(default)]
    pub copy: bool,
    /// Leaves out photos already in the library under another name.
    #[serde(default = "yes")]
    pub skip_duplicates: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaintainLibrary {
    pub operation: Maintenance,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Maintenance {
    /// Compares the library with the disk: missing files, settings changed elsewhere.
    Refresh,
    /// Finds missing photos by their content, below a folder.
    RelinkFolder { folder: PathBuf },
    /// Points a missing photo to its file.
    RelinkPhoto {
        photo: Id,
        path: PathBuf,
        /// Only once the user confirmed that this different file is the right one.
        #[serde(default)]
        accept_different: bool,
    },
    /// Takes photos out of the library. Files stay on disk, and so do settings unless the
    /// user keeps them in the library only.
    RemovePhotos {
        photos: Target,
        /// Set it once the user agreed that the photos leave the collections listed.
        #[serde(default)]
        confirm: bool,
    },
    Backup,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditPhotos {
    /// Photos may not appear twice.
    pub edits: Vec<EditRequest>,
    /// Only if the user asked for precisely these settings on these photos: their own
    /// words, kept in the journal. The changes are then applied without the doubt checks,
    /// except on photos edited by hand. Never invent it.
    pub user_request: Option<String>,
    /// 50 by default. What is not done in time is listed as remaining.
    pub time_limit_seconds: Option<u64>,
}

/// Exactly one of `changes`, `preset` and `reset`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditRequest {
    pub photos: Target,
    pub changes: Option<Changes>,
    /// Name of a preset to apply.
    pub preset: Option<String>,
    /// Back to the unedited photo.
    #[serde(default)]
    pub reset: bool,
    /// Your own doubt, as a question to the user in French: the photos then wait in the
    /// review queue.
    pub question: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutoEdit {
    pub photos: Target,
    /// 50 by default. What is not done in time is listed as remaining.
    pub time_limit_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasurePhotos {
    pub photos: Target,
    /// 50 by default. What is not done in time is listed as remaining.
    pub time_limit_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestEdits {
    /// 20 at most.
    pub photos: Vec<Id>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StyleSummary {
    /// Also measures how well suggestions reproduce the user's edits, each photo being
    /// predicted from the others.
    #[serde(default)]
    pub evaluate: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditHistory {
    #[serde(default)]
    pub filter: Filter,
    /// Also lists automatic edits, which do not show the user's taste.
    #[serde(default)]
    pub include_automatic: bool,
    #[serde(default)]
    pub offset: usize,
    /// 20 by default, 100 at most.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListReviews {
    /// Only these photos.
    pub photos: Option<Vec<Id>>,
    #[serde(default)]
    pub offset: usize,
    /// 20 by default, 100 at most.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswerReviews {
    pub answers: Vec<Answer>,
    /// The user's own words answering about these photos, kept in the journal. Ask them
    /// first; never answer in their place.
    pub user_answer: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub photo: Id,
    pub decision: AnswerKind,
    /// With `change`: what the user wants different from the proposed settings.
    #[schemars(schema_with = "same_changes")]
    pub changes: Option<Changes>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnswerKind {
    Accept,
    /// Accept with changes.
    Change,
    Reject,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListPresets {
    /// Returns the settings of this preset; without it, only names are listed.
    pub name: Option<String>,
}

/// Exactly one of `changes` and `from_photo`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePreset {
    /// Replaces this user preset; without it, creates one.
    pub id: Option<Id>,
    /// Shown to the user, in French.
    pub name: String,
    /// The preset carries these settings only: others keep the value of each photo.
    /// Geometry and lens corrections cannot be part of a preset.
    #[schemars(schema_with = "same_changes")]
    pub changes: Option<Changes>,
    /// The preset carries all settings of this photo, except geometry and lens ones.
    pub from_photo: Option<Id>,
    /// With `from_photo`: whether to include these.
    #[serde(default)]
    pub include_white_balance: bool,
    #[serde(default)]
    pub include_masks: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeletePreset {
    pub id: Id,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Shown {
    /// Current settings, with `changes` tried on top if given.
    #[default]
    Current,
    /// Unedited, with the current framing.
    Original,
    /// Settings waiting in the review queue.
    Proposed,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    pub photo: Id,
    #[serde(default)]
    pub version: Shown,
    /// Settings to try on top of the current ones; nothing is saved.
    #[schemars(schema_with = "same_changes")]
    pub changes: Option<Changes>,
    /// Pixels, 64 to 2048; 1024 by default.
    pub long_side: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Statistics {
    pub photo: Id,
    #[serde(default)]
    pub version: Shown,
    /// Settings to try on top of the current ones; nothing is saved.
    #[schemars(schema_with = "same_changes")]
    pub changes: Option<Changes>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Jpeg,
    Tiff16,
    Png16,
    /// Untouched RAW data with the settings stored inside, editable in other software.
    Dng,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportPhotos {
    /// 200 at most.
    pub photos: Target,
    #[serde(default)]
    pub format: ExportFormat,
    /// JPEG quality, 1 to 100; 92 by default.
    pub quality: Option<u8>,
    /// Maximum long side in pixels; full size by default.
    pub long_side: Option<u32>,
    /// Below the folder the user allowed, e.g. `Mariage/Web`.
    #[serde(default)]
    pub subfolder: String,
    /// Added to file names.
    #[serde(default)]
    pub suffix: String,
    /// Joins the original RAW file to a DNG.
    #[serde(default)]
    pub embed_original: bool,
    /// 50 by default. What is not done in time is listed as remaining.
    pub time_limit_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadJournal {
    /// Only what happened after this entry.
    #[serde(default)]
    pub after: Id,
    /// 20 by default, 100 at most.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Undo {
    /// Entry of the journal. Undoing an undo redoes the action.
    pub entry: Id,
    /// Set it once the user agreed to lose the settings they chose by hand on the photos
    /// returned as conflicts.
    #[serde(default)]
    pub confirm: bool,
}
