//! Import: add folders and photos in place, or copy them, e.g. from a card, into folders by
//! date.
//!
//! Each photo is copied to a temporary file, flushed, read back and compared, then given
//! its final name and recorded. Interrupted at any point, an import leaves complete
//! photos only, and running it again picks up where it stopped.
use crate::catalog::{self, Catalog, Storage, is_within, path_key};
use crate::collections;
use crate::core::{Code, Error, Id, NodeKind, OnProgress, Origin, Progress, insert_photo, relink};
use crate::media::{self, Shot, Stat};
use crate::params::sidecar_path;
use crate::raw::is_raw;
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const PART: &str = "cn-part";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportRequest {
    /// Folders, with all they contain, and single photos.
    pub sources: Vec<PathBuf>,
    /// Destination of the copies; `None` adds the photos where they are.
    #[serde(default)]
    pub copy_to: Option<PathBuf>,
    /// Leaves out photos whose content is already in the library.
    #[serde(default = "yes")]
    pub skip_duplicates: bool,
    /// Gets the photos of the import at the end, even stopped, those already in the library
    /// included.
    #[serde(default)]
    pub collection: Option<Gathering>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gathering {
    Existing(Id),
    /// Created at the top, only if there is something to put in it.
    New(String),
}

fn yes() -> bool {
    true
}

impl ImportRequest {
    pub fn in_place(source: impl Into<PathBuf>) -> Self {
        ImportRequest { sources: vec![source.into()], copy_to: None, skip_duplicates: true, collection: None }
    }
    pub fn copy(source: impl Into<PathBuf>, to: impl Into<PathBuf>) -> Self {
        ImportRequest { copy_to: Some(to.into()), ..Self::in_place(source) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Added {
    pub photo: Id,
    pub source: PathBuf,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    Cancelled,
    DiskFull,
}

/// Every file found is in exactly one of `added`, `relinked`, `duplicates`, `already`,
/// `errors`, `unsupported` or `remaining`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub entry: Option<Id>,
    pub added: Vec<Added>,
    /// Photos of the library whose file was missing, or on the card being copied: they
    /// now point to this one.
    pub relinked: Vec<Added>,
    /// Left out; `path` is the identical photo of the library.
    pub duplicates: Vec<Added>,
    /// These very files were already in the library.
    pub already: Vec<Added>,
    pub errors: Vec<Problem>,
    /// Added, but incomplete: unreadable capture data or sidecar.
    pub warnings: Vec<Problem>,
    /// Not photos this software handles (JPEG, video...): neither copied nor added.
    pub unsupported: Vec<PathBuf>,
    pub stopped: Option<Stopped>,
    /// Not handled because the import stopped.
    pub remaining: Vec<PathBuf>,
    /// Collection the photos went to.
    pub collection: Option<Id>,
    /// Why they could not.
    pub collection_error: Option<String>,
}

impl ImportReport {
    /// Photos of the library this import is about, already there or not.
    pub fn photos(&self) -> Vec<Id> {
        let mut seen = HashSet::new();
        let all = [&self.added, &self.relinked, &self.duplicates, &self.already];
        all.into_iter().flatten().map(|a| a.photo).filter(|p| seen.insert(*p)).collect()
    }
}

/// A photo file, identified.
pub(crate) struct Found {
    pub path: PathBuf,
    pub stat: Stat,
    pub fingerprint: String,
    pub hash: Option<String>,
    pub shot: Shot,
    /// Original of a copy whose settings stay beside it.
    pub settings_from: Option<PathBuf>,
    warning: Option<String>,
}

impl Found {
    pub fn identify(path: &Path) -> Result<Found> {
        let stat = media::stat(path).context("fichier introuvable")?;
        if stat.size == 0 {
            bail!("fichier vide");
        }
        let fingerprint = media::fingerprint(path)?;
        Ok(Found { path: path.to_owned(), stat, fingerprint, hash: None, shot: Shot::default(), settings_from: None, warning: None })
    }

    fn read(path: &Path) -> Result<Found> {
        path_text(path)?;
        let mut f = Self::identify(path)?;
        // A photo we cannot decode is still the user's: keep it, and say so.
        match media::read_shot(path) {
            Ok(s) => f.shot = s,
            Err(e) => f.warning = Some(format!("données de prise de vue illisibles : {e:#}")),
        }
        Ok(f)
    }
}

/// Path and file name as text. Rare names that are not valid Unicode are refused rather
/// than stored wrongly.
pub(crate) fn path_text(p: &Path) -> Result<(&str, &str)> {
    let name = p.file_name().and_then(|n| n.to_str());
    p.to_str().zip(name).context("nom de fichier non pris en charge")
}

/// Absolute path without links. Windows keeps drive letters rather than `\\?\` forms.
pub(crate) fn absolute(p: &Path) -> Result<PathBuf> {
    let r = if cfg!(windows) { std::path::absolute(p).and_then(|a| a.metadata().map(|_| a)) } else { p.canonicalize() };
    r.with_context(|| format!("{} introuvable", p.display()))
}

pub(crate) fn store_file(conn: &Connection, id: Id, f: &Found) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO files(id, size, mtime, fingerprint, hash, missing) VALUES (?, ?, ?, ?, ?, 0)")?
        .execute(params![id, f.stat.size, f.stat.mtime, f.fingerprint, f.hash])?;
    Ok(())
}

pub(crate) fn disk_full(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    e.chain().any(|e| {
        e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), StorageFull | QuotaExceeded))
            || e.downcast_ref::<rusqlite::Error>()
                .is_some_and(|e| e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull))
    })
}

#[derive(Default)]
pub(crate) struct Scan {
    pub photos: Vec<PathBuf>,
    unsupported: Vec<PathBuf>,
    errors: Vec<Problem>,
}

fn is_ours(name: &str) -> bool {
    name.ends_with(".cn.json") || name.ends_with(".cn.json.part")
}

/// Files of all the sources, each once. Problems with one of several sources do not stop
/// the others.
fn scan_all(sources: &[PathBuf], skip: Option<&Path>) -> Result<Scan> {
    if let [folder] = sources
        && folder.is_dir()
    {
        return scan(folder, skip);
    }
    let mut out = Scan::default();
    for s in sources {
        if s.is_dir() {
            match scan(s, skip) {
                Ok(mut more) => {
                    out.photos.append(&mut more.photos);
                    out.unsupported.append(&mut more.unsupported);
                    out.errors.append(&mut more.errors);
                }
                Err(e) => out.errors.push(Problem { path: s.clone(), message: format!("{e:#}") }),
            }
            continue;
        }
        match absolute(s) {
            Err(_) => out.errors.push(Problem { path: s.clone(), message: "fichier introuvable".into() }),
            Ok(p) if is_raw(&p) => out.photos.push(p),
            Ok(p) if p.file_name().is_some_and(|n| is_ours(&n.to_string_lossy())) => {}
            Ok(p) => out.unsupported.push(p),
        }
    }
    for list in [&mut out.photos, &mut out.unsupported] {
        list.sort();
        let mut seen = HashSet::new();
        list.retain(|p| seen.insert(path_key(&p.to_string_lossy(), cfg!(windows))));
    }
    Ok(out)
}

/// Files below `folder`, sorted. Hidden files, our sidecars and the `skip` folder are
/// left out; links to folders are not followed.
pub(crate) fn scan(folder: &Path, skip: Option<&Path>) -> Result<Scan> {
    let folder = absolute(folder)?;
    let mut out = Scan::default();
    let mut todo = vec![folder.clone()];
    while let Some(dir) = todo.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if dir == folder => return Err(e).with_context(|| format!("lecture de {}", dir.display())),
            Err(e) => {
                out.errors.push(Problem { path: dir, message: format!("dossier illisible : {e}") });
                continue;
            }
        };
        for e in entries {
            let (e, kind) = match e.and_then(|e| e.file_type().map(|t| (e, t))) {
                Ok(e) => e,
                Err(e) => {
                    out.errors.push(Problem { path: dir.clone(), message: format!("dossier illisible : {e}") });
                    continue;
                }
            };
            let (path, name) = (e.path(), e.file_name());
            let name = name.to_string_lossy();
            if name.starts_with('.') || is_ours(&name) || skip == Some(&path) {
                continue;
            }
            if kind.is_dir() {
                todo.push(path);
            } else if is_raw(&path) {
                out.photos.push(path);
            } else {
                out.unsupported.push(path);
            }
        }
    }
    out.photos.sort();
    out.unsupported.sort();
    Ok(out)
}

struct Import<'a> {
    catalog: &'a mut Catalog,
    origin: Origin,
    label: String,
    skip_duplicates: bool,
    /// Folders and files being copied; empty for an import in place.
    card: Vec<PathBuf>,
    report: ImportReport,
}

pub(crate) fn run(catalog: &mut Catalog, origin: Origin, r: &ImportRequest, progress: OnProgress) -> Result<ImportReport> {
    let _lock = catalog::try_lock(&catalog.dir, "import.lock", "Un autre import est en cours.")?;
    let sources = match &r.sources[..] {
        [] => bail!(Error::new(Code::Invalid, "Aucun dossier ni aucune photo à importer.")),
        // Alone, it is an error rather than a line of the report.
        [one] => vec![absolute(one)?],
        all => all.iter().map(|s| absolute(s).unwrap_or_else(|_| s.clone())).collect(),
    };
    let dest = match &r.copy_to {
        Some(d) => {
            // Checked before creating anything: the destination may not exist yet.
            let mut known = std::path::absolute(d)?;
            while !known.exists() && known.pop() {}
            let known = absolute(&known)?;
            if sources.iter().any(|s| s.is_dir() && is_within(&known, s)) {
                bail!(Error::new(Code::Invalid, "La destination se trouve dans le dossier à copier."));
            }
            std::fs::create_dir_all(d).with_context(|| format!("création de {}", d.display()))?;
            Some(absolute(d)?)
        }
        None => None,
    };
    // Better known now than after an hour of copying.
    match &r.collection {
        Some(Gathering::Existing(id)) => drop(collections::collection(&catalog.conn, *id)?),
        Some(Gathering::New(name)) => {
            let trial = catalog.record(origin, "import", "", None)?;
            collections::create(&trial, NodeKind::Collection, None, name)?;
        }
        None => {}
    }
    let found = scan_all(&sources, dest.as_deref())?;
    let label = match &sources[..] {
        [one] => format!("Import de {}", one.display()),
        all if all.iter().all(|s| !s.is_dir()) => format!("Import de {} photos", all.len()),
        all => format!("Import de {} dossiers ou photos", all.len()),
    };
    let mut i = Import {
        catalog,
        origin,
        label,
        skip_duplicates: r.skip_duplicates,
        card: if dest.is_some() { sources } else { vec![] },
        report: ImportReport { unsupported: found.unsupported, errors: found.errors, ..Default::default() },
    };
    match dest {
        Some(d) => i.copy_all(&found.photos, &d, progress)?,
        None => i.add_all(&found.photos, progress)?,
    }
    if let Some(c) = &r.collection {
        i.gather(c);
    }
    Ok(i.report)
}

enum Twin {
    /// The library has this content, in a file that is really there.
    Present(Id, PathBuf),
    /// The library knows this content but its file is gone, or is still on the card.
    Missing(Id),
}

/// Photo of the library with the same content. Fingerprints only shortlist: the whole
/// content is compared before calling anything a duplicate. A photo of the library that
/// is itself on the `card` being copied does not make the copy superfluous.
fn twin(conn: &Connection, f: &mut Found, card: &[PathBuf]) -> Result<Option<Twin>> {
    let mut s = conn.prepare_cached(
        "SELECT p.id, p.path, f.size, f.mtime, f.hash FROM files f JOIN photos p ON p.id = f.id WHERE f.fingerprint = ? ORDER BY p.id",
    )?;
    type Row = (Id, String, i64, i64, Option<String>);
    let rows: Vec<Row> = s
        .query_map([&f.fingerprint], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut missing = None;
    for (id, path, size, mtime, hash) in rows {
        let path = PathBuf::from(path);
        let mine = match &f.hash {
            Some(h) => h.clone(),
            None => f.hash.insert(media::full_hash(&f.path)?).clone(),
        };
        match media::stat(&path) {
            None if hash.as_ref().is_none_or(|h| *h == mine) => missing = missing.or(Some(Twin::Missing(id))),
            None => {}
            Some(stat) => {
                let theirs = match hash.filter(|_| stat == Stat { size, mtime }) {
                    Some(h) => h,
                    None => {
                        let Ok(h) = media::full_hash(&path) else { continue };
                        if stat == (Stat { size, mtime }) {
                            conn.execute("UPDATE files SET hash = ? WHERE id = ?", params![h, id])?;
                        }
                        h
                    }
                };
                if theirs == mine && card.iter().any(|c| is_within(&path, c)) {
                    missing = missing.or(Some(Twin::Missing(id)));
                } else if theirs == mine {
                    return Ok(Some(Twin::Present(id, path)));
                }
            }
        }
    }
    Ok(missing)
}

impl Import<'_> {
    fn error(&mut self, path: &Path, e: &anyhow::Error) {
        self.report.errors.push(Problem { path: path.to_owned(), message: format!("{e:#}") });
    }

    /// Adds identified photos in one transaction: `(source, file in the library)`.
    fn record(&mut self, found: Vec<(PathBuf, Found)>) -> Result<()> {
        let rec = self.catalog.record(self.origin, "import", &self.label, self.report.entry)?;
        let mut r = ImportReport::default();
        for (source, mut f) in found {
            let key = path_key(path_text(&f.path)?.0, cfg!(windows));
            let known = rec
                .query_row("SELECT p.id, f.size, f.mtime FROM photos p JOIN files f ON f.id = p.id WHERE p.path_key = ?", [key], |r| {
                    Ok((r.get::<_, Id>(0)?, Stat { size: r.get(1)?, mtime: r.get(2)? }))
                })
                .optional()?;
            if let Some((id, stat)) = known {
                if stat != f.stat {
                    store_file(&rec, id, &f)?;
                    rec.execute("DELETE FROM contexts WHERE id = ?", [id])?;
                } else {
                    rec.execute("UPDATE files SET missing = 0 WHERE id = ? AND missing", [id])?;
                }
                r.already.push(Added { photo: id, source, path: f.path });
                continue;
            }
            match twin(&rec, &mut f, &self.card)? {
                Some(Twin::Present(photo, path)) if self.skip_duplicates => {
                    r.duplicates.push(Added { photo, source, path });
                    continue;
                }
                Some(Twin::Missing(photo)) => {
                    relink(&rec, photo, &f)?;
                    r.relinked.push(Added { photo, source, path: f.path });
                    continue;
                }
                _ => {}
            }
            let (photo, sidecar) = insert_photo(&rec, &f)?;
            for message in f.warning.take().into_iter().chain(sidecar) {
                r.warnings.push(Problem { path: f.path.clone(), message });
            }
            r.added.push(Added { photo, source, path: f.path });
        }
        let entry = rec.commit()?;
        let all = &mut self.report;
        all.entry = all.entry.or(entry);
        all.already.append(&mut r.already);
        all.added.append(&mut r.added);
        all.relinked.append(&mut r.relinked);
        all.duplicates.append(&mut r.duplicates);
        all.warnings.append(&mut r.warnings);
        Ok(())
    }

    /// Puts the photos in the collection, in the same journal entry as the import.
    fn gather(&mut self, to: &Gathering) {
        let photos = self.report.photos();
        if photos.is_empty() {
            return;
        }
        let mut add = || -> Result<(Id, Option<Id>)> {
            let rec = self.catalog.record(self.origin, "import", &self.label, self.report.entry)?;
            let id = match to {
                Gathering::Existing(id) => *id,
                Gathering::New(name) => collections::create(&rec, NodeKind::Collection, None, name)?,
            };
            collections::add_photos(&rec, id, &photos)?;
            Ok((id, rec.commit()?))
        };
        match add() {
            Ok((id, entry)) => {
                self.report.collection = Some(id);
                self.report.entry = self.report.entry.or(entry);
            }
            Err(e) => self.report.collection_error = Some(format!("{e:#}")),
        }
    }

    fn stop(&mut self, why: Stopped, remaining: &[PathBuf]) {
        self.report.stopped = Some(why);
        self.report.remaining = remaining.to_vec();
    }

    fn add_all(&mut self, photos: &[PathBuf], progress: OnProgress) -> Result<()> {
        for (n, chunk) in photos.chunks(64).enumerate() {
            let done = n * 64;
            if !progress(&Progress { done, total: photos.len(), current: chunk[0].clone() }) {
                self.stop(Stopped::Cancelled, &photos[done..]);
                return Ok(());
            }
            let read: Vec<_> = chunk.par_iter().map(|p| Found::read(p)).collect();
            let mut found = vec![];
            for (p, r) in chunk.iter().zip(read) {
                match r {
                    Ok(f) => found.push((p.clone(), f)),
                    Err(e) => self.error(p, &e),
                }
            }
            if let Err(e) = self.record(found) {
                if !disk_full(&e) {
                    return Err(e);
                }
                self.stop(Stopped::DiskFull, &photos[done..]);
                return Ok(());
            }
        }
        Ok(())
    }

    fn copy_all(&mut self, photos: &[PathBuf], dest: &Path, progress: OnProgress) -> Result<()> {
        for (done, source) in photos.iter().enumerate() {
            let p = Progress { done, total: photos.len(), current: source.clone() };
            match self.copy_one(source, dest, &mut || progress(&p)) {
                Ok(true) => {}
                Ok(false) => {
                    self.stop(Stopped::Cancelled, &photos[done..]);
                    break;
                }
                Err(e) if disk_full(&e) => {
                    self.stop(Stopped::DiskFull, &photos[done..]);
                    break;
                }
                // The catalogue itself fails: going on would lose track of the copies.
                Err(e) if e.chain().any(|e| e.is::<rusqlite::Error>()) => return Err(e),
                Err(e) => self.error(source, &e),
            }
        }
        Ok(())
    }

    /// False if cancelled.
    fn copy_one(&mut self, source: &Path, dest: &Path, go_on: &mut dyn FnMut() -> bool) -> Result<bool> {
        if !go_on() {
            return Ok(false);
        }
        let mut f = Found::read(source)?;
        if self.skip_duplicates
            && let Some(Twin::Present(photo, path)) = twin(&self.catalog.conn, &mut f, &self.card)?
        {
            self.report.duplicates.push(Added { photo, source: source.to_owned(), path });
            return Ok(true);
        }
        let conn = &self.catalog.conn;
        let day: String = match &f.shot.taken {
            Some(t) => t[..10].to_owned(),
            None => conn.query_row("SELECT strftime('%Y-%m-%d', ? / 1000, 'unixepoch', 'localtime')", [f.stat.mtime], |r| r.get(0))?,
        };
        let dir = dest.join(&day[..4]).join(&day);
        std::fs::create_dir_all(&dir)?;
        remove_partial_copies(&dir);
        let name = path_text(source)?.1;

        // Copied by an import that stopped before recording it.
        let orphan = if self.skip_duplicates { same_content(&dir, name, &mut f)? } else { None };
        let path = match orphan {
            Some(p) => p,
            None => {
                let Some((path, hash)) = copy_verified(source, &dir, name, go_on)? else { return Ok(false) };
                f.hash = Some(hash);
                path
            }
        };
        let (from, to) = (sidecar_path(source), sidecar_path(&path));
        if from.is_file() && !to.exists() {
            match catalog::storage(&self.catalog.conn)? {
                Storage::Sidecars => crate::sidecar::write_bytes(&to, &std::fs::read(&from)?)?,
                Storage::Library => f.settings_from = Some(source.to_owned()),
            }
        }
        f.stat = media::stat(&path).context("copie introuvable")?;
        f.path = path;
        self.record(vec![(source.to_owned(), f)])?;
        Ok(true)
    }
}

/// `DSC1.ARW`, `DSC1-1.ARW`, `DSC1-2.ARW`...
fn names<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    std::iter::once(dir.join(name)).chain((1..).map(move |i| dir.join(format!("{stem}-{i}.{ext}"))))
}

fn same_content(dir: &Path, name: &str, f: &mut Found) -> Result<Option<PathBuf>> {
    for p in names(dir, name).take_while(|p| p.exists()) {
        if media::stat(&p).is_some_and(|s| s.size == f.stat.size) && media::fingerprint(&p)? == f.fingerprint {
            let mine = match &f.hash {
                Some(h) => h.clone(),
                None => f.hash.insert(media::full_hash(&f.path)?).clone(),
            };
            if media::full_hash(&p)? == mine {
                return Ok(Some(p));
            }
        }
    }
    Ok(None)
}

/// Left by an interrupted import: only one runs at a time, so none is in use.
fn remove_partial_copies(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.ends_with(PART) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `None` if cancelled. Never overwrites a file, unless it is empty.
fn copy_verified(source: &Path, dir: &Path, name: &str, go_on: &mut dyn FnMut() -> bool) -> Result<Option<(PathBuf, String)>> {
    let mut from = File::open(source)?;
    let modified = from.metadata()?.modified()?;
    let tmp = Temporary(dir.join(format!(".{name}.{PART}")));
    let mut to = File::options().write(true).create_new(true).open(&tmp.0)?;
    let mut hash = blake3::Hasher::new();
    let mut buf = vec![0; 4 << 20];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        #[cfg(test)]
        tests::fill_disk(n)?;
        to.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        if !go_on() {
            return Ok(None);
        }
    }
    to.set_modified(modified)?;
    catalog::sync(&to)?;
    drop(to);
    let hash = hash.finalize().to_hex().to_string();
    if media::full_hash(&tmp.0)? != hash {
        bail!("la copie diffère de l'original");
    }
    for p in names(dir, name) {
        // Creating the name first is what guarantees that it was free.
        match File::options().write(true).create_new(true).open(&p) {
            Ok(_) => {}
            // Name taken by an import interrupted right here: nothing in it.
            Err(e) if e.kind() == ErrorKind::AlreadyExists && p.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
        if let Err(e) = std::fs::rename(&tmp.0, &p) {
            let _ = std::fs::remove_file(&p);
            return Err(e.into());
        }
        #[cfg(unix)]
        catalog::sync(&File::open(dir)?)?;
        return Ok(Some((p, hash)));
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Core, Request, Response};
    use std::cell::Cell;

    thread_local!(static FREE: Cell<usize> = const { Cell::new(usize::MAX) });

    /// Simulated disk with limited room.
    pub fn fill_disk(n: usize) -> std::io::Result<()> {
        match FREE.get().checked_sub(n) {
            Some(left) => {
                FREE.set(left);
                Ok(())
            }
            None => Err(std::io::ErrorKind::StorageFull.into()),
        }
    }

    #[test]
    fn full_disk_stops_cleanly_and_resumes() {
        let t = tempfile::tempdir().unwrap();
        let (card, dest) = (t.path().join("card"), t.path().join("dest"));
        std::fs::create_dir(&card).unwrap();
        for i in 0..4u8 {
            std::fs::write(card.join(format!("DSC{i}.ARW")), vec![i + 1; 1000]).unwrap();
        }
        let mut core = Core::open(&t.path().join("data"), Origin::Gui).unwrap();
        let mut import = |to: Gathering| match core.execute(Request::Import(ImportRequest { collection: Some(to), ..ImportRequest::copy(&card, &dest) })).unwrap() {
            Response::Imported(r) => r,
            r => panic!("{r:?}"),
        };
        FREE.set(2500);
        let r = import(Gathering::New("Carte".into()));
        let collection = r.collection.expect("what was copied is in the collection");
        assert_eq!((r.added.len(), r.stopped, r.remaining.len()), (2, Some(Stopped::DiskFull), 2));
        assert!(r.errors.is_empty());
        let files = |d: &Path| -> usize {
            let dir = std::fs::read_dir(std::fs::read_dir(d).unwrap().next().unwrap().unwrap().path()).unwrap();
            dir.flatten().map(|e| std::fs::read_dir(e.path()).unwrap().count()).sum()
        };
        assert_eq!(files(&dest), 2, "no partial file");
        FREE.set(usize::MAX);
        let r = import(Gathering::Existing(collection));
        assert_eq!((r.added.len(), r.duplicates.len(), r.stopped), (2, 2, None));
        assert_eq!(files(&dest), 4);
        let Response::Collections { nodes } = core.execute(Request::Collections).unwrap() else { panic!() };
        assert_eq!(nodes.iter().map(|n| (n.id, n.photos)).collect::<Vec<_>>(), [(collection, 4)]);
    }
}
