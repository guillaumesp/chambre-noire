//! Commands shared by the interface, the command line and the MCP server.
//!
//! [`Core::execute`] takes a [`Request`] and returns a [`Response`]; both are plain
//! serialisable data. No command deletes, moves or modifies a photo file. Each caller
//! opens its own [`Core`]: several may be open at once, in one or more processes.
use crate::assist::{Habits, Proposal, Proposed, Review, ReviewAnswer};
pub use crate::catalog::Storage;
use crate::catalog::{self, Catalog, Recorder, RecoverFrom, now};
use crate::collections;
pub use crate::collections::{Deletion, Destination, Leaving, Node, NodeKind};
use crate::develop::{ExportedFile, Statistics, Version};
use crate::export::Options;
use crate::import::{self, ImportReport, ImportRequest};
use crate::media::{self, Context, Shot};
use crate::params::{Edit, Preset};
use crate::presets::{self, StoredPreset};
use crate::renderer::Renderer;
use crate::sidecar::{Flag, Label, Marks, Sidecar};
use crate::style::Suggestion;
use crate::{dng, raw, thumbnails};
use anyhow::{Context as _, Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub type Id = i64;

/// Who runs the commands. Changes to settings made through MCP are always automatic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Gui,
    Cli,
    Mcp,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Origin::Gui => "gui",
            Origin::Cli => "cli",
            Origin::Mcp => "mcp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotFound,
    Invalid,
    /// Undo refused: later changes depend on the action.
    Superseded,
    Busy,
    Damaged,
    /// The catalogue was made by an older version that can be upgraded, see [`Core::open_upgraded`].
    NeedsUpgrade,
    /// The upgrade did not succeed: the old catalogue is still there, complete.
    UpgradeFailed,
    /// The catalogue was made by a more recent version.
    NewerVersion,
    /// The catalogue was made by a version too old, see [`Core::replace_other_version`].
    OtherVersion,
    /// Same, and it holds edits that are nowhere else: it cannot be replaced.
    OtherVersionWithEdits,
    DiskFull,
    /// Refused to the assistant by the user's settings.
    NotAllowed,
    Failed,
}

/// `message` is meant for the user, in French.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Error { code, message: message.into() }
    }

    fn from_any(e: anyhow::Error, dir: &Path) -> Error {
        use rusqlite::ErrorCode as Sql;
        if let Some(e) = e.downcast_ref::<Error>() {
            return e.clone();
        }
        let sql = e.chain().find_map(|e| e.downcast_ref::<rusqlite::Error>()?.sqlite_error_code());
        match sql {
            Some(Sql::DatabaseBusy | Sql::DatabaseLocked) => {
                Error::new(Code::Busy, "Le catalogue est occupé par une autre opération ; réessayez.")
            }
            Some(Sql::DatabaseCorrupt | Sql::NotADatabase) => Self::from_any(catalog::damaged(dir, &format!("{e:#}")), dir),
            _ if import::disk_full(&e) => Error::new(Code::DiskFull, format!("Disque plein : {e:#}")),
            _ => Error::new(Code::Failed, format!("{e:#}")),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

pub(crate) fn invalid<T>(message: impl Into<String>) -> Result<T> {
    bail!(Error::new(Code::Invalid, message))
}

// ---------------------------------------------------------------- queries

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    /// Only these photos.
    pub ids: Option<Vec<Id>>,
    /// A collection, or a group: then the photos of all the collections it contains.
    pub node: Option<Id>,
    /// Words that must all appear in the name or keywords, ignoring case and accents.
    pub text: Option<String>,
    /// `YYYY-MM-DD`, inclusive.
    pub from: Option<String>,
    pub to: Option<String>,
    pub cameras: Vec<String>,
    pub lenses: Vec<String>,
    pub iso_min: Option<u32>,
    pub iso_max: Option<u32>,
    pub rating_min: Option<u8>,
    pub rating_max: Option<u8>,
    /// Empty: everything but rejected photos.
    pub flags: Vec<Flag>,
    pub labels: Vec<Label>,
    /// All of them.
    pub keywords: Vec<String>,
    pub edited: Option<bool>,
    pub missing: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Date,
    Name,
    Rating,
    Camera,
    Lens,
    Iso,
    Edited,
    /// When it entered the library.
    Added,
    /// Manual order of the collection in the filter; for a group, its collections one
    /// after the other.
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(default)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

/// Photos a command applies to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "mcp", derive(rmcp::schemars::JsonSchema), schemars(crate = "rmcp::schemars"))]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Photos(Vec<Id>),
    /// As of now: collections made from criteria do not update by themselves.
    Filter(Filter),
}

impl From<Vec<Id>> for Target {
    fn from(v: Vec<Id>) -> Self {
        Target::Photos(v)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Photo {
    pub id: Id,
    pub path: String,
    pub name: String,
    #[serde(flatten)]
    pub shot: Shot,
    #[serde(flatten)]
    pub marks: Marks,
    pub edited: bool,
    /// The settings come from an automated change.
    pub automatic: bool,
    pub missing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Facets {
    pub total: usize,
    pub rejected: usize,
    pub missing: usize,
    pub cameras: Vec<(String, usize)>,
    pub lenses: Vec<(String, usize)>,
    pub isos: Vec<(u32, usize)>,
    pub keywords: Vec<(String, usize)>,
}

/// An edited photo, to learn from. File name only, no folder and no position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub photo: Id,
    pub name: String,
    #[serde(flatten)]
    pub shot: Shot,
    pub edit: Edit,
    pub automatic: bool,
    /// Milliseconds since 1970.
    pub edited_at: i64,
    /// Absent until measured, see [`Request::Analyze`].
    pub context: Option<Context>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub id: Id,
    pub at: i64,
    pub origin: Origin,
    pub command: String,
    pub label: String,
    /// Entry this one cancels.
    pub undoes: Option<Id>,
    pub undone_by: Option<Id>,
    pub undoable: bool,
}

// ---------------------------------------------------------------- commands

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetEdit {
    pub photo: Id,
    /// `None`: back to the unedited photo.
    pub edit: Option<Edit>,
    /// See [`Conflict::approval`].
    #[serde(default)]
    pub approval: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub photo: Id,
    pub approval: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Request {
    // Read only.
    Photos {
        #[serde(default)]
        filter: Filter,
        #[serde(default)]
        sort: Sort,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
    },
    Facets,
    /// Collections and groups.
    Collections,
    /// Collections a photo is in.
    CollectionsOf { photo: Id },
    GetEdit { photo: Id },
    History {
        #[serde(default)]
        filter: Filter,
        #[serde(default)]
        automatic: Option<bool>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Latest first. `after`: only what happened since that entry.
    Journal {
        #[serde(default)]
        after: Id,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Built-in and user presets.
    Presets,
    /// Settings waiting for an answer, oldest first; all of them without `photos`.
    Reviews {
        #[serde(default)]
        photos: Option<Vec<Id>>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Settings inspired by the user's own edits; nothing is changed.
    Suggest { photos: Target },
    /// Summary of the user's edits. `evaluate` also measures the suggestions on them.
    Habits {
        #[serde(default)]
        evaluate: bool,
    },
    // Rendering, see [`Core::execute_on`].
    Preview {
        photo: Id,
        #[serde(default)]
        version: Version,
        /// Pixels, 1024 by default.
        #[serde(default)]
        long_side: Option<u32>,
    },
    Statistics {
        photo: Id,
        #[serde(default)]
        version: Version,
    },
    /// Never overwrites a file.
    Export { photos: Target, options: Options },
    // Caches and observed state: not in the journal, nothing to undo.
    /// Cached JPEG files, made on demand.
    Thumbnails { photos: Target },
    /// Measures photos for the history; slow, decodes each RAW file.
    Analyze { photos: Target },
    /// Where edits and marks are kept.
    Storage,
    /// For the user only. To the library: every sidecar is read one last time, then left as
    /// it is. To the sidecars: they are written again from the catalogue. Outside the
    /// journal: undoing never changes it.
    ChangeStorage { to: Storage },
    /// Compares the catalogue with the disk: missing files, sidecars changed elsewhere.
    Refresh,
    Backup,
    // Recorded in the journal.
    Import(ImportRequest),
    /// Adds single files where they are, e.g. to open them for editing. Those already in
    /// the library are only looked up.
    AddFiles { paths: Vec<PathBuf> },
    /// Finds missing photos by content, below `folder`.
    Relink { folder: PathBuf },
    RelinkPhoto {
        photo: Id,
        path: PathBuf,
        /// Accepts a file whose content differs from the one known.
        #[serde(default)]
        accept_different: bool,
    },
    /// Takes photos out of the library; files and sidecars stay.
    RemoveFromLibrary {
        photos: Target,
        #[serde(default)]
        confirm: bool,
    },
    /// Absent fields are left as they are.
    Mark {
        photos: Target,
        #[serde(default)]
        rating: Option<u8>,
        #[serde(default)]
        flag: Option<Flag>,
        #[serde(default)]
        label: Option<Label>,
        #[serde(default)]
        add_keywords: Vec<String>,
        #[serde(default)]
        remove_keywords: Vec<String>,
    },
    SetEdits {
        edits: Vec<SetEdit>,
        #[serde(default)]
        automatic: bool,
    },
    ApplyPreset {
        photos: Target,
        preset: Preset,
        #[serde(default)]
        automatic: bool,
        #[serde(default)]
        approvals: Vec<Approval>,
    },
    /// Automatic changes: applied if they raise no doubt, else queued for review.
    /// `asked`: words of the user asking for precisely these settings; only photos
    /// edited by hand then wait.
    Propose {
        proposals: Vec<Proposal>,
        #[serde(default)]
        asked: Option<String>,
    },
    /// Answers of the user to queued settings, with their words if they gave some.
    AnswerReviews {
        answers: Vec<ReviewAnswer>,
        #[serde(default)]
        answer: Option<String>,
    },
    /// Creates a user preset, or replaces the one given by `id`.
    SavePreset {
        #[serde(default)]
        id: Option<Id>,
        preset: Preset,
    },
    DeletePreset { id: Id },
    CreateGroup {
        name: String,
        /// Group to put it in; at the top without it.
        #[serde(default)]
        parent: Option<Id>,
    },
    CreateCollection {
        name: String,
        #[serde(default)]
        parent: Option<Id>,
        #[serde(default)]
        photos: Option<Target>,
    },
    RenameNode { node: Id, name: String },
    /// Puts a collection or a group before one of its new neighbours, or last.
    MoveNode {
        node: Id,
        /// Absent: stays in the same place, only the order changes.
        #[serde(default)]
        to: Option<Destination>,
        #[serde(default)]
        before: Option<Id>,
    },
    /// Deletes a group with all it contains, asking first without `confirm`. Photos stay
    /// in the library.
    DeleteNode {
        node: Id,
        #[serde(default)]
        confirm: bool,
    },
    AddToCollection { collection: Id, photos: Target },
    /// Other collections are not changed.
    RemoveFromCollection { collection: Id, photos: Target },
    /// Moves photos before another one, or to the end.
    ArrangePhotos {
        collection: Id,
        photos: Vec<Id>,
        #[serde(default)]
        before: Option<Id>,
    },
    /// Cancels an entry, by default the latest one still in force. Cancelling a
    /// cancellation redoes the action.
    Undo {
        #[serde(default)]
        entry: Option<Id>,
        /// Lets an automated undo replace settings chosen by hand.
        #[serde(default)]
        confirm: bool,
    },
}

/// An automated change stopped by settings chosen by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub photo: Id,
    pub name: String,
    pub current: Edit,
    /// To send back with the same command once the user agrees. Only valid for the
    /// settings shown here: if they change meanwhile, a new conflict is returned.
    pub approval: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub photo: Id,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// Journal entry; `None` if nothing changed.
    pub entry: Option<Id>,
    pub photos: Vec<Id>,
    pub conflicts: Vec<Conflict>,
    pub failed: Vec<Failure>,
    /// Not handled because the command was cancelled or stopped by an error.
    pub remaining: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thumbnail {
    pub photo: Id,
    /// Upright, 512 pixels on the long side.
    pub jpeg: Option<Vec<u8>>,
    /// False if the photo has settings this image does not show, see
    /// [`Core::store_thumbnail`].
    pub current: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RefreshReport {
    /// All photos whose file cannot be found.
    pub missing: Vec<Id>,
    /// Photos brought up to date with their sidecar or file.
    pub updated: Vec<Id>,
    /// Lost sidecars written again from the catalogue.
    pub restored: Vec<Id>,
    pub failed: Vec<Failure>,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorageState {
    pub storage: Storage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorageReport {
    /// In force now: the previous one if cancelled.
    pub storage: Storage,
    pub photos: usize,
    /// Going to the library: photos whose sidecar could not be read, for which the catalogue
    /// keeps what it knew. Going to the sidecars: those that could not be written; the
    /// catalogue prevails for them, and writes them as soon as it can.
    pub failed: Vec<Failure>,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Response {
    Photos { total: usize, photos: Vec<Photo> },
    Facets(Facets),
    /// Each group is followed by its contents, in order.
    Collections { nodes: Vec<Node> },
    CollectionsOf { photo: Id, collections: Vec<Id> },
    Edit {
        photo: Id,
        edit: Edit,
        /// False: never edited, `edit` is the default.
        saved: bool,
        automatic: bool,
        warnings: Vec<String>,
    },
    History { records: Vec<HistoryRecord> },
    Journal { entries: Vec<JournalEntry> },
    Thumbnails { thumbnails: Vec<Thumbnail> },
    Changed(Changed),
    Created { entry: Option<Id>, id: Id },
    /// Nothing was done: send the command again with `confirm` once the user agrees.
    ConfirmationNeeded {
        leaving: Vec<Leaving>,
        /// Photos whose edits or marks are only in the library, and would go with them.
        only_here: usize,
    },
    /// Same, for a group with contents.
    DeletionNeedsConfirmation(Deletion),
    Imported(ImportReport),
    /// `photos` follows the order of the files, without those that failed.
    FilesAdded { entry: Option<Id>, photos: Vec<Id>, failed: Vec<import::Problem> },
    Relinked { entry: Option<Id>, photos: Vec<Id>, still_missing: usize, failed: Vec<Failure> },
    Refreshed(RefreshReport),
    Storage(StorageState),
    StorageChanged(StorageReport),
    Undone { entry: Option<Id>, undone: Id, label: String },
    BackedUp { path: PathBuf },
    Presets { presets: Vec<StoredPreset> },
    Reviews { total: usize, reviews: Vec<Review> },
    Proposed(Proposed),
    Suggestions { suggestions: Vec<Suggestion>, failed: Vec<Failure>, remaining: Vec<Id> },
    Habits(Habits),
    Preview { photo: Id, width: u32, height: u32, jpeg: Vec<u8> },
    Statistics(Statistics),
    Exported { files: Vec<ExportedFile>, failed: Vec<Failure>, remaining: Vec<Id> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: PathBuf,
}

/// Called often during long commands; returning false cancels.
pub type OnProgress<'a> = &'a mut dyn FnMut(&Progress) -> bool;

// ---------------------------------------------------------------- photo state

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Own {
    pub edit: Edit,
    pub automatic: bool,
    /// Read from the DNG itself, there is no sidecar for it.
    pub embedded: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    pub marks: Marks,
    pub own: Option<Own>,
}

pub(crate) struct Loaded {
    pub id: Id,
    pub path: PathBuf,
    pub name: String,
    /// As indexed in the catalogue.
    db: State,
    /// As it is on disk, which prevails when sidecars are in use.
    pub state: State,
    sidecar: Option<Sidecar>,
    /// The catalogue remembers settings whose sidecar has disappeared.
    lost: bool,
    /// The sidecar is out of date: see [`catalog::set_storage`].
    pending: bool,
    pub error: Option<String>,
}

fn text<T: Serialize>(v: T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

pub(crate) fn parse<T: serde::de::DeserializeOwned>(s: String) -> rusqlite::Result<T> {
    serde_json::from_str(&s).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into()))
}

/// Reads columns `rating, flag, label, keywords` from `i`.
fn marks(r: &Row, i: usize) -> rusqlite::Result<Marks> {
    Ok(Marks {
        rating: r.get(i)?,
        flag: parse(format!("\"{}\"", r.get::<_, String>(i + 1)?))?,
        label: parse(format!("\"{}\"", r.get::<_, String>(i + 2)?))?,
        keywords: parse(r.get(i + 3)?)?,
    })
}

pub(crate) const SHOT: &str = "p.taken, p.camera, p.lens, p.iso, p.focal, p.aperture, p.shutter";
pub(crate) fn shot(r: &Row, i: usize) -> rusqlite::Result<Shot> {
    Ok(Shot {
        taken: r.get(i)?,
        camera: r.get(i + 1)?,
        lens: r.get(i + 2)?,
        iso: r.get(i + 3)?,
        focal: r.get(i + 4)?,
        aperture: r.get(i + 5)?,
        shutter: r.get(i + 6)?,
    })
}

/// Settings held in the DNG itself.
fn embedded(path: &Path) -> Result<Option<Own>> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
        return Ok(None);
    }
    // Not known to be automatic: protected like a manual edit.
    Ok(dng::embedded_edit(path)?.map(|d| Own { edit: d.edit, automatic: false, embedded: true }))
}

/// What prevails for a photo.
#[derive(Clone, Copy, PartialEq)]
enum Truth {
    Sidecar,
    /// The sidecar still has to be written from the catalogue.
    Pending,
    /// The sidecar, if any, is not even read.
    Catalogue,
}

/// State of a photo according to its sidecar, its DNG settings, then `known`.
fn read_disk(path: &Path, known: &State, truth: Truth) -> Result<(State, Option<Sidecar>, bool)> {
    let sidecar = if truth == Truth::Catalogue { None } else { Sidecar::load(path)? };
    let mut state = State::default();
    let mut lost = false;
    match &sidecar {
        Some(s) if truth == Truth::Sidecar => {
            state.marks = s.marks.clone();
            state.own = s.edit()?.map(|(edit, automatic)| Own { edit, automatic, embedded: false });
        }
        _ => {
            state.marks = known.marks.clone();
            state.own = known.own.clone().filter(|o| !o.embedded);
            lost = truth == Truth::Sidecar && state != State::default();
        }
    }
    if state.own.is_none() {
        state.own = embedded(path)?;
    }
    Ok((state, sidecar, lost))
}

fn load(conn: &Connection, ids: &[Id]) -> Result<Vec<Loaded>> {
    let storage = catalog::storage(conn)?;
    let mut s = conn.prepare_cached(
        "SELECT p.path, p.name, p.rating, p.flag, p.label, p.keywords, e.json, e.automatic, e.embedded,
                EXISTS(SELECT 1 FROM pending_sidecars w WHERE w.id = p.id)
         FROM photos p LEFT JOIN edits e ON e.id = p.id WHERE p.id = ?",
    )?;
    let rows = ids
        .iter()
        .map(|&id| {
            s.query_row([id], |r| {
                let own = match r.get::<_, Option<String>>(6)? {
                    Some(j) => Some(Own { edit: parse(j)?, automatic: r.get(7)?, embedded: r.get(8)? }),
                    None => None,
                };
                let db = State { marks: marks(r, 2)?, own };
                let truth = match storage {
                    Storage::Library => Truth::Catalogue,
                    Storage::Sidecars if r.get(9)? => Truth::Pending,
                    Storage::Sidecars => Truth::Sidecar,
                };
                Ok((id, PathBuf::from(r.get::<_, String>(0)?), r.get(1)?, db, truth))
            })
            .optional()?
            .with_context(|| Error::new(Code::NotFound, format!("Photo {id} absente de la bibliothèque.")))
        })
        .collect::<Result<Vec<(Id, PathBuf, String, State, Truth)>>>()?;
    Ok(rows
        .into_par_iter()
        .map(|(id, path, name, db, truth)| {
            let r = match path.is_file() {
                true => read_disk(&path, &db, truth).map_err(|e| format!("{e:#}")),
                false => Err("photo introuvable : fichier déplacé ou disque débranché".to_owned()),
            };
            let (state, sidecar, lost, error) = match r {
                Ok((state, sidecar, lost)) => (state, sidecar, lost, None),
                Err(e) => (db.clone(), None, false, Some(e)),
            };
            Loaded { id, path, name, db, state, sidecar, lost, pending: truth == Truth::Pending, error }
        })
        .collect())
}

fn store(conn: &Connection, id: Id, old: &State, new: &State) -> Result<()> {
    if old.marks != new.marks {
        let m = &new.marks;
        conn.prepare_cached("UPDATE photos SET rating = ?, flag = ?, label = ?, keywords = ? WHERE id = ?")?
            .execute(params![m.rating, text(m.flag), text(m.label), serde_json::to_string(&m.keywords)?, id])?;
    }
    if old.own != new.own {
        match &new.own {
            Some(o) => conn
                .prepare_cached(
                    "INSERT INTO edits(id, json, automatic, embedded, edited, at) VALUES (?, ?, ?, ?, ?, ?)
                     ON CONFLICT(id) DO UPDATE SET json = excluded.json, automatic = excluded.automatic,
                         embedded = excluded.embedded, edited = excluded.edited, at = excluded.at",
                )?
                .execute(params![
                    id,
                    serde_json::to_string(&o.edit)?,
                    o.automatic,
                    o.embedded,
                    o.edit != Edit::default(),
                    now()
                ])?,
            None => conn.prepare_cached("DELETE FROM edits WHERE id = ?")?.execute([id])?,
        };
    }
    Ok(())
}

impl Loaded {
    pub fn edit(&self) -> Edit {
        self.state.own.as_ref().map(|o| o.edit.clone()).unwrap_or_default()
    }

    /// Sidecar holding `state`, with whatever else the current one contains.
    fn sidecar_for(&self, state: &State) -> Result<Sidecar> {
        let mut s = self.sidecar.clone().unwrap_or_default();
        s.marks = state.marks.clone();
        let own = state.own.as_ref().filter(|o| !o.embedded).map(|o| (&o.edit, o.automatic));
        let same = s.edit()?.as_ref().map(|(e, a)| (e, *a)) == own;
        if !same {
            s.set_edit(own)?;
        }
        Ok(s)
    }

    /// Writes the sidecar from the state, unless it already says the same.
    fn write_sidecar(&mut self, flush: bool) -> Result<()> {
        let s = self.sidecar_for(&self.state)?;
        if s != self.sidecar.clone().unwrap_or_default() {
            s.write(&self.path, flush)?;
            self.sidecar = Some(s);
        }
        Ok(())
    }
}

/// Brings the catalogue up to date with the disk, then writes the sidecars that are lost or
/// out of date; the journal must be paused.
fn sync(conn: &Connection, loaded: &mut [Loaded]) -> Result<()> {
    for l in loaded.iter_mut().filter(|l| l.error.is_none()) {
        if l.db != l.state {
            store(conn, l.id, &l.db, &l.state)?;
            l.db = l.state.clone();
        }
    }
    let flush = loaded.iter().filter(|l| l.lost || l.pending).count() <= 50;
    loaded.par_iter_mut().filter(|l| l.error.is_none() && (l.lost || l.pending)).for_each(|l| {
        if let Err(e) = l.write_sidecar(flush) {
            l.error = Some(format!("{e:#}"));
        }
    });
    for l in loaded.iter_mut().filter(|l| l.error.is_none() && l.pending) {
        conn.prepare_cached("DELETE FROM pending_sidecars WHERE id = ?")?.execute([l.id])?;
        l.pending = false;
    }
    Ok(())
}

/// Writes sidecars in parallel, remembering the previous ones in `rec`. Returns the
/// photos that failed, by index. Nothing to do when edits stay in the library. Without `flush`, much faster, a power cut may leave
/// some of them empty: they are then restored from the catalogue.
fn write_sidecars(rec: &mut Recorder, items: &[(&Loaded, &State)], flush: bool) -> Result<HashMap<usize, String>> {
    if catalog::storage(rec)? == Storage::Library {
        return Ok(HashMap::new());
    }
    let written: Vec<Result<(PathBuf, Option<Vec<u8>>)>> = items
        .par_iter()
        .map(|(l, state)| {
            let p = crate::params::sidecar_path(&l.path);
            let before = std::fs::read(&p).ok();
            l.sidecar_for(state)?.write(&l.path, flush)?;
            Ok((p, before))
        })
        .collect();
    let mut failed = HashMap::new();
    for (i, w) in written.into_iter().enumerate() {
        match w {
            Ok(f) => rec.files.push(f),
            Err(e) => drop(failed.insert(i, format!("{e:#}"))),
        }
    }
    Ok(failed)
}

/// Adds a photo to the catalogue, with what its sidecar says wherever edits are kept: a new
/// photo brings its own along.
pub(crate) fn insert_photo(conn: &Connection, f: &import::Found) -> Result<(Id, Option<String>)> {
    let (path, name) = import::path_text(&f.path)?;
    let s = &f.shot;
    conn.prepare_cached(
        "INSERT INTO photos(path, path_key, name, taken, camera, lens, iso, focal, aperture, shutter, added)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        path,
        catalog::path_key(path, cfg!(windows)),
        name,
        s.taken,
        s.camera,
        s.lens,
        s.iso,
        s.focal,
        s.aperture,
        s.shutter,
        now()
    ])?;
    let id = conn.last_insert_rowid();
    import::store_file(conn, id, f)?;
    let warning = match read_disk(f.settings_from.as_deref().unwrap_or(&f.path), &State::default(), Truth::Sidecar) {
        Ok((state, ..)) => {
            store(conn, id, &State::default(), &state)?;
            None
        }
        Err(e) => Some(format!("{e:#}")),
    };
    Ok((id, warning))
}

/// Points a photo to another file, then follows or restores its sidecar.
pub(crate) fn relink(rec: &Recorder, id: Id, f: &import::Found) -> Result<()> {
    let (path, name) = import::path_text(&f.path)?;
    let key = catalog::path_key(path, cfg!(windows));
    let other = rec.query_row("SELECT id FROM photos WHERE path_key = ? AND id <> ?", params![key, id], |r| r.get::<_, Id>(0));
    if other.optional()?.is_some() {
        return invalid(format!("{path} est déjà dans la bibliothèque."));
    }
    rec.execute("UPDATE photos SET path = ?, path_key = ?, name = ? WHERE id = ?", params![path, key, name, id])?;
    import::store_file(rec, id, f)?;
    rec.pause(true)?;
    sync(rec, &mut load(rec, &[id])?)?;
    rec.pause(false)
}

fn approval_for(e: &Edit) -> Result<String> {
    let h = blake3::hash(format!("approval {}", serde_json::to_string(e)?).as_bytes());
    Ok(h.to_hex()[..16].to_owned())
}

pub(crate) fn conflict(l: &Loaded, current: &Edit) -> Result<Conflict> {
    Ok(Conflict { photo: l.id, name: l.name.clone(), current: current.clone(), approval: approval_for(current)? })
}

// ---------------------------------------------------------------- core

pub struct Core {
    pub(crate) catalog: Catalog,
    pub(crate) origin: Origin,
    /// Presets and permissions of the assistant, see [`crate::settings::config_dir`].
    pub(crate) config: PathBuf,
    pub(crate) decoded: crate::develop::Decoded,
    thumbnails: thumbnails::Cache,
    data_version: i64,
}

/// Bound values of a query under construction.
type Values = Vec<Box<dyn ToSql>>;

impl Core {
    /// `dir`: see [`catalog::default_dir`]. Fails with [`Code::Damaged`] if the catalogue
    /// cannot be read, [`Core::recover`] then replaces it, and with one of the codes about
    /// versions if another one made it: it is then left as it is.
    pub fn open(dir: &Path, origin: Origin) -> Result<Core, Error> {
        let open = || -> Result<Core> {
            let catalog = Catalog::open(dir)?;
            let data_version = data_version(&catalog.conn)?;
            Ok(Core { catalog, origin, config: crate::settings::config_dir(dir), decoded: None, thumbnails: thumbnails::Cache::new(dir), data_version })
        };
        open().map_err(|e| Error::from_any(e, dir))
    }

    /// Same, once a catalogue of an older version is upgraded. For the application only,
    /// which can show what happens. `on` stops it with an error.
    pub fn open_upgraded(dir: &Path, on: crate::migrate::OnStage) -> Result<Core, Error> {
        match Core::open(dir, Origin::Gui) {
            Err(e) if e.code == Code::NeedsUpgrade => {}
            r => return r,
        }
        crate::migrate::upgrade(dir, on).map_err(|e| {
            let e = Error::from_any(e, dir);
            match e.code {
                Code::Busy | Code::Damaged => e,
                _ => Error::new(Code::UpgradeFailed, e.message),
            }
        })?;
        let mut c = Core::open(dir, Origin::Gui)?;
        // The backups made so far are of the older version.
        c.catalog.backup_now();
        Ok(c)
    }

    /// True once after an upgrade: the edits have to move from the sidecars to the library,
    /// with [`Request::ChangeStorage`].
    pub fn moves_to_library(&self) -> bool {
        catalog::setting::<i64>(&self.catalog.conn, catalog::TO_LIBRARY).is_ok_and(|v| v.is_some())
    }

    /// Restores the catalogue, upgrades it if needed, then brings it up to date with the
    /// sidecars, which may be more recent than the backup.
    pub fn recover(dir: &Path, from: &RecoverFrom, origin: Origin) -> Result<(Core, RefreshReport), Error> {
        let (mut c, r) = Core::recover_with(dir, from, &mut |_| Ok(()))?;
        c.origin = origin;
        Ok((c, r))
    }

    pub fn recover_with(dir: &Path, from: &RecoverFrom, on: crate::migrate::OnStage) -> Result<(Core, RefreshReport), Error> {
        catalog::recover(dir, from).map_err(|e| Error::from_any(e, dir))?;
        let mut c = Core::open_upgraded(dir, on)?;
        match c.execute(Request::Refresh)? {
            Response::Refreshed(r) => Ok((c, r)),
            _ => unreachable!(),
        }
    }

    /// Deletes a catalogue refused with [`Code::OtherVersion`] and starts an empty one. For
    /// the application only, when the user asks for it.
    pub fn replace_other_version(dir: &Path, origin: Origin) -> Result<Core, Error> {
        catalog::replace_other_version(dir).map_err(|e| Error::from_any(e, dir))?;
        Core::open(dir, origin)
    }

    /// Problems to show, in French, such as a failed backup. Emptied by the call.
    pub fn warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.catalog.warnings)
    }

    /// True if another `Core` changed the catalogue since the last call. Cheap enough to
    /// call several times per second.
    pub fn changed_elsewhere(&mut self) -> bool {
        let v = data_version(&self.catalog.conn).unwrap_or(self.data_version);
        std::mem::replace(&mut self.data_version, v) != v
    }

    pub fn execute(&mut self, request: Request) -> Result<Response, Error> {
        self.execute_with(request, &mut |_| true)
    }

    pub fn execute_with(&mut self, request: Request, progress: OnProgress) -> Result<Response, Error> {
        self.execute_on(request, &mut Renderer::cpu(), progress)
    }

    /// Same, with the engine that renders previews and exports: only these use it, and
    /// its warnings are left for the caller.
    pub fn execute_on(&mut self, request: Request, renderer: &mut Renderer, progress: OnProgress) -> Result<Response, Error> {
        let r = self.run(request, renderer, progress).map_err(|e| Error::from_any(e, &self.catalog.dir));
        self.catalog.backup_if_due();
        r
    }

    fn run(&mut self, request: Request, renderer: &mut Renderer, progress: OnProgress) -> Result<Response> {
        use Request as R;
        let conn = &self.catalog.conn;
        Ok(match request {
            R::Photos { filter, sort, offset, limit } => {
                let (total, photos) = list(conn, &filter, sort, offset, limit)?;
                Response::Photos { total, photos }
            }
            R::Facets => Response::Facets(facets(conn)?),
            R::Collections => Response::Collections { nodes: collections::list(conn)? },
            R::CollectionsOf { photo } => {
                let mut s = conn.prepare_cached("SELECT collection FROM collection_photos WHERE photo = ? ORDER BY collection")?;
                let collections = s.query_map([photo], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                Response::CollectionsOf { photo, collections }
            }
            R::GetEdit { photo } => self.get_edit(photo)?,
            R::History { filter, automatic, offset, limit } => {
                Response::History { records: history(conn, &filter, automatic, offset, limit)? }
            }
            R::Journal { after, limit } => Response::Journal { entries: journal(conn, after, limit)? },
            R::Thumbnails { photos } => self.thumbnails(&photos, progress)?,
            R::Analyze { photos } => self.analyze(&photos, progress)?,
            R::Storage => Response::Storage(StorageState { storage: catalog::storage(conn)? }),
            R::ChangeStorage { to } => Response::StorageChanged(self.change_storage(to, progress)?),
            R::Refresh => Response::Refreshed(self.refresh(progress)?),
            R::Backup => Response::BackedUp { path: self.catalog.backup()? },
            R::Import(r) => Response::Imported(import::run(&mut self.catalog, self.origin, &r, progress)?),
            R::AddFiles { paths } => self.add_files(&paths)?,
            R::Relink { folder } => self.relink_folder(&folder, progress)?,
            R::RelinkPhoto { photo, path, accept_different } => self.relink_photo(photo, &path, accept_different)?,
            R::RemoveFromLibrary { photos, confirm } => self.remove_from_library(&photos, confirm)?,
            R::Mark { photos, rating, flag, label, add_keywords, remove_keywords } => {
                if rating.is_some_and(|r| r > 5) {
                    return invalid("La note va de 0 à 5.");
                }
                let clean = |v: Vec<String>| -> Vec<String> {
                    v.iter().map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect()
                };
                let (add, remove) = (clean(add_keywords), clean(remove_keywords));
                let ids = resolve(conn, &photos)?;
                let mut what = vec![];
                what.extend(flag.map(|f| match f {
                    Flag::Picked => "Photo retenue".to_owned(),
                    Flag::Rejected => "Photo rejetée".to_owned(),
                    Flag::None => "Drapeau enlevé".to_owned(),
                }));
                what.extend(rating.map(|r| format!("Note {r}")));
                what.extend(label.map(|_| "Couleur".to_owned()));
                what.extend(add.iter().map(|k| format!("Tag « {k} »")));
                what.extend(remove.iter().map(|k| format!("Retrait du tag « {k} »")));
                let what = if what.is_empty() { "Tri".to_owned() } else { what.join(", ") };
                Response::Changed(self.change("mark", &what, ids, progress, |l| {
                    let mut s = l.state.clone();
                    let m = &mut s.marks;
                    m.rating = rating.unwrap_or(m.rating);
                    m.flag = flag.unwrap_or(m.flag);
                    m.label = label.unwrap_or(m.label);
                    m.keywords.retain(|k| !remove.iter().any(|r| catalog::fold(r) == catalog::fold(k)));
                    for k in &add {
                        if !m.keywords.iter().any(|x| catalog::fold(x) == catalog::fold(k)) {
                            m.keywords.push(k.clone());
                        }
                    }
                    Ok(Ok(s))
                })?)
            }
            R::SetEdits { edits, automatic } => {
                let ids: Vec<Id> = edits.iter().map(|e| e.photo).collect();
                let edits: HashMap<Id, SetEdit> = edits.into_iter().map(|e| (e.photo, e)).collect();
                if edits.len() != ids.len() {
                    return invalid("Une même photo figure deux fois dans la demande.");
                }
                resolve(conn, &Target::Photos(ids.clone()))?;
                self.change_edits("set_edits", "Retouche", ids, automatic, progress, |l| {
                    let e = &edits[&l.id];
                    (e.edit.clone(), e.approval.as_deref())
                })?
            }
            R::ApplyPreset { photos, preset, automatic, approvals } => {
                let approvals: HashMap<Id, String> = approvals.into_iter().map(|a| (a.photo, a.approval)).collect();
                let ids = resolve(conn, &photos)?;
                let label = format!("Preset « {} »", preset.name);
                self.change_edits("apply_preset", &label, ids, automatic, progress, |l| {
                    let current = l.state.own.as_ref().map(|o| o.edit.clone()).unwrap_or_default();
                    (Some(preset.apply(&current)), approvals.get(&l.id).map(String::as_str))
                })?
            }
            R::CreateGroup { name, parent } => self.create_node(NodeKind::Group, &name, parent, None)?,
            R::CreateCollection { name, parent, photos } => self.create_node(NodeKind::Collection, &name, parent, photos)?,
            R::RenameNode { node, name } => {
                let old = collections::find(conn, node)?.name;
                let label = format!("« {old} » renommé en « {} »", name.trim());
                self.simple("rename_node", &label, |rec| collections::rename(rec, node, &name))?
            }
            R::MoveNode { node, to, before } => {
                let label = format!("Déplacement de « {} »", collections::find(conn, node)?.name);
                self.simple("move_node", &label, |rec| collections::relocate(rec, node, to, before))?
            }
            R::DeleteNode { node, confirm } => {
                let kind = collections::find(conn, node)?.kind;
                let what = if kind == NodeKind::Group { "du groupe" } else { "de la collection" };
                let label = format!("Suppression {what} « {} »", collections::find(conn, node)?.name);
                let rec = self.catalog.record(self.origin, "delete_node", &label, None)?;
                if !confirm {
                    let inside = collections::contents(&rec, node)?;
                    if inside.groups + inside.collections > 0 {
                        return Ok(Response::DeletionNeedsConfirmation(inside));
                    }
                }
                collections::delete(&rec, node)?;
                Response::Changed(Changed { entry: rec.commit()?, ..Default::default() })
            }
            R::AddToCollection { collection, photos } => {
                let label = format!("Ajout à « {} »", collections::collection(conn, collection)?.name);
                self.simple_photos("add_to_collection", &label, |rec| collections::add_photos(rec, collection, &resolve(rec, &photos)?))?
            }
            R::RemoveFromCollection { collection, photos } => {
                let label = format!("Retrait de « {} »", collections::collection(conn, collection)?.name);
                self.simple_photos("remove_from_collection", &label, |rec| collections::remove_photos(rec, collection, &resolve(rec, &photos)?))?
            }
            R::ArrangePhotos { collection, photos, before } => {
                let label = format!("Ordre de « {} »", collections::collection(conn, collection)?.name);
                self.simple("arrange_photos", &label, |rec| collections::arrange_photos(rec, collection, &photos, before))?
            }
            R::Undo { entry, confirm } => self.undo(entry, confirm)?,
            R::Presets => self.presets()?,
            R::SavePreset { id, preset } => self.save_preset(id, preset)?,
            R::DeletePreset { id } => self.delete_preset(id)?,
            R::Reviews { photos, offset, limit } => self.reviews(&photos, offset, limit)?,
            R::Suggest { photos } => self.suggest(&photos, progress)?,
            R::Habits { evaluate } => self.habits(evaluate)?,
            R::Propose { proposals, asked } => self.propose(&proposals, &asked, progress)?,
            R::AnswerReviews { answers, answer } => self.answer_reviews(&answers, &answer)?,
            R::Preview { photo, version, long_side } => self.preview(photo, &version, long_side, renderer)?,
            R::Statistics { photo, version } => self.statistics(photo, &version, renderer)?,
            R::Export { photos, options } => self.export(&photos, options, renderer, progress)?,
        })
    }

    fn create_node(&mut self, kind: NodeKind, name: &str, parent: Option<Id>, photos: Option<Target>) -> Result<Response> {
        let (command, what) = match kind {
            NodeKind::Group => ("create_group", "du groupe"),
            NodeKind::Collection => ("create_collection", "de la collection"),
        };
        let rec = self.catalog.record(self.origin, command, &format!("Création {what} « {} »", name.trim()), None)?;
        let ids = photos.map(|t| resolve(&rec, &t)).transpose()?;
        let id = collections::create(&rec, kind, parent, name)?;
        if let Some(ids) = ids {
            collections::add_photos(&rec, id, &ids)?;
        }
        Ok(Response::Created { entry: rec.commit()?, id })
    }

    fn simple(&mut self, command: &str, label: &str, f: impl FnOnce(&Recorder) -> Result<()>) -> Result<Response> {
        self.simple_photos(command, label, |rec| f(rec).map(|_| vec![]))
    }

    /// `f` returns the photos it changed.
    fn simple_photos(&mut self, command: &str, label: &str, f: impl FnOnce(&Recorder) -> Result<Vec<Id>>) -> Result<Response> {
        let rec = self.catalog.record(self.origin, command, label, None)?;
        let photos = f(&rec)?;
        Ok(Response::Changed(Changed { entry: rec.commit()?, photos, ..Default::default() }))
    }

    /// Changes the state of photos as one journal entry. Photos in conflict or whose
    /// sidecar cannot be written are reported; the others go ahead. Works in short
    /// transactions, so that a large batch does not block other processes.
    pub(crate) fn change(
        &mut self,
        command: &str,
        label: &str,
        ids: Vec<Id>,
        progress: OnProgress,
        decide: impl Fn(&Loaded) -> Result<Result<State, Conflict>>,
    ) -> Result<Changed> {
        const CHUNK: usize = 500;
        let label = if ids.len() > 1 { format!("{label} ({} photos)", ids.len()) } else { label.to_owned() };
        let mut out = Changed::default();
        for (n, chunk) in ids.chunks(CHUNK).enumerate() {
            let done = n * CHUNK;
            if !progress(&Progress { done, total: ids.len(), current: PathBuf::new() }) {
                out.remaining = ids[done..].to_vec();
                break;
            }
            match self.change_chunk(command, &label, chunk, ids.len() <= 50, &mut out, &decide) {
                Ok(()) => {}
                Err(e) if n == 0 => return Err(e),
                Err(e) => {
                    // Earlier photos are done: say so rather than lose the report.
                    let message = Error::from_any(e, &self.catalog.dir).message;
                    out.failed.extend(chunk.iter().map(|&photo| Failure { photo, message: message.clone() }));
                    out.remaining = ids[done + chunk.len()..].to_vec();
                    break;
                }
            }
        }
        Ok(out)
    }

    fn change_chunk(
        &mut self,
        command: &str,
        label: &str,
        ids: &[Id],
        flush: bool,
        out: &mut Changed,
        decide: &impl Fn(&Loaded) -> Result<Result<State, Conflict>>,
    ) -> Result<()> {
        let mut rec = self.catalog.record(self.origin, command, label, out.entry)?;
        rec.pause(true)?;
        let mut loaded = load(&rec, ids)?;
        sync(&rec, &mut loaded)?;
        rec.pause(false)?;
        let mut new = vec![];
        let (mut conflicts, mut failures, mut done) = (vec![], vec![], vec![]);
        for l in &loaded {
            if let Some(e) = &l.error {
                failures.push(Failure { photo: l.id, message: format!("{} : {e}", l.name) });
                continue;
            }
            match decide(l)? {
                Ok(s) if s != l.state => new.push((l, s)),
                Ok(_) => {}
                Err(c) => conflicts.push(c),
            }
        }
        let failed = write_sidecars(&mut rec, &new.iter().map(|(l, s)| (*l, s)).collect::<Vec<_>>(), flush)?;
        for (i, (l, s)) in new.iter().enumerate() {
            match failed.get(&i) {
                Some(e) => failures.push(Failure { photo: l.id, message: format!("{} : {e}", l.name) }),
                None => {
                    store(&rec, l.id, &l.state, s)?;
                    done.push(l.id);
                }
            }
        }
        let entry = rec.commit()?;
        out.entry = out.entry.or(entry);
        out.photos.append(&mut done);
        out.conflicts.append(&mut conflicts);
        out.failed.append(&mut failures);
        Ok(())
    }

    fn change_edits<'a>(
        &mut self,
        command: &str,
        label: &str,
        ids: Vec<Id>,
        automatic: bool,
        progress: OnProgress,
        new: impl Fn(&Loaded) -> (Option<Edit>, Option<&'a str>),
    ) -> Result<Response> {
        let automatic = automatic || self.origin == Origin::Mcp;
        Ok(Response::Changed(self.change(command, label, ids, progress, |l| {
            let (edit, approval) = new(l);
            let mut s = l.state.clone();
            if let Some(own) = &l.state.own {
                if edit.as_ref() == Some(&own.edit) && (automatic || !own.automatic) {
                    return Ok(Ok(s)); // same settings: whoever chose them keeps the credit
                }
                if automatic && !own.automatic && approval != Some(approval_for(&own.edit)?.as_str()) {
                    return Ok(Err(conflict(l, &own.edit)?));
                }
                if edit.is_none() && own.embedded {
                    return Ok(Ok(s)); // the settings of the DNG are its unedited state
                }
            }
            s.own = edit.map(|edit| Own { edit, automatic, embedded: false });
            if s.own.is_none() {
                // Back to the settings embedded in the DNG, if any.
                s.own = embedded(&l.path)?;
            }
            Ok(Ok(s))
        })?))
    }

    /// State of a photo, brought up to date with the disk.
    pub(crate) fn look_up(&mut self, photo: Id) -> Result<Loaded> {
        let mut l = load(&self.catalog.conn, &[photo])?;
        if l[0].db != l[0].state || l[0].lost || l[0].pending {
            // Only then is the write lock needed.
            let rec = self.catalog.record(self.origin, "sync", "", None)?;
            rec.pause(true)?;
            l = load(&rec, &[photo])?;
            sync(&rec, &mut l)?;
            rec.commit()?;
        }
        Ok(l.remove(0))
    }

    fn get_edit(&mut self, photo: Id) -> Result<Response> {
        let l = self.look_up(photo)?;
        let mut warnings: Vec<String> = l.error.into_iter().collect();
        let own = l.state.own;
        if own.as_ref().is_some_and(|o| o.embedded) && l.path.is_file() {
            warnings.extend(crate::export::embedded_edit(&l.path)?.1);
        }
        Ok(Response::Edit {
            photo,
            saved: own.is_some(),
            automatic: own.as_ref().is_some_and(|o| o.automatic),
            edit: own.map(|o| o.edit).unwrap_or_default(),
            warnings,
        })
    }

    fn remove_from_library(&mut self, photos: &Target, confirm: bool) -> Result<Response> {
        let rec = self.catalog.record(self.origin, "remove_from_library", "Retrait de la bibliothèque", None)?;
        let ids = resolve(&rec, photos)?;
        let json = serde_json::to_string(&ids)?;
        if !confirm {
            let leaving = collections::leaving(&rec, &json)?;
            let only_here = match catalog::storage(&rec)? {
                Storage::Sidecars => 0,
                Storage::Library => rec.query_row(
                    "SELECT count(*) FROM photos p LEFT JOIN edits e ON e.id = p.id AND e.edited AND NOT e.embedded
                     WHERE p.id IN (SELECT value FROM json_each(?))
                         AND (e.id IS NOT NULL OR p.rating > 0 OR p.flag <> 'none' OR p.label <> 'none' OR p.keywords <> '[]')",
                    [&json],
                    |r| r.get(0),
                )?,
            };
            if !leaving.is_empty() || only_here > 0 {
                return Ok(Response::ConfirmationNeeded { leaving, only_here });
            }
        }
        for (t, c) in [("reviews", "id"), ("collection_photos", "photo"), ("edits", "id"), ("photos", "id")] {
            rec.execute(&format!("DELETE FROM {t} WHERE {c} IN (SELECT value FROM json_each(?))"), [&json])?;
        }
        Ok(Response::Changed(Changed { entry: rec.commit()?, photos: ids, ..Default::default() }))
    }

    fn undo(&mut self, entry: Option<Id>, confirm: bool) -> Result<Response> {
        let origin = self.origin;
        let (dir, config) = (self.catalog.dir.clone(), self.config.clone());
        let mut rec = self.catalog.record(origin, "undo", "", None)?;
        let entry = match entry {
            Some(e) => e,
            None => rec
                .query_row(
                    "SELECT max(id) FROM journal WHERE undone_by IS NULL AND undoes IS NULL AND id <> ?",
                    [rec.entry],
                    |r| r.get::<_, Option<Id>>(0),
                )?
                .with_context(|| Error::new(Code::NotFound, "Rien à annuler."))?,
        };
        let (label, command, undoes, undone): (String, String, Option<Id>, Option<Id>) = rec
            .query_row("SELECT label, command, undoes, undone_by FROM journal WHERE id = ? AND id <> ?", [entry, rec.entry], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?
            .with_context(|| Error::new(Code::NotFound, "Action absente du journal."))?;
        if undone.is_some() {
            return invalid("Cette action est déjà annulée.");
        }
        // An import still running would go on after being cancelled.
        let _lock = match command.as_str() {
            "import" => Some(catalog::try_lock(&dir, "import.lock", "Cet import est encore en cours.")?),
            _ => None,
        };
        let mut touched = HashSet::new();
        let mut inserted = HashSet::new();
        {
            let mut s = rec.prepare("SELECT DISTINCT key, tbl || op FROM changes WHERE entry = ? AND tbl IN ('photos', 'edits')")?;
            for row in s.query_map([entry], |r| Ok((r.get::<_, Id>(0)?, r.get::<_, String>(1)?)))? {
                let (id, op) = row?;
                match op.as_str() {
                    "photosD" => inserted.insert(id),
                    _ => touched.insert(id),
                };
            }
        }
        touched.retain(|id| !inserted.contains(id));
        let ids: Vec<Id> = touched.into_iter().collect();
        rec.pause(true)?;
        let mut before = load(&rec, &ids).map_err(|_| Error::new(Code::Superseded, "Des photos concernées ont quitté la bibliothèque : annulez d'abord leur retrait."))?;
        sync(&rec, &mut before)?;
        let changes_presets = rec.prepare("SELECT 1 FROM changes WHERE entry = ? AND tbl = 'presets'")?.exists([entry])?;
        let config = config.join("presets");
        let presets = match changes_presets {
            true => presets::sync(&rec, &config).and_then(|_| presets::rows(&rec)).map(Some)?,
            false => None,
        };
        rec.pause(false)?;
        rec.revert(entry)?;
        if let Some(before) = presets {
            presets::write(&mut rec, &config, &before)?;
        }

        let present: HashSet<Id> = {
            let mut s = rec.prepare("SELECT id FROM photos WHERE id IN (SELECT value FROM json_each(?))")?;
            s.query_map([serde_json::to_string(&ids)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        before.retain(|l| present.contains(&l.id));
        let after = load(&rec, &before.iter().map(|l| l.id).collect::<Vec<_>>())?;
        let mut conflicts = vec![];
        let mut writes = vec![];
        for (b, a) in before.iter().zip(&after) {
            if a.db == b.state {
                continue;
            }
            if let Some(own) = b.state.own.as_ref().filter(|o| !o.automatic && !confirm && origin == Origin::Mcp)
                && a.db.own.as_ref().map(|o| &o.edit) != Some(&own.edit)
            {
                conflicts.push(conflict(b, &own.edit)?);
            }
            if let Some(e) = &b.error {
                bail!(Error::new(Code::Failed, format!("Annulation impossible, {} : {e}", b.name)));
            }
            writes.push((b, &a.db));
        }
        if !conflicts.is_empty() {
            return Ok(Response::Changed(Changed { conflicts, ..Default::default() }));
        }
        if let Some((_, e)) = write_sidecars(&mut rec, &writes, writes.len() <= 50)?.into_iter().next() {
            bail!("annulation impossible : {e}");
        }
        rec.pause(true)?;
        // Photos back in the library: their sidecar may have changed meanwhile. But if they
        // left before the sidecars came back into use, only the catalogue is right.
        if entry <= catalog::sidecars_since(&rec)? {
            for id in &inserted {
                rec.execute("INSERT OR IGNORE INTO pending_sidecars VALUES (?)", [id])?;
            }
        }
        sync(&rec, &mut load(&rec, &inserted.into_iter().collect::<Vec<_>>())?)?;
        let title = if undoes.is_some() { label.replacen("Annulation : ", "Rétablissement : ", 1) } else { format!("Annulation : {label}") };
        rec.execute("UPDATE journal SET label = ?, undoes = ? WHERE id = ?", params![title, entry, rec.entry])?;
        rec.execute("UPDATE journal SET undone_by = ? WHERE id = ?", [rec.entry, entry])?;
        if let Some(original) = undoes {
            rec.execute("UPDATE journal SET undone_by = NULL WHERE id = ?", [original])?;
        }
        rec.pause(false)?;
        Ok(Response::Undone { entry: rec.commit()?, undone: entry, label })
    }

    /// The mode changes in one transaction: last when leaving the sidecars, once they are
    /// all read; first when going back to them, with every photo marked as pending. Stopped
    /// at any point, the catalogue therefore knows which side is right.
    fn change_storage(&mut self, to: Storage, progress: OnProgress) -> Result<StorageReport> {
        if self.origin == Origin::Mcp {
            bail!(Error::new(Code::NotAllowed, "Seul l'utilisateur choisit où ses retouches sont enregistrées, dans les préférences de Chambre noire."));
        }
        let _lock = catalog::try_lock(&self.catalog.dir, "import.lock", "Un import est en cours : attendez qu'il soit terminé.")?;
        let from = catalog::storage(&self.catalog.conn)?;
        let ids: Vec<Id> = self.catalog.conn.prepare("SELECT id FROM photos ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut out = StorageReport { storage: from, photos: ids.len(), failed: vec![], cancelled: false };
        if from == to {
            if self.moves_to_library() {
                self.set_storage(to)?; // the user wants it as it is
            }
            return Ok(out);
        }
        if to == Storage::Sidecars {
            self.set_storage(to)?;
        }
        for (n, chunk) in ids.chunks(200).enumerate() {
            if !progress(&Progress { done: n * 200, total: ids.len(), current: PathBuf::new() }) {
                if to == Storage::Sidecars {
                    self.set_storage(from)?;
                }
                out.cancelled = true;
                return Ok(out);
            }
            let rec = self.catalog.record(self.origin, "storage", "", None)?;
            rec.pause(true)?;
            let present: Vec<Id> = {
                let mut s = rec.prepare_cached("SELECT id FROM photos WHERE id IN (SELECT value FROM json_each(?)) ORDER BY id")?;
                s.query_map([serde_json::to_string(chunk)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            let mut loaded = load(&rec, &present)?;
            match to {
                Storage::Sidecars => sync(&rec, &mut loaded)?,
                Storage::Library => {
                    for l in loaded.iter().filter(|l| l.error.is_none()) {
                        store(&rec, l.id, &l.db, &l.state)?;
                    }
                }
            }
            rec.commit()?;
            out.failed.extend(loaded.iter().filter_map(|l| {
                Some(Failure { photo: l.id, message: format!("{} : {}", l.path.display(), l.error.as_ref()?) })
            }));
        }
        if to == Storage::Library {
            self.set_storage(to)?;
        }
        out.storage = to;
        // A restored catalogue then has the same mode, and the edits it needs.
        self.catalog.backup_now();
        Ok(out)
    }

    fn set_storage(&mut self, to: Storage) -> Result<()> {
        let rec = self.catalog.record(self.origin, "storage", "", None)?;
        rec.pause(true)?;
        catalog::set_storage(&rec, to)?;
        rec.commit().map(drop)
    }

    /// To call before the application closes, see [`Catalog::backup_if_changed`].
    pub fn backup_before_closing(&mut self) {
        self.catalog.backup_if_changed();
    }

    /// Settings of the photo in this file, wherever they are kept; `None` if it is not in
    /// the library.
    pub fn edit_of_file(&mut self, path: &Path) -> Result<Option<Edit>, Error> {
        let read = |c: &mut Core| -> Result<Option<Edit>> {
            let key = catalog::path_key(import::path_text(&import::absolute(path)?)?.0, cfg!(windows));
            let id = c.catalog.conn.query_row("SELECT id FROM photos WHERE path_key = ?", [key], |r| r.get(0)).optional()?;
            let Some(id) = id else { return Ok(None) };
            let l = c.look_up(id)?;
            match &l.error {
                Some(e) => bail!("{e}"),
                None => Ok(Some(l.edit())),
            }
        };
        read(self).map_err(|e| Error::from_any(e, &self.catalog.dir))
    }

    fn refresh(&mut self, progress: OnProgress) -> Result<RefreshReport> {
        let ids: Vec<Id> = self.catalog.conn.prepare("SELECT id FROM photos ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut out = RefreshReport::default();
        // Short transactions: other processes keep working meanwhile.
        for (n, chunk) in ids.chunks(500).enumerate() {
            if !progress(&Progress { done: n * 500, total: ids.len(), current: PathBuf::new() }) {
                out.cancelled = true;
                break;
            }
            let rec = self.catalog.record(self.origin, "refresh", "", None)?;
            rec.pause(true)?;
            let present: HashSet<Id> = {
                let mut s = rec.prepare("SELECT id FROM photos WHERE id IN (SELECT value FROM json_each(?))")?;
                s.query_map([serde_json::to_string(chunk)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            let chunk: Vec<Id> = chunk.iter().copied().filter(|i| present.contains(i)).collect();
            let mut loaded = load(&rec, &chunk)?;
            let changed: HashSet<Id> = loaded.iter().filter(|l| l.db != l.state).map(|l| l.id).collect();
            sync(&rec, &mut loaded)?;
            let stats: Vec<_> = loaded.par_iter().map(|l| media::stat(&l.path)).collect();
            for (l, stat) in loaded.iter().zip(stats) {
                let mut updated = changed.contains(&l.id);
                let known = rec.prepare_cached("SELECT size, mtime, missing FROM files WHERE id = ?")?.query_row([l.id], |r| {
                    Ok((media::Stat { size: r.get(0)?, mtime: r.get(1)? }, r.get::<_, bool>(2)?))
                })?;
                match stat {
                    None => out.missing.push(l.id),
                    Some(s) if s != known.0 => match media::fingerprint(&l.path) {
                        Ok(fp) => {
                            rec.execute(
                                "UPDATE files SET size = ?, mtime = ?, fingerprint = ?, hash = NULL WHERE id = ?",
                                params![s.size, s.mtime, fp, l.id],
                            )?;
                            rec.execute("DELETE FROM contexts WHERE id = ?", [l.id])?;
                            updated = true;
                        }
                        Err(e) => out.failed.push(Failure { photo: l.id, message: format!("{} : {e:#}", l.name) }),
                    },
                    Some(_) => {}
                }
                if known.1 != stat.is_none() {
                    rec.execute("UPDATE files SET missing = ? WHERE id = ?", params![stat.is_none(), l.id])?;
                }
                match &l.error {
                    Some(e) if stat.is_some() => out.failed.push(Failure { photo: l.id, message: format!("{} : {e}", l.name) }),
                    None if l.lost => out.restored.push(l.id),
                    _ => {}
                }
                if updated {
                    out.updated.push(l.id);
                }
            }
            rec.commit()?;
        }
        Ok(out)
    }

    fn add_files(&mut self, paths: &[PathBuf]) -> Result<Response> {
        let label = if paths.len() > 1 { format!("Ajout de {} photos", paths.len()) } else { "Ajout d'une photo".to_owned() };
        let rec = self.catalog.record(self.origin, "add_files", &label, None)?;
        let (mut photos, mut failed) = (vec![], vec![]);
        for path in paths {
            let add = || -> Result<Id> {
                let path = import::absolute(path)?;
                if !path.is_file() || !raw::is_raw(&path) {
                    return invalid("Ce fichier n'est pas une photo RAW ou DNG.");
                }
                let key = catalog::path_key(import::path_text(&path)?.0, cfg!(windows));
                let known = rec.query_row("SELECT id FROM photos WHERE path_key = ?", [key], |r| r.get(0)).optional()?;
                if let Some(id) = known {
                    return Ok(id);
                }
                let mut f = import::Found::identify(&path)?;
                // Moved since: the photo of the library follows its file.
                let twins: Vec<(Id, String)> = rec
                    .prepare_cached("SELECT p.id, p.path FROM photos p JOIN files f ON f.id = p.id WHERE f.fingerprint = ? ORDER BY p.id")?
                    .query_map([&f.fingerprint], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                if let Some((id, _)) = twins.into_iter().find(|t| !Path::new(&t.1).is_file()) {
                    relink(&rec, id, &f)?;
                    return Ok(id);
                }
                // Unreadable capture data do not prevent from trying to open the photo.
                f.shot = media::read_shot(&path).unwrap_or_default();
                Ok(insert_photo(&rec, &f)?.0)
            };
            match add() {
                Ok(id) if !photos.contains(&id) => photos.push(id),
                Ok(_) => {}
                Err(e) if e.chain().any(|e| e.is::<rusqlite::Error>()) => return Err(e),
                Err(e) => failed.push(import::Problem { path: path.clone(), message: format!("{e:#}") }),
            }
        }
        Ok(Response::FilesAdded { entry: rec.commit()?, photos, failed })
    }

    fn relink_folder(&mut self, folder: &Path, progress: OnProgress) -> Result<Response> {
        type Lost = (Id, String, String, String, i64, Option<String>);
        let mut lost: Vec<Lost> = {
            let mut s = self.catalog.conn.prepare("SELECT p.id, p.path, p.name, f.fingerprint, f.size, f.hash FROM photos p JOIN files f ON f.id = p.id")?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<rusqlite::Result<_>>()?
        };
        lost = lost.into_par_iter().filter(|l| !Path::new(&l.1).is_file()).collect();
        let sizes: HashSet<i64> = lost.iter().map(|l| l.4).collect();
        let scan = import::scan(folder, None)?;
        let files: Vec<PathBuf> = scan.photos.into_iter().filter(|p| media::stat(p).is_some_and(|s| sizes.contains(&s.size))).collect();
        let rec = self.catalog.record(self.origin, "relink", "Photos retrouvées", None)?;
        let (mut done, mut failed) = (vec![], vec![]);
        for (n, chunk) in files.chunks(64).enumerate() {
            if lost.is_empty() || !progress(&Progress { done: n * 64, total: files.len(), current: chunk[0].clone() }) {
                break;
            }
            let found: Vec<import::Found> = chunk.par_iter().filter_map(|p| import::Found::identify(p).ok()).collect();
            for mut f in found {
                let known = rec.query_row(
                    "SELECT 1 FROM photos WHERE path_key = ?",
                    [catalog::path_key(import::path_text(&f.path)?.0, cfg!(windows))],
                    |_| Ok(()),
                );
                if known.optional()?.is_some() {
                    continue;
                }
                // Among identical copies, prefer the one that kept its name.
                let name = import::path_text(&f.path)?.1.to_owned();
                let best = lost.iter().enumerate().filter(|(_, l)| l.3 == f.fingerprint).max_by_key(|(_, l)| l.2 == name);
                let Some(i) = best.map(|b| b.0) else { continue };
                if let Some(h) = &lost[i].5 {
                    if media::full_hash(&f.path)? != *h {
                        continue;
                    }
                    f.hash = Some(h.clone());
                }
                let id = lost.swap_remove(i).0;
                match relink(&rec, id, &f) {
                    Ok(()) => done.push(id),
                    Err(e) => failed.push(Failure { photo: id, message: format!("{e:#}") }),
                }
            }
        }
        Ok(Response::Relinked { entry: rec.commit()?, photos: done, still_missing: lost.len() + failed.len(), failed })
    }

    fn relink_photo(&mut self, photo: Id, path: &Path, accept_different: bool) -> Result<Response> {
        let rec = self.catalog.record(self.origin, "relink", "Photo retrouvée", None)?;
        load(&rec, &[photo])?;
        let path = import::absolute(path)?;
        if !raw::is_raw(&path) {
            return invalid("Ce fichier n'est pas une photo RAW ou DNG.");
        }
        let mut f = import::Found::identify(&path)?;
        let (fp, hash): (String, Option<String>) =
            rec.query_row("SELECT fingerprint, hash FROM files WHERE id = ?", [photo], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut same = fp == f.fingerprint;
        if let (true, Some(h)) = (same, hash) {
            same = media::full_hash(&path)? == h;
            f.hash = Some(h);
        }
        if !same {
            if !accept_different {
                return invalid("Le contenu de ce fichier diffère de la photo connue.");
            }
            f.hash = None;
            rec.execute("DELETE FROM contexts WHERE id = ?", [photo])?;
        }
        relink(&rec, photo, &f)?;
        Ok(Response::Relinked { entry: rec.commit()?, photos: vec![photo], still_missing: 0, failed: vec![] })
    }

    // ------------------------------------------------------------ thumbnails, history

    fn thumbnails(&mut self, photos: &Target, progress: OnProgress) -> Result<Response> {
        const SIZE: u32 = 512;
        /// Their images stay in memory together.
        const MOST: usize = 100;
        let conn = &self.catalog.conn;
        let ids = resolve(conn, photos)?;
        if ids.len() > MOST {
            return invalid(format!("Pas plus de {MOST} vignettes à la fois."));
        }
        let mut s = conn.prepare_cached(
            "SELECT p.path, f.fingerprint, e.json FROM photos p JOIN files f ON f.id = p.id LEFT JOIN edits e ON e.id = p.id AND e.edited WHERE p.id = ?",
        )?;
        let mut keys = vec![];
        let mut rows = vec![];
        for id in ids {
            let (path, fp, json): (String, String, Option<String>) = s.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let edited = json.map(|j| thumbnails::key(&fp, Some((id, &j))));
            let plain = thumbnails::key(&fp, None);
            rows.push((id, path, edited.is_some()));
            keys.push(edited.unwrap_or_else(|| plain.clone()));
            keys.push(plain);
        }
        // Without its edits rather than nothing.
        let mut found = self.thumbnails.get(&keys);
        let mut out: Vec<Thumbnail> = vec![];
        for (i, (photo, _, edited)) in rows.iter().enumerate() {
            let (own, plain) = (found[2 * i].take(), found[2 * i + 1].take());
            out.push(Thumbnail { photo: *photo, current: own.is_some() || !edited, jpeg: own.or(plain), error: None });
        }
        // Made outside of any transaction, a few at a time.
        let missing: Vec<usize> = (0..out.len()).filter(|i| out[*i].jpeg.is_none()).collect();
        for (n, chunk) in missing.chunks(16).enumerate() {
            if !progress(&Progress { done: n * 16, total: missing.len(), current: PathBuf::new() }) {
                out.retain(|t| t.jpeg.is_some() || t.error.is_some());
                break;
            }
            let made: Vec<(usize, Result<Vec<u8>>)> = chunk.par_iter().map(|&i| (i, media::thumbnail(Path::new(&rows[i].1), SIZE))).collect();
            let keep: Vec<thumbnails::Item> = made
                .iter()
                .filter_map(|(i, r)| Some(thumbnails::Item { key: keys[2 * i + 1].clone(), photo: None, jpeg: r.as_ref().ok()? }))
                .collect();
            if !keep.is_empty() {
                self.thumbnails.put(&keep);
            }
            for (i, r) in made {
                match r {
                    Ok(jpeg) => out[i].jpeg = Some(jpeg),
                    Err(e) => (out[i].current, out[i].error) = (false, Some(format!("{e:#}"))),
                }
            }
        }
        Ok(Response::Thumbnails { thumbnails: out })
    }

    /// Keeps the JPEG thumbnail a caller rendered with `edit`. False if the cache cannot be
    /// used now.
    pub fn store_thumbnail(&mut self, photo: Id, edit: &Edit, jpeg: &[u8]) -> Result<bool, Error> {
        let key = || -> Result<String> {
            let fp: String = self.catalog.conn.query_row("SELECT fingerprint FROM files WHERE id = ?", [photo], |r| r.get(0))?;
            Ok(thumbnails::key(&fp, Some((photo, &serde_json::to_string(edit)?))))
        };
        let key = key().map_err(|e| Error::from_any(e, &self.catalog.dir))?;
        Ok(self.thumbnails.put(&[thumbnails::Item { key, photo: Some(photo), jpeg }]))
    }

    /// Records the measures of an image already decoded, e.g. when it opens for editing.
    pub fn record_context(&mut self, photo: Id, src: &raw::Source) -> Result<(), Error> {
        let store = || -> Result<()> {
            let c = Context::measure(src)?;
            self.catalog.conn.execute(
                "INSERT OR REPLACE INTO contexts(id, version, json) SELECT id, ?, ? FROM photos WHERE id = ?",
                params![c.version, serde_json::to_string(&c)?, photo],
            )?;
            Ok(())
        };
        store().map_err(|e| Error::from_any(e, &self.catalog.dir))
    }

    fn analyze(&mut self, photos: &Target, progress: OnProgress) -> Result<Response> {
        let ids = resolve(&self.catalog.conn, photos)?;
        let mut out = Changed::default();
        for (done, &id) in ids.iter().enumerate() {
            let (path, measured): (String, bool) = self.catalog.conn.query_row(
                "SELECT p.path, EXISTS(SELECT 1 FROM contexts c WHERE c.id = p.id AND c.version = ?) FROM photos p WHERE p.id = ?",
                params![Context::VERSION, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !progress(&Progress { done, total: ids.len(), current: path.clone().into() }) {
                out.remaining = ids[done..].to_vec();
                break;
            }
            if measured {
                continue;
            }
            match raw::load(Path::new(&path)) {
                Ok(src) => {
                    self.record_context(id, &src)?;
                    out.photos.push(id);
                }
                Err(e) => out.failed.push(Failure { photo: id, message: format!("{path} : {e:#}") }),
            }
        }
        Ok(Response::Changed(out))
    }
}

fn data_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0))
}

// ---------------------------------------------------------------- lists

/// `FROM ... WHERE ...` for a filter, over aliases p, f, e and m (membership).
fn from_filter(conn: &Connection, f: &Filter, v: &mut Values) -> Result<String> {
    let mut sql = "FROM photos p LEFT JOIN files f ON f.id = p.id LEFT JOIN edits e ON e.id = p.id".to_owned();
    let mut w: Vec<String> = vec![];
    fn json<T: Serialize>(v: &mut Values, x: &T) -> Result<()> {
        v.push(Box::new(serde_json::to_string(x)?));
        Ok(())
    }
    if let Some(n) = f.node {
        // Without the word that separates the joins from the conditions, see `history`.
        sql += " JOIN (SELECT c.photo, min(j.key * 4294967296 + c.position) AS position
                       FROM json_each(?) j JOIN collection_photos c ON c.collection = j.value GROUP BY c.photo) m ON m.photo = p.id";
        json(v, &collections::sources(conn, n)?)?;
    }
    if let Some(ids) = &f.ids {
        w.push("p.id IN (SELECT value FROM json_each(?))".into());
        json(v, ids)?;
    }
    for word in f.text.iter().flat_map(|t| t.split_whitespace()) {
        w.push("instr(fold(p.name || ' ' || p.keywords), ?) > 0".into());
        v.push(Box::new(catalog::fold(word)));
    }
    for (day, op) in [(&f.from, ">="), (&f.to, "<=")] {
        if let Some(d) = day {
            w.push(format!("substr(p.taken, 1, 10) {op} ?"));
            v.push(Box::new(d.clone()));
        }
    }
    for (list, col) in [(&f.cameras, "camera"), (&f.lenses, "lens")] {
        if !list.is_empty() {
            w.push(format!("p.{col} IN (SELECT value FROM json_each(?))"));
            json(v, list)?;
        }
    }
    for (n, test) in [
        (f.iso_min, "p.iso >= ?"),
        (f.iso_max, "p.iso <= ?"),
        (f.rating_min.map(u32::from), "p.rating >= ?"),
        (f.rating_max.map(u32::from), "p.rating <= ?"),
    ] {
        if let Some(n) = n {
            w.push(test.into());
            v.push(Box::new(n));
        }
    }
    if f.flags.is_empty() {
        w.push("p.flag <> 'rejected'".into());
    } else {
        w.push("p.flag IN (SELECT value FROM json_each(?))".into());
        json(v, &f.flags)?;
    }
    if !f.labels.is_empty() {
        w.push("p.label IN (SELECT value FROM json_each(?))".into());
        json(v, &f.labels)?;
    }
    for k in &f.keywords {
        w.push("EXISTS(SELECT 1 FROM json_each(p.keywords) WHERE fold(value) = ?)".into());
        v.push(Box::new(catalog::fold(k)));
    }
    for (b, col) in [(f.edited, "e.edited"), (f.missing, "f.missing")] {
        if let Some(b) = b {
            w.push(format!("coalesce({col}, 0) = ?"));
            v.push(Box::new(b));
        }
    }
    Ok(format!("{sql} WHERE {}", w.join(" AND ")))
}

fn order_by(sort: Sort, f: &Filter) -> Result<String> {
    let dir = if sort.descending { "DESC" } else { "ASC" };
    let key = match sort.key {
        SortKey::Date => "p.taken",
        SortKey::Name => "p.name COLLATE NOCASE",
        SortKey::Rating => "nullif(p.rating, 0)",
        SortKey::Camera => "nullif(p.camera, '') COLLATE NOCASE",
        SortKey::Lens => "nullif(p.lens, '') COLLATE NOCASE",
        SortKey::Iso => "p.iso",
        SortKey::Edited => "coalesce(e.edited, 0)",
        SortKey::Added => "p.added",
        SortKey::Manual if f.node.is_some() => "m.position",
        SortKey::Manual => return invalid("L'ordre manuel n'existe que dans une collection ou un groupe."),
    };
    // Photos without the value come last in both directions, those not rated included.
    // Burst shots share the same second: the name keeps them in order.
    Ok(format!("ORDER BY {key} {dir} NULLS LAST, p.taken {dir} NULLS LAST, p.name COLLATE NOCASE {dir}, p.id {dir}"))
}

fn list(conn: &Connection, f: &Filter, sort: Sort, offset: usize, limit: Option<usize>) -> Result<(usize, Vec<Photo>)> {
    let mut v = vec![];
    let from = from_filter(conn, f, &mut v)?;
    let order = order_by(sort, f)?;
    let total = conn.query_row(&format!("SELECT count(*) {from}"), params_from_iter(&v), |r| r.get(0))?;
    let limit = limit.map_or(-1, |l| l as i64);
    let mut s = conn.prepare(&format!(
        "SELECT p.id, p.path, p.name, {SHOT}, p.rating, p.flag, p.label, p.keywords,
             coalesce(e.edited, 0), coalesce(e.automatic, 0), coalesce(f.missing, 0)
         {from} {order} LIMIT {limit} OFFSET {offset}"
    ))?;
    let photos = s.query_map(params_from_iter(&v), |r| {
        Ok(Photo {
            id: r.get(0)?,
            path: r.get(1)?,
            name: r.get(2)?,
            shot: shot(r, 3)?,
            marks: marks(r, 10)?,
            edited: r.get(14)?,
            automatic: r.get(15)?,
            missing: r.get(16)?,
        })
    })?;
    Ok((total, photos.collect::<rusqlite::Result<_>>()?))
}

/// Photos of a target, without repetition: listed order, else the order of
/// the collection or group, else by date.
pub(crate) fn resolve(conn: &Connection, t: &Target) -> Result<Vec<Id>> {
    match t {
        Target::Photos(ids) => {
            let mut s = conn.prepare_cached("SELECT 1 FROM photos WHERE id = ?")?;
            let mut seen = HashSet::new();
            let ids: Vec<Id> = ids.iter().copied().filter(|&i| seen.insert(i)).collect();
            for id in &ids {
                if !s.exists([id])? {
                    bail!(Error::new(Code::NotFound, format!("Photo {id} absente de la bibliothèque.")));
                }
            }
            Ok(ids)
        }
        Target::Filter(f) => {
            let mut v = vec![];
            let from = from_filter(conn, f, &mut v)?;
            let key = if f.node.is_some() { SortKey::Manual } else { SortKey::Date };
            let order = order_by(Sort { key, descending: false }, f)?;
            let mut s = conn.prepare(&format!("SELECT p.id {from} {order}"))?;
            Ok(s.query_map(params_from_iter(&v), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        }
    }
}

fn facets(conn: &Connection) -> Result<Facets> {
    fn count<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> Result<Vec<(T, usize)>> {
        Ok(conn.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    let (total, rejected, missing) = conn.query_row(
        "SELECT count(*), coalesce(sum(p.flag = 'rejected'), 0), coalesce(sum(f.missing), 0) FROM photos p LEFT JOIN files f ON f.id = p.id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(Facets {
        total,
        rejected,
        missing,
        cameras: count(conn, "SELECT camera, count(*) FROM photos WHERE camera <> '' GROUP BY 1 ORDER BY 1")?,
        lenses: count(conn, "SELECT lens, count(*) FROM photos WHERE lens <> '' GROUP BY 1 ORDER BY 1")?,
        isos: count(conn, "SELECT iso, count(*) FROM photos WHERE iso IS NOT NULL GROUP BY 1 ORDER BY 1")?,
        keywords: count(conn, "SELECT min(value), count(*) FROM photos, json_each(keywords) GROUP BY fold(value) ORDER BY fold(value)")?,
    })
}

fn history(conn: &Connection, f: &Filter, automatic: Option<bool>, offset: usize, limit: Option<usize>) -> Result<Vec<HistoryRecord>> {
    let mut v = vec![];
    let from = from_filter(conn, f, &mut v)?.replacen(" WHERE ", " LEFT JOIN contexts c ON c.id = p.id WHERE e.id IS NOT NULL AND ", 1);
    let by = match automatic {
        Some(a) => format!("AND e.automatic = {}", a as u8),
        None => String::new(),
    };
    let limit = limit.map_or(-1, |l| l as i64);
    let mut s = conn.prepare(&format!(
        "SELECT p.id, p.name, {SHOT}, e.json, e.automatic, e.at, c.json {from} {by} ORDER BY e.at DESC, p.id LIMIT {limit} OFFSET {offset}"
    ))?;
    let rows = s.query_map(params_from_iter(&v), |r| {
        Ok(HistoryRecord {
            photo: r.get(0)?,
            name: r.get(1)?,
            shot: shot(r, 2)?,
            // Profiles are full paths, which would reveal local folders.
            edit: crate::xmp::portable(&parse(r.get(9)?)?),
            automatic: r.get(10)?,
            edited_at: r.get(11)?,
            context: r.get::<_, Option<String>>(12)?.map(parse).transpose()?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn journal(conn: &Connection, after: Id, limit: Option<usize>) -> Result<Vec<JournalEntry>> {
    let mut s = conn.prepare(
        "SELECT id, at, origin, command, label, undoes, undone_by, EXISTS(SELECT 1 FROM changes WHERE entry = journal.id)
         FROM journal WHERE id > ? ORDER BY id DESC LIMIT ?",
    )?;
    let rows = s.query_map([after, limit.map_or(-1, |l| l as i64)], |r| {
        let undone_by: Option<Id> = r.get(6)?;
        Ok(JournalEntry {
            id: r.get(0)?,
            at: r.get(1)?,
            origin: parse(format!("\"{}\"", r.get::<_, String>(2)?))?,
            command: r.get(3)?,
            label: r.get(4)?,
            undoes: r.get(5)?,
            undone_by,
            undoable: r.get::<_, bool>(7)? && undone_by.is_none(),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
