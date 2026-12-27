//! Catalogue storage: SQLite file, schema, backups, recovery, and the journal that makes
//! every recorded change undoable.
use crate::core::{Code, Error, Origin};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, functions::FunctionFlags, params};
use std::cell::Cell;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const FILE: &str = "catalogue.db";
pub(crate) const LOG: &str = "catalogue.db-wal";
pub(crate) const INDEX: &str = "catalogue.db-shm";
/// Lock shared by those using the catalogue.
pub(crate) const IN_USE: &str = "catalogue.lock";
/// Lock of the one that opens, upgrades or replaces it.
pub(crate) const OPENING: &str = "ouverture.lock";
/// Backups kept: the latest ones, whatever their age, and the last one of each of the latest
/// days with one. Closing the application ten times a day must not push out the older days.
const RECENT: usize = 3;
const DAYS: usize = 10;

/// The catalogue file in its folder.
pub fn file(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

const BACKUP_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Number of most recent actions that can be undone.
const UNDO_DEPTH: i64 = 1000;

/// Version of [`SCHEMA`], to change with it, along with a step in migrate.rs.
pub const VERSION: i64 = 5;
/// The oldest one that is upgraded. For those before, the user is offered to start again
/// from an empty catalogue.
pub const FIRST: i64 = 4;

/// No `ON DELETE CASCADE`: it would hide later work from the undo conflict checks.
const SCHEMA: &str = "
CREATE TABLE photos(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    path_key TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    taken TEXT,
    camera TEXT NOT NULL,
    lens TEXT NOT NULL,
    iso INTEGER,
    focal REAL,
    aperture REAL,
    shutter REAL,
    added INTEGER NOT NULL,
    rating INTEGER NOT NULL DEFAULT 0,
    flag TEXT NOT NULL DEFAULT 'none',
    label TEXT NOT NULL DEFAULT 'none',
    keywords TEXT NOT NULL DEFAULT '[]');
CREATE INDEX photos_taken ON photos(taken);
-- Index of the settings held in the sidecars, or embedded in DNG files.
CREATE TABLE edits(
    id INTEGER PRIMARY KEY REFERENCES photos(id),
    json TEXT NOT NULL,
    automatic INTEGER NOT NULL,
    embedded INTEGER NOT NULL,
    edited INTEGER NOT NULL,
    at INTEGER NOT NULL);
-- Observed facts about the files, outside the journal.
CREATE TABLE files(
    id INTEGER PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    hash TEXT,
    missing INTEGER NOT NULL DEFAULT 0);
CREATE INDEX files_fingerprint ON files(fingerprint);
CREATE TABLE contexts(id INTEGER PRIMARY KEY, version INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE journal(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    origin TEXT NOT NULL,
    command TEXT NOT NULL,
    label TEXT NOT NULL,
    undoes INTEGER,
    undone_by INTEGER);
-- op: I(nsert), D(elete), U(pdate of one column). Rows are stored as JSON.
CREATE TABLE changes(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    entry INTEGER NOT NULL REFERENCES journal(id),
    tbl TEXT NOT NULL,
    key INTEGER NOT NULL,
    op TEXT NOT NULL,
    col TEXT,
    old,
    new);
CREATE INDEX changes_entry ON changes(entry);
-- Index of the preset files.
CREATE TABLE presets(id INTEGER PRIMARY KEY AUTOINCREMENT, file TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
-- Settings waiting for the user's answer, by photo.
CREATE TABLE reviews(id INTEGER PRIMARY KEY REFERENCES photos(id), at INTEGER NOT NULL, json TEXT NOT NULL);
-- Groups and collections, see collections.rs. The constant columns are half of the
-- references: only a group has contents, only a collection has photos.
CREATE TABLE nodes(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK(kind IN ('group', 'collection')),
    parent INTEGER,
    parent_kind TEXT GENERATED ALWAYS AS ('group') VIRTUAL,
    name TEXT NOT NULL,
    position INTEGER NOT NULL,
    UNIQUE(id, kind),
    FOREIGN KEY(parent, parent_kind) REFERENCES nodes(id, kind));
CREATE INDEX nodes_parent ON nodes(parent, parent_kind);
CREATE TABLE collection_photos(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    collection INTEGER NOT NULL,
    collection_kind TEXT GENERATED ALWAYS AS ('collection') VIRTUAL,
    photo INTEGER NOT NULL REFERENCES photos(id),
    position INTEGER NOT NULL,
    UNIQUE(collection, photo),
    FOREIGN KEY(collection, collection_kind) REFERENCES nodes(id, kind));
CREATE INDEX collection_photos_photo ON collection_photos(photo);
-- Also read in catalogues of other versions: these names stay. `storage`, see Storage;
-- `to_library`, see TO_LIBRARY; `sidecars_since`, last journal entry before the sidecars
-- came back into use; `backed_up`, see changes_so_far; `program`, last one that opened it.
CREATE TABLE settings(name TEXT PRIMARY KEY, value NOT NULL) WITHOUT ROWID;
-- Photos whose sidecar is out of date: the catalogue prevails until it is written again.
CREATE TABLE pending_sidecars(id INTEGER PRIMARY KEY);
";

/// Setting present from the upgrade of a catalogue that used sidecars until its edits have
/// moved to the library, or the user chose otherwise. It happens once.
pub(crate) const TO_LIBRARY: &str = "to_library";
pub(crate) const PROGRAM: &str = "program";

/// Where edits, ratings, flags, labels and keywords are kept. Chosen by the user, and
/// stored in the catalogue so that every program obeys it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    /// In a sidecar beside each photo; the catalogue is an index of them. Also the meaning
    /// of catalogues that say nothing, made when there was no choice.
    #[default]
    Sidecars,
    /// In the catalogue only: sidecars are neither read nor written, except when a photo
    /// enters the library. The choice made for new catalogues.
    Library,
}

pub(crate) fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM main.sqlite_master WHERE type = 'table' AND name = ?")?.exists([name])
}

pub(crate) fn setting<T: rusqlite::types::FromSql>(conn: &Connection, name: &str) -> rusqlite::Result<Option<T>> {
    conn.prepare_cached("SELECT value FROM main.settings WHERE name = ?")?.query_row([name], |r| r.get(0)).optional()
}

pub(crate) fn set_setting(conn: &Connection, name: &str, value: impl rusqlite::ToSql) -> rusqlite::Result<()> {
    conn.execute("INSERT OR REPLACE INTO settings(name, value) VALUES (?, ?)", params![name, value]).map(drop)
}

pub(crate) fn storage(conn: &Connection) -> Result<Storage> {
    if !has_table(conn, "settings")? {
        return Ok(Storage::Sidecars);
    }
    Ok(match setting::<String>(conn, "storage")?.as_deref() {
        None | Some("sidecars") => Storage::Sidecars,
        Some("library") => Storage::Library,
        Some(s) => bail!("mode d'enregistrement inconnu : {s}"),
    })
}

/// Within a transaction. Sidecars come back into use out of date: the catalogue prevails
/// over each of them until it is written.
pub(crate) fn set_storage(conn: &Connection, to: Storage) -> Result<()> {
    let name = match to {
        Storage::Sidecars => "sidecars",
        Storage::Library => "library",
    };
    set_setting(conn, "storage", name)?;
    conn.execute("DELETE FROM settings WHERE name = ?", [TO_LIBRARY])?;
    match to {
        Storage::Library => conn.execute("DELETE FROM pending_sidecars", [])?,
        Storage::Sidecars => {
            let last: i64 = conn.query_row("SELECT coalesce(max(id), 0) FROM journal", [], |r| r.get(0))?;
            set_setting(conn, "sidecars_since", last)?;
            conn.execute("INSERT OR IGNORE INTO pending_sidecars SELECT id FROM photos", [])?
        }
    };
    Ok(())
}

/// Journal entries up to this one were made before the sidecars came back into use.
pub(crate) fn sidecars_since(conn: &Connection) -> Result<i64> {
    Ok(setting(conn, "sidecars_since")?.unwrap_or(0))
}

/// True if the edits of the catalogue in this folder are nowhere else. Changes nothing;
/// false without a readable catalogue.
pub fn library_only(dir: &Path) -> bool {
    let read = || -> Result<bool> {
        let c = Connection::open_with_flags(file(dir), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        c.busy_timeout(Duration::from_secs(5))?;
        Ok(storage(&c)? == Storage::Library)
    };
    read().unwrap_or(false)
}

/// Grows with each recorded change, and never goes back.
fn changes_so_far(conn: &Connection) -> rusqlite::Result<i64> {
    let n = conn.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'changes'", [], |r| r.get(0)).optional()?;
    Ok(n.unwrap_or(0))
}

/// Tables under the journal.
const TRACKED: [&str; 6] = ["photos", "edits", "nodes", "collection_photos", "presets", "reviews"];

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Day and time here, in French, of a time in milliseconds.
pub fn local_date(at: i64) -> String {
    let read = || Connection::open_in_memory()?.query_row("SELECT strftime('%d/%m/%Y à %H:%M', ? / 1000, 'unixepoch', 'localtime')", [at], |r| r.get(0));
    read().unwrap_or_else(|_| "date inconnue".into())
}

/// Default location, one per user and machine.
pub fn default_dir() -> Result<PathBuf> {
    let own = dirs::data_local_dir().context("dossier de données introuvable")?.join("chambre-noire");
    // macOS has a single folder for the data and the settings of an application: each gets its
    // own inside, named like everywhere a folder is given. See `Preset::dir`.
    Ok(if cfg!(target_os = "macos") { own.join("catalogue") } else { own })
}

/// Lower case without accents, for searches.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            '\u{300}'..='\u{36f}' => {} // decomposed accents, as in macOS file names
            'à'..='å' => out.push('a'),
            'ç' => out.push('c'),
            'è'..='ë' => out.push('e'),
            'ì'..='ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò'..='ö' => out.push('o'),
            'ù'..='ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            c => out.push(c),
        }
    }
    out
}

/// Identity of a path: Windows ignores case and accepts both separators.
///
/// Not macOS, though its volumes usually ignore case too: paths come from `import::absolute`,
/// and `canonicalize` gives there the name as the disk holds it, case and accents included,
/// whatever was typed. One file then has one key, and two photos of a volume that does tell
/// `DSC1.ARW` from `dsc1.arw` are never taken for one another.
pub fn path_key(path: &str, windows: bool) -> String {
    if windows { path.replace('/', "\\").to_lowercase() } else { path.to_owned() }
}

pub(crate) fn is_within(path: &Path, folder: &Path) -> bool {
    let key = |p: &Path| PathBuf::from(path_key(&p.to_string_lossy(), cfg!(windows)));
    key(path).starts_with(key(folder))
}

fn lock_file(dir: &Path, name: &str) -> Result<File> {
    let p = dir.join(name);
    File::options().create(true).truncate(false).write(true).open(&p).with_context(|| format!("ouverture de {}", p.display()))
}

/// One process at a time creates, upgrades, replaces and backs up the catalogue.
pub(crate) fn wait_lock(dir: &Path) -> Result<File> {
    let f = lock_file(dir, OPENING)?;
    f.lock()?;
    Ok(f)
}

/// Exclusive lock, released when dropped or when the process ends.
pub(crate) fn try_lock(dir: &Path, name: &str, busy: &str) -> Result<File> {
    let f = lock_file(dir, name)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => bail!(Error::new(Code::Busy, busy)),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub struct Catalog {
    pub conn: Connection,
    pub dir: PathBuf,
    /// Problems that did not prevent opening, in French.
    pub warnings: Vec<String>,
    last_backup: Option<SystemTime>,
    /// Held while the catalogue is in use, so that nobody replaces it meanwhile.
    _in_use: File,
}

impl Catalog {
    pub fn open(dir: &Path) -> Result<Catalog> {
        std::fs::create_dir_all(dir).with_context(|| format!("création de {}", dir.display()))?;
        // Taken first: those waiting here do not count as using the catalogue.
        let _opening = wait_lock(dir)?;
        crate::migrate::clean(dir);
        let in_use = lock_file(dir, IN_USE)?;
        if in_use.try_lock_shared().is_err() {
            bail!(Error::new(Code::Busy, "le catalogue est en cours de restauration"));
        }
        let file = dir.join(FILE);
        let empty = std::fs::metadata(&file).map_or(true, |m| m.len() == 0);
        if empty && !backups(dir).is_empty() {
            return Err(damaged(dir, "le fichier est absent ou vide"));
        }
        let conn = Connection::open(&file)?;
        prepare(&conn, dir).map_err(|e| match is_damage(&e) {
            true => damaged(dir, &format!("{e:#}")),
            false => e,
        })?;
        let mut c = Catalog { conn, dir: dir.to_owned(), warnings: vec![], last_backup: None, _in_use: in_use };
        c.backup_if_due();
        Ok(c)
    }

    /// Daily backup. A failure is a warning: it must not block the user's work.
    pub fn backup_if_due(&mut self) {
        let last = self.last_backup.or_else(|| std::fs::metadata(own_backups(&self.dir).first()?).ok()?.modified().ok());
        if last.is_some_and(|t| t.elapsed().unwrap_or_default() < BACKUP_EVERY) {
            self.last_backup = last;
        } else {
            self.backup_now();
        }
    }

    pub(crate) fn backup_now(&mut self) {
        self.last_backup = Some(SystemTime::now());
        if let Err(e) = self.backup() {
            self.warnings.push(format!("sauvegarde du catalogue impossible : {e:#}"));
        }
    }

    /// Also copies it to the second folder, whose problems are only warnings.
    pub fn backup(&mut self) -> Result<PathBuf> {
        let made = backup(&self.conn, &self.dir)?;
        let second = match crate::settings::Backups::load(&crate::settings::config_dir(&self.dir)) {
            Ok(b) => b.second_folder.map(|f| copy_to_second(&made, f)).unwrap_or(Ok(())),
            Err(e) => Err(e),
        };
        if let Err(e) = second {
            self.warnings.push(format!("Sauvegarde faite, mais pas dans le second dossier : {e:#}."));
        }
        Ok(made)
    }

    /// Before closing: when edits are only in the catalogue, they must not wait for the
    /// daily backup.
    pub fn backup_if_changed(&mut self) {
        let due = || -> Result<bool> {
            Ok(storage(&self.conn)? == Storage::Library && setting(&self.conn, "backed_up")? != Some(changes_so_far(&self.conn)?))
        };
        if due().unwrap_or(false) {
            self.backup_now();
        }
    }

    /// Starts a recorded change. `entry`: goes on with an existing journal entry.
    pub fn record(&mut self, origin: Origin, command: &str, label: &str, entry: Option<i64>) -> Result<Recorder<'_>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let start = tx.total_changes();
        let new = entry.is_none() as u64;
        let entry = match entry {
            Some(e) => {
                let undone = tx.query_row("SELECT undone_by IS NOT NULL FROM journal WHERE id = ?", [e], |r| r.get(0))?;
                if undone {
                    bail!(Error::new(Code::Superseded, "Cette action a été annulée pendant son exécution."));
                }
                e
            }
            None => {
                tx.execute(
                    "INSERT INTO journal(at, origin, command, label) VALUES (?, ?, ?, ?)",
                    params![now(), origin.name(), command, label],
                )?;
                tx.last_insert_rowid()
            }
        };
        let r = Recorder { tx: Some(tx), entry, files: vec![], bookkeeping: Cell::new(start + new) };
        r.pause(false)?;
        Ok(r)
    }
}

pub(crate) fn is_damage(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    let code = |e: &rusqlite::Error| e.sqlite_error_code();
    e.chain().filter_map(|e| e.downcast_ref()).filter_map(code).any(|c| matches!(c, DatabaseCorrupt | NotADatabase))
}

pub(crate) fn damaged(dir: &Path, why: &str) -> anyhow::Error {
    let n = backups(dir).len();
    let next = if n > 0 {
        format!("{n} sauvegarde(s) disponible(s) pour le restaurer")
    } else {
        "aucune sauvegarde : il faut repartir d'un catalogue vide et rajouter les dossiers".to_owned()
    };
    Error::new(Code::Damaged, format!("Catalogue endommagé ({why}). {next}. Les photos ne sont pas touchées, ni les réglages enregistrés à côté d'elles.")).into()
}

/// True for a file without any table yet, false for a catalogue of this version. Leaves
/// those of other versions exactly as they are.
fn is_new(conn: &Connection, dir: &Path) -> Result<bool> {
    use rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE as KEEP_LOG;
    // Closing would otherwise merge changes left in the log by a crash.
    conn.set_db_config(KEEP_LOG, true)?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let new = version == 0 && !conn.prepare("SELECT 1 FROM main.sqlite_master")?.exists([])?;
    if new || version == VERSION {
        conn.set_db_config(KEEP_LOG, false)?;
        return Ok(new);
    }
    if std::fs::metadata(dir.join(LOG)).map_or(0, |m| m.len()) == 0 {
        conn.set_db_config(KEEP_LOG, false)?; // nothing to merge: only tidies up
    }
    if version > VERSION {
        let message = "Ce catalogue a été mis à niveau par une version plus récente de Chambre noire : celle-ci ne peut pas l'ouvrir. Mettez l'application à jour. Rien n'a été modifié.";
        bail!(Error::new(Code::NewerVersion, message))
    }
    if version >= FIRST {
        let message = "Ce catalogue vient d'une version précédente de Chambre noire. Ouvrez l'application Chambre noire une fois : elle le met à niveau et garde une copie de l'ancien. Rien n'a été modifié.";
        bail!(Error::new(Code::NeedsUpgrade, message))
    }
    if storage(conn)? == Storage::Library {
        let message = "Ce catalogue vient d'une autre version de Chambre noire et ne peut pas être ouvert. Il est le seul à contenir vos retouches, notes et tags : il ne peut pas être supprimé d'ici. Ouvrez-le avec la version qui l'a créé. Rien n'a été modifié.";
        bail!(Error::new(Code::OtherVersionWithEdits, message))
    }
    let message = "Ce catalogue vient d'une autre version de Chambre noire et ne peut pas être ouvert. Ouvrez l'application Chambre noire : elle propose de le supprimer et d'en créer un nouveau. Rien n'a été modifié.";
    bail!(Error::new(Code::OtherVersion, message))
}

fn prepare(conn: &Connection, dir: &Path) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(30))?;
    let new = is_new(conn, dir)?;
    if !new {
        check(conn, dir)?;
    }
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    // FULL: a committed change survives a power cut, sidecars can be restored from it.
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
    if cfg!(target_os = "macos") {
        // Without it, what is written there may still be in the cache of the disk.
        conn.execute_batch("PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON;")?;
    }
    if new {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(SCHEMA)?;
        set_storage(&tx, Storage::Library)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    }
    if setting::<String>(conn, PROGRAM)?.as_deref() != Some(env!("CARGO_PKG_VERSION")) {
        set_setting(conn, PROGRAM, env!("CARGO_PKG_VERSION"))?;
    }
    conn.create_scalar_function("fold", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |c| {
        Ok(fold(c.get_raw(0).as_str().unwrap_or("")))
    })?;
    conn.set_prepared_statement_cache_capacity(64);
    install_triggers(conn)
}

pub(crate) fn check(conn: &Connection, dir: &Path) -> Result<()> {
    let r: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if r != "ok" { Err(damaged(dir, &r)) } else { Ok(()) }
}

// ---------------------------------------------------------------- backups

/// Those that can be restored, most recent first, those of the second folder included when
/// they are not in the first one. Older ones are upgraded afterwards.
pub fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut v = own_backups(dir);
    let second = crate::settings::Backups::load(&crate::settings::config_dir(dir)).ok().and_then(|b| b.second_folder);
    for p in second.map(|f| made_here(&f)).unwrap_or_default() {
        if !v.iter().any(|o| o.file_name() == p.file_name()) {
            v.push(p);
        }
    }
    v.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    v
}

pub(crate) fn own_backups(dir: &Path) -> Vec<PathBuf> {
    readable(&dir.join("sauvegardes"))
}

fn readable(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let known = |p: &Path| header_version(p).is_some_and(|v| (FIRST..=VERSION).contains(&v));
    let mut v: Vec<PathBuf> = files.filter(|p| p.extension().is_some_and(|e| e == "db") && known(p)).collect();
    v.sort();
    v.reverse();
    v
}

/// The second folder may hold anything: only files named like ours count.
fn made_here(folder: &Path) -> Vec<PathBuf> {
    let mut v = readable(folder);
    v.retain(|p| {
        let name = p.file_stem().unwrap_or_default().to_string_lossy();
        stamp(&name).is_some_and(|s| name.strip_prefix("catalogue-") == Some(s))
    });
    v
}

/// The date `YYYYmmdd-HHMMSS-mmm` at the end of a name.
pub(crate) fn stamp(name: &str) -> Option<&str> {
    let s = name.get(name.len().checked_sub(19)?..)?;
    let ok = s.bytes().enumerate().all(|(i, b)| if i == 8 || i == 15 { b == b'-' } else { b.is_ascii_digit() });
    ok.then_some(s)
}

/// Milliseconds: names stay unique and sort by date.
pub(crate) fn new_stamp(conn: &Connection) -> Result<String> {
    let t = now();
    let name: String = conn.query_row("SELECT strftime('%Y%m%d-%H%M%S', ? / 1000, 'unixepoch')", [t], |r| r.get(0))?;
    Ok(format!("{name}-{:03}", t % 1000))
}

pub(crate) fn sync_file(p: &Path) -> Result<()> {
    Ok(sync(&File::options().write(true).open(p)?)?)
}

/// Makes a file or a folder last on the disk. On macOS `sync_all` also asks the disk to empty
/// its own cache, which some volumes refuse (network, other formats): what the system can do
/// there is then enough, rather than an error on each photo copied.
pub(crate) fn sync(f: &File) -> std::io::Result<()> {
    let r = f.sync_all();
    #[cfg(target_os = "macos")]
    if let Err(e) = &r {
        use rustix::io::Errno;
        if matches!(Errno::from_io_error(e), Some(Errno::NOTSUP | Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL)) {
            return Ok(rustix::fs::fsync(f)?);
        }
    }
    r
}

/// How long a copy to the second folder may hold up the rest.
const PATIENCE: Duration = Duration::from_secs(20);

/// Apart, as a network folder that does not answer could block for minutes.
fn copy_to_second(made: &Path, folder: PathBuf) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let made = made.to_owned();
    std::thread::Builder::new().name("seconde sauvegarde".into()).spawn(move || {
        let copy = || -> Result<()> {
            // Never created: the disk is not there, or it is another one.
            if !folder.is_dir() {
                bail!("{} est introuvable (disque débranché ?)", folder.display());
            }
            let out = folder.join(made.file_name().unwrap());
            let tmp = out.with_extension("part");
            let done = std::fs::copy(&made, &tmp).map_err(anyhow::Error::from).and_then(|_| sync_file(&tmp)).and_then(|_| Ok(std::fs::rename(&tmp, &out)?));
            if let Err(e) = done {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.context(folder.display().to_string()));
            }
            for old in superfluous(&made_here(&folder)) {
                let _ = std::fs::remove_file(old);
            }
            Ok(())
        };
        let _ = tx.send(copy());
    })?;
    rx.recv_timeout(PATIENCE).unwrap_or_else(|_| bail!("il ne répond pas"))
}

/// Read without SQLite, which could leave files beside it: a backup is always a single file.
pub(crate) fn header_version(db: &Path) -> Option<i64> {
    let mut b = [0; 64];
    std::io::Read::read_exact(&mut File::open(db).ok()?, &mut b).ok()?;
    b.starts_with(b"SQLite format 3\0").then(|| i32::from_be_bytes(b[60..].try_into().unwrap()).into())
}

fn backup(conn: &Connection, dir: &Path) -> Result<PathBuf> {
    let changes = changes_so_far(conn)?;
    let to = dir.join("sauvegardes");
    std::fs::create_dir_all(&to)?;
    let out = to.join(format!("catalogue-{}.db", new_stamp(conn)?));
    let tmp = out.with_extension("part");
    let _ = std::fs::remove_file(&tmp);
    let res = conn
        .execute("VACUUM INTO ?", [tmp.to_str().context("chemin non pris en charge")?])
        .map_err(anyhow::Error::from)
        .and_then(|_| sync_file(&tmp))
        .and_then(|_| Ok(std::fs::rename(&tmp, &out)?));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    for old in superfluous(&own_backups(dir)) {
        let _ = std::fs::remove_file(old);
    }
    if storage(conn)? == Storage::Library {
        set_setting(conn, "backed_up", changes)?;
    }
    Ok(out)
}

/// Among backups sorted from the most recent, those to delete.
fn superfluous(all: &[PathBuf]) -> Vec<&PathBuf> {
    let day = |p: &Path| p.file_name().map(|n| n.to_string_lossy().chars().take("catalogue-YYYYmmdd".len()).collect::<String>());
    let mut days = vec![];
    let mut out = vec![];
    for (i, p) in all.iter().enumerate() {
        let d = day(p);
        let last_of_day = !days.contains(&d);
        if last_of_day {
            days.push(d);
        }
        if i >= RECENT && !(last_of_day && days.len() <= DAYS) {
            out.push(p);
        }
    }
    out
}

/// What to put in place of a damaged catalogue.
#[derive(Clone, Debug, PartialEq)]
pub enum RecoverFrom {
    /// Most recent sound backup.
    Latest,
    Backup(PathBuf),
    /// No backup: start afresh, then add the folders again; sidecars bring back the rest.
    Empty,
}

/// Replaces the catalogue. The damaged one is set aside, never deleted. A backup of an older
/// version is put there as it is: opening it then asks for an upgrade.
pub fn recover(dir: &Path, from: &RecoverFrom) -> Result<()> {
    let _opening = wait_lock(dir)?;
    let _alone = try_lock(dir, IN_USE, "Fermez Chambre noire et ses outils avant de restaurer le catalogue.")?;
    let sound = |p: &PathBuf| {
        let open = || -> Result<bool> {
            let c = Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            check(&c, dir)?;
            Ok((FIRST..=VERSION).contains(&v))
        };
        open().unwrap_or(false)
    };
    let chosen = match from {
        RecoverFrom::Latest => Some(backups(dir).into_iter().find(sound)),
        RecoverFrom::Backup(p) => Some(Some(p.clone()).filter(sound)),
        RecoverFrom::Empty => None,
    };
    let tmp = dir.join("catalogue.part");
    let source = match chosen {
        Some(None) => bail!(Error::new(Code::Damaged, "Aucune sauvegarde utilisable.")),
        Some(Some(p)) => {
            std::fs::copy(&p, &tmp)?;
            sync_file(&tmp)?;
            true
        }
        None => false,
    };
    let aside = dir.join(format!("endommage-{}", now()));
    std::fs::create_dir(&aside)?;
    for f in [FILE, LOG, INDEX] {
        if dir.join(f).exists() {
            std::fs::rename(dir.join(f), aside.join(f))?;
        }
    }
    if source {
        std::fs::rename(&tmp, dir.join(FILE))?;
    } else {
        // An empty catalogue next to backups would look lost: create it for good.
        prepare(&Connection::open(dir.join(FILE))?, dir)?;
    }
    Ok(())
}

/// Deletes a catalogue of a version before [`FIRST`], and creates an empty one. Only on request of the
/// user, and only the catalogue, with the thumbnails versions before 4 kept as files:
/// photos, sidecars, backups and preferences stay. Refused if the edits are nowhere else.
pub fn replace_other_version(dir: &Path) -> Result<()> {
    let _opening = wait_lock(dir)?;
    let _alone = try_lock(
        dir,
        IN_USE,
        "L'ancien catalogue est encore utilisé. Fermez les autres fenêtres de Chambre noire et ses outils, puis réessayez. Rien n'a été supprimé.",
    )?;
    let file = dir.join(FILE);
    let found = is_new(&Connection::open(&file)?, dir);
    match found {
        Err(e) if e.downcast_ref::<Error>().is_some_and(|e| e.code == Code::OtherVersion) => {}
        // Already replaced from another window, or something else is wrong with it.
        r => return r.map(drop),
    }
    // First the catalogue: if it cannot be deleted, nothing is lost.
    for f in [FILE, LOG, INDEX] {
        match std::fs::remove_file(dir.join(f)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("suppression de {}", dir.join(f).display())),
            _ => {}
        }
    }
    crate::thumbnails::delete_former(dir);
    prepare(&Connection::open(&file)?, dir)
}

// ---------------------------------------------------------------- journal

/// Without the generated columns, which are never written.
pub(crate) fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut s = conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
    Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn row_json(cols: &[String], prefix: &str) -> String {
    format!("json_object({})", cols.iter().map(|c| format!("'{c}', {prefix}{c}")).collect::<Vec<_>>().join(", "))
}

/// Temporary triggers: they log each change of the tracked tables while an entry is open
/// on this connection.
fn install_triggers(conn: &Connection) -> Result<()> {
    let mut sql = "CREATE TEMP TABLE recording(entry INTEGER);".to_owned();
    for t in TRACKED {
        let cols = columns(conn, t)?;
        let open = "WHEN EXISTS(SELECT 1 FROM recording)";
        let log = "INSERT INTO changes(entry, tbl, key, op, col, old, new) SELECT entry";
        let (old, new) = (row_json(&cols, "OLD."), row_json(&cols, "NEW."));
        sql += &format!(
            "CREATE TEMP TRIGGER {t}_i AFTER INSERT ON main.{t} {open} BEGIN
                 {log}, '{t}', NEW.id, 'I', NULL, NULL, {new} FROM recording; END;
             CREATE TEMP TRIGGER {t}_d AFTER DELETE ON main.{t} {open} BEGIN
                 {log}, '{t}', OLD.id, 'D', NULL, {old}, NULL FROM recording; END;"
        );
        for c in cols.iter().filter(|c| *c != "id") {
            sql += &format!(
                "CREATE TEMP TRIGGER {t}_u_{c} AFTER UPDATE OF {c} ON main.{t}
                 WHEN OLD.{c} IS NOT NEW.{c} AND EXISTS(SELECT 1 FROM recording) BEGIN
                     {log}, '{t}', NEW.id, 'U', '{c}', OLD.{c}, NEW.{c} FROM recording; END;"
            );
        }
    }
    Ok(conn.execute_batch(&sql)?)
}

/// Open transaction whose changes are logged under one journal entry. Dropping it without
/// committing cancels everything, sidecar files included.
pub struct Recorder<'c> {
    tx: Option<Transaction<'c>>,
    pub entry: i64,
    /// Sidecars written, with their previous content.
    pub files: Vec<(PathBuf, Option<Vec<u8>>)>,
    /// Value of SQLite's change counter if nothing but our own bookkeeping took place.
    bookkeeping: Cell<u64>,
}

impl std::ops::Deref for Recorder<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.tx.as_ref().unwrap()
    }
}

impl Recorder<'_> {
    /// While paused, changes only bring the catalogue up to date with the disk.
    pub fn pause(&self, paused: bool) -> Result<()> {
        let mut n = self.execute("DELETE FROM recording", [])?;
        if !paused {
            n += self.execute("INSERT INTO recording VALUES (?)", [self.entry])?;
        }
        self.bookkeeping.set(self.bookkeeping.get() + n as u64);
        Ok(())
    }

    /// Returns the journal entry, or `None` if nothing changed.
    pub fn commit(mut self) -> Result<Option<i64>> {
        self.pause(true)?;
        if self.total_changes() == self.bookkeeping.get() {
            self.files.clear();
            return Ok(None); // rolled back: other processes must not be told of a change
        }
        let entry = self.entry;
        let used: bool = self.query_row("SELECT EXISTS(SELECT 1 FROM changes WHERE entry = ?)", [entry], |r| r.get(0))?;
        if used {
            self.execute("DELETE FROM changes WHERE entry <= ?", [entry - UNDO_DEPTH])?;
        } else {
            self.execute("DELETE FROM journal WHERE id = ?", [entry])?;
        }
        let r = self.tx.take().unwrap().commit();
        if r.is_ok() {
            self.files.clear();
        }
        r?;
        Ok(used.then_some(entry))
    }

    /// Reverts the changes of an entry, latest first. Refused if later work depends on them.
    pub fn revert(&self, entry: i64) -> Result<()> {
        let later = |e: rusqlite::Error| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => superseded(),
            _ => e.into(),
        };
        self.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let mut s = self.prepare("SELECT tbl, key, op, col, old, new FROM changes WHERE entry = ? ORDER BY seq DESC")?;
        type Row = (String, i64, String, Option<String>, rusqlite::types::Value, rusqlite::types::Value);
        let rows: Vec<Row> = s
            .query_map([entry], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            bail!(Error::new(Code::NotFound, "Cette action ne peut plus être annulée."));
        }
        let mut known = std::collections::HashMap::new();
        for (t, key, op, col, old, new) in rows {
            if !known.contains_key(&t) {
                if !TRACKED.contains(&t.as_str()) {
                    bail!("journal incohérent");
                }
                known.insert(t.clone(), columns(self, &t)?);
            }
            let cols = &known[&t];
            let n = match (op.as_str(), col) {
                ("U", Some(c)) if cols.contains(&c) => self
                    .prepare_cached(&format!("UPDATE {t} SET {c} = ?1 WHERE id = ?2 AND {c} IS ?3"))?
                    .execute(params![old, key, new]),
                ("I", _) => self
                    .prepare_cached(&format!("DELETE FROM {t} WHERE id = ?1 AND {} = ?2", row_json(cols, "")))?
                    .execute(params![key, new]),
                ("D", _) => {
                    let values: Vec<_> = cols.iter().map(|c| format!("json_extract(?1, '$.{c}')")).collect();
                    self.prepare_cached(&format!("INSERT INTO {t}({}) SELECT {}", cols.join(", "), values.join(", ")))?
                        .execute(params![old])
                }
                _ => bail!("journal incohérent"),
            }
            .map_err(later)?;
            if n != 1 {
                return Err(superseded());
            }
        }
        let broken = self.query_row("SELECT 1 FROM pragma_foreign_key_check", [], |_| Ok(())).optional()?;
        if broken.is_some() { Err(superseded()) } else { crate::collections::check(self) }
    }
}

impl Drop for Recorder<'_> {
    fn drop(&mut self) {
        for (path, before) in self.files.drain(..) {
            let _ = match before {
                Some(b) => crate::sidecar::write_bytes(&path, &b),
                None => std::fs::remove_file(&path).map_err(Into::into),
            };
        }
    }
}

fn superseded() -> anyhow::Error {
    Error::new(Code::Superseded, "Des changements plus récents dépendent de cette action : annulez-les d'abord.").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_schema_needs_a_new_version() {
        let hash = &blake3::hash(SCHEMA.as_bytes()).to_hex()[..16];
        assert_eq!((VERSION, hash), (5, "1a302d25153bf17b"), "changing the tables: raise VERSION, add a step to migrate.rs, then update this line");
    }

    /// Catalogues in use before the place of the edits could be chosen.
    #[test]
    fn catalogues_without_the_added_tables_are_upgraded() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let old = |file: &Path| {
            let c = Connection::open(file).unwrap();
            c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).unwrap();
            c.execute_batch(include_str!("../tests/fixtures/v4/catalogue.sql")).unwrap();
            c.execute_batch("DROP TABLE settings; DROP TABLE pending_sidecars;").unwrap();
        };
        let check = |c: &mut crate::core::Core| {
            assert!(c.warnings().is_empty());
            let conn = &c.catalog.conn;
            let number = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!((number("SELECT rating FROM photos WHERE id = 1"), number("PRAGMA user_version")), (4, VERSION));
            // Until the edits have moved, which reads every sidecar.
            assert_eq!(storage(conn).unwrap(), Storage::Sidecars);
            assert!(c.moves_to_library());
        };
        old(&file(dir));
        check(&mut crate::core::Core::open_upgraded(dir, &mut |_| Ok(())).unwrap());
        // An old backup too.
        let b = dir.join("sauvegardes/catalogue-20990101-000000-000.db");
        std::fs::remove_dir_all(dir.join("sauvegardes")).unwrap();
        std::fs::create_dir(dir.join("sauvegardes")).unwrap();
        old(&b);
        std::fs::write(file(dir), b"garbage, not a catalogue at all, long enough to be read as a header by the database engine").unwrap();
        for f in [LOG, INDEX] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        check(&mut crate::core::Core::recover(dir, &RecoverFrom::Latest, Origin::Gui).unwrap().0);
    }

    /// Not only the commands: the catalogue itself refuses it.
    #[test]
    fn schema_keeps_photos_out_of_groups() {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog::open(dir.path()).unwrap();
        let conn = &c.conn;
        conn.execute_batch(
            "INSERT INTO photos(id, path, path_key, name, camera, lens, added) VALUES (1, 'a', 'a', 'a', '', '', 0);
             INSERT INTO nodes(id, kind, parent, name, position) VALUES (1, 'group', NULL, 'G', 0), (2, 'collection', 1, 'C', 0);
             INSERT INTO collection_photos(collection, photo, position) VALUES (2, 1, 0);",
        )
        .unwrap();
        let refused = |sql: &str| {
            let e = conn.execute_batch(sql).unwrap_err();
            assert_eq!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::ConstraintViolation), "{sql}: {e}");
        };
        refused("INSERT INTO collection_photos(collection, photo, position) VALUES (1, 1, 0)");
        refused("UPDATE collection_photos SET collection = 1");
        refused("INSERT INTO nodes(kind, parent, name, position) VALUES ('collection', 2, 'x', 0)");
        refused("INSERT INTO nodes(kind, parent, name, position) VALUES ('group', 2, 'x', 0)");
        refused("INSERT INTO nodes(kind, parent, name, position) VALUES ('album', NULL, 'x', 0)");
        refused("UPDATE nodes SET kind = 'group' WHERE id = 2");
        refused("DELETE FROM nodes WHERE id = 1");
        refused("DELETE FROM photos WHERE id = 1");
    }

    #[test]
    fn frequent_backups_do_not_push_out_older_days() {
        let name = |day: u32, n: u32| PathBuf::from(format!("catalogue-202601{day:02}-{n:02}0000-000.db"));
        // Ten a day for fifteen days, the latest first.
        let mut all: Vec<PathBuf> = (1..=15).rev().flat_map(|d| (1..=10).rev().map(move |n| name(d, n))).collect();
        let gone: Vec<PathBuf> = superfluous(&all).into_iter().cloned().collect();
        all.retain(|p| !gone.contains(p));
        let mut expected = vec![name(15, 10), name(15, 9), name(15, 8)];
        expected.extend((6..=14).rev().map(|d| name(d, 10)));
        assert_eq!(all, expected);
        assert!(superfluous(&all).is_empty());
    }

    #[test]
    fn dates_are_read_at_the_end_of_names() {
        assert_eq!(stamp("catalogue-v4-0.1.0-20261227-103000-123"), Some("20261227-103000-123"));
        for bad in ["catalogue", "", "catalogue-20261227-103000-12x", "é1227-103000-123456", "catalogue-20261227_103000-123"] {
            assert_eq!(stamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn windows_paths_have_one_identity() {
        assert_eq!(path_key(r"C:\Photos\ÉTÉ\DSC1.ARW", true), path_key("c:/photos/été/dsc1.arw", true));
        assert_ne!(path_key("/a/DSC1.ARW", false), path_key("/a/dsc1.arw", false));
    }

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(fold("Été à Nœux"), "ete a noeux");
        assert_eq!(fold("E\u{301}te\u{301}"), "ete");
    }
}
