//! Thread that reads and writes the library. Saves go through it one after the other.
use super::{Event, Out, starting};
use crate::catalog::RecoverFrom;
use crate::core::{Approval, Changed, Core, Error, Failure, Filter, Id, Origin, Photo, Request, Response, SetEdit, Sort};
use crate::dng;
use super::task::Found;
use crate::gui::model::session::{Batch, Step};
use crate::migrate::{self, Stage};
use crate::params::{Look, Shape};
use crate::sidecar::Flag;
use crate::xmp::ExternalEdit;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

/// Why a request was made, to know what to do with its answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    /// List of the library tab.
    Library,
    Collections,
    /// Values offered by the filters.
    Facets,
    /// All the photos of the last import.
    Import,
    /// A change made in the library tab, which can be cancelled; what to say about it, in French.
    Arrange(String),
    /// Cancels such a change.
    Undo,
    /// Does it again: the entry that was cancelled.
    Redo(Id),
    /// Open in the edition tab, starting with this photo.
    Edit { title: String, start: Option<Id> },
    /// Same photos, whose marks may have changed.
    Filmstrip,
    /// Where the edits are kept.
    Storage,
    /// Settings of a photo to copy.
    Copy,
    /// A command of the user, reported when it fails.
    Command,
    /// Photo found again: open it.
    Relinked(Id),
}

pub struct Settings {
    pub step: Step,
    pub automatic: bool,
    pub warnings: Vec<String>,
    /// Changes made to the DNG by other software, and their digest.
    pub external: Option<(ExternalEdit, String)>,
}

pub enum Ask {
    Run { purpose: Purpose, request: Request },
    /// Adds files where they are, then lists them.
    Open { paths: Vec<PathBuf> },
    /// Lists photos by identifier, whatever their marks.
    List { purpose: Purpose, ids: Vec<Id> },
    /// `stamp` comes back with the answer. `first`: the photo is being opened; otherwise the
    /// settings are only looked at, until [`Ask::Known`] says they were adopted.
    Settings { photo: Id, path: PathBuf, look: Look, stamp: u64, first: bool },
    Known { photo: Id, step: Step },
    /// `force`: replaces the settings even if another program changed them.
    Save { photo: Id, step: Step, force: bool, look: Look },
    /// Pastes settings on photos as one command, answered like [`Ask::Run`]. Here rather than in
    /// a task: no save of the user can come between the reading and the writing.
    Paste { batch: Batch, found: Vec<Found>, look: Look },
    Recover(RecoverFrom),
    /// Deletes the catalogue of another version and starts an empty one.
    ReplaceOtherVersion,
    Retry,
    /// For tests: answered once everything asked before is done.
    #[doc(hidden)]
    Flush(Sender<()>),
}

/// What to do before anything else.
pub enum First {
    Open,
    /// Puts back a catalogue of `versions`, see [`migrate::take_back`]. `reopen`: then opens
    /// it here, which upgrades it.
    TakeBack { source: PathBuf, reopen: bool },
}

pub struct Catalog {
    tx: Option<Sender<Ask>>,
    /// The application is closing: an upgrade under way is given up, until next time.
    closing: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Catalog {
    pub fn start(dir: PathBuf, out: Out, first: First) -> Catalog {
        let (tx, rx) = channel();
        let closing = Arc::<AtomicBool>::default();
        let worker = Worker { dir, out, core: None, known: HashMap::new(), closing: closing.clone() };
        let thread = std::thread::Builder::new().name("catalogue".into()).spawn(move || worker.run(rx, first)).unwrap();
        Catalog { tx: Some(tx), closing, thread: Some(thread) }
    }

    pub fn ask(&self, a: Ask) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(a);
        }
    }
}

impl Drop for Catalog {
    /// Waits for the last saves.
    fn drop(&mut self) {
        self.tx = None;
        self.closing.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    dir: PathBuf,
    out: Out,
    core: Option<Core>,
    /// Settings of the photos opened, as this program knows them.
    known: HashMap<Id, Step>,
    closing: Arc<AtomicBool>,
}

pub fn everything() -> Filter {
    Filter { flags: vec![Flag::None, Flag::Picked, Flag::Rejected], ..Default::default() }
}

/// Name of a photo as far as it is still in the library.
fn find(core: &mut Core, ids: &[Id]) -> Result<Vec<Photo>, Error> {
    let r = core.execute(Request::Photos { filter: everything(), sort: Sort::default(), offset: 0, limit: None })?;
    let Response::Photos { photos, .. } = r else { unreachable!() };
    let mut all: HashMap<Id, Photo> = photos.into_iter().map(|p| (p.id, p)).collect();
    Ok(ids.iter().filter_map(|i| all.remove(i)).collect())
}

/// Settings of a photo as they are now.
pub fn current(core: &mut Core, photo: Id, look: Look) -> Result<(Step, bool, Vec<String>), Error> {
    match core.execute(Request::GetEdit { photo })? {
        Response::Edit { edit, saved, automatic, warnings, .. } => {
            let edit = if saved { edit } else { starting(look) };
            Ok((Step { edit, saved }, automatic, warnings))
        }
        _ => unreachable!(),
    }
}

fn external(path: &Path) -> Option<(ExternalEdit, String)> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng")) {
        return None;
    }
    let e = dng::embedded_edit(path).ok().flatten()?.external?;
    let digest = blake3::hash(serde_json::to_string(&e.edit).ok()?.as_bytes()).to_hex()[..16].to_owned();
    Some((e, digest))
}

impl Worker {
    /// Runs `f`, which may upgrade the catalogue, and tells the window how far it is.
    fn upgrading<T>(&self, messages: &mut Vec<String>, f: impl FnOnce(migrate::OnStage) -> T) -> T {
        f(&mut |s| {
            if self.closing.load(Ordering::Relaxed) {
                anyhow::bail!("interrompue par la fermeture de l’application");
            }
            if s == Stage::Done {
                messages.push("Bibliothèque mise à niveau. L’ancienne est gardée : voir Préférences.".into());
            }
            self.out.send(Event::Upgrading(s));
            Ok(())
        })
    }

    fn open(&mut self, mut messages: Vec<String>) {
        match self.upgrading(&mut messages, |on| Core::open_upgraded(&self.dir, on)) {
            Ok(c) => self.ready(c, messages),
            Err(e) => self.out.send(Event::CatalogFailed(e)),
        }
    }

    fn ready(&mut self, mut core: Core, messages: Vec<String>) {
        core.changed_elsewhere();
        let to_library = core.moves_to_library();
        core.warnings().into_iter().for_each(|w| self.out.send(Event::Notice(w)));
        self.core = Some(core);
        self.out.send(Event::CatalogReady { messages, to_library });
    }

    fn start(&mut self, first: First) {
        let First::TakeBack { source, reopen } = first else { return self.open(vec![]) };
        match migrate::take_back(&self.dir, &source) {
            Ok(_) if !reopen => self.out.send(Event::TakenBack),
            Ok(_) => self.open(vec!["L’ancienne bibliothèque est de retour. Celle que vous quittez est gardée : voir Préférences.".into()]),
            Err(e) => {
                self.out.send(Event::Notice(format!("La bibliothèque n’a pas été changée. {e:#}")));
                self.open(vec![]);
            }
        }
    }

    fn run(mut self, rx: Receiver<Ask>, first: First) {
        self.start(first);
        loop {
            match rx.recv_timeout(Duration::from_millis(400)) {
                Ok(a) => self.handle(a),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // The application is closing.
                    if let Some(c) = &mut self.core {
                        c.backup_before_closing();
                    }
                    return;
                }
            }
            if let Some(c) = &mut self.core {
                c.warnings().into_iter().for_each(|w| self.out.send(Event::Notice(w)));
                if c.changed_elsewhere() {
                    self.out.send(Event::ChangedElsewhere);
                }
            }
        }
    }

    fn handle(&mut self, a: Ask) {
        match (a, &mut self.core) {
            (Ask::Retry, None) => self.open(vec![]),
            (Ask::Retry, _) => {}
            (Ask::Flush(tx), _) => drop(tx.send(())),
            (Ask::Recover(from), _) => {
                self.core = None;
                let mut m = vec!["Catalogue restauré.".to_owned()];
                match self.upgrading(&mut m, |on| Core::recover_with(&self.dir, &from, on)) {
                    Ok((c, r)) => {
                        if !r.failed.is_empty() {
                            m.push(format!("{} photo(s) n’ont pas pu être relues.", r.failed.len()));
                        }
                        self.ready(c, m);
                    }
                    Err(e) => self.out.send(Event::CatalogFailed(e)),
                }
            }
            (Ask::ReplaceOtherVersion, None) => match Core::replace_other_version(&self.dir, Origin::Gui) {
                Ok(c) => self.ready(c, vec!["Nouveau catalogue créé. Ajoutez vos dossiers pour retrouver vos photos.".into()]),
                Err(e) => self.out.send(Event::CatalogFailed(e)),
            },
            (Ask::ReplaceOtherVersion, _) => {}
            (Ask::Save { photo, step, .. }, None) => self.out.send(Event::SaveFailed {
                photo,
                mine: step,
                message: "Le catalogue n’est pas ouvert.".into(),
            }),
            (_, None) => {}
            (Ask::Run { purpose, request }, Some(c)) => {
                let result = c.execute(request.clone());
                self.out.send(Event::Done { purpose, request, result });
            }
            (Ask::Paste { batch, found, look }, Some(c)) => {
                let (mut edits, mut failed) = (vec![], vec![]);
                for &(photo, _) in &batch.photos {
                    match current(c, photo, look) {
                        Ok((step, ..)) => {
                            let mut edit = batch.on(&step.edit);
                            let lens = edit.lens;
                            for s in edit.masks.iter_mut().flat_map(|m| m.shapes_mut()) {
                                if let Shape::Auto { target, coverage } = s
                                    && let Some(f) = found.iter().find(|f| (f.0, f.1, f.2) == (photo, *target, lens))
                                {
                                    *coverage = f.3.clone();
                                }
                            }
                            edits.push(SetEdit { photo, edit: Some(edit), approval: None });
                        }
                        Err(e) => failed.push(Failure { photo, message: e.message }),
                    }
                }
                let request = Request::SetEdits { edits, automatic: false };
                let mut result = c.execute(request.clone());
                if let Ok(Response::Changed(c)) = &mut result {
                    c.failed.append(&mut failed);
                }
                self.out.send(Event::Done { purpose: Purpose::Arrange(String::new()), request, result });
            }
            (Ask::Open { paths }, Some(c)) => {
                let title = match paths.as_slice() {
                    [p] => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    p => format!("{} photos", p.len()),
                };
                let opened = c.execute(Request::AddFiles { paths }).and_then(|r| {
                    let Response::FilesAdded { photos, failed, .. } = r else { unreachable!() };
                    Ok((find(c, &photos)?, failed))
                });
                match opened {
                    Ok((photos, failed)) => {
                        let failed = failed.into_iter().map(|f| format!("{} : {}", f.path.display(), f.message)).collect();
                        self.out.send(Event::Photos { purpose: Purpose::Edit { title, start: None }, photos, failed });
                    }
                    Err(e) => self.out.send(Event::Notice(e.message)),
                }
            }
            (Ask::List { purpose, ids }, Some(c)) => match find(c, &ids) {
                Ok(photos) => self.out.send(Event::Photos { purpose, photos, failed: vec![] }),
                Err(e) => self.out.send(Event::Notice(e.message)),
            },
            (Ask::Settings { photo, path, look, stamp, first }, Some(c)) => {
                let result = current(c, photo, look).map(|(step, automatic, warnings)| {
                    if first {
                        self.known.insert(photo, step.clone());
                    }
                    Settings { step, automatic, warnings, external: first.then(|| external(&path)).flatten() }
                });
                self.out.send(Event::Settings { photo, stamp, result });
            }
            (Ask::Known { photo, step }, Some(_)) => drop(self.known.insert(photo, step)),
            (Ask::Save { photo, step, force, look }, Some(_)) => self.save(photo, step, force, look),
        }
    }

    fn save(&mut self, photo: Id, step: Step, force: bool, look: Look) {
        let Some(core) = &mut self.core else { return };
        let fail = |message: String| Event::SaveFailed { photo, mine: step.clone(), message };
        if !force {
            let theirs = match current(core, photo, look) {
                Ok((s, ..)) => s,
                Err(e) => return self.out.send(fail(e.message)),
            };
            if let Some(known) = self.known.get(&photo)
                && *known != theirs
                && theirs != step
            {
                let name = find(core, &[photo]).ok().and_then(|p| Some(p.first()?.name.clone())).unwrap_or_default();
                self.known.insert(photo, theirs.clone());
                return self.out.send(Event::SaveConflict { photo, name, mine: step, theirs });
            }
        }
        let edit = step.saved.then(|| step.edit.clone());
        let mut approval = None;
        // A second try answers a conflict: the user already agreed, or no one else changed anything.
        for _ in 0..2 {
            let edits = vec![SetEdit { photo, edit: edit.clone(), approval: approval.take() }];
            match core.execute(Request::SetEdits { edits, automatic: false }) {
                Ok(Response::Changed(c)) => {
                    if let Some(f) = c.failed.first() {
                        return self.out.send(fail(f.message.clone()));
                    }
                    match c.conflicts.into_iter().next() {
                        Some(c) => approval = Some(c.approval),
                        None => {
                            // Unedited DNG files go back to the settings they hold.
                            let now = current(core, photo, look).map(|c| c.0).unwrap_or(step.clone());
                            self.known.insert(photo, now.clone());
                            self.out.send(Event::Saved { photo });
                            if !step.saved && now != step {
                                self.out.send(Event::Reverted { photo, step: now });
                            }
                            return;
                        }
                    }
                }
                Ok(_) => unreachable!(),
                Err(e) => return self.out.send(fail(e.message)),
            }
        }
        self.out.send(fail("Les réglages changent sans cesse ailleurs ; réessayez.".into()));
    }
}

/// The same command, with the agreement of the user on every conflict.
pub fn approve(request: &Request, changed: &Changed) -> Option<Request> {
    let approval = |p: Id| changed.conflicts.iter().find(|c| c.photo == p).map(|c| c.approval.clone());
    match request.clone() {
        Request::SetEdits { edits, automatic } => {
            let edits = edits
                .into_iter()
                .filter_map(|e| Some(SetEdit { approval: Some(approval(e.photo)?), ..e }))
                .collect();
            Some(Request::SetEdits { edits, automatic })
        }
        Request::ApplyPreset { preset, automatic, .. } => Some(Request::ApplyPreset {
            photos: changed.conflicts.iter().map(|c| c.photo).collect::<Vec<_>>().into(),
            preset,
            automatic,
            approvals: changed.conflicts.iter().map(|c| Approval { photo: c.photo, approval: c.approval.clone() }).collect(),
        }),
        Request::Undo { entry, .. } => Some(Request::Undo { entry, confirm: true }),
        _ => None,
    }
}

/// The same command, once the user confirmed.
pub fn confirmed(request: &Request) -> Option<Request> {
    let mut r = request.clone();
    match &mut r {
        Request::RemoveFromLibrary { confirm, .. } | Request::DeleteNode { confirm, .. } | Request::Undo { confirm, .. } => {
            *confirm = true
        }
        _ => return None,
    }
    Some(r)
}
