//! Upgrade of a catalogue made by an older version, and the older catalogues kept from it.
//!
//! The original is never converted: a checked copy of it goes to `versions`, a second copy
//! is converted and checked, then takes its place in one rename. Whatever happens before
//! this rename, the old catalogue is still the one in use, complete.
use crate::catalog::{self, FILE, FIRST, LOG, Storage, VERSION, columns, has_table, set_setting, setting, sync_file};
use crate::core::{Code, Error};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE as KEEP_LOG, types::ValueRef};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Older catalogues, outside the rotation of the backups: only the user deletes them.
pub const FOLDER: &str = "versions";
/// What happened during each upgrade, in the folder of the catalogue.
pub const JOURNAL: &str = "mise-a-niveau.log";
/// The copy being converted, then renamed. Always safe to delete.
const WORK: &str = "migration.part";
/// Left free on the disk, beyond the copies.
const MARGIN: u64 = 16 << 20;

/// From one version to the next one, within a transaction.
struct Step {
    /// The statements are frozen: they never use those of the current schema.
    run: fn(&Connection) -> Result<()>,
    /// Tables whose rows it changes on purpose: they are then counted, not compared. A step
    /// that changes a table under the journal must convert `changes` too, or empty it and
    /// say so to the user.
    rewrites: &'static [&'static str],
}

/// The first one starts from [`FIRST`]. Never removed, never reordered.
const STEPS: &[Step] = &[
    // 4 to 5: these two tables were optional.
    Step {
        run: |c| {
            Ok(c.execute_batch(
                "CREATE TABLE IF NOT EXISTS settings(name TEXT PRIMARY KEY, value NOT NULL) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS pending_sidecars(id INTEGER PRIMARY KEY);",
            )?)
        },
        rewrites: &[],
    },
];
const _: () = assert!(STEPS.len() as i64 == VERSION - FIRST, "a version without its step");

/// Announced before each part of the work. An error stops the upgrade there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Reads the old catalogue and the free space.
    Look,
    Copy,
    /// The old catalogue is in `versions`.
    Kept,
    Convert(i64),
    Verify,
    /// Closes the old catalogue, its log merged.
    Close,
    /// One rename.
    Replace,
    Done,
}

impl Stage {
    pub fn fraction(self) -> f32 {
        match self {
            Stage::Look => 0.0,
            Stage::Copy => 0.1,
            Stage::Kept => 0.4,
            Stage::Convert(_) => 0.55,
            Stage::Verify => 0.65,
            Stage::Close => 0.9,
            Stage::Replace => 0.95,
            Stage::Done => 1.0,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Stage::Look | Stage::Copy => "Copie de sécurité de l’ancien catalogue…",
            Stage::Kept | Stage::Convert(_) => "Mise à niveau de la copie…",
            Stage::Verify => "Vérification…",
            Stage::Close | Stage::Replace | Stage::Done => "Mise en service…",
        }
    }
}

pub type OnStage<'a> = &'a mut dyn FnMut(Stage) -> Result<()>;

/// A catalogue kept in `versions`.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
    pub version: i64,
    /// Version of the application that last used it.
    pub program: Option<String>,
    /// When it was kept: day and time here, in French.
    pub date: String,
    pub bytes: u64,
}

/// Those this program can take back, most recent first.
pub fn kept(dir: &Path) -> Vec<Kept> {
    let clock = Connection::open_in_memory().ok();
    let mut v: Vec<(String, Kept)> = files(dir)
        .into_iter()
        .filter_map(|(path, version)| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            let stamp = catalog::stamp(&name).unwrap_or_default().to_owned();
            let program = name.strip_prefix(&format!("catalogue-v{version}-")).and_then(|r| Some(r.strip_suffix(&stamp)?.trim_end_matches('-').to_owned()));
            let date = clock.as_ref().and_then(|c| {
                let at = |a: usize, b: usize| stamp.get(a..b);
                let utc = format!("{}-{}-{} {}:{}:{}", at(0, 4)?, at(4, 6)?, at(6, 8)?, at(9, 11)?, at(11, 13)?, at(13, 15)?);
                c.query_row("SELECT strftime('%d/%m/%Y à %H:%M', ?, 'localtime')", [utc], |r| r.get::<_, Option<String>>(0)).ok()?
            });
            let bytes = path.metadata().ok()?.len();
            Some((stamp, Kept { path, version, program: program.filter(|p| !p.is_empty()), date: date.unwrap_or_else(|| "date inconnue".into()), bytes }))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|k| k.1).collect()
}

fn files(dir: &Path) -> Vec<(PathBuf, i64)> {
    let all = std::fs::read_dir(dir.join(FOLDER)).into_iter().flatten().flatten().map(|e| e.path());
    let db = all.filter(|p| p.extension().is_some_and(|e| e == "db"));
    db.filter_map(|p| catalog::header_version(&p).filter(|v| (FIRST..=VERSION).contains(v)).map(|v| (p, v))).collect()
}

/// Deletes what an interrupted upgrade left behind. Under the lock of `ouverture.lock`.
pub(crate) fn clean(dir: &Path) {
    let parts = std::fs::read_dir(dir.join(FOLDER)).into_iter().flatten().flatten().map(|e| e.path());
    let parts = parts.filter(|p| p.extension().is_some_and(|e| e == "part"));
    for f in parts.chain([dir.join(WORK), dir.join(format!("{WORK}-journal")), dir.join("catalogue.part")]) {
        let _ = std::fs::remove_file(f);
    }
}

fn log(dir: &Path, line: &str) {
    let p = dir.join(JOURNAL);
    let long = p.metadata().is_ok_and(|m| m.len() > 1 << 20);
    let f = std::fs::OpenOptions::new().create(true).write(true).append(!long).truncate(long).open(p);
    let at: Option<String> = Connection::open_in_memory().ok().and_then(|c| c.query_row("SELECT datetime('now', 'localtime')", [], |r| r.get(0)).ok());
    if let Ok(mut f) = f {
        let _ = writeln!(f, "{} [{}] {line}", at.unwrap_or_default(), env!("CARGO_PKG_VERSION"));
    }
}

/// Upgrades the catalogue of this folder if it is of an older version. The catalogue is in
/// one piece and usable whatever the answer.
pub fn upgrade(dir: &Path, on: OnStage) -> Result<()> {
    upgrade_with(dir, on, &free_space)
}

/// `free`: bytes left on the disk of a folder, `None` if unknown. For tests.
#[doc(hidden)]
pub fn upgrade_with(dir: &Path, on: OnStage, free: &dyn Fn(&Path) -> Option<u64>) -> Result<()> {
    let _opening = catalog::wait_lock(dir)?;
    if catalog::header_version(&dir.join(FILE)) == Some(VERSION) {
        return Ok(()); // by another window, which already uses it
    }
    let _alone = catalog::try_lock(
        dir,
        catalog::IN_USE,
        "Le catalogue doit être mis à niveau, mais il est encore utilisé. Fermez les autres fenêtres de Chambre noire et ses outils (comme Claude), puis réessayez. Rien n’a été modifié.",
    )?;
    clean(dir);
    let mut last = Stage::Look;
    let r = convert(dir, &mut |s| {
        last = s;
        on(s)
    }, free);
    clean(dir);
    match r {
        Ok(None) => Ok(()),
        Ok(Some(from)) => {
            log(dir, &format!("version {from} -> {VERSION}: done"));
            Ok(())
        }
        Err(e) => {
            log(dir, &format!("failed at {last:?}: {e:#}"));
            if catalog::is_damage(&e) { Err(catalog::damaged(dir, &format!("{e:#}"))) } else { Err(e) }
        }
    }
}

/// Returns the former version, or `None` if there was nothing to do.
fn convert(dir: &Path, on: OnStage, free: &dyn Fn(&Path) -> Option<u64>) -> Result<Option<i64>> {
    let old = open_old(&dir.join(FILE))?;
    let from: i64 = old.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(FIRST..VERSION).contains(&from) {
        // Upgraded meanwhile by another window, or not for us: opening it tells.
        old.set_db_config(KEEP_LOG, from != VERSION)?;
        return Ok(None);
    }
    on(Stage::Look)?;
    log(dir, &format!("version {from} -> {VERSION}: start"));
    catalog::check(&old, dir)?;
    let before = data_version(&old)?;
    let copy = keep(dir, &old, from, 2, on, free)?;
    log(dir, &format!("old catalogue kept: {}", copy.display()));

    let work = dir.join(WORK);
    std::fs::copy(&copy, &work).context("copie à mettre à niveau")?;
    let mut new = Connection::open_with_flags(&work, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // Thrown away if anything goes wrong: only its final state must reach the disk.
    new.execute_batch("PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF;")?;
    for (step, to) in STEPS.iter().zip(FIRST + 1..).filter(|s| s.1 > from) {
        on(Stage::Convert(to))?;
        let tx = new.transaction()?;
        (step.run)(&tx)?;
        tx.pragma_update(None, "user_version", to)?;
        tx.commit()?;
    }
    if from < 5 && catalog::storage(&new)? == Storage::Sidecars && !chose_sidecars(dir) {
        set_setting(&new, catalog::TO_LIBRARY, 1)?;
    }
    on(Stage::Verify)?;
    verify(&old, &new, from).context("vérification du catalogue mis à niveau")?;
    new.close().map_err(|e| e.1)?;
    sync_file(&work)?;

    on(Stage::Close)?;
    if data_version(&old)? != before {
        bail!(Error::new(Code::Busy, "Un autre programme a modifié le catalogue pendant sa mise à niveau. Fermez-le, puis réessayez."));
    }
    replace(dir, old, &work, on)?;
    Ok(Some(from))
}

/// Read and written, never created. Closing it leaves the log as it is.
fn open_old(file: &Path) -> Result<Connection> {
    let c = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.set_db_config(KEEP_LOG, true)?;
    Ok(c)
}

fn data_version(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row("PRAGMA data_version", [], |r| r.get(0))
}

/// Puts `new`, complete and on the disk, in place of the catalogue open as `old`.
fn replace(dir: &Path, old: Connection, new: &Path, on: OnStage) -> Result<()> {
    // Merges the log and deletes it: it must never be applied to the new file.
    let mode: String = old.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
    old.close().map_err(|e| e.1)?;
    let left = |f: &str| std::fs::metadata(dir.join(f)).is_ok_and(|m| m.len() > 0);
    if mode != "delete" || left(LOG) || left(&format!("{FILE}-journal")) {
        bail!(Error::new(Code::Busy, "Un autre programme utilise encore le catalogue. Fermez-le, puis réessayez."));
    }
    for f in [LOG, catalog::INDEX] {
        match std::fs::remove_file(dir.join(f)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).context("fermeture de l’ancien catalogue"),
            _ => {}
        }
    }
    on(Stage::Replace)?;
    std::fs::rename(new, dir.join(FILE)).context("mise en place du nouveau catalogue")?;
    #[cfg(unix)]
    let _ = std::fs::File::open(dir).and_then(|d| catalog::sync(&d));
    // In place: nothing can be a failure any more.
    let _ = on(Stage::Done);
    Ok(())
}

/// A checked copy of the catalogue in `versions`, log included. The same content is kept
/// once, however many times an upgrade is tried again.
/// `copies`: how many are about to be written in all, for the free space.
fn keep(dir: &Path, conn: &Connection, version: i64, copies: u64, on: OnStage, free: &dyn Fn(&Path) -> Option<u64>) -> Result<PathBuf> {
    let shape = shape(conn)?;
    let content = digests(conn, &shape)?;
    let same = |p: &Path| -> Result<bool> {
        let c = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(self::shape(&c)? == shape && digests(&c, &shape)? == content && sound(&c).is_ok())
    };
    let known = files(dir).into_iter().find(|(p, v)| *v == version && same(p).unwrap_or(false)).map(|f| f.0);

    let size = |f: &str| std::fs::metadata(dir.join(f)).map_or(0, |m| m.len());
    let needed = (size(FILE) + size(LOG)) * (copies - known.is_some() as u64) + MARGIN;
    if let Some(n) = free(dir).filter(|n| *n < needed) {
        let mb = |n: u64| n.div_ceil(1 << 20);
        bail!(Error::new(Code::DiskFull, format!("Il n’y a pas assez de place sur le disque : {} Mo libres, il en faut {}.", n >> 20, mb(needed))));
    }
    on(Stage::Copy)?;
    if let Some(p) = known {
        on(Stage::Kept)?;
        return Ok(p);
    }
    let folder = dir.join(FOLDER);
    std::fs::create_dir_all(&folder).with_context(|| format!("création de {}", folder.display()))?;
    let program = match has_table(conn, "settings")? {
        true => setting::<String>(conn, catalog::PROGRAM)?,
        false => None,
    };
    // Schema 4 did not record it, and only one release had it.
    let program = program.or_else(|| (version == 4).then(|| "0.1.0".into())).map(|p| format!("{p}-")).unwrap_or_default();
    let out = folder.join(format!("catalogue-v{version}-{program}{}.db", catalog::new_stamp(conn)?));
    let tmp = out.with_extension("part");
    conn.execute("VACUUM INTO ?", [tmp.to_str().context("chemin non pris en charge")?]).context("copie de sécurité")?;
    sync_file(&tmp)?;
    if !same(&tmp)? {
        bail!("la copie de sécurité diffère du catalogue");
    }
    std::fs::rename(&tmp, &out)?;
    on(Stage::Kept)?;
    Ok(out)
}

fn sound(c: &Connection) -> Result<()> {
    let r: String = c.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    if r != "ok" {
        bail!("contrôle d’intégrité : {r}");
    }
    if c.prepare("SELECT 1 FROM pragma_foreign_key_check")?.exists([])? {
        bail!("des liens entre les tables sont rompus");
    }
    Ok(())
}

type Shape = Vec<(String, Vec<String>)>;

/// Tables with their columns. That of SQLite is included: identifiers are never used twice.
fn shape(c: &Connection) -> Result<Shape> {
    let names: Vec<String> =
        c.prepare("SELECT name FROM main.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_stat%' ORDER BY name")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    names.into_iter().map(|n| Ok((n.clone(), columns(c, &n)?))).collect()
}

/// Rows and digest of these columns, by table.
fn digests(c: &Connection, shape: &Shape) -> Result<BTreeMap<String, (u64, String)>> {
    let mut out = BTreeMap::new();
    for (table, cols) in shape {
        let list = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        // The first column identifies the row, in every table.
        let mut s = c.prepare(&format!("SELECT {list} FROM main.\"{table}\" ORDER BY 1"))?;
        let (mut n, mut h) = (0, blake3::Hasher::new());
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            n += 1;
            for i in 0..cols.len() {
                let mut add = |kind: u8, b: &[u8]| {
                    h.update(&[kind]).update(&(b.len() as u64).to_le_bytes()).update(b);
                };
                match r.get_ref(i)? {
                    ValueRef::Null => add(0, &[]),
                    ValueRef::Integer(v) => add(1, &v.to_le_bytes()),
                    ValueRef::Real(v) => add(2, &v.to_le_bytes()),
                    ValueRef::Text(b) => add(3, b),
                    ValueRef::Blob(b) => add(4, b),
                }
            }
        }
        out.insert(table.clone(), (n, h.finalize().to_hex().to_string()));
    }
    Ok(out)
}

/// The new catalogue is sound, and holds everything the old one did.
fn verify(old: &Connection, new: &Connection, from: i64) -> Result<()> {
    sound(new)?;
    let version: i64 = new.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != VERSION {
        bail!("version {version} au lieu de {VERSION}");
    }
    let rewritten: Vec<&str> = STEPS[(from - FIRST) as usize..].iter().flat_map(|s| s.rewrites).copied().collect();
    let (settings, tables): (Shape, Shape) = shape(old)?.into_iter().partition(|t| t.0 == "settings");
    let (compared, counted): (Shape, Shape) = tables.into_iter().partition(|t| !rewritten.contains(&t.0.as_str()));
    let (a, b) = (digests(old, &compared)?, digests(new, &compared)?);
    if let Some((table, _)) = a.iter().find(|(t, d)| b.get(*t) != Some(d)) {
        bail!("la table {table} a changé");
    }
    for (table, _) in &counted {
        let count = |c: &Connection| c.query_row(&format!("SELECT count(*) FROM main.\"{table}\""), [], |r| r.get::<_, i64>(0));
        if count(old)? != count(new)? {
            bail!("la table {table} n’a plus le même nombre de lignes");
        }
    }
    // An upgrade adds some of its own.
    if !settings.is_empty() {
        let mut s = old.prepare("SELECT name, value FROM settings")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            let (name, value): (String, rusqlite::types::Value) = (r.get(0)?, r.get(1)?);
            if setting::<rusqlite::types::Value>(new, &name)? != Some(value) {
                bail!("le réglage {name} a changé");
            }
        }
    }
    crate::collections::check(new)
}

/// True if the user went back to the sidecars since the edits moved to the library: an
/// older catalogue taken back must not move them once more. The latest file that knows tells.
fn chose_sidecars(dir: &Path) -> bool {
    let all = catalog::own_backups(dir).into_iter().chain(files(dir).into_iter().map(|f| f.0));
    let known = all.filter(|p| catalog::header_version(p).is_some_and(|v| v >= 5));
    let stamp = |p: &Path| catalog::stamp(&p.file_stem()?.to_string_lossy()).map(str::to_owned);
    let Some(latest) = known.max_by_key(|p| stamp(p)) else { return false };
    let read = || -> Result<bool> {
        let c = Connection::open_with_flags(latest, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(catalog::storage(&c)? == Storage::Sidecars && setting::<i64>(&c, catalog::TO_LIBRARY)?.is_none())
    };
    read().unwrap_or(false)
}

/// Puts a catalogue of `versions` back in service. The current one is kept there first.
/// Returns where. Every access to the catalogue must be closed, or about to be.
pub fn take_back(dir: &Path, source: &Path) -> Result<PathBuf> {
    take_back_with(dir, source, &mut |_| Ok(()), &free_space)
}

#[doc(hidden)]
pub fn take_back_with(dir: &Path, source: &Path, on: OnStage, free: &dyn Fn(&Path) -> Option<u64>) -> Result<PathBuf> {
    let _opening = catalog::wait_lock(dir)?;
    let started = Instant::now();
    let _alone = loop {
        // Those of this program are being closed.
        match catalog::try_lock(dir, catalog::IN_USE, "Le catalogue est encore utilisé. Fermez les autres fenêtres de Chambre noire et ses outils (comme Claude), puis réessayez.") {
            Err(_) if started.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(30)),
            r => break r?,
        }
    };
    clean(dir);
    let r = (|| {
        let known = files(dir).into_iter().any(|f| f.0 == source);
        let readable = || sound(&Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?);
        if !known || readable().is_err() {
            bail!(Error::new(Code::Invalid, "Cet ancien catalogue est introuvable ou abîmé."));
        }
        let current = open_old(&dir.join(FILE))?;
        let version: i64 = current.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let kept = keep(dir, &current, version, 2, on, free)?;
        let work = dir.join(WORK);
        std::fs::copy(source, &work)?;
        sync_file(&work)?;
        on(Stage::Close)?;
        replace(dir, current, &work, on)?;
        Ok(kept)
    })();
    clean(dir);
    match &r {
        Ok(k) => log(dir, &format!("{} back in service, the former one kept: {}", source.display(), k.display())),
        Err(e) => log(dir, &format!("{} not taken back: {e:#}", source.display())),
    }
    r
}

#[cfg(windows)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut n = 0;
    // SAFETY: a string ended by zero and a valid place for the answer; the others are optional.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(name.as_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(n)
}

/// Not the POSIX call, which counts blocks on 32 bits there.
#[cfg(target_os = "macos")]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    let s = rustix::fs::statfs(dir).ok()?;
    Some(s.f_bavail * u64::from(s.f_bsize))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(dir).ok()?;
    Some(s.f_bavail * s.f_frsize)
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same tables, whether created now or upgraded from each frozen version.
    #[test]
    fn every_older_version_reaches_the_current_schema() {
        let schema = |c: &Connection| -> Vec<(String, Option<String>)> {
            let sql = |s: Option<String>| s.map(|s| s.lines().map(|l| l.split("--").next().unwrap()).collect::<String>().split_whitespace().collect::<String>());
            c.prepare("SELECT name, sql FROM sqlite_master ORDER BY name").unwrap().query_map([], |r| Ok((r.get(0)?, sql(r.get(1)?)))).unwrap().map(|r| r.unwrap()).collect()
        };
        let t = tempfile::tempdir().unwrap();
        let new = catalog::Catalog::open(&t.path().join("new")).unwrap();
        let frozen = [include_str!("../tests/fixtures/v4/catalogue.sql")];
        assert_eq!(frozen.len() as i64, VERSION - FIRST, "keep a catalogue of the version you leave in tests/fixtures");
        for (sql, v) in frozen.iter().zip(FIRST..) {
            let dir = t.path().join(v.to_string());
            std::fs::create_dir(&dir).unwrap();
            Connection::open(dir.join(FILE)).unwrap().execute_batch(sql).unwrap();
            assert_eq!(catalog::header_version(&dir.join(FILE)), Some(v));
            upgrade(&dir, &mut |_| Ok(())).unwrap();
            let old = catalog::Catalog::open(&dir).unwrap();
            assert_eq!(schema(&old.conn), schema(&new.conn), "from {v}");
        }
    }

    #[test]
    fn free_space_is_known() {
        assert!(free_space(tempfile::tempdir().unwrap().path()).is_some_and(|n| n > 0));
    }

    /// Losing or changing anything on the way is noticed.
    #[test]
    fn verification_compares_the_contents() {
        let make = || {
            let c = Connection::open_in_memory().unwrap();
            c.execute_batch(include_str!("../tests/fixtures/v4/catalogue.sql")).unwrap();
            c
        };
        let old = make();
        for sql in [
            "",
            "UPDATE photos SET rating = 1 WHERE id = 1",
            "UPDATE edits SET json = '{}' WHERE id = 2",
            "UPDATE photos SET keywords = '[]' WHERE id = 1",
            "UPDATE collection_photos SET position = position + 1 WHERE id = 1",
            "DELETE FROM collection_photos WHERE id = 2",
            "DELETE FROM reviews",
            "DELETE FROM changes WHERE seq = 3",
            "UPDATE sqlite_sequence SET seq = 1 WHERE name = 'journal'",
            "INSERT INTO collection_photos(collection, photo, position) VALUES (4, 99, 9)",
            "DROP TABLE contexts",
        ] {
            let new = make();
            new.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}; PRAGMA user_version = {VERSION}")).unwrap();
            assert_eq!(verify(&old, &new, 4).is_ok(), sql.is_empty(), "{sql}");
        }
    }
}
