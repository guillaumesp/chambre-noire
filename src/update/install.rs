//! Replacement of the three programs, in the folder they run from, and the way back.
//!
//! ```text
//! chambre-noire.exe …            in use
//! mise-a-jour\nouveau\           the new programs, checked, before they take their place
//! mise-a-jour\journal.json       a replacement or a way back is under way
//! mise-a-jour\essai              the new version has not started properly yet
//! mise-a-jour\verrou             locked by the program that works here
//! version-precedente\            the programs before, and version.json that describes them
//! ```
//!
//! The work is done by the previous application, from `version-precedente`: it is known to
//! work, and Windows does not let a program that runs be replaced. It is an [`Actor`]: it
//! puts the new files in place, one atomic rename each with the application last, starts the
//! new version, and stays without a window until that one says that it works. Otherwise it
//! puts the previous programs back, with their catalogue, and starts them.
//!
//! The journal is written before each part. Whatever is started after a cut, old or new, sees
//! it and hands over to the previous application, which goes on from there.
//!
//! None of this happens on macOS, see [`by_hand`]: every entry point stops there first.
use super::package::{self, MAIN, PROGRAMS, files, is_program};
use super::{Archive, Failure, Kind, Offer, Setup, Version, by_hand, platform};
use crate::catalog::{self, header_version, sync_file};
use crate::migrate;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Folder of the work under way.
pub const WORK: &str = "mise-a-jour";
/// Folder of the programs before the last update.
pub const PREVIOUS: &str = "version-precedente";
const NEW: &str = "nouveau";
const JOURNAL: &str = "journal.json";
const TRIAL: &str = "essai";
const ASKING: &str = "attente";
const LOCK: &str = "verrou";
const MESSAGE: &str = "message.json";
const ABOUT: &str = "version.json";
/// Left free on the disk.
const MARGIN: u64 = 64 << 20;
/// Starts of a new version that never said it works, before the previous one comes back.
/// More than one: the computer may have been switched off.
const TRIES: u32 = 2;

/// Whether the programs can be replaced where they are.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Here(Folder),
    /// Built from the source code.
    Development,
    ReadOnly,
    Temporary,
    /// The programs kept from before an update.
    Kept,
    /// The application does not have its usual name.
    Renamed,
    /// An application of macOS, which the user replaces.
    Bundle,
}

impl Place {
    pub fn of(setup: &Setup) -> Place {
        if by_hand(setup.platform) {
            return Place::Bundle;
        }
        let program = &setup.program;
        let Some(dir) = program.parent() else { return Place::ReadOnly };
        if dir.ancestors().take(4).any(|d| d.join("CACHEDIR.TAG").exists()) {
            return Place::Development;
        }
        if dir.file_name().is_some_and(|n| n == PREVIOUS) {
            return Place::Kept;
        }
        if program.file_name().is_none_or(|n| n != MAIN) {
            return Place::Renamed;
        }
        let real = |p: &Path| p.canonicalize().unwrap_or(p.to_owned());
        if !setup.trial && catalog::is_within(&real(dir), &real(&std::env::temp_dir())) {
            return Place::Temporary;
        }
        let test = dir.join(".chambre-noire.essai");
        let written = File::create(&test).is_ok();
        let _ = fs::remove_file(&test);
        if written { Place::Here(Folder(dir.to_owned())) } else { Place::ReadOnly }
    }

    /// Why not here, in French.
    pub fn explanation(&self) -> Option<&'static str> {
        Some(match self {
            Place::Here(_) => return None,
            Place::Development => "Ce programme a été compilé sur cet ordinateur : il ne se remplace pas lui-même.",
            Place::ReadOnly => "Chambre noire ne peut pas écrire dans son propre dossier. Téléchargez la nouvelle version, ou placez les programmes dans un dossier à vous.",
            Place::Temporary => "Chambre noire est lancée depuis un dossier temporaire. Placez d’abord ses programmes dans un dossier à vous, puis lancez-la depuis là.",
            Place::Kept => "Vous utilisez la version gardée avant une mise à jour. Pour mettre à jour, lancez celle du dossier au-dessus.",
            Place::Renamed => "Le programme a été renommé : il ne peut pas être remplacé tout seul. Téléchargez la nouvelle version.",
            Place::Bundle => "Sur Mac, Chambre noire ne se remplace pas elle-même. Téléchargez la nouvelle version, quittez Chambre noire, puis mettez la nouvelle à la place de l’ancienne dans le dossier Applications.",
        })
    }
}

/// Folder of the programs.
#[derive(Clone, Debug, PartialEq)]
pub struct Folder(pub PathBuf);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Nothing is replaced yet.
    Ready,
    /// Some of the files may be new. The application is replaced last.
    Replacing,
    /// All the files are new; `essai` is there until the new version works.
    Trying,
    /// The previous catalogue, then the previous files, are coming back.
    Undoing,
}

/// Written by one version and read by others: any change needs another `format`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub format: u32,
    pub state: State,
    /// The version that is left, then the one that comes.
    pub from: Version,
    pub to: Version,
    /// Folder of the catalogue, and its version before; `None` if there was none.
    pub catalog: PathBuf,
    pub catalog_version: Option<i64>,
    /// To start the application the way the user did.
    pub args: Vec<String>,
    /// Starts of the new version so far.
    pub tries: u32,
    /// The user asked to go back, rather than a failure.
    pub asked: bool,
    /// Why the previous version comes back, in French.
    pub reason: Option<String>,
    /// Files that were not there before.
    pub added: Vec<String>,
    /// The way back has begun: giving it up would leave a mixture.
    pub begun: bool,
}

/// The programs kept from before the last update.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Previous {
    pub format: u32,
    pub version: Version,
    /// Version of the catalogue at that time.
    pub catalog_version: Option<i64>,
    pub files: Vec<String>,
}

/// What the closing application asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub folder: Folder,
    pub from: Version,
    /// New version, or the previous one to go back to.
    pub to: Version,
    pub back: bool,
    pub catalog: PathBuf,
}

/// Filled by the application when it closes, for `main`.
pub type Pending = Arc<Mutex<Option<Order>>>;

/// For the next start of the application.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
    pub error: bool,
    /// Version not to offer again by itself.
    pub refused: Option<Version>,
}

/// Archive checked and unpacked. The lock keeps other windows away from the work folder.
pub struct Staged {
    pub offer: Offer,
    _lock: File,
}

fn read_json<T: DeserializeOwned>(p: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

/// Whole or not at all, and on the disk before anything that follows.
fn write_json(p: &Path, v: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(v)?;
    crate::params::write_atomic(p, |t| {
        fs::write(t, &bytes)?;
        sync_file(t)
    })?;
    sync_dir(p.parent().unwrap());
    Ok(())
}

/// Makes the renames of a folder last. NTFS keeps them in order by itself.
fn sync_dir(_dir: &Path) {
    #[cfg(unix)]
    let _ = File::open(_dir).and_then(|d| d.sync_all());
}

fn delete(p: &Path) -> std::io::Result<()> {
    let r = if p.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    match r {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// True while the program runs: the system then refuses to let it be written.
fn runs(program: &Path) -> bool {
    let busy = || match File::options().write(true).open(program) {
        Err(e) if cfg!(windows) => e.raw_os_error() == Some(32),
        Err(e) => e.kind() == ErrorKind::ExecutableFileBusy,
        Ok(_) => false,
    };
    // An antivirus may be reading it: that does not last.
    insist(Duration::from_millis(300), || if busy() { Err(ErrorKind::ResourceBusy.into()) } else { Ok(()) }).is_err()
}

/// Lock shared by the windows of the application, on its own file: it leaves nothing on the
/// disk. Kept until the program ends, or gives it up to look for the others. `None` where
/// the application is not replaced: nobody would look at it.
pub fn window_lock(program: &Path) -> Option<File> {
    if by_hand(platform()) {
        return None;
    }
    let f = File::open(program).ok()?;
    f.try_lock_shared().is_ok().then_some(f)
}

fn close_them(names: &[&str]) -> Failure {
    let list = names.iter().map(|n| format!("• {n}")).collect::<Vec<_>>().join("\n");
    Failure::new(Kind::Busy, format!("Fermez d’abord, puis réessayez :\n{list}"))
}

const CLAUDE: &str = "Claude, qui utilise l’outil MCP de Chambre noire (chambre-noire-mcp)";
const LINE: &str = "l’outil en ligne de commande (chambre-noire-cli)";
const WINDOW: &str = "l’autre fenêtre de Chambre noire";

impl Folder {
    fn work(&self, name: &str) -> PathBuf {
        self.0.join(WORK).join(name)
    }

    fn kept(&self, name: &str) -> PathBuf {
        self.0.join(PREVIOUS).join(name)
    }

    pub fn main(&self) -> PathBuf {
        self.0.join(MAIN)
    }

    pub fn journal(&self) -> Option<Journal> {
        read_json::<Journal>(&self.work(JOURNAL)).filter(|j| j.format == 1)
    }

    fn save(&self, j: &Journal) -> Result<()> {
        write_json(&self.work(JOURNAL), j)
    }

    /// One program at a time works here. `None`: another one does.
    fn lock(&self) -> Result<Option<File>> {
        fs::create_dir_all(self.0.join(WORK))?;
        let f = File::options().create(true).truncate(false).write(true).open(self.work(LOCK))?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Same, for a program that may be about to finish.
    fn wait_lock(&self, wait: Duration) -> Result<Option<File>> {
        for _ in 0..wait.as_millis() / 50 {
            if let Some(f) = self.lock()? {
                return Ok(Some(f));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.lock()
    }

    fn is_locked(&self) -> bool {
        matches!(self.lock(), Ok(None))
    }

    /// Deletes what an update left, under the lock. The journal goes first: without it, the
    /// rest means nothing.
    fn clean(&self) -> Result<()> {
        delete(&self.work(JOURNAL))?;
        sync_dir(&self.0.join(WORK));
        for e in fs::read_dir(self.0.join(WORK))?.flatten() {
            if e.file_name() != LOCK && e.file_name() != MESSAGE {
                let _ = delete(&e.path());
            }
        }
        Ok(())
    }

    /// Other programs of this folder that run. `window`: the lock of this window.
    fn blockers(&self, window: Option<&mut Option<File>>) -> Result<(), Failure> {
        let mut names = vec![];
        if runs(&self.0.join(PROGRAMS[1])) {
            names.push(CLAUDE);
        }
        if runs(&self.0.join(PROGRAMS[0])) {
            names.push(LINE);
        }
        if let Some(lock) = window {
            *lock = None;
            let alone = File::open(self.main()).is_ok_and(|f| !matches!(f.try_lock(), Err(TryLockError::WouldBlock)));
            *lock = window_lock(&self.main());
            if !alone {
                names.push(WINDOW);
            }
        }
        if names.is_empty() { Ok(()) } else { Err(close_them(&names)) }
    }

    /// The application kept from before the last update, if it can come back.
    pub fn previous(&self) -> Option<Previous> {
        let p: Previous = read_json(&self.kept(ABOUT))?;
        let whole = p.files.iter().any(|n| n == MAIN) && p.files.iter().all(|n| self.kept(n).is_file());
        (p.format == 1 && whole).then_some(p)
    }

    pub fn message(&self, m: &Message) {
        let _ = fs::create_dir_all(self.0.join(WORK));
        if let Err(e) = write_json(&self.work(MESSAGE), m) {
            eprintln!("{} ({e:#})", m.text);
        }
    }

    fn take_message(&self) -> Option<Message> {
        let p = self.work(MESSAGE);
        let m = read_json(&p);
        let _ = delete(&p);
        m
    }

    /// Copies the programs in use to `version-precedente`, whole, in place of those there.
    fn keep_current(&self, version: Version, catalog_version: Option<i64>) -> Result<()> {
        let present: Vec<&str> = files().filter(|n| self.0.join(n).exists()).collect();
        let copy = self.work(PREVIOUS);
        delete(&copy)?;
        fs::create_dir_all(&copy)?;
        for n in &present {
            fs::copy(self.0.join(n), copy.join(n)).with_context(|| format!("copie de {n}"))?;
            // A text may be read-only.
            sync_file(&copy.join(n)).or_else(|e| if is_program(n) { Err(e) } else { Ok(()) })?;
        }
        if !copy.join(MAIN).is_file() {
            bail!("{MAIN} est introuvable dans {}", self.0.display());
        }
        write_json(&copy.join(ABOUT), &Previous { format: 1, version, catalog_version, files: present.iter().map(|n| n.to_string()).collect() })?;
        let to = self.0.join(PREVIOUS);
        delete(&to).with_context(|| format!("remplacement de {}. Une version précédente est peut-être encore ouverte", to.display()))?;
        fs::rename(&copy, &to)?;
        sync_dir(&self.0);
        Ok(())
    }
}

/// Downloads, checks and unpacks. The programs in use are not touched. `on`: bytes received
/// so far and in all; returns false to stop.
pub fn stage(setup: &Setup, folder: &Folder, on: &mut dyn FnMut(u64, u64) -> bool) -> Result<Staged, Failure> {
    if by_hand(setup.platform) {
        return Err(not_here());
    }
    // Asked again: the announcement on screen may be old, and was only kept to be shown.
    let offer = setup.check()?.ok_or_else(|| Failure::refused("La version proposée n’est pas plus récente que celle-ci. Rien n’a été installé."))?;
    let Some(Archive { name, size, sha256 }) = offer.archive.clone() else {
        return Err(Failure::new(Kind::ByHand, format!("La version {} n’est pas proposée pour cet ordinateur.", offer.version)));
    };
    let lock = folder.lock()?.ok_or_else(|| close_them(&[WINDOW]))?;
    if folder.journal().is_some() {
        return Err(Failure::new(Kind::Busy, "La mise à jour précédente n’est pas terminée. Fermez puis relancez Chambre noire."));
    }
    folder.clean()?;
    let room = |needed: u64| -> Result<(), Failure> {
        let needed = needed + MARGIN;
        match migrate::free_space(&folder.0) {
            Some(n) if n < needed => Err(Failure::new(Kind::Failed, format!("Il n’y a pas assez de place sur le disque : {} Mo libres, il en faut {}.", n >> 20, needed.div_ceil(1 << 20)))),
            _ => Ok(()),
        }
    };
    let in_use: u64 = files().filter_map(|n| Some(folder.0.join(n).metadata().ok()?.len())).sum();
    room(size + in_use)?;
    let result = (|| {
        let archive = folder.work("archive.zip");
        setup.source.client().download(&setup.source.archive(offer.version, &name), &archive, size, &sha256, &mut |n| on(n, size))?;
        let new = folder.work(NEW);
        fs::create_dir(&new)?;
        package::unpack(&archive, &new, &mut |total| room(total + in_use))?;
        sync_dir(&new);
        let _ = delete(&archive);
        Ok(())
    })();
    if let Err(e) = result {
        let _ = folder.clean();
        return Err(e);
    }
    Ok(Staged { offer, _lock: lock })
}

fn not_here() -> Failure {
    Failure::new(Kind::ByHand, Place::Bundle.explanation().unwrap())
}

/// Before the window closes: what the user can still settle.
pub fn can_replace(folder: &Folder, window: &mut Option<File>) -> Result<(), Failure> {
    folder.blockers(Some(window))
}

fn free_catalog(dir: &Path) -> Result<Option<File>, Failure> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let busy = "Un autre programme utilise la bibliothèque. Fermez les autres fenêtres de Chambre noire et ses outils (comme Claude), puis réessayez.";
    catalog::try_lock(dir, catalog::IN_USE, busy).map(Some).map_err(|e| Failure::new(Kind::Busy, format!("{e:#}")))
}

/// Once the window is closed: keeps the current programs, writes the journal, and starts the
/// one that goes on. After an error nothing has changed.
pub fn hand_over(order: &Order, args: Vec<String>) -> Result<(), Failure> {
    if by_hand(platform()) {
        return Err(not_here());
    }
    let f = &order.folder;
    f.blockers(None)?;
    drop(free_catalog(&order.catalog)?);
    let lock = f.wait_lock(Duration::from_secs(5))?.ok_or_else(|| close_them(&[WINDOW]))?;
    let catalog_version = header_version(&catalog::file(&order.catalog));
    let mut j = Journal {
        format: 1,
        state: if order.back { State::Undoing } else { State::Ready },
        from: order.from,
        to: order.to,
        catalog: order.catalog.clone(),
        catalog_version,
        args,
        tries: 0,
        asked: order.back,
        reason: None,
        added: vec![],
        begun: false,
    };
    if order.back {
        let p = f.previous().ok_or_else(|| Failure::new(Kind::Failed, "La version précédente n’est plus là."))?;
        j.catalog_version = p.catalog_version;
        j.added = PROGRAMS.iter().filter(|n| f.0.join(n).exists()).map(|n| n.to_string()).filter(|n| !p.files.contains(n)).collect();
    } else {
        if !PROGRAMS.iter().all(|n| f.work(NEW).join(n).is_file()) {
            return Err(Failure::new(Kind::Failed, "Les programmes de la nouvelle version ne sont plus là. Recommencez la mise à jour."));
        }
        j.added = files().filter(|n| f.work(NEW).join(n).exists() && !f.0.join(n).exists()).map(str::to_owned).collect();
        f.keep_current(order.from, catalog_version)?;
    }
    f.save(&j)?;
    drop(lock);
    if !pass_on(f) {
        // It cannot work here: as if nothing had been asked.
        if let Ok(Some(_lock)) = f.wait_lock(Duration::from_secs(5)) {
            f.clean()?;
        }
        return Err(Failure::new(Kind::Failed, "La mise à jour n’a pas pu commencer. Rien n’a été changé."));
    }
    Ok(())
}

/// Starts the previous application, and waits until it holds the lock.
fn pass_on(f: &Folder) -> bool {
    let Ok(mut child) = start(&f.kept(MAIN), &[]) else { return false };
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(50));
        if f.is_locked() {
            return true;
        }
        if let Ok(Some(_)) = child.try_wait() {
            // Over already: with its work done, or not.
            return f.journal().is_none();
        }
    }
    let _ = child.kill();
    false
}

/// Starts a program of the application by itself.
pub fn start(program: &Path, args: &[String]) -> Result<Child> {
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Not in the folder of the previous version, which could then not be deleted.
    if let Some(d) = program.parent() {
        c.current_dir(if d.ends_with(PREVIOUS) { d.parent().unwrap_or(d) } else { d });
    }
    c.spawn().with_context(|| format!("démarrage de {}", program.display()))
}

/// What a start of the application finds.
pub enum Start {
    Run { trial: Option<Trial>, message: Option<Message> },
    /// This is the previous application, which has work to finish in this folder.
    Act(Folder),
    /// Another program goes on, and will open the application.
    Leave,
}

/// Before any window. Fast, and changes nothing without an update under way.
pub fn at_start(program: &Path) -> Start {
    at_start_on(program, platform())
}

/// Same, on this kind of computer.
pub fn at_start_on(program: &Path, platform: Option<&str>) -> Start {
    let run = |message| Start::Run { trial: None, message };
    if by_hand(platform) {
        return run(None);
    }
    let Some(dir) = program.parent() else { return run(None) };
    if dir.file_name().is_some_and(|n| n == PREVIOUS)
        && let Some(above) = dir.parent()
        && Folder(above.to_owned()).journal().is_some()
    {
        return Start::Act(Folder(above.to_owned()));
    }
    let f = Folder(dir.to_owned());
    if !f.work("").is_dir() {
        return run(None);
    }
    let lock = f.lock();
    // Read under the lock, or while someone else holds it.
    let Some(j) = f.journal() else {
        if let Ok(Some(_)) = lock {
            let _ = f.clean();
        }
        return run(f.take_message());
    };
    let trial = |j: &Journal| Some(Trial { folder: f.clone(), version: j.to });
    let tried = f.work(TRIAL).exists();
    let lock = match lock {
        Ok(Some(l)) => l,
        // Supervised, or opened a second time meanwhile.
        _ if j.state == State::Trying => return Start::Run { trial: trial(&j).filter(|_| tried), message: None },
        _ => return Start::Leave,
    };
    if j.state == State::Trying && !tried {
        let _ = f.clean();
        return run(None);
    }
    drop(lock);
    if pass_on(&f) {
        return Start::Leave;
    }
    // Without the previous application, the best is to work with what is here.
    let Ok(Some(_lock)) = f.wait_lock(Duration::from_secs(5)) else { return Start::Leave };
    let warn = |text: &str| Some(Message { text: text.into(), error: true, refused: None });
    match j.state {
        State::Trying => Start::Run { trial: trial(&j), message: None },
        State::Ready => {
            let _ = f.clean();
            run(warn("La mise à jour n’a pas été faite : elle a été interrompue avant de commencer."))
        }
        // The application comes last: if it is not there any more, everything is back.
        State::Undoing if !f.kept(MAIN).exists() => {
            let _ = f.clean();
            run(Some(came_back(&j)))
        }
        State::Replacing | State::Undoing => {
            let _ = f.clean();
            run(warn("Une mise à jour a été interrompue et n’a pas pu être terminée. Téléchargez à nouveau Chambre noire depuis la page des versions, pour que ses trois programmes aillent ensemble."))
        }
    }
}

/// Told to the user by the previous version.
fn came_back(j: &Journal) -> Message {
    // Going back swaps the roles: `from` is then the version that is left.
    let (left, here) = if j.asked { (j.from, j.to) } else { (j.to, j.from) };
    let text = match &j.reason {
        None => format!("Vous êtes revenu à la version {here}."),
        Some(r) => format!("La mise à jour vers la version {left} a été annulée : {r} La version {here} est de retour."),
    };
    Message { text, error: !j.asked, refused: Some(left) }
}

/// First start of a new version.
#[derive(Clone, Debug)]
pub struct Trial {
    folder: Folder,
    pub version: Version,
}

impl Trial {
    /// The window is there and the library is open. Only a deletion: works on a full disk.
    pub fn confirm(&self) -> bool {
        if delete(&self.folder.work(TRIAL)).is_err() {
            return false;
        }
        // Without a supervisor, nobody else would finish.
        if let Ok(Some(_lock)) = self.folder.lock() {
            let _ = self.folder.clean();
        }
        true
    }

    /// The library cannot be opened, and the window says why: the user decides.
    pub fn asking(&self, yes: bool) {
        let p = self.folder.work(ASKING);
        let _ = if yes { File::create(p).map(drop) } else { delete(&p) };
    }
}

// ---------------------------------------------------------------- the previous application

/// Announced before each part of the work. An error is a failure of this part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Waits for the others to close.
    Wait,
    Replace(&'static str),
    Launch,
    /// The catalogue of the previous version comes back.
    Catalog,
    Restore(&'static str),
    /// Everything is as it was.
    Restored,
    Finish,
}

/// A program that was started.
pub trait Running {
    /// How it ended, once it did.
    fn ended(&mut self) -> Option<String>;
    fn kill(&mut self);
}

impl Running for Child {
    fn ended(&mut self) -> Option<String> {
        self.try_wait().ok().flatten().map(|s| s.to_string())
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
        let _ = self.wait();
    }
}

pub struct Actor<'a> {
    pub folder: Folder,
    /// How long the programs have to close.
    pub closing: Duration,
    /// How long a new version may stay without a sign of life. An upgrade of the catalogue
    /// or a question to the user stops the count.
    pub patience: Duration,
    /// Tells the user what is in the way; false to give up for now.
    pub ask: &'a mut dyn FnMut(&str) -> bool,
    pub launch: &'a mut dyn FnMut(&Path, &[String]) -> Result<Box<dyn Running>>,
    pub on: &'a mut dyn FnMut(Step) -> Result<()>,
}

const TICK: Duration = Duration::from_millis(100);

/// Tries again for a while: an antivirus often looks at a new file first.
fn insist(wait: Duration, mut f: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut left = wait.as_millis() / TICK.as_millis();
    loop {
        match f() {
            Err(_) if left > 0 => left -= 1,
            r => return r,
        }
        std::thread::sleep(TICK);
    }
}

impl Actor<'_> {
    /// Goes on from where the journal says, to the end.
    pub fn act(&mut self) -> Result<()> {
        let f = self.folder.clone();
        let Some(lock) = f.wait_lock(Duration::from_secs(5))? else { return Ok(()) };
        let Some(mut j) = f.journal() else { return Ok(()) };
        loop {
            match j.state {
                State::Ready => {
                    if let Err(e) = self.wait(&j) {
                        let text = format!("La mise à jour n’a pas été faite, et rien n’a changé. {}", e.message);
                        return self.give_up(lock, &j, text);
                    }
                    j.state = State::Replacing;
                }
                State::Replacing => match self.replace() {
                    Ok(()) => {
                        j.state = State::Trying;
                        File::create(f.work(TRIAL))?.sync_all()?;
                    }
                    Err(e) => {
                        j.state = State::Undoing;
                        j.reason = Some(format!("les programmes n’ont pas pu être remplacés ({e:#})."));
                    }
                },
                State::Trying => {
                    let failed = if !f.work(TRIAL).exists() {
                        None
                    } else if j.tries >= TRIES {
                        Some("elle n’a pas démarré correctement.".to_owned())
                    } else {
                        j.tries += 1;
                        f.save(&j)?;
                        self.supervise(&j).err()
                    };
                    match failed {
                        None => {
                            (self.on)(Step::Finish)?;
                            return f.clean();
                        }
                        Some(why) => {
                            j.state = State::Undoing;
                            j.reason = Some(why);
                        }
                    }
                }
                State::Undoing => {
                    f.save(&j)?;
                    let Err(e) = self.undo(&mut j) else {
                        f.message(&came_back(&j));
                        (self.on)(Step::Restored)?;
                        // Not a version to go back to: it is the one in use.
                        delete(&f.kept(ABOUT))?;
                        f.clean()?;
                        drop(lock);
                        return (self.launch)(&f.main(), &j.args).map(drop);
                    };
                    let why = format!("{e:#}");
                    if j.asked && !j.begun {
                        let text = format!("Le retour à la version précédente n’a pas été fait, et rien n’a changé. {why}");
                        return self.give_up(lock, &j, text);
                    }
                    if !(self.ask)(&format!("Le retour à la version précédente de Chambre noire n’est pas terminé.\n\n{why}\n\nRéessayer ? Sinon, il sera repris au prochain démarrage de Chambre noire.")) {
                        bail!("retour à la version précédente non terminé : {why}");
                    }
                    continue;
                }
            }
            f.save(&j)?;
        }
    }

    /// Nothing was changed: opens the application again, with an explanation.
    fn give_up(&mut self, lock: File, j: &Journal, text: String) -> Result<()> {
        self.folder.message(&Message { text, error: true, refused: None });
        self.folder.clean()?;
        drop(lock);
        (self.launch)(&self.folder.main(), &j.args).map(drop)
    }

    /// Until the application that asked is closed, and nobody else is there.
    fn wait(&mut self, j: &Journal) -> Result<(), Failure> {
        (self.on)(Step::Wait)?;
        let f = &self.folder;
        let mut left = self.closing.as_millis() / TICK.as_millis();
        loop {
            let busy = match runs(&f.main()) {
                true => Err(close_them(&[WINDOW])),
                false => f.blockers(None).and_then(|_| free_catalog(&j.catalog).map(drop)),
            };
            match busy {
                Err(_) if left > 0 => left -= 1,
                r => return r,
            }
            std::thread::sleep(TICK);
        }
    }

    /// Each file takes the place of the old one in one rename. Those already done are not in
    /// `nouveau` any more.
    fn replace(&mut self) -> Result<()> {
        let f = &self.folder;
        for n in files() {
            let new = f.work(NEW).join(n);
            if new.exists() {
                (self.on)(Step::Replace(n))?;
                insist(self.closing.min(Duration::from_secs(10)), || fs::rename(&new, f.0.join(n))).with_context(|| n.to_owned())?;
            }
        }
        sync_dir(&f.0);
        Ok(())
    }

    /// Starts the new version and waits for its word. The error says what happened.
    fn supervise(&mut self, j: &Journal) -> Result<(), String> {
        let f = &self.folder;
        let _ = delete(&f.work(ASKING));
        let started = (self.on)(Step::Launch).and_then(|_| (self.launch)(&f.main(), &j.args));
        let mut child = started.map_err(|e| format!("elle n’a pas pu démarrer ({e:#})."))?;
        let confirmed = || !f.work(TRIAL).exists();
        let mut quiet = Duration::ZERO;
        loop {
            if confirmed() {
                return Ok(());
            }
            if let Some(how) = child.ended() {
                // It may have confirmed just before.
                return if confirmed() { Ok(()) } else { Err(format!("elle s’est arrêtée avant d’être prête ({how}).")) };
            }
            // Held by a program that opens or upgrades the catalogue. Holding it here means
            // that none does, and that none starts before the program is stopped.
            let opening = match j.catalog.is_dir() {
                true => catalog::try_lock(&j.catalog, catalog::OPENING, "").map(Some),
                false => Ok(None),
            };
            if opening.is_err() || f.work(ASKING).exists() {
                quiet = Duration::ZERO;
            } else if quiet >= self.patience && !confirmed() {
                child.kill();
                return Err("elle ne répondait pas.".into());
            }
            drop(opening);
            // Not the clock: the computer may have been asleep.
            std::thread::sleep(TICK);
            quiet += TICK;
        }
    }

    /// The catalogue, then the files, the application last.
    fn undo(&mut self, j: &mut Journal) -> Result<()> {
        let f = self.folder.clone();
        if insist(self.closing, || if runs(&f.main()) { Err(ErrorKind::ResourceBusy.into()) } else { Ok(()) }).is_err() {
            return Err(close_them(&[WINDOW]).into());
        }
        if j.asked && !j.begun {
            f.blockers(None)?;
        }
        let begun = std::mem::replace(&mut j.begun, true);
        f.save(j)?;
        let now = header_version(&catalog::file(&j.catalog));
        if let (Some(now), Some(before)) = (now, j.catalog_version)
            && now > before
        {
            let back = (self.on)(Step::Catalog).and_then(|_| {
                // The latest one kept: the upgrade by the version that is left made it.
                let kept = migrate::kept(&j.catalog).into_iter().find(|k| k.version == before);
                let kept = kept.with_context(|| format!("Aucune copie de la bibliothèque en version {before} n’a été trouvée."))?;
                migrate::take_back(&j.catalog, &kept.path)
            });
            if let Err(e) = back {
                // It changes everything or nothing.
                j.begun = begun;
                return Err(e);
            }
        }
        self.restore(j)
    }

    /// Moved rather than copied: works on a full disk, and what is left tells what remains.
    fn restore(&mut self, j: &Journal) -> Result<()> {
        let f = &self.folder;
        for n in files() {
            let (old, here) = (f.kept(n), f.0.join(n));
            if !old.exists() {
                continue;
            }
            (self.on)(Step::Restore(n))?;
            let wait = Duration::from_secs(5).min(self.closing);
            let moved = insist(wait, || fs::rename(&old, &here)).or_else(|e| match n {
                MAIN => Err(e),
                // A tool started meanwhile, by Claude for instance: it goes on from another
                // name. A cut in between is no harm, as the journal is still there.
                _ => {
                    fs::rename(&here, f.work(&format!("ecarte-{}-{n}", catalog::now())))?;
                    fs::rename(&old, &here)
                }
            });
            moved.with_context(|| n.to_owned())?;
        }
        for n in &j.added {
            if files().any(|x| x == *n) && n != MAIN {
                let _ = delete(&f.0.join(n));
            }
        }
        sync_dir(&f.0);
        Ok(())
    }
}
