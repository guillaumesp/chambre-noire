//! Results of the tools: short JSON, with numbers rounded, long lists cut, and no local
//! folder unless asked for.
use crate::assist::Review;
use crate::catalog::fold;
use crate::core::{Changed, Core, Error, Facets, Failure, Filter, Id, Photo, Request, Response, Storage};
use crate::media::{Context, Shot};
use crate::params::Edit;
use crate::settings::Assistant;
use crate::sidecar::{Flag, Label};
use crate::style::{Doubt, light};
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Longest list of photo numbers in a result.
const IDS: usize = 200;
/// Longest list of anything else.
const ITEMS: usize = 50;

#[derive(Default)]
pub struct Output {
    pub value: Value,
    pub jpeg: Option<Vec<u8>>,
    pub warnings: Vec<String>,
}

impl From<Value> for Output {
    fn from(value: Value) -> Self {
        Output { value, ..Default::default() }
    }
}

/// Through text: keeps 0.3 as 0.3 rather than its widened `f32` value.
fn value(v: impl Serialize) -> Value {
    serde_json::to_string(&v).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn rounded(v: impl Serialize) -> Value {
    fn round(v: &mut Value) {
        match v {
            Value::Number(n) if n.is_f64() => *v = json!((n.as_f64().unwrap_or(0.0) * 1000.0).round() / 1000.0),
            Value::Array(a) => a.iter_mut().for_each(round),
            Value::Object(o) => o.values_mut().for_each(round),
            _ => {}
        }
    }
    let mut v = value(v);
    round(&mut v);
    v
}

/// Leaves out what says nothing: null, false, empty lists.
fn compact(v: Value) -> Value {
    match v {
        Value::Object(o) => {
            let said = |v: &Value| !matches!(v, Value::Null | Value::Bool(false)) && !v.as_array().is_some_and(Vec::is_empty);
            Value::Object(o.into_iter().filter(|(_, v)| said(v)).collect())
        }
        v => v,
    }
}

/// UTC, e.g. `2026-01-31T12:00:00Z`.
fn time(ms: i64) -> String {
    let (days, s) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000) / 1000);
    // Civil date from days since 1970, by eras of 400 years.
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Settings that differ from an unedited photo, in the format tools accept as changes.
pub fn settings(e: &Edit) -> Value {
    fn difference(v: Value, neutral: &Value) -> Option<Value> {
        match (v, neutral) {
            (v, n) if v == *n => None,
            (Value::Object(o), Value::Object(n)) => {
                Some(Value::Object(o.into_iter().filter_map(|(k, v)| Some((k.clone(), difference(v, n.get(&k)?)?))).collect()))
            }
            (v, _) => Some(v),
        }
    }
    let named = |e: &Edit| {
        let mut v = value(e);
        // A path; and profiles cannot be chosen from here.
        v.as_object_mut().map(|o| o.remove("camera_profile"));
        for (key, names) in [
            ("bands", &["red", "orange", "yellow", "green", "cyan", "blue", "purple", "magenta"][..]),
            ("grading", &["shadows", "midtones", "highlights"]),
        ] {
            if let Value::Array(a) = v[key].take() {
                v[key] = Value::Object(names.iter().map(|n| n.to_string()).zip(a).collect());
            }
        }
        v
    };
    // The areas found by a model are long, and nothing to read: their name is enough.
    let e = &Edit { masks: e.masks.iter().cloned().map(crate::params::Mask::for_another_photo).collect(), ..e.clone() };
    difference(named(e), &named(&Edit::default())).unwrap_or_else(|| json!({}))
}

fn ids(v: &[Id]) -> Value {
    if v.len() <= IDS { json!(v) } else { json!({"count": v.len(), "first": &v[..IDS]}) }
}

fn failures(v: &[Failure]) -> Value {
    if v.len() <= ITEMS { json!(v) } else { json!({"count": v.len(), "first": &v[..ITEMS]}) }
}

fn shot(s: &Shot) -> Value {
    let shutter = s.shutter.map(|t| if t < 0.3 && t > 0.0 { format!("1/{:.0}", 1.0 / t) } else { format!("{t:.1}s") });
    rounded(json!({
        "taken": s.taken, "camera": s.camera, "lens": s.lens, "iso": s.iso, "focal_mm": s.focal,
        "aperture": s.aperture, "shutter": shutter,
    }))
}

fn join(mut a: Value, b: Value) -> Value {
    if let (Value::Object(a), Value::Object(b)) = (&mut a, b) {
        a.extend(b);
    }
    a
}

fn photo(p: &Photo, path: bool) -> Value {
    let m = &p.marks;
    let marks = json!({
        "id": p.id,
        "name": p.name,
        "path": path.then_some(&p.path),
        "rating": (m.rating > 0).then_some(m.rating),
        "flag": (m.flag != Flag::None).then_some(m.flag),
        "label": (m.label != Label::None).then_some(m.label),
        "keywords": m.keywords,
        "edited": p.edited,
        "automatic": p.automatic,
        "missing": p.missing,
    });
    compact(join(marks, shot(&p.shot)))
}

pub fn photos(r: Response, offset: usize, path: bool) -> Output {
    let Response::Photos { total, photos } = r else { return summary(r) };
    let next = offset + photos.len();
    let list: Vec<Value> = photos.iter().map(|p| photo(p, path)).collect();
    compact(json!({"total": total, "photos": list, "next_offset": (next < total && next > offset).then_some(next)})).into()
}

pub fn status(f: Facets, waiting: usize, storage: Storage, a: &Assistant, copy: bool) -> Output {
    let most = |mut v: Vec<(String, usize)>| {
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        v.truncate(ITEMS);
        Value::Object(v.into_iter().map(|(k, n)| (k, json!(n))).collect::<Map<_, _>>())
    };
    json!({
        "photos": f.total,
        "rejected": f.rejected,
        "missing_files": f.missing,
        "waiting_for_answer": waiting,
        "edits_saved": match storage {
            Storage::Sidecars => "beside_each_photo",
            Storage::Library => "in_the_library_only",
        },
        "cameras": most(f.cameras),
        "lenses": most(f.lenses),
        "keywords": most(f.keywords),
        "allowed": {
            "images": a.previews,
            "export": a.export_folder.is_some(),
            "import_by_copy": copy,
        },
        "doubt_threshold": value(a.threshold),
    })
    .into()
}

pub fn presets(r: Response, name: Option<&str>) -> Output {
    let Response::Presets { presets } = r else { return summary(r) };
    let list = presets.iter().filter(|p| name.is_none_or(|n| fold(n.trim()) == fold(&p.preset.name))).map(|p| {
        let mut settings = name.map(|_| settings(&p.preset.edit));
        // Zero can be what a partial preset sets.
        let carried = name.and(p.preset.only.as_ref()).map(value);
        if let (Some(s), true) = (&mut settings, p.preset.include_wb) {
            s["wb"] = value(p.preset.edit.wb);
        }
        compact(json!({
            "id": p.id,
            "name": p.preset.name,
            "built_in": p.id.is_none(),
            "partial": p.preset.only.is_some(),
            "white_balance": p.preset.include_wb,
            "masks": p.preset.include_masks,
            "settings": settings,
            "only": carried,
        }))
    });
    json!({"presets": list.collect::<Vec<_>>()}).into()
}

/// Path below a folder the caller already knows.
fn below(p: &Path, folder: &Path) -> String {
    let short = p.strip_prefix(folder).ok().filter(|s| !s.as_os_str().is_empty()).map(Path::to_owned);
    short.unwrap_or_else(|| p.file_name().unwrap_or_default().into()).display().to_string()
}

pub fn imported(r: Response, folder: &Path) -> Output {
    let Response::Imported(r) = r else { return summary(r) };
    let photos: Vec<Id> = r.added.iter().map(|a| a.photo).collect();
    let relinked: Vec<Id> = r.relinked.iter().map(|a| a.photo).collect();
    let problems = |v: &[crate::import::Problem]| -> Value {
        let first: Vec<Value> = v.iter().take(ITEMS).map(|p| json!({"file": below(&p.path, folder), "message": p.message})).collect();
        if v.len() > ITEMS { json!({"count": v.len(), "first": first}) } else { json!(first) }
    };
    compact(json!({
        "journal_entry": r.entry,
        "added": r.added.len(),
        "photos": ids(&photos),
        "already_in_library": r.already.len(),
        "duplicates_left_out": r.duplicates.len(),
        "found_again": ids(&relinked),
        "failed": problems(&r.errors),
        "warnings": problems(&r.warnings),
        "other_files_ignored": r.unsupported.len(),
        "stopped": r.stopped,
        "remaining_files": r.remaining.len(),
    }))
    .into()
}

pub fn exported(r: Response, root: Option<&Path>) -> Output {
    let Response::Exported { files, failed, remaining } = r else { return summary(r) };
    let root = root.and_then(|r| r.canonicalize().ok()).unwrap_or_default();
    let list: Vec<Value> = files
        .iter()
        .map(|f| compact(json!({"photo": f.photo, "file": below(&f.path, &root), "warnings": f.warnings})))
        .collect();
    compact(json!({"done": list.len(), "files": list, "failed": failures(&failed), "remaining": remaining})).into()
}

fn doubts(v: &[Doubt]) -> Vec<&str> {
    v.iter().map(|d| d.message.as_str()).collect()
}

fn review(r: &Review, full: bool) -> Value {
    let mut v = json!({
        "photo": r.photo,
        "name": r.name,
        "confidence": rounded(r.confidence),
        "doubts": doubts(&r.doubts),
        "question": r.question,
    });
    if full {
        v = join(v, json!({
            "current": settings(&r.current),
            "proposed": settings(&r.proposed),
            "inspired_by": r.examples.iter().map(|e| &e.name).collect::<Vec<_>>(),
            "proposed_at": time(r.at),
            "edited_since": r.outdated,
        }));
    }
    compact(v)
}

fn changed(c: Changed) -> Value {
    let conflicts: Vec<Value> = c
        .conflicts
        .iter()
        .take(ITEMS)
        .map(|c| json!({"photo": c.photo, "name": c.name, "current": settings(&c.current)}))
        .collect();
    let mut v = compact(json!({
        "journal_entry": c.entry,
        "changed": c.photos.len(),
        "photos": ids(&c.photos),
        "chosen_by_hand": conflicts,
        "chosen_by_hand_count": (c.conflicts.len() > ITEMS).then_some(c.conflicts.len()),
        "failed": failures(&c.failed),
        "remaining": ids(&c.remaining),
    }));
    if !conflicts.is_empty() {
        v["note"] = json!("Not changed: these settings were chosen by the user in the meantime. Show them and ask again.");
    }
    v
}

/// The parts of the measures that help to judge a photo.
fn measures(c: &Context, s: &Shot) -> Value {
    rounded(json!({
        "temp": c.temp.round(),
        "tint": c.tint,
        "scene_light_ev100": light(s),
        "median_ev_below_white": c.luma_ev[3],
        "contrast_ev": c.luma_ev[5] - c.luma_ev[1],
        "clipped": c.clipped,
        "crushed": c.crushed,
        "chroma": c.chroma,
    }))
}

pub fn summary(r: Response) -> Output {
    match r {
        Response::Changed(c) => changed(c),
        Response::Proposed(p) => compact(json!({
            "journal_entry": p.entry,
            "done": p.applied.len(),
            "done_photos": ids(&p.applied),
            "already_so": p.unchanged.len(),
            "waiting": p.waiting.len(),
            "waiting_photos": p.waiting.iter().take(ITEMS).map(|r| review(r, false)).collect::<Vec<_>>(),
            "failed": failures(&p.failed),
            "remaining": ids(&p.remaining),
        })),
        Response::Reviews { total, reviews } => {
            json!({"total": total, "waiting": reviews.iter().map(|r| review(r, true)).collect::<Vec<_>>()})
        }
        Response::Suggestions { suggestions, failed, remaining } => compact(json!({
            "suggestions": suggestions.iter().map(|s| compact(json!({
                "photo": s.photo,
                "settings": settings(&s.edit),
                "confidence": rounded(s.confidence),
                "doubts": doubts(&s.doubts),
                "inspired_by": rounded(&s.examples),
            }))).collect::<Vec<_>>(),
            "failed": failures(&failed),
            "remaining": remaining,
        })),
        Response::Habits(h) => compact(json!({
            "examples": h.examples,
            "edited_but_not_measured": h.unmeasured,
            "note": (h.examples < 20).then_some("Too few edits to conclude about the user's style."),
            "groups": rounded(&h.groups),
            "evaluation": h.evaluation.map(|e| json!({
                "unit": "mean gap to the user's choice, in noticeable steps per setting: 0 is perfect",
                "results": rounded(e),
            })),
        })),
        Response::History { records } => json!({
            "edits": records.iter().map(|r| compact(json!({
                "photo": r.photo,
                "name": r.name,
                "shot": shot(&r.shot),
                "settings": settings(&r.edit),
                "automatic": r.automatic,
                "edited_at": time(r.edited_at),
                "measures": r.context.as_ref().map(|c| measures(c, &r.shot)),
            }))).collect::<Vec<_>>(),
        }),
        Response::Journal { entries } => json!({
            "entries": entries.iter().map(|e| {
                // The label of an import holds the whole path of its folder.
                let label = match e.command.as_str() {
                    "import" | "undo" => last_names(&e.label),
                    _ => e.label.clone(),
                };
                compact(json!({
                    "entry": e.id, "at": time(e.at), "origin": e.origin, "command": e.command, "label": label,
                    "undoes": e.undoes, "undone_by": e.undone_by, "undoable": e.undoable,
                }))
            }).collect::<Vec<_>>(),
        }),
        Response::Undone { entry, undone, label } => {
            json!({"journal_entry": entry, "undone": undone, "label": last_names(&label)})
        }
        Response::Collections { nodes } => json!({"nodes": nodes.iter().map(|n| compact(value(n))).collect::<Vec<_>>()}),
        Response::Created { entry, id } => json!({"journal_entry": entry, "id": id}),
        Response::ConfirmationNeeded { leaving, only_here } => compact(json!({
            "nothing_done": "Ask the user first: the photos would also leave these collections, and those counted in edits_lost would lose their settings, rating and keywords, which are only in the library. Then call again with confirm.",
            "leaving": leaving,
            "edits_lost": (only_here > 0).then_some(only_here),
        })),
        Response::DeletionNeedsConfirmation(d) => json!({
            "nothing_done": "Ask the user first, then call again with confirm.",
            "message": d.describe(),
            "groups": d.groups, "collections": d.collections, "photos": d.photos,
        }),
        Response::Refreshed(r) => compact(json!({
            "missing_files": ids(&r.missing), "updated": ids(&r.updated), "settings_files_restored": ids(&r.restored),
            "failed": failures(&r.failed), "cancelled": r.cancelled,
        })),
        Response::Relinked { entry, photos, still_missing, failed } => compact(json!({
            "journal_entry": entry, "found": ids(&photos), "still_missing": still_missing, "failed": failures(&failed),
        })),
        Response::BackedUp { .. } => json!({"done": true}),
        Response::Statistics(s) => {
            // Sixteen bars are enough to read, in percent of the pixels.
            let bars = |h: &[f32]| -> Value { rounded(h.chunks(4).map(|c| (c.iter().sum::<f32>() * 1000.0).round() / 10.0).collect::<Vec<_>>()) };
            let [luma, r, g, b] = &s.histogram;
            rounded(json!({
                "photo": s.photo,
                "histogram_percent": {"luminance": bars(luma), "red": bars(r), "green": bars(g), "blue": bars(b)},
                "luminance_percentiles": {"p1": s.percentiles[0], "p5": s.percentiles[1], "p25": s.percentiles[2], "p50": s.percentiles[3],
                    "p75": s.percentiles[4], "p95": s.percentiles[5], "p99": s.percentiles[6]},
                "mean_rgb": s.mean,
                "clipped": s.clipped,
                "crushed": s.crushed,
            }))
        }
        Response::Preview { photo, width, height, jpeg } => {
            return Output { value: json!({"photo": photo, "width": width, "height": height}), jpeg: Some(jpeg), warnings: vec![] };
        }
        // Shaped by the functions above; paths must not go through here.
        Response::Photos { .. }
        | Response::Facets(_)
        | Response::Edit { .. }
        | Response::Thumbnails { .. }
        | Response::Imported(_)
        | Response::FilesAdded { .. }
        | Response::Presets { .. }
        | Response::CollectionsOf { .. }
        | Response::Storage(_)
        | Response::StorageChanged(_)
        | Response::Exported { .. } => json!({"done": true}),
    }
    .into()
}

/// `Import de /home/x/photos` becomes `Import de photos`.
fn last_names(label: &str) -> String {
    match (label.find(['/', '\\']), label.trim_end_matches(['/', '\\']).rfind(['/', '\\'])) {
        (Some(a), Some(b)) => {
            let start = label[..a].rfind(' ').map_or(0, |i| i + 1);
            format!("{}{}", &label[..start], &label[b + 1..])
        }
        _ => label.to_owned(),
    }
}

// ---------------------------------------------------------------- privacy

/// Removes the folders of the user from messages, which name the files they are about.
struct Folders(Vec<String>);

impl Folders {
    fn of(core: Option<&mut Core>) -> Folders {
        let mut all = BTreeSet::new();
        let mut add = |p: &Path| {
            for a in p.ancestors().filter(|a| a.components().count() > 1) {
                if !all.insert(a.to_owned()) {
                    break;
                }
            }
        };
        dirs::home_dir().iter().for_each(|h| add(h));
        add(&std::env::temp_dir());
        if let Some(c) = core {
            add(&c.catalog.dir);
            add(&c.config);
            if let Ok(Some(f)) = Assistant::load(&c.config).map(|a| a.export_folder) {
                add(&f);
                f.canonicalize().iter().for_each(|f| add(f));
            }
            let filter = Filter { flags: vec![Flag::None, Flag::Picked, Flag::Rejected], ..Default::default() };
            if let Ok(Response::Photos { photos, .. }) = c.execute(Request::Photos { filter, sort: Default::default(), offset: 0, limit: None }) {
                photos.iter().filter_map(|p| Path::new(&p.path).parent()).for_each(&mut add);
            }
        }
        let mut v: Vec<String> = all.iter().map(|p: &PathBuf| p.display().to_string()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Folders(v)
    }

    fn hide(&self, s: &mut String) {
        for f in &self.0 {
            if s.contains(f.as_str()) {
                *s = s.replace(&format!("{f}{}", std::path::MAIN_SEPARATOR), "").replace(f.as_str(), "…");
            }
        }
    }
}

/// Calls `f` on the messages of a result, the only texts that may quote a path.
fn messages(v: &mut Value, f: &mut dyn FnMut(&mut String)) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|v| messages(v, f)),
        Value::Object(o) => {
            for (k, v) in o {
                match v {
                    Value::String(s) if k == "message" => f(s),
                    Value::Array(a) if k == "warnings" => a.iter_mut().for_each(|v| match v {
                        Value::String(s) => f(s),
                        v => messages(v, f),
                    }),
                    v => messages(v, f),
                }
            }
        }
        _ => {}
    }
}

pub fn result(r: Result<Output, Error>, core: Option<&mut Core>) -> CallToolResult {
    let (mut v, jpeg, failed) = match r {
        Ok(o) => {
            let mut v = o.value;
            if !o.warnings.is_empty() {
                v["warnings"] = json!(o.warnings);
            }
            (v, o.jpeg, false)
        }
        Err(e) => (json!({"error": e.code, "message": e.message}), None, true),
    };
    let mut quotes_path = false;
    messages(&mut v, &mut |s| quotes_path |= s.contains(std::path::MAIN_SEPARATOR));
    if quotes_path {
        let folders = Folders::of(core.filter(|_| !matches!(v["error"].as_str(), Some("damaged" | "other_version"))));
        messages(&mut v, &mut |s| folders.hide(s));
    }
    let mut content = vec![ContentBlock::text(v.to_string())];
    if let Some(j) = jpeg {
        content.push(ContentBlock::image(base64(&j), "image/jpeg"));
    }
    if failed { CallToolResult::error(content) } else { CallToolResult::success(content) }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i <= c.len() { DIGITS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        for (raw, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(raw.as_bytes()), text);
        }
        for (ms, text) in [(0, "1970-01-01T00:00:00Z"), (951_782_400_000, "2000-02-29T00:00:00Z"), (1_798_761_599_000, "2026-12-31T23:59:59Z")] {
            assert_eq!(time(ms), text);
        }
        assert_eq!(last_names("Import de /home/a b/2025"), "Import de 2025");
        assert_eq!(last_names(r"Annulation : Import de C:\Photos\Été 1"), "Annulation : Import de Été 1");
        assert_eq!(last_names("Tri (3 photos)"), "Tri (3 photos)");
    }

    #[test]
    fn listed_settings_can_be_sent_back() {
        let mut e = Edit { vibrance: 0.3, ..Default::default() };
        e.bands[5].sat = -20.0;
        e.grading[2].amount = 10.0;
        e.camera_profile = Some("/home/x/a.dcp".into());
        e.masks.push(crate::params::Mask::new("ciel", crate::params::Shape::Linear { from: [0.5, 0.0], to: [0.5, 0.4] }));
        let v = settings(&e);
        assert_eq!((&v["vibrance"], &v["bands"], v.get("camera_profile")), (&json!(0.3), &json!({"blue": {"sat": -20.0}}), None));
        let c: super::super::params::Changes = serde_json::from_value(v).unwrap();
        let back = crate::assist::merge(&Edit::default(), &serde_json::to_value(c).unwrap()).unwrap();
        assert_eq!(back, Edit { camera_profile: None, ..e });
        assert_eq!(settings(&Edit::default()), json!({}));
    }
}
