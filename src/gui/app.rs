//! The application: receives events from the threads, and applies the commands of the views.
use super::editor::{Compare, Editor, Tool, upload};
use super::model::histogram::Histogram;
use super::model::keys::{RightClick, keys};
use super::model::library::{Library, Mark, Place};
use super::model::mask;
use super::model::prefs::{Dirs, ExportPrefs, ImportMode, Prefs};
use super::model::presets::Presets;
use super::model::tree::{Naming, Reveal, Spot, ancestors};
use super::model::update::{Stage as UpdateStage, Updates, Updating};
use super::model::session::{Batch, Page, Paste, Section, Session, Step, free_name, paste};
use super::view::{self, dialogs::Dialog, import, theme};
use super::work::catalog::{Ask, Catalog, First, Purpose, Settings, approve, confirmed};
use super::work::detect;
use super::work::files::{self, Files};
use super::work::large::{Large, Shelf};
use super::work::load::{Loader, Wanted};
use super::work::render::{Content, Picture, Render};
use super::work::task::{self, ExportJob, Outcome, Task};
use super::work::thumbs::Thumbs;
use super::work::update::{self, News};
use super::work::{Event, Out, starting};
use crate::catalog::{backups, now};
use crate::collections::path;
use crate::core::{Changed, Code, Destination, Error, Id, NodeKind, Photo, Request, Response, Storage, Target};
use crate::import::ImportRequest;
use crate::migrate::{self, Kept, Stage};
use crate::coverage::Coverage;
use crate::params::{Area, Edit, LensCorrection, Mask, Part, Preset, Shape};
use crate::settings::{Assistant, Backups};
use crate::sidecar::Flag;
use crate::update::install::{Order, Place as ProgramPlace, Previous, can_replace};
use crate::update::Kind;
use eframe::egui::{self, Context, Key, KeyboardShortcut, Modifiers, TextureHandle, Ui, ViewportCommand};
use eframe::egui_wgpu::{self, RenderState};
use eframe::wgpu;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Library,
    Edition,
}

pub enum Status {
    Opening,
    Upgrading(Stage),
    Ready,
    Failed(Error),
}

/// Photos of the filmstrip.
#[derive(Default)]
pub struct Film {
    pub title: String,
    pub photos: Vec<Photo>,
    pub at: usize,
    /// Brings the current photo into view at the next frame.
    pub reveal: bool,
}

impl Film {
    pub fn current(&self) -> Option<&Photo> {
        self.photos.get(self.at)
    }
}

/// Button of a message about a change in the library.
#[derive(Clone, Debug, PartialEq)]
pub enum NoticeAct {
    /// Journal entry to cancel.
    Undo(Id),
    /// Cancels the cancellation `by` of `entry`.
    Redo { by: Id, entry: Id },
}

pub struct Notice {
    pub text: String,
    /// Technical details, in a tooltip.
    pub detail: String,
    pub error: bool,
    /// Offers to try the graphics card again.
    pub retry_engine: bool,
    pub act: Option<NoticeAct>,
    until: f64,
}

struct Thumb {
    texture: Option<TextureHandle>,
    /// Long side asked for.
    size: u32,
    seen: u64,
}

impl Thumb {
    fn bytes(&self) -> usize {
        self.texture.as_ref().map_or(0, |t| t.resolution()[0] * t.resolution()[1] * 4)
    }
}

/// Thumbnails on the graphics card, loaded when they come on screen.
#[derive(Default)]
pub struct Gallery {
    all: HashMap<Id, Thumb>,
    bytes: usize,
    outdated: HashSet<Id>,
    missing: Vec<(Id, u32)>,
    asked: Vec<(Id, u32)>,
    frame: u64,
}

/// Memory of the thumbnails kept, beyond those on screen.
const GALLERY: usize = 160 << 20;

impl Gallery {
    /// `pixels`: long side on screen. `None` until it is loaded, or if there is no image to
    /// show. A smaller one serves until the right one comes.
    pub fn get(&mut self, id: Id, pixels: f32) -> Option<TextureHandle> {
        let size = [192, 288, 384].into_iter().find(|s| *s as f32 >= pixels).unwrap_or(512);
        let t = self.all.get_mut(&id);
        if t.as_ref().is_none_or(|t| t.size < size) || self.outdated.contains(&id) {
            match self.missing.iter_mut().find(|m| m.0 == id) {
                Some(m) => m.1 = m.1.max(size),
                None => self.missing.push((id, size)),
            }
        }
        let t = t?;
        t.seen = self.frame;
        t.texture.clone()
    }

    pub fn refresh(&mut self, id: Id) {
        self.outdated.insert(id);
        self.asked.clear();
    }

    /// Any photo may have changed. What is shown stays until its replacement comes.
    fn refresh_all(&mut self) {
        self.outdated.extend(self.all.keys());
        self.asked.clear();
    }

    fn set(&mut self, id: Id, size: u32, texture: Option<TextureHandle>) {
        self.outdated.remove(&id);
        let t = Thumb { texture, size, seen: self.frame };
        self.bytes += t.bytes();
        if let Some(old) = self.all.insert(id, t) {
            self.bytes -= old.bytes();
        }
    }

    /// Returns what to load, when it changed.
    fn end_frame(&mut self) -> Option<Vec<(Id, u32)>> {
        self.frame += 1;
        if self.bytes > GALLERY {
            let old = self.frame.saturating_sub(3);
            let mut by_age: Vec<(u64, Id)> = self.all.iter().map(|(i, t)| (t.seen, *i)).filter(|t| t.0 < old).collect();
            by_age.sort();
            // Some room, so as not to sort at each frame.
            for (_, id) in by_age {
                if self.bytes <= GALLERY / 8 * 7 {
                    break;
                }
                self.bytes -= self.all.remove(&id).map_or(0, |t| t.bytes());
            }
        }
        let missing = std::mem::take(&mut self.missing);
        if missing == self.asked {
            return None;
        }
        self.asked = missing.clone();
        (!missing.is_empty()).then_some(missing)
    }

    /// Everything on screen was found at the last frame.
    pub fn complete(&self) -> bool {
        self.frame > 0 && self.asked.is_empty()
    }

    /// Bytes on the graphics card.
    pub fn memory(&self) -> usize {
        self.bytes
    }
}

/// Settings of the graphics card for the window. The engine shares its device, and needs
/// larger buffers than the default limits of eframe.
pub fn graphics() -> egui_wgpu::WgpuConfiguration {
    let mut c = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(s) = &mut c.wgpu_setup {
        s.device_descriptor = Arc::new(|adapter: &wgpu::Adapter| wgpu::DeviceDescriptor {
            label: Some("chambre noire"),
            required_limits: adapter.limits(),
            ..Default::default()
        });
        // Same order of preference as the engine, so that both choose the same card.
        s.native_adapter_selector = Some(Arc::new(|adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
            let rank = |a: &&wgpu::Adapter| {
                use wgpu::{Backend, DeviceType::*};
                let i = a.get_info();
                let kind = match i.device_type {
                    DiscreteGpu => 0,
                    IntegratedGpu => 1,
                    VirtualGpu => 2,
                    Other => 3,
                    Cpu => 4,
                };
                let api = match i.backend {
                    Backend::Dx12 | Backend::Metal => 0,
                    Backend::Vulkan => 1,
                    _ => 2,
                };
                // OpenGL cannot run the engine: only if nothing else opens a window.
                (api == 2, i.name.contains("Microsoft Basic Render"), kind, api)
            };
            let usable = adapters.iter().filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)));
            usable.min_by_key(rank).cloned().ok_or_else(|| "aucune carte graphique utilisable".to_owned())
        }));
    }
    c
}

/// Second folder of the backups, and older catalogues kept.
#[derive(Default)]
pub struct Safety {
    pub second_folder: Option<PathBuf>,
    pub second_found: bool,
    /// Number of backups that can be restored, in both folders.
    pub backups: usize,
    pub kept: Vec<Kept>,
    /// What Claude may do.
    pub assistant: Assistant,
    /// The MCP server, beside this program; and whether it is there.
    pub server: PathBuf,
    pub server_found: bool,
}

/// How the application starts.
pub struct Launch {
    pub dirs: Dirs,
    /// Photos or folders given on the command line.
    pub paths: Vec<PathBuf>,
    /// Replaces the file dialogs in tests.
    pub picker: Option<files::Picker>,
    /// `None`: never looks for a new version.
    pub update: Option<Updating>,
}

pub struct App {
    pub dirs: Dirs,
    pub prefs: Prefs,
    saved_prefs: Prefs,
    pub status: Status,
    pub tab: Tab,
    pub library: Library,
    /// Where the edits are kept, once known.
    pub storage: Option<Storage>,
    right_click: RightClick,
    /// What the preferences show of the folders, read when they open.
    pub safety: Option<Safety>,
    /// The edits are moving to the library because of an upgrade, not of the user.
    moving_after_upgrade: bool,
    pub film: Film,
    pub editor: Editor,
    pub presets: Presets,
    pub gallery: Gallery,
    /// Images of the large view.
    pub shelf: Shelf,
    /// A text field had the keyboard at the last frame: Escape then only leaves it.
    typing: bool,
    /// Marks sent and not yet recorded.
    marking: usize,
    pub clipboard: Option<Edit>,
    pub paste: Paste,
    /// A paste on photos of the library is not over.
    pasting: bool,
    /// The settings about to be read again were changed from the library.
    own_change: bool,
    /// The first one is on screen.
    pub dialogs: Vec<Dialog>,
    pub tasks: Vec<Task>,
    pub notices: Vec<Notice>,
    pub engine: String,
    /// Graphics cards; `None` until they are asked for.
    pub adapters: Option<Vec<String>>,
    pub show_panels: bool,
    /// Enough room for both side panels and the image.
    pub wide: bool,
    /// Presets shown although the window is narrow.
    pub narrow_presets: bool,
    /// Side panels of the library.
    pub show_tree: bool,
    pub show_marks: bool,
    /// Marks shown although the window is narrow.
    pub narrow_marks: bool,
    /// Saves sent and not yet confirmed, by photo.
    saving: HashMap<Id, usize>,
    /// Settings that could not be saved.
    unsaved: HashMap<Id, Step>,
    /// Changes at each save: tells if settings read meanwhile are out of date.
    saves: u64,
    /// Export waiting for the last saves.
    waiting_export: Option<ExportJob>,
    pending_paths: Vec<PathBuf>,
    closing: bool,
    quit_anyway: bool,
    now: f64,
    pub files: Files,
    pub updates: Updates,
    pub detection: Detection,
    pub out: Out,
    events: mpsc::Receiver<Event>,
    state: Option<RenderState>,
    catalog: Catalog,
    thumbs: Arc<Thumbs>,
    loader: Loader,
    render: Render,
    large: Large,
}

/// What to do with an area once it is found.
#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    New,
    Extend { mask: String, subtract: bool },
    /// For the masks that wait for it.
    Fill,
    /// To paste on photos of the library.
    Paste(Batch),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Detecting {
    #[default]
    Idle,
    Downloading { area: Area, done: u64 },
    Searching(Area),
    Failed(String),
}

/// Search for the subject or the sky. One at a time.
#[derive(Default)]
pub struct Detection {
    pub engine: detect::Engine,
    pub stage: Detecting,
    /// Answers to anything older are ignored.
    id: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    wanted: Option<(Id, Area, Goal, LensCorrection)>,
    /// Paste that needs the model being downloaded.
    pub batch: Option<Batch>,
    /// Photo where it failed: not tried again by itself.
    gave_up: Option<Id>,
}

impl Detection {
    pub fn busy(&self) -> bool {
        matches!(self.stage, Detecting::Downloading { .. } | Detecting::Searching(_))
    }
}

const IMPORT_TASK: &str = "Import";
const CHECK_TASK: &str = "Vérification de la bibliothèque";
const STORAGE_TASK: &str = "Changement d’enregistrement";

pub const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
pub const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
const REDO_TOO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const EXPORT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
const PREFERENCES: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const RESET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::R);
const COPY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::C);
const PASTE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::V);

impl App {
    pub fn new(ctx: &Context, state: Option<RenderState>, launch: Launch) -> App {
        App::start(ctx, state, launch, First::Open)
    }

    fn start(ctx: &Context, state: Option<RenderState>, mut launch: Launch, first: First) -> App {
        theme::apply(ctx);
        // Ctrl with + and - belongs to the image; the size of the interface is a preference.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let (out, events) = Out::new(ctx.clone());
        let (prefs, problem) = Prefs::load(&launch.dirs.config);
        ctx.set_zoom_factor(prefs.zoom);
        let catalog = Catalog::start(launch.dirs.catalog.clone(), out.clone(), first);
        let thumbs = Arc::new(Thumbs::start(launch.dirs.catalog.clone(), out.clone()));
        let store = {
            let t = Arc::downgrade(&thumbs);
            Box::new(move |photo, edit, jpeg| {
                if let Some(t) = t.upgrade() {
                    t.store(photo, edit, jpeg)
                }
            })
        };
        let render = Render::start(prefs.renderer.preview.clone(), state.clone(), out.clone(), store);
        let large = Large::start(launch.dirs.catalog.clone(), render.remote(), out.clone());
        let presets = Presets::load(&launch.dirs.presets());
        let updating = launch.update.take();
        let message = updating.as_ref().and_then(|u| u.message.clone());
        let mut app = App {
            updates: Updates::new(updating, &launch.dirs.config),
            library: Library::sorted(prefs.sort),
            saved_prefs: prefs.clone(),
            prefs,
            status: Status::Opening,
            tab: Tab::Library,
            storage: None,
            right_click: RightClick::default(),
            safety: None,
            moving_after_upgrade: false,
            film: Film::default(),
            editor: Editor::default(),
            presets,
            gallery: Gallery::default(),
            shelf: Shelf::default(),
            typing: false,
            marking: 0,
            clipboard: None,
            pasting: false,
            own_change: false,
            paste: Paste::default(),
            dialogs: vec![],
            tasks: vec![],
            notices: vec![],
            engine: String::new(),
            adapters: None,
            show_panels: true,
            wide: true,
            narrow_presets: false,
            show_tree: true,
            show_marks: true,
            narrow_marks: false,
            saving: HashMap::new(),
            unsaved: HashMap::new(),
            saves: 0,
            waiting_export: None,
            pending_paths: launch.paths,
            closing: false,
            quit_anyway: false,
            now: 0.0,
            files: Files { picker: launch.picker },
            detection: Detection::default(),
            loader: Loader::start(out.clone()),
            out,
            events,
            state,
            catalog,
            thumbs,
            render,
            large,
            dirs: launch.dirs,
        };
        problem.into_iter().for_each(|p| app.error(p));
        app.report_presets();
        if let Some(m) = message {
            app.lasting_notice(m.text);
            app.notices.last_mut().unwrap().error = m.error;
        }
        if app.prefs.updates && app.updates.memory.is_due(now()) {
            app.check_updates(false);
        }
        app
    }

    // -------------------------------------------------------------- messages

    fn say(&mut self, text: impl Into<String>, error: bool) {
        let (text, detail) = (text.into(), String::new());
        self.notices.retain(|n| n.text != text);
        let until = self.now + if error { 12.0 } else { 4.0 };
        self.notices.push(Notice { text, detail, error, retry_engine: false, act: None, until });
        if self.notices.len() > 4 {
            self.notices.remove(0);
        }
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.say(text, false);
    }

    /// Time to read what happens once.
    fn lasting_notice(&mut self, text: impl Into<String>) {
        self.say(text, false);
        if let Some(n) = self.notices.last_mut() {
            n.until = self.now + 15.0;
        }
    }

    /// Reports a change in the library. Only the latest one is offered for cancellation.
    fn report(&mut self, text: String, act: NoticeAct) {
        self.notices.retain(|n| n.act.is_none());
        self.say(text, false);
        if let Some(n) = self.notices.last_mut() {
            (n.act, n.until) = (Some(act), self.now + 10.0);
        }
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.say(text, true);
    }

    fn report_presets(&mut self) {
        for w in std::mem::take(&mut self.presets.warnings) {
            self.error(w);
        }
    }

    /// Shows a dialog after those already open; the same one is not repeated.
    pub fn dialog(&mut self, d: Dialog) {
        if let Dialog::Preferences = d {
            self.safety = None;
        }
        if !self.dialogs.iter().any(|x| x.same(&d)) {
            self.dialogs.push(d);
        }
    }

    // -------------------------------------------------------------- events

    fn receive(&mut self, ctx: &Context) {
        while let Ok(e) = self.events.try_recv() {
            self.handle(ctx, e);
        }
    }

    fn handle(&mut self, ctx: &Context, e: Event) {
        match e {
            Event::CatalogReady { messages, to_library } => {
                self.status = Status::Ready;
                messages.into_iter().for_each(|m| self.lasting_notice(m));
                self.run(Purpose::Storage, Request::Storage);
                self.refresh_library();
                let paths = std::mem::take(&mut self.pending_paths);
                self.open_paths(paths);
                // Finds missing files and settings changed while the application was closed.
                let t = task::library(CHECK_TASK, self.dirs.catalog.clone(), Request::Refresh, &self.out);
                self.tasks.push(t);
                if to_library {
                    self.moving_after_upgrade = true;
                    self.change_storage(Storage::Library);
                }
            }
            Event::Upgrading(s) => self.status = Status::Upgrading(s),
            Event::TakenBack => {
                self.quit_anyway = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Event::CatalogFailed(e) => {
                self.safety = None;
                self.pasting = false;
                self.status = Status::Failed(e);
            }
            Event::ChangedElsewhere => {
                self.shelf.check();
                self.run(Purpose::Storage, Request::Storage);
                self.refresh_library();
                let ids = self.film.photos.iter().map(|p| p.id).collect::<Vec<_>>();
                if !ids.is_empty() {
                    self.catalog.ask(Ask::List { purpose: Purpose::Filmstrip, ids });
                }
                self.look_at_settings(false);
            }
            Event::Photos { purpose, photos, failed } => {
                failed.into_iter().for_each(|f| self.error(f));
                match purpose {
                    Purpose::Edit { title, start } if !photos.is_empty() => self.edit(title, photos, start),
                    Purpose::Filmstrip => self.update_film(photos),
                    _ => {}
                }
            }
            Event::Done { purpose, request, result } => self.done(purpose, request, result),
            Event::Settings { photo, stamp, result } => self.settings(photo, stamp, result),
            Event::Reverted { photo, step } => {
                let zone = self.editor.landmark();
                if self.is_open(photo)
                    && let Some(s) = self.editor.session.as_mut().filter(|s| !s.pending())
                {
                    s.adopt(step);
                    self.editor.follow(zone);
                }
            }
            Event::Saved { photo } => {
                self.saved(photo);
                self.unsaved.remove(&photo);
                // Rendered again from the settings recorded, or taken back from the file.
                if let (true, Some(src), Some(s)) = (self.is_open(photo), &self.editor.src, &self.editor.session) {
                    self.editor.automatic = false;
                    if s.recorded().saved && s.recorded().edit != Edit::default() {
                        self.render.thumbnail(photo, src.clone(), s.recorded().edit.clone());
                    }
                }
                self.gallery.refresh(photo);
                self.shelf.check();
                if let Some(p) = self.film.photos.iter_mut().find(|p| p.id == photo)
                    && let Some(s) = self.editor.session.as_ref().filter(|s| s.photo == photo)
                {
                    p.edited = s.recorded().saved && s.recorded().edit != Edit::default();
                }
                self.look_after_library();
            }
            Event::SaveConflict { photo, name, mine, theirs } => {
                self.saved(photo);
                self.unsaved.insert(photo, mine.clone());
                self.stay();
                self.dialogs.retain(|d| !matches!(d, Dialog::Conflict { photo: p, .. } if *p == photo));
                self.dialogs.insert(0, Dialog::Conflict { photo, name, mine: Box::new(mine), theirs: Box::new(theirs) });
            }
            Event::SaveFailed { photo, mine, message } => {
                self.saved(photo);
                self.unsaved.insert(photo, mine);
                self.stay();
                self.dialogs.retain(|d| !matches!(d, Dialog::SaveFailed { .. }));
                self.dialogs.insert(0, Dialog::SaveFailed { message });
            }
            Event::Loaded { photo, result } => {
                if self.is_open(photo) {
                    match result {
                        Ok(src) => {
                            self.thumbs.measure(photo, src.clone());
                            self.editor.src = Some(src);
                            self.photo_ready();
                        }
                        Err(f) => self.editor.failure = Some(f),
                    }
                }
            }
            Event::Rendered(p) => self.rendered(ctx, p),
            Event::Engine(e) => self.engine = e,
            Event::EngineFailed(detail) => {
                let until = self.now + 30.0;
                self.notices.retain(|n| !n.retry_engine);
                self.notices.push(Notice {
                    text: "La carte graphique a rencontré un problème : calcul repris sur le processeur.".into(),
                    detail,
                    error: true,
                    retry_engine: true,
                    act: None,
                    until,
                });
            }
            Event::Thumbnail { photo, result, size, outdated } => {
                if outdated && let Some(p) = self.library.photo(photo) {
                    self.large.outdated(photo, PathBuf::from(&p.path));
                }
                let texture = result.ok().map(|image| ctx.load_texture("vignette", image, egui::TextureOptions::LINEAR));
                self.gallery.set(photo, size, texture);
            }
            Event::Large { photo, stamp, long, answer } => self.shelf.accept(ctx, photo, stamp, long, answer),
            Event::ThumbnailStored(photo) => self.gallery.refresh(photo),
            Event::TaskProgress { task, progress } => {
                if let Some(t) = self.tasks.iter_mut().find(|t| t.id == task) {
                    t.progress = Some(progress);
                }
            }
            Event::TaskDone { task, outcome } => {
                self.tasks.retain(|t| t.id != task);
                match outcome {
                    Outcome::Library(request, result) => self.done(Purpose::Command, request, result),
                    Outcome::Areas(ready, failed) => self.areas_found(ready, failed),
                    Outcome::Exported(r) => self.dialog(Dialog::exported(r)),
                }
            }
            Event::Picked { purpose, paths } => self.picked(purpose, paths),
            Event::Adapters(a) => self.adapters = Some(a),
            Event::Update(n) => self.update_news(n),
            Event::Detection(n) => self.detected(n),
            Event::Notice(n) => self.error(n),
        }
    }

    fn is_open(&self, photo: Id) -> bool {
        self.editor.photo.as_ref().is_some_and(|p| p.id == photo)
    }

    fn saved(&mut self, photo: Id) {
        if let Some(n) = self.saving.get_mut(&photo) {
            *n -= 1;
            if *n == 0 {
                self.saving.remove(&photo);
            }
        }
    }

    fn done(&mut self, purpose: Purpose, request: Request, result: Result<Response, Error>) {
        let marks = matches!((&purpose, &request), (Purpose::Arrange(_), Request::Mark { .. }));
        if marks {
            self.marking -= 1;
        } else if !matches!(purpose, Purpose::Library | Purpose::Import | Purpose::Collections | Purpose::Facets | Purpose::Storage) {
            self.shelf.check();
        }
        if let (Purpose::Arrange(_), Request::SetEdits { .. }) = (&purpose, &request) {
            self.pasting = false;
            self.follow_library();
        }
        let response = match result {
            Ok(r) => r,
            Err(e) => {
                if marks {
                    self.refresh_library(); // what was shown at once is not true
                }
                if let Purpose::Undo | Purpose::Redo(_) = purpose
                    && let Request::Undo { entry: Some(entry), .. } = request
                {
                    // It would block the older ones.
                    self.library.history.done.retain(|x| *x != entry);
                    self.library.history.undone.retain(|x| x.0 != entry);
                }
                if std::mem::take(&mut self.moving_after_upgrade) {
                    let text = "Vos retouches restent pour l’instant enregistrées à côté de chaque photo. Leur passage dans la bibliothèque sera repris au prochain démarrage.";
                    self.error(format!("{text} {}", e.message));
                } else if e.code == Code::Damaged {
                    self.status = Status::Failed(e);
                } else if let (Request::RelinkPhoto { photo, path, accept_different: false }, Code::Invalid) = (&request, e.code)
                    && e.message.contains("diffère")
                {
                    self.dialog(Dialog::Confirm {
                        title: "Ce n’est pas la même photo".into(),
                        lines: vec![
                            format!("Le contenu de {} diffère de la photo connue.", path.display()),
                            "Ses réglages et ses notes seront tout de même rattachés à ce fichier.".into(),
                        ],
                        action: "Utiliser ce fichier".into(),
                        request: Request::RelinkPhoto { photo: *photo, path: path.clone(), accept_different: true },
                        purpose: Purpose::Relinked(*photo),
                    });
                } else if !(e.code == Code::NotFound && matches!(purpose, Purpose::Library)) {
                    // A collection deleted elsewhere: the list of collections says so.
                    self.error(e.message);
                }
                return;
            }
        };
        match response {
            Response::Photos { photos, .. } => match purpose {
                Purpose::Edit { title, start } => {
                    if photos.is_empty() {
                        self.notice("Aucune photo à éditer ici.");
                    } else {
                        self.edit(title, photos, start);
                    }
                }
                Purpose::Import => self.library.set_import(&photos),
                // While marks are on their way, this list does not show them; another follows.
                _ if self.marking == 0 && request == self.library.request() => self.library.set_photos(photos),
                _ => {}
            },
            Response::Edit { edit, saved, .. } if purpose == Purpose::Copy => {
                self.clipboard = Some(if saved { edit } else { starting(self.prefs.look) });
                self.notice("Réglages copiés.");
            }
            Response::Facets(f) => self.library.facets = Some(f),
            Response::CollectionsOf { photo, collections } => {
                if let Some(i) = self.library.inside.as_mut().filter(|i| i.0 == photo) {
                    i.1 = Some(collections);
                }
            }
            Response::Collections { nodes } => {
                if !self.library.known {
                    let group = |id: &Id| nodes.iter().any(|n| n.id == *id && n.kind == NodeKind::Group);
                    self.prefs.open_groups.retain(group);
                }
                if self.library.set_nodes(nodes) {
                    self.refresh_library();
                }
            }
            Response::Imported(r) => {
                let photos = r.photos();
                if !photos.is_empty() {
                    self.commit();
                    self.tab = Tab::Library;
                    self.library.show_import(photos);
                }
                self.refresh_library();
                self.dialog(Dialog::imported(&r));
            }
            Response::Refreshed(r) => {
                if !r.missing.is_empty() {
                    let n = r.missing.len();
                    self.error(if n == 1 {
                        "Une photo de la bibliothèque est introuvable : fichier déplacé ou disque débranché.".into()
                    } else {
                        format!("{n} photos de la bibliothèque sont introuvables : fichiers déplacés ou disque débranché.")
                    });
                }
                for f in r.failed.iter().take(3) {
                    self.error(f.message.clone());
                }
            }
            Response::Relinked { photos, still_missing, failed, .. } => {
                failed.into_iter().for_each(|f| self.error(f.message));
                self.refresh_library();
                if let Request::Relink { .. } = request {
                    self.notice(format!("{} photo(s) retrouvée(s), {still_missing} encore introuvable(s).", photos.len()));
                }
                let open = self.editor.photo.as_ref().map(|p| p.id).filter(|p| photos.contains(p));
                if let Some(id) = open {
                    let ids = self.film.photos.iter().map(|p| p.id).collect();
                    let title = self.film.title.clone();
                    self.catalog.ask(Ask::List { purpose: Purpose::Edit { title, start: Some(id) }, ids });
                }
            }
            Response::Storage(s) => self.storage = Some(s.storage),
            Response::StorageChanged(r) => {
                self.storage = Some(r.storage);
                self.refresh_library();
                self.look_at_settings(false);
                let after_upgrade = std::mem::take(&mut self.moving_after_upgrade);
                if r.cancelled {
                    if after_upgrade {
                        // Not to be tried again at the next start: the user said no.
                        self.run(Purpose::Storage, Request::ChangeStorage { to: r.storage });
                    }
                    self.notice("Changement annulé : vos retouches restent enregistrées comme avant.");
                } else if r.failed.is_empty() {
                    if after_upgrade {
                        return self.lasting_notice("Vos retouches sont maintenant enregistrées dans la bibliothèque. Les fichiers .cn.json restent à côté des photos, mais ne sont plus mis à jour.");
                    }
                    self.notice(match r.storage {
                        Storage::Sidecars => "Vos retouches sont maintenant enregistrées à côté de chaque photo.",
                        Storage::Library => "Vos retouches sont maintenant enregistrées dans la bibliothèque seulement.",
                    });
                } else {
                    self.dialog(Dialog::storage(r));
                }
            }
            Response::ConfirmationNeeded { leaving, only_here } => {
                if let Some(r) = confirmed(&request) {
                    self.dialog(Dialog::leaving(&leaving, only_here, r));
                }
            }
            Response::DeletionNeedsConfirmation(d) => {
                if let Some(r) = confirmed(&request) {
                    self.dialog(Dialog::deletion(&d, r, purpose));
                }
            }
            Response::Changed(c) => {
                c.failed.iter().take(3).for_each(|f| self.error(f.message.clone()));
                if !c.conflicts.is_empty()
                    && let Some(r) = approve(&request, &c)
                {
                    self.dialog(Dialog::overwrite(&c, r));
                }
                if let Purpose::Arrange(text) = purpose {
                    self.arranged(text, &request, &c);
                }
                self.refresh_library();
            }
            Response::Created { entry, id } => {
                if let (Purpose::Arrange(text), Some(entry)) = (purpose, entry) {
                    self.library.history.push(entry);
                    self.report(text, NoticeAct::Undo(entry));
                    if let Request::CreateGroup { .. } = request {
                        self.prefs.open_groups.insert(id);
                    }
                    self.library.tree.reveal = Some(Reveal::Node(id));
                    self.go(Place::Node(id));
                } else {
                    self.refresh_library();
                }
            }
            Response::Undone { entry, undone, label } => {
                self.follow_library();
                let history = &mut self.library.history;
                match (purpose, entry) {
                    (Purpose::Undo, Some(by)) => {
                        history.cancelled(undone, by);
                        self.library.back_to = history.flagged.get(&undone).copied().filter(|id| self.library.at(*id).is_none());
                        self.report(format!("Annulé : {label}"), NoticeAct::Redo { by, entry: undone });
                    }
                    (Purpose::Redo(entry), _) => {
                        history.restored(undone, entry);
                        self.report(format!("Rétabli : {}", label.trim_start_matches("Annulation : ")), NoticeAct::Undo(entry));
                    }
                    _ => {}
                }
                self.refresh_library();
            }
            _ => {}
        }
    }

    // -------------------------------------------------------------- library

    pub fn run(&mut self, purpose: Purpose, request: Request) {
        self.catalog.ask(Ask::Run { purpose, request });
    }

    /// Photos, collections and values of the filters. When marks follow each other, once
    /// after the last one.
    pub fn refresh_library(&mut self) {
        if self.marking > 0 {
            return;
        }
        self.run(Purpose::Library, self.library.request());
        self.run(Purpose::Collections, Request::Collections);
        self.run(Purpose::Facets, Request::Facets);
        if let Some(r) = self.library.import_request() {
            self.run(Purpose::Import, r);
        }
    }

    /// Only the photos: other filters or another order.
    pub fn list_library(&mut self) {
        self.run(Purpose::Library, self.library.request());
    }

    /// Changes flags, rating, colour or tags. Shown at once, recorded by the catalogue.
    pub fn mark(&mut self, ids: Vec<Id>, m: Mark) {
        if ids.is_empty() || m == Mark::default() {
            return;
        }
        let gone = self.library.mark(&ids, &m);
        // One photo that stays in view shows the change by itself.
        let text = match (gone, ids.len()) {
            (0, 1) => String::new(),
            (0, n) => m.describe(n),
            (g, n) if m.flag == Some(Flag::Rejected) && g == n => format!("{} et masquée{}", m.describe(n), if n > 1 { "s" } else { "" }),
            (g, n) => format!("{}, dont {g} masquée{} par les filtres", m.describe(n), if g > 1 { "s" } else { "" }),
        };
        self.notices.retain(|n| n.act.is_none());
        self.marking += 1;
        self.run(Purpose::Arrange(text), m.request(ids));
    }

    /// What the keys and the panel act on.
    pub fn marked(&self) -> Vec<Id> {
        self.library.photos.iter().map(|p| p.id).filter(|p| self.library.selected.contains(p)).collect()
    }

    // -------------------------------------------------------------- collections

    fn node_name(&self, id: Id) -> String {
        self.library.nodes.iter().find(|n| n.id == id).map(|n| n.name.clone()).unwrap_or_default()
    }

    fn arranged(&mut self, text: String, request: &Request, c: &Changed) {
        let n = c.photos.len();
        let s = if n > 1 { "s" } else { "" };
        let text = match request {
            Request::AddToCollection { collection, .. } if n > 0 => format!("{n} photo{s} ajoutée{s} à « {} »", self.node_name(*collection)),
            Request::AddToCollection { collection, .. } => return self.notice(format!("Déjà dans « {} »", self.node_name(*collection))),
            Request::RemoveFromCollection { collection, .. } => format!("{n} photo{s} retirée{s} de « {} »", self.node_name(*collection)),
            Request::SetEdits { .. } if n > 0 => format!("Réglages collés sur {n} photo{s}"),
            Request::SetEdits { .. } if c.failed.is_empty() => return self.notice("Ces photos ont déjà ces réglages."),
            _ => text,
        };
        if let Some(entry) = c.entry {
            self.library.history.push(entry);
            if let Request::Mark { photos: Target::Photos(ids), .. } = request
                && let [one] = ids[..]
            {
                self.library.history.flagged.insert(entry, one);
            }
            if text.is_empty() {
                return;
            }
            self.report(text, NoticeAct::Undo(entry));
        }
    }

    pub fn undo_arrangement(&mut self, entry: Id) {
        self.notices.retain(|n| n.act.is_none());
        self.run(Purpose::Undo, Request::Undo { entry: Some(entry), confirm: false });
    }

    pub fn redo_arrangement(&mut self, by: Id, entry: Id) {
        self.notices.retain(|n| n.act.is_none());
        self.run(Purpose::Redo(entry), Request::Undo { entry: Some(by), confirm: false });
    }

    /// Lets the user type a name in the list.
    pub fn name_node(&mut self, what: Naming) {
        let text = match what {
            Naming::Rename(id) => {
                self.prefs.open_groups.extend(ancestors(&self.library.nodes, id));
                self.node_name(id)
            }
            Naming::New { parent, .. } => {
                if let Some(p) = parent {
                    self.prefs.open_groups.insert(p);
                    self.prefs.open_groups.extend(ancestors(&self.library.nodes, p));
                }
                String::new()
            }
        };
        self.library.tree.name(what, text);
    }

    pub fn submit_name(&mut self) {
        let Some(d) = self.library.tree.draft.take() else { return };
        let name = d.text.trim().to_owned();
        let (text, request) = match d.what {
            Naming::Rename(node) if self.node_name(node) == name => return,
            Naming::Rename(node) => (format!("Renommé en « {name} »"), Request::RenameNode { node, name }),
            Naming::New { kind: NodeKind::Group, parent } => (format!("Groupe « {name} » créé"), Request::CreateGroup { name, parent }),
            Naming::New { kind: NodeKind::Collection, parent } => {
                (format!("Collection « {name} » créée"), Request::CreateCollection { name, parent, photos: None })
            }
        };
        self.run(Purpose::Arrange(text), request);
    }

    pub fn move_node(&mut self, node: Id, spot: Spot) {
        let nodes = &self.library.nodes;
        let Some(n) = nodes.iter().find(|n| n.id == node) else { return };
        if spot.is_current(nodes, node) {
            return;
        }
        let text = match spot.parent {
            p if p == n.parent => format!("« {} » déplacé", n.name),
            Some(p) => format!("« {} » déplacé dans « {} »", n.name, self.node_name(p)),
            None => format!("« {} » déplacé dans la liste principale", n.name),
        };
        self.prefs.open_groups.extend(spot.parent);
        let to = Some(spot.parent.map_or(Destination::Top, Destination::Group));
        self.run(Purpose::Arrange(text), Request::MoveNode { node, to, before: spot.before });
    }

    pub fn delete_node(&mut self, node: Id) {
        let Some(n) = self.library.nodes.iter().find(|n| n.id == node) else { return };
        let text = match n.kind {
            NodeKind::Group => format!("Groupe « {} » supprimé", n.name),
            NodeKind::Collection => format!("Collection « {} » supprimée", n.name),
        };
        self.run(Purpose::Arrange(text), Request::DeleteNode { node, confirm: false });
    }

    pub fn add_to_collection(&mut self, collection: Id, photos: Vec<Id>) {
        self.run(Purpose::Arrange(String::new()), Request::AddToCollection { collection, photos: photos.into() });
    }

    pub fn remove_from_collection(&mut self, collection: Id, photos: Vec<Id>) {
        self.run(Purpose::Arrange(String::new()), Request::RemoveFromCollection { collection, photos: photos.into() });
    }

    /// Opens the photos of a collection or a group, without leaving the place shown.
    pub fn edit_node(&mut self, node: Id) {
        let title = path(&self.library.nodes, node);
        self.run(Purpose::Edit { title, start: None }, self.library.request_for(Place::Node(node)));
    }

    /// Marks of a photo just edited.
    fn look_after_library(&mut self) {
        self.run(Purpose::Library, self.library.request());
    }

    /// Reads or writes a file per photo: done apart, while the user goes on.
    pub fn change_storage(&mut self, to: Storage) {
        self.commit();
        let t = task::library(STORAGE_TASK, self.dirs.catalog.clone(), Request::ChangeStorage { to }, &self.out);
        self.tasks.push(t);
    }

    pub fn changing_storage(&self) -> bool {
        self.tasks.iter().any(|t| t.title == STORAGE_TASK)
    }

    pub fn go(&mut self, place: Place) {
        self.library.go(place);
        self.refresh_library();
    }

    /// Opens photos of the library, `start` first.
    pub fn edit(&mut self, title: String, photos: Vec<Photo>, start: Option<Id>) {
        let at = start.and_then(|s| photos.iter().position(|p| p.id == s)).unwrap_or(0);
        self.commit();
        self.film = Film { title, photos, at, reveal: true };
        self.tab = Tab::Edition;
        self.show_photo(at);
    }

    fn update_film(&mut self, photos: Vec<Photo>) {
        let by_id: HashMap<Id, Photo> = photos.into_iter().map(|p| (p.id, p)).collect();
        // Photos that left the library stay until the user leaves the filmstrip.
        for p in &mut self.film.photos {
            if let Some(n) = by_id.get(&p.id) {
                *p = n.clone();
            }
        }
        if let Some(p) = &mut self.editor.photo
            && let Some(n) = by_id.get(&p.id)
        {
            *p = n.clone();
        }
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        let (folders, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_dir());
        if !files.is_empty() {
            self.catalog.ask(Ask::Open { paths: files });
        }
        if !folders.is_empty() {
            self.ask_import(folders);
        }
    }

    /// Opens the import window, or adds to what it already shows.
    pub fn ask_import(&mut self, sources: Vec<PathBuf>) {
        for d in &mut self.dialogs {
            if let Dialog::Import(form) = d {
                return form.add(sources);
            }
        }
        let p = &self.prefs;
        let mut form = import::Form::new(p.import_mode == ImportMode::Copy, p.copy_to.clone(), p.skip_duplicates);
        form.add(sources);
        self.dialog(Dialog::Import(form));
    }

    pub fn importing(&self) -> bool {
        self.tasks.iter().any(|t| t.title == IMPORT_TASK)
    }

    pub fn import(&mut self, r: ImportRequest) {
        let t = task::library(IMPORT_TASK, self.dirs.catalog.clone(), Request::Import(r), &self.out);
        self.tasks.push(t);
    }

    pub fn pick(&mut self, purpose: files::Purpose, frame: Option<&eframe::Frame>) {
        let start = match &purpose {
            files::Purpose::ExportFolder => self.prefs.export.dir.clone(),
            files::Purpose::CopyFolder => self.prefs.copy_to.clone(),
            files::Purpose::Locate(_) => {
                self.film.current().and_then(|p| Some(PathBuf::from(&p.path).parent()?.to_owned()))
            }
            _ => None,
        };
        self.files.pick(purpose, start, frame, &self.out);
    }

    fn picked(&mut self, purpose: files::Purpose, paths: Vec<PathBuf>) {
        let Some(first) = paths.first().cloned() else { return };
        match purpose {
            files::Purpose::ImportPhotos | files::Purpose::ImportFolder => self.ask_import(paths),
            files::Purpose::CopyFolder => {
                for d in &mut self.dialogs {
                    if let Dialog::Import(form) = d {
                        (form.to, form.copy) = (Some(first.clone()), true);
                    }
                }
                self.prefs.copy_to = Some(first);
            }
            files::Purpose::ExportFolder => {
                self.prefs.export.dir = Some(first.clone());
                for d in &mut self.dialogs {
                    if let Dialog::Export { choice, .. } = d {
                        choice.dir = Some(first.clone());
                    }
                }
            }
            files::Purpose::AssistantFolder => self.allow(|a| a.export_folder = Some(first)),
            files::Purpose::BackupFolder => self.set_second_folder(Some(first)),
            files::Purpose::ImportPresets => {
                let mut sections = vec![];
                for p in &paths {
                    match self.presets.import(p) {
                        Ok((name, w)) if w.is_empty() => sections.push((format!("« {name} » est importé."), vec![])),
                        Ok((name, w)) => sections.push((format!("« {name} » est importé, sauf :"), w)),
                        Err(e) => sections.push((format!("{} n’a pas pu être importé.", p.display()), vec![format!("{e:#}")])),
                    }
                }
                self.report_presets();
                self.dialog(Dialog::Report { title: "Import de presets Lightroom".into(), sections });
            }
            files::Purpose::Locate(photo) => {
                self.run(Purpose::Relinked(photo), Request::RelinkPhoto { photo, path: first, accept_different: false });
            }
            files::Purpose::LocateFolder => {
                let r = Request::Relink { folder: first };
                self.tasks.push(task::library("Recherche des photos manquantes", self.dirs.catalog.clone(), r, &self.out));
            }
        }
    }

    // -------------------------------------------------------------- edition

    pub fn show_photo(&mut self, at: usize) {
        self.commit();
        let direction = if at < self.film.at { -1 } else { 1 };
        self.film.at = at.min(self.film.photos.len().saturating_sub(1));
        self.film.reveal = true;
        self.render.forget();
        let photo = self.film.current().cloned();
        self.own_change = false;
        self.editor.open(photo.clone(), self.prefs.look);
        let Some(p) = photo else { return };
        let wanted = |p: &Photo| Wanted { photo: p.id, path: p.path.clone().into() };
        let next = self.film.at.checked_add_signed(direction).and_then(|i| self.film.photos.get(i));
        self.loader.load(wanted(&p), next.map(wanted));
        self.look_at_settings(true);
    }

    pub fn step_photo(&mut self, by: isize) {
        if let Some(i) = self.film.at.checked_add_signed(by).filter(|&i| i < self.film.photos.len()) {
            self.show_photo(i);
        }
    }

    fn look_at_settings(&mut self, first: bool) {
        if let Some(p) = &self.editor.photo {
            let (photo, path) = (p.id, p.path.clone().into());
            self.catalog.ask(Ask::Settings { photo, path, look: self.prefs.look, stamp: self.saves, first });
        }
    }

    fn settings(&mut self, photo: Id, stamp: u64, result: Result<Settings, Error>) {
        if !self.is_open(photo) {
            return;
        }
        let s = match result {
            Ok(s) => s,
            Err(e) => return self.error(e.message),
        };
        let look = self.prefs.look;
        let zone = self.editor.landmark();
        let Some(session) = &mut self.editor.session else {
            // Settings that could not be saved earlier are still there.
            let step = self.unsaved.get(&photo).cloned().unwrap_or(s.step);
            self.editor.automatic = s.automatic;
            self.editor.session = Some(Session::new(photo, step.clone()));
            if !self.editor.failure.as_ref().is_some_and(|f| f.missing) {
                s.warnings.into_iter().filter(|w| !w.contains("introuvable")).for_each(|w| self.error(w));
            }
            if let Some((external, digest)) = s.external
                && self.prefs.settled.get(&self.settled_key()) != Some(&digest)
            {
                let ours = Box::new(step.edit);
                self.dialog(Dialog::External { photo, digest, ours, theirs: Box::new(external.edit), warnings: external.warnings });
            }
            return self.photo_ready();
        };
        if stamp != self.saves || self.saving.contains_key(&photo) {
            // Read before the last save: look again, once it is done.
            return if self.saving.is_empty() { self.look_at_settings(false) };
        }
        let own = std::mem::take(&mut self.own_change);
        if self.unsaved.contains_key(&photo) {
            return; // the user is being asked which settings to keep
        }
        if session.pending() || *session.recorded() == s.step {
            // A change in progress: if the settings differ, saving it will tell.
            return;
        }
        session.adopt(s.step.clone());
        self.editor.follow(zone);
        self.editor.automatic = s.automatic;
        self.catalog.ask(Ask::Known { photo, step: s.step.clone() });
        if let Some(src) = &self.editor.src
            && s.step.edit != starting(look)
        {
            self.render.thumbnail(photo, src.clone(), s.step.edit);
        }
        if own {
            return;
        }
        self.notice(keys("Réglages modifiés par un autre programme. Ctrl+Z revient aux vôtres."));
    }

    fn settled_key(&self) -> String {
        self.editor.photo.as_ref().map(|p| p.path.clone()).unwrap_or_default()
    }

    /// Remembers that the user chose between two sets of settings of a DNG.
    pub fn settle(&mut self, digest: String) {
        let key = self.settled_key();
        self.prefs.settled.insert(key, digest);
    }

    /// Both the image and its settings are there: brings its thumbnail up to date.
    fn photo_ready(&mut self) {
        let e = &self.editor;
        if let (Some(p), Some(src), Some(s)) = (&e.photo, &e.src, &e.session)
            && s.recorded().saved
            && s.recorded().edit != Edit::default()
        {
            self.render.thumbnail(p.id, src.clone(), s.recorded().edit.clone());
        }
    }

    fn rendered(&mut self, ctx: &Context, p: Picture) {
        if !self.is_open(p.photo) {
            return;
        }
        match p.content {
            Content::Histogram(h) => self.histogram(p.stamp, h),
            Content::Image(shown) => {
                self.editor.learn(&p.view, p.took);
                if let Some(part) = self.editor.track(p.kind).accept(p.stamp, &p.view)
                    && let Some(texture) = upload(ctx, self.state.as_ref(), shown)
                {
                    self.editor.track(p.kind).layer = Some(super::editor::Layer { texture, part });
                }
            }
        }
    }

    fn histogram(&mut self, stamp: u64, h: Histogram) {
        self.editor.accept_histogram(stamp, h);
    }

    /// Records the change in progress, without waiting for the end of the gesture.
    pub fn commit(&mut self) {
        let step = self.editor.session.as_mut().and_then(|s| s.commit());
        self.save(step, false);
    }

    pub fn save(&mut self, step: Option<Step>, force: bool) {
        if let (Some(step), Some(s)) = (step, &self.editor.session) {
            self.save_photo(s.photo, step, force);
        }
    }

    pub fn save_photo(&mut self, photo: Id, step: Step, force: bool) {
        *self.saving.entry(photo).or_default() += 1;
        self.saves += 1;
        self.unsaved.remove(&photo);
        self.catalog.ask(Ask::Save { photo, step, force, look: self.prefs.look });
    }

    /// Takes the settings another program recorded.
    pub fn take_theirs(&mut self, photo: Id, step: Step) {
        self.unsaved.remove(&photo);
        self.catalog.ask(Ask::Known { photo, step: step.clone() });
        let zone = self.editor.landmark();
        if self.is_open(photo)
            && let Some(s) = &mut self.editor.session
        {
            s.adopt(step);
            self.editor.follow(zone);
        }
    }

    pub fn retry_saves(&mut self) {
        for (photo, step) in std::mem::take(&mut self.unsaved) {
            self.save_photo(photo, step, false);
        }
    }

    /// Changes the settings as one entry of the history.
    pub fn change(&mut self, f: impl FnOnce(&mut Edit)) {
        self.commit();
        let zone = self.editor.landmark();
        if let Some(s) = &mut self.editor.session {
            f(&mut s.edit);
        }
        self.commit();
        self.editor.follow(zone);
    }

    pub fn undo(&mut self) {
        let zone = self.editor.landmark();
        let step = self.editor.session.as_mut().and_then(|s| s.undo());
        self.save(step, false);
        self.editor.follow(zone);
    }

    pub fn redo(&mut self) {
        let zone = self.editor.landmark();
        let step = self.editor.session.as_mut().and_then(|s| s.redo());
        self.save(step, false);
        self.editor.follow(zone);
    }

    pub fn reset(&mut self) {
        let start = self.editor.start();
        let step = self.editor.session.as_mut().and_then(|s| s.reset(start));
        self.save(step, false);
        self.editor.tidy();
        // The crop tool, if open, starts again from the new framing.
        if self.editor.tool == Tool::Crop {
            self.editor.set_tool(Tool::Crop);
        }
    }

    pub fn reset_section(&mut self, section: Section) {
        let start = self.editor.start();
        self.change(|e| section.copy(&start, e));
    }

    /// Settings of a mask on one tab, or all of them; its shape stays.
    pub fn reset_mask(&mut self, i: usize, pages: &[Page]) {
        self.change(|e| pages.iter().for_each(|p| p.reset_mask(&mut e.masks[i])));
    }

    /// Back to the frame of the camera.
    pub fn reset_crop(&mut self) {
        self.commit();
        let e = &mut self.editor;
        if let (Some(s), Some(t)) = (&mut e.session, &mut e.crop) {
            t.reset(&mut s.edit.geometry);
        }
        self.commit();
    }

    pub fn delete_mask(&mut self, i: usize) {
        let e = &mut self.editor;
        (e.tool, e.grip, e.renaming) = (Tool::None, None, None);
        self.change(|e| drop(e.masks.remove(i)));
    }

    pub fn copy(&mut self, ctx: &Context) {
        if let Some(s) = &self.editor.session {
            self.clipboard = Some(s.edit.clone());
            // Pasting is only signalled if the clipboard of the system holds something.
            ctx.copy_text("Réglages Chambre noire".into());
            self.notice("Réglages copiés.");
        }
    }

    pub fn paste(&mut self) {
        match (&self.clipboard, self.editor.ready()) {
            (Some(from), true) => {
                let (from, what) = (from.clone(), self.paste);
                self.change(|e| *e = paste(&from, e, what));
                self.notice("Réglages collés.");
            }
            (None, true) => self.notice("Aucun réglage copié."),
            _ => {}
        }
    }

    /// Copies the settings of the photo chosen in the library.
    pub fn copy_chosen(&mut self, ctx: &Context) {
        match self.marked()[..] {
            [photo] => {
                self.commit();
                ctx.copy_text("Réglages Chambre noire".into());
                self.run(Purpose::Copy, Request::GetEdit { photo });
            }
            [] => {}
            _ => self.notice("Choisissez une seule photo dont copier les réglages."),
        }
    }

    /// Pastes on all the photos chosen in the library, as one change.
    pub fn paste_chosen(&mut self) {
        let photos: Vec<_> = self.library.chosen().into_iter().filter(|p| self.library.selected.contains(&p.id)).map(|p| (p.id, p.path.into())).collect();
        match self.clipboard.clone() {
            None => self.notice("Aucun réglage copié."),
            Some(_) if photos.is_empty() => self.notice("Choisissez d’abord les photos où coller les réglages."),
            Some(from) => self.paste_batch(Batch { photos, from, what: self.paste }),
        }
    }

    fn paste_batch(&mut self, batch: Batch) {
        let areas = batch.areas();
        if self.pasting || (!areas.is_empty() && self.detection.busy()) {
            return self.notice("Un collage ou une recherche est déjà en cours.");
        }
        let (engine, models) = (self.detection.engine, self.models());
        if let Some(&area) = areas.iter().find(|&&a| !(engine.installed)(&models, a)) {
            return self.dialog(Dialog::Model { area, goal: Goal::Paste(batch) });
        }
        self.commit();
        self.pasting = true;
        if areas.is_empty() {
            return self.catalog.ask(Ask::Paste { batch, found: vec![], look: self.prefs.look });
        }
        self.tasks.push(task::find_areas(self.dirs.catalog.clone(), engine, models, batch, self.prefs.look, &self.out));
    }

    fn areas_found(&mut self, ready: Option<(Batch, Vec<task::Found>)>, failed: Vec<String>) {
        if let Some(first) = failed.first() {
            let n = failed.len();
            self.error(format!("Masque automatique non calculé sur {n} photo{} ({first}).", if n > 1 { "s" } else { "" }));
        }
        match ready {
            Some((batch, found)) => self.catalog.ask(Ask::Paste { batch, found, look: self.prefs.look }),
            None => {
                self.pasting = false;
                self.notice("Collage annulé : aucune photo n’a été changée.");
            }
        }
    }

    /// The library changed the settings of photos: one of them may be open.
    fn follow_library(&mut self) {
        self.gallery.refresh_all();
        self.own_change = self.editor.photo.is_some();
        self.look_at_settings(false);
    }

    pub fn apply_preset(&mut self, p: &Preset) {
        self.editor.hovered = None;
        self.change(|e| *e = p.apply(e));
    }

    pub fn add_mask(&mut self, shape: Shape) {
        if let (Some(subtract), Some(i)) = (self.editor.extending, self.editor.zone()) {
            return self.extend_mask(i, Part { shape, subtract });
        }
        let base = shape.name();
        self.change(|e| {
            let name = free_name(&e.masks, base);
            e.masks.push(Mask::new(name, shape));
        });
        if let Some(last) = self.editor.session.as_ref().and_then(|s| s.edit.masks.len().checked_sub(1)) {
            self.editor.select_mask(last);
            self.editor.adding = false;
        }
    }

    fn extend_mask(&mut self, i: usize, part: Part) {
        self.change(|e| {
            if let Some(m) = e.masks.get_mut(i) {
                m.parts.push(part);
            }
        });
        self.editor.select_mask(i);
        self.editor.part = usize::MAX; // the last one
        self.editor.tidy();
        // The brush does what was asked for: its strokes make the shape, added or taken away.
        self.editor.brush.erase = false;
    }

    /// Removes a shape of a mask, or the whole mask with its last one.
    pub fn delete_shape(&mut self, i: usize, shape: usize) {
        let mut left = true;
        self.change(|e| left = e.masks[i].remove_shape(shape));
        if !left {
            return self.delete_mask(i);
        }
        let e = &mut self.editor;
        e.grip = None;
        e.part = if e.part >= shape { e.part.saturating_sub(1) } else { e.part };
        e.tidy();
    }

    // -------------------------------------------------------------- subject and sky

    /// Adds the area as a mask, or to the selected one; looks for it first if needed.
    pub fn add_area(&mut self, area: Area) {
        let e = &self.editor;
        let masks = e.session.as_ref().map(|s| &s.edit.masks);
        let place = match (e.extending, e.zone().and_then(|i| masks?.get(i))) {
            (Some(subtract), Some(m)) => Goal::Extend { mask: m.name.clone(), subtract },
            _ => Goal::New,
        };
        self.look_for(area, place);
    }

    /// Asks for the area of masks that wait for it, e.g. pasted from another photo.
    pub fn look_for(&mut self, area: Area, goal: Goal) {
        if !self.editor.ready() || self.detection.busy() {
            return;
        }
        let Some(photo) = self.editor.photo.as_ref().map(|p| p.id) else { return };
        self.detection.stage = Detecting::Idle;
        if let Some(c) = self.editor.known(area) {
            return self.place_area(area, goal, c);
        }
        if !(self.detection.engine.installed)(&self.models(), area) {
            return self.dialog(Dialog::Model { area, goal });
        }
        self.search(photo, area, goal);
    }

    /// Kept with the library: too large for the preferences, which may follow the user around.
    fn models(&self) -> PathBuf {
        self.dirs.catalog.join("modeles")
    }

    fn search(&mut self, photo: Id, area: Area, goal: Goal) {
        let (Some(src), Some(s)) = (&self.editor.src, &self.editor.session) else { return };
        let (d, folder) = (&mut self.detection, self.dirs.catalog.join("modeles"));
        d.id += 1;
        d.stage = Detecting::Searching(area);
        d.wanted = Some((photo, area, goal, s.edit.lens));
        detect::find(d.engine, folder, detect::Search { photo, src: src.clone(), edit: s.edit.clone(), area }, d.id, &self.out);
    }

    pub fn download_model(&mut self, area: Area, goal: Goal) {
        let open = self.editor.photo.as_ref().map(|p| p.id).zip(self.editor.session.as_ref().map(|s| s.edit.lens));
        let folder = self.models();
        let d = &mut self.detection;
        (d.wanted, d.batch) = match (goal, open) {
            (Goal::Paste(b), _) => (None, Some(b)),
            (goal, Some((photo, lens))) => (Some((photo, area, goal, lens)), None),
            _ => return,
        };
        d.id += 1;
        d.cancel = Arc::default();
        d.stage = Detecting::Downloading { area, done: 0 };
        detect::download(d.engine, folder, area, d.id, d.cancel.clone(), &self.out);
    }

    /// Stops the download, or forgets the answer to come.
    pub fn cancel_detection(&mut self) {
        let d = &mut self.detection;
        d.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        d.id += 1;
        (d.stage, d.wanted, d.batch) = (Detecting::Idle, None, None);
    }

    fn detected(&mut self, n: detect::News) {
        let d = &mut self.detection;
        match n {
            detect::News::Progress { id, done } if id == d.id => {
                if let Detecting::Downloading { done: d, .. } = &mut d.stage {
                    *d = done;
                }
            }
            detect::News::Downloaded { id, result } if id == d.id => {
                let wanted = d.wanted.take();
                d.stage = Detecting::Idle;
                if let Some(b) = d.batch.take() {
                    return match result {
                        Ok(()) => self.paste_batch(b), // may need the other model too
                        Err(f) => self.error(format!("Réglages non collés. {}", f.message)),
                    };
                }
                match result {
                    // Another photo may be open by now: the model is there for the next time.
                    Ok(()) => {
                        if let Some((photo, area, goal, _)) = wanted.filter(|w| self.is_open(w.0) && self.editor.ready()) {
                            self.search(photo, area, goal);
                        }
                    }
                    Err(f) => d.stage = Detecting::Failed(f.message),
                }
            }
            detect::News::Found { id, photo, area, result } if id == d.id => {
                let wanted = d.wanted.take();
                d.stage = Detecting::Idle;
                let Some((_, _, goal, lens)) = wanted.filter(|_| self.is_open(photo)) else { return };
                match result {
                    Ok(c) => {
                        self.editor.found.retain(|f| f.0 != area);
                        self.editor.found.push((area, lens, c.clone()));
                        self.place_area(area, goal, c);
                    }
                    Err(e) => {
                        self.detection.gave_up = Some(photo);
                        self.detection.stage = Detecting::Failed(format!("La détection a échoué ({e})."));
                    }
                }
            }
            _ => {}
        }
    }

    fn place_area(&mut self, area: Area, goal: Goal, coverage: Coverage) {
        let nothing = coverage.pixels().is_none_or(|p| p.px.iter().all(|&v| v < 64));
        if nothing && goal != Goal::Fill {
            self.editor.adding = false;
            return self.notice(match area {
                Area::Subject => "Aucun sujet ne se détache sur cette photo.",
                Area::Sky => "Aucun ciel trouvé sur cette photo.",
            });
        }
        let shape = Shape::Auto { target: area, coverage: coverage.clone() };
        match goal {
            Goal::Fill => {
                self.commit();
                let step = self.editor.session.as_mut().and_then(|s| s.fill(area, &coverage));
                self.save(step, false);
            }
            Goal::New => {
                self.editor.extending = None;
                self.add_mask(shape);
            }
            Goal::Paste(_) => {}
            Goal::Extend { mask, subtract } => {
                let masks = self.editor.session.as_ref().map(|s| &s.edit.masks);
                if let Some(i) = masks.and_then(|m| m.iter().position(|m| m.name == mask)) {
                    self.extend_mask(i, Part { shape, subtract });
                }
            }
        }
    }

    /// Masks that came from another photo find their area here, if the model is there.
    fn fill_areas(&mut self) {
        let e = &self.editor;
        let (Some(photo), Some(s)) = (e.photo.as_ref().map(|p| p.id), &e.session) else { return };
        if !e.ready() || self.detection.busy() || self.detection.gave_up == Some(photo) {
            return;
        }
        let waiting = s.edit.masks.iter().flat_map(Mask::shapes).filter(|s| s.is_pending());
        let areas: Vec<Area> = waiting.filter_map(|s| if let Shape::Auto { target, .. } = s { Some(*target) } else { None }).collect();
        let folder = self.models();
        if let Some(&a) = areas.iter().find(|&&a| self.editor.known(a).is_some() || (self.detection.engine.installed)(&folder, a)) {
            self.look_for(a, Goal::Fill);
        }
    }

    // -------------------------------------------------------------- export

    pub fn ask_export(&mut self) {
        let photos = match self.tab {
            Tab::Library => self.library.chosen(),
            Tab::Edition => self.film.current().cloned().into_iter().collect(),
        };
        if photos.is_empty() {
            return self.notice("Aucune photo à exporter.");
        }
        let all = if self.tab == Tab::Edition { self.film.photos.clone() } else { vec![] };
        self.dialog(Dialog::Export { photos, all, whole: false, choice: self.prefs.export.clone() });
    }

    pub fn export(&mut self, photos: Vec<Photo>, choice: ExportPrefs) {
        let Some(options) = choice.options() else { return };
        self.prefs.export = choice;
        self.commit();
        self.waiting_export = Some(ExportJob {
            photos: photos.into_iter().map(|p| (p.id, p.path.into())).collect(),
            options,
            choice: self.prefs.renderer.export.clone(),
            look: self.prefs.look,
        });
    }

    pub fn configure_renderer(&mut self) {
        self.notices.retain(|n| !n.retry_engine);
        self.engine.clear();
        self.render.configure(self.prefs.renderer.preview.clone());
    }

    pub fn list_adapters(&mut self) {
        if self.adapters.is_none() {
            self.adapters = Some(vec![]);
            let out = self.out.clone();
            std::thread::spawn(move || {
                let a = crate::renderer::adapters().iter().map(|a| a.to_string()).collect();
                out.send(Event::Adapters(a));
            });
        }
    }

    /// What the preferences show, read once each time they open.
    pub fn safety(&mut self) -> &Safety {
        if self.safety.is_none() {
            let second = Backups::load(&self.dirs.config);
            if let Err(e) = &second {
                self.error(format!("{e:#}"));
            }
            let assistant = Assistant::load(&self.dirs.config);
            if let Err(e) = &assistant {
                self.error(format!("Autorisations de Claude illisibles : tout lui est refusé. {e:#}"));
            }
            let server = std::env::current_exe().unwrap_or_default().with_file_name(format!("chambre-noire-mcp{}", std::env::consts::EXE_SUFFIX));
            let second_folder = second.unwrap_or_default().second_folder;
            self.safety = Some(Safety { second_found: second_folder.as_ref().is_some_and(|f| f.is_dir()), backups: backups(&self.dirs.catalog).len(), second_folder, kept: migrate::kept(&self.dirs.catalog), assistant: assistant.unwrap_or_default(), server_found: server.is_file(), server });
        }
        self.safety.as_ref().unwrap()
    }

    /// A backup is made at once, which tells whether the folder can be used.
    pub fn set_second_folder(&mut self, folder: Option<PathBuf>) {
        let real = |p: PathBuf| p.canonicalize().unwrap_or(p);
        if folder.clone().is_some_and(|f| real(f) == real(self.dirs.catalog.join("sauvegardes"))) {
            return self.error("Les sauvegardes sont déjà dans ce dossier : choisissez-en un autre, de préférence sur un autre disque.");
        }
        let some = folder.is_some();
        if let Err(e) = (Backups { second_folder: folder }).save(&self.dirs.config) {
            return self.error(format!("Préférences non enregistrées : {e:#}"));
        }
        self.safety = None;
        if some {
            self.run(Purpose::Command, Request::Backup);
        }
    }

    /// Changes what Claude may do, at once: the MCP server reads it at each call.
    pub fn allow(&mut self, change: impl FnOnce(&mut Assistant)) {
        // Also set from the command line; after a damaged file, nothing is allowed.
        let mut a = Assistant::load(&self.dirs.config).unwrap_or_default();
        change(&mut a);
        if let Err(e) = a.save(&self.dirs.config) {
            self.error(format!("Autorisations de Claude non enregistrées : {e:#}"));
        }
        self.safety = None;
    }

    /// Nothing is under way that would need the catalogue.
    pub fn idle(&self) -> bool {
        self.tasks.is_empty() && self.waiting_export.is_none() && self.all_saved()
    }

    /// Puts an older catalogue back. Everything on screen comes from the current one: the
    /// application starts anew, or closes unless `reopen`.
    pub fn take_back(&mut self, ctx: &Context, source: PathBuf, reopen: bool) {
        let launch = Launch { dirs: self.dirs.clone(), paths: vec![], picker: self.files.picker.take(), update: None };
        let new = App::start(ctx, self.state.clone(), launch, First::TakeBack { source, reopen });
        let mut old = std::mem::replace(self, new);
        std::mem::swap(&mut self.updates, &mut old.updates);
        // Waits for its last backup, which must not freeze the window.
        let App { catalog, .. } = old;
        std::thread::spawn(move || drop(catalog));
    }

    // -------------------------------------------------------------- updates

    /// `asked`: by the user, who then gets an answer in any case.
    pub fn check_updates(&mut self, asked: bool) {
        let u = &mut self.updates;
        let Some(setup) = u.setup.clone().filter(|_| !u.checking) else { return };
        u.memory.asked = now();
        // Unless it is recorded, every start would ask again.
        if u.memory.save(&self.dirs.config).is_ok() || asked {
            u.checking = true;
            update::check(setup, asked, &self.out);
        }
    }

    fn save_update_memory(&mut self) {
        // Only a reminder: nothing is lost without it.
        let _ = self.updates.memory.save(&self.dirs.config);
    }

    fn update_news(&mut self, n: News) {
        match n {
            News::Checked { asked, result } => {
                self.updates.checked(result, asked, now());
                self.save_update_memory();
            }
            News::Progress { id, done, total } if id == self.updates.id => self.updates.stage = UpdateStage::Downloading(done, total),
            News::Staged { id, result } if id == self.updates.id => match result {
                Ok(s) => {
                    self.updates.memory.offer = Some(s.offer.clone());
                    self.updates.staged = Some(s);
                    self.updates.stage = UpdateStage::Ready;
                    // The click asked for it, unless something would be cut short.
                    if self.can_restart() && self.dialogs.is_empty() {
                        self.restart_for_update();
                    }
                }
                Err(e) if e.kind == Kind::Cancelled => self.updates.stage = UpdateStage::Idle,
                Err(e) => self.updates.stage = UpdateStage::Failed(e),
            },
            _ => {}
        }
    }

    /// Only after a click of the user.
    pub fn install_update(&mut self) {
        if self.updates.staged.is_some() {
            return self.restart_for_update();
        }
        let (Some(setup), Some(ProgramPlace::Here(folder))) = (self.updates.setup.clone(), self.updates.place()) else { return };
        if self.updates.is_working() {
            return;
        }
        if let Err(e) = can_replace(&folder, &mut self.updates.window) {
            self.updates.stage = UpdateStage::Failed(e);
            return;
        }
        let u = &mut self.updates;
        u.id += 1;
        u.cancel = Arc::default();
        u.stage = UpdateStage::Downloading(0, 0);
        update::download(setup, folder, u.id, u.cancel.clone(), &self.out);
    }

    /// Also closes a message about it.
    pub fn cancel_update(&mut self) {
        let u = &mut self.updates;
        u.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        u.id += 1;
        (u.stage, u.staged, u.order) = (UpdateStage::Idle, None, None);
    }

    /// `for_good`: this version only shows in the preferences from now on.
    pub fn postpone_update(&mut self, for_good: bool) {
        let m = &mut self.updates.memory;
        match for_good {
            true => m.ignored = m.offer.as_ref().map(|o| o.version),
            false => m.later = true,
        }
        self.save_update_memory();
    }

    /// Nothing would be cut short. What is not saved yet is saved first.
    pub fn can_restart(&self) -> bool {
        self.waiting_export.is_none() && !self.tasks.iter().any(|t| t.title != CHECK_TASK)
    }

    pub fn restart_for_update(&mut self) {
        let to = self.updates.staged.as_ref().map(|s| s.offer.version);
        if let Some(to) = to.filter(|_| self.can_restart()) {
            self.close_with(to, false);
        }
    }

    pub fn go_back(&mut self, p: &Previous) {
        if self.can_restart() {
            self.cancel_update();
            self.close_with(p.version, true);
        }
    }

    /// Saves, closes, and leaves the rest to `main`.
    fn close_with(&mut self, to: crate::update::Version, back: bool) {
        let (Some(setup), Some(ProgramPlace::Here(folder))) = (&self.updates.setup, self.updates.known_place()) else { return };
        let from = setup.current;
        if let Err(e) = can_replace(&folder, &mut self.updates.window) {
            self.updates.stage = UpdateStage::Failed(e);
            return;
        }
        self.commit();
        if !self.unsaved.is_empty() {
            let message = "Des réglages ne sont pas encore enregistrés.".into();
            return self.dialog(Dialog::SaveFailed { message });
        }
        self.updates.order = Some(Order { folder, from, to, back, catalog: self.dirs.catalog.clone() });
        self.updates.stage = UpdateStage::Restarting;
        self.closing = true;
    }

    /// The window stays open after all.
    fn stay(&mut self) {
        self.closing = false;
        if self.updates.order.take().is_some() {
            self.updates.stage = if self.updates.staged.is_some() { UpdateStage::Ready } else { UpdateStage::Idle };
        }
    }

    pub fn recover(&mut self, from: crate::catalog::RecoverFrom) {
        self.status = Status::Opening;
        self.catalog.ask(Ask::Recover(from));
    }

    pub fn replace_other_version(&mut self) {
        self.status = Status::Opening;
        self.catalog.ask(Ask::ReplaceOtherVersion);
    }

    pub fn reopen_catalog(&mut self) {
        self.status = Status::Opening;
        self.catalog.ask(Ask::Retry);
    }

    pub fn exporting(&self) -> bool {
        self.waiting_export.is_some() || self.tasks.iter().any(|t| t.title == "Export")
    }

    /// For tests: answered once the catalogue has done all it was asked so far.
    #[doc(hidden)]
    pub fn flush(&self) -> std::sync::mpsc::Receiver<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.catalog.ask(Ask::Flush(tx));
        rx
    }

    /// Nothing left to save. For tests and before closing.
    pub fn all_saved(&self) -> bool {
        self.saving.is_empty() && !self.pasting && self.unsaved.is_empty() && self.editor.session.as_ref().is_none_or(|s| !s.pending())
    }

    pub fn quit_anyway(&mut self) {
        self.quit_anyway = true;
        self.closing = true;
    }

    // -------------------------------------------------------------- frame

    /// Closes only once everything is saved.
    fn close(&mut self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_anyway {
            self.commit();
            if !self.unsaved.is_empty() && self.saving.is_empty() {
                let message = "Des réglages ne sont pas encore enregistrés.".into();
                self.stay();
                self.dialog(Dialog::SaveFailed { message });
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                return;
            }
            if self.tasks.iter().any(|t| t.title != CHECK_TASK) || self.waiting_export.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.stay();
                self.dialog(Dialog::Quit);
                return;
            }
            if !self.all_saved() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.closing = true;
                return;
            }
            self.hide(ctx);
        } else if self.closing && (self.quit_anyway || self.all_saved()) {
            self.closing = false;
            self.hide(ctx);
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// The backup made on closing must not keep a dead window on screen.
    fn hide(&self, ctx: &Context) {
        if self.storage == Some(Storage::Library) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let typing = std::mem::replace(&mut self.typing, ctx.text_edit_focused());
        if typing && !self.typing && ctx.input(|i| i.key_pressed(Key::Escape)) {
            return;
        }
        if !self.dialogs.is_empty() || !matches!(self.status, Status::Ready) || ctx.text_edit_focused() {
            return;
        }
        let pressed = |s: &KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(s));
        let key = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if pressed(&OPEN) {
            self.ask_import(vec![]);
        }
        if pressed(&EXPORT) {
            self.ask_export();
        }
        if pressed(&PREFERENCES) {
            self.dialog(Dialog::Preferences);
        }
        if key(Key::F1) {
            self.dialog(Dialog::Shortcuts);
        }
        if key(Key::G) {
            if self.tab == Tab::Library {
                self.library.close();
            }
            self.commit();
            self.tab = Tab::Library;
        }
        if key(Key::D) {
            if self.tab == Tab::Library && !self.library.selected.is_empty() {
                return view::library::edit_chosen(self);
            }
            self.tab = Tab::Edition;
        }
        let (copied, pasted) = ctx.input(|i| {
            let any = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
            (any(|e| matches!(e, egui::Event::Copy)), any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))))
        });
        // Arrows belong to the focused control, if any.
        let free = ctx.memory(|m| m.focused().is_none());
        if self.tab == Tab::Library {
            if self.library.large.is_none() && pressed(&KeyboardShortcut::new(Modifiers::COMMAND, Key::A)) {
                self.library.select_all();
            }
            // An open list or menu has its own keys.
            if ctx.any_popup_open() {
                return;
            }
            if self.library.large.is_some() {
                if free && (key(Key::ArrowRight) || key(Key::PageDown)) {
                    self.library.step(1);
                }
                if free && (key(Key::ArrowLeft) || key(Key::PageUp)) {
                    self.library.step(-1);
                }
                if key(Key::Escape) {
                    self.library.close();
                }
            }
            if pressed(&COPY) || copied {
                self.copy_chosen(ctx);
            }
            if pressed(&PASTE) || pasted {
                self.paste_chosen();
            }
            for (k, f) in [(Key::P, Flag::Picked), (Key::X, Flag::Rejected), (Key::U, Flag::None)] {
                if key(k) {
                    self.mark(self.marked(), Mark::flag(f));
                }
            }
            if let Some(n) = digit(ctx).filter(|n| *n <= 5) {
                self.mark(self.marked(), Mark::rating(n));
            }
            if key(Key::F) {
                let on = !(self.show_tree || self.marks_shown(ctx));
                (self.show_tree, self.show_marks, self.narrow_marks) = (on, on, false);
            }
            if free && key(Key::Enter) && !self.library.selected.is_empty() {
                view::library::edit_chosen(self);
            }
            if key(Key::F2)
                && let Some(id) = self.library.node().map(|n| n.id)
            {
                self.name_node(Naming::Rename(id));
            }
            if pressed(&REDO) || pressed(&REDO_TOO) {
                if let Some(&(by, entry)) = self.library.history.undone.last() {
                    self.redo_arrangement(by, entry);
                }
            } else if pressed(&UNDO)
                && let Some(&entry) = self.library.history.done.last()
            {
                self.undo_arrangement(entry);
            }
            return;
        }
        if free && (key(Key::ArrowRight) || key(Key::PageDown)) {
            self.step_photo(1);
        }
        if free && (key(Key::ArrowLeft) || key(Key::PageUp)) {
            self.step_photo(-1);
        }
        if key(Key::F) {
            self.show_panels ^= true;
        }
        if !self.editor.ready() {
            return;
        }
        // The longer shortcut first: the shorter one also matches it.
        if pressed(&REDO) || pressed(&REDO_TOO) {
            self.redo();
        } else if pressed(&UNDO) {
            self.undo();
        }
        if pressed(&RESET) {
            self.reset();
        }
        if pressed(&COPY) || copied {
            self.copy(ctx);
        }
        if pressed(&PASTE) || pasted {
            self.paste();
        }
        for (k, tool) in [(Key::R, Tool::Crop), (Key::M, Tool::Mask), (Key::W, Tool::Eyedropper)] {
            if key(k) {
                self.editor.set_tool(tool);
            }
        }
        let e = &mut self.editor;
        if key(Key::Z)
            && let Some(p) = e.placement
        {
            let at = ctx.input(|i| i.pointer.hover_pos()).filter(|h| p.area.contains(*h)).unwrap_or(p.area.center());
            e.viewport.toggle(&p, at);
        }
        if key(Key::A) && e.tool != Tool::Crop {
            e.compare = if e.compare == Compare::Before { Compare::Off } else { Compare::Before };
        }
        if key(Key::C) && e.tool != Tool::Crop {
            e.compare = if e.compare == Compare::Split { Compare::Off } else { Compare::Split };
        }
        if key(Key::J) {
            e.clipping ^= true;
        }
        if key(Key::O) {
            e.overlay ^= true;
        }
        let mut brush = 1.0;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                // As typed: the brackets need modifiers on many keyboards.
                egui::Event::Text(t) if t == "[" || t == "-" => {
                    brush /= 1.15;
                    false
                }
                egui::Event::Text(t) if t == "]" || t == "+" => {
                    brush *= 1.15;
                    false
                }
                _ => true,
            })
        });
        if brush != 1.0 && e.tool == Tool::Mask {
            e.brush.resize(brush);
        }
        if key(Key::Escape) || (e.tool == Tool::Crop && free && key(Key::Enter)) {
            // Giving up a shape stays on its mask.
            e.tool = if e.extending.is_some() && e.tool.draws() { Tool::Mask } else { Tool::None };
            (e.adding, e.extending) = (false, None);
        }
        if let Some(m) = e.zone().filter(|_| free && (key(Key::Delete) || key(Key::Backspace))) {
            self.delete_mask(m);
        }
        if self.editor.tool.draws() && free && key(Key::Enter) {
            self.place_mask();
        }
    }

    /// The side panel of the library that ranks photos folds by itself on a narrow window.
    pub fn marks_shown(&self, ctx: &Context) -> bool {
        if ctx.content_rect().width() >= 1100.0 { self.show_marks } else { self.narrow_marks }
    }

    pub fn toggle_marks(&mut self, ctx: &Context) {
        let shown = if ctx.content_rect().width() >= 1100.0 { &mut self.show_marks } else { &mut self.narrow_marks };
        *shown ^= true;
    }

    /// Asks for the images of the large view, or drops them.
    fn show_large(&mut self) {
        let around = if self.tab == Tab::Library { self.library.around() } else { vec![] };
        let photos = around.iter().map(|p| (p.id, PathBuf::from(&p.path))).collect();
        if let Some((wanted, ids)) = self.shelf.want(photos, self.library.pixels, self.prefs.look) {
            self.large.want(wanted, ids);
        }
    }

    /// New mask in the middle of what is visible.
    pub fn place_mask(&mut self) {
        let e = &self.editor;
        let (Some(p), Some(image), Some(edit)) = (e.placement, e.image(), e.displayed()) else { return };
        let center = crate::engine::Frame::new(image, &edit.geometry).to_mask(p.to_image(p.area.center()));
        let shape = if e.tool == Tool::NewLinear { mask::default_linear(center) } else { mask::default_radial(center) };
        self.add_mask(shape);
    }

    pub fn plan(&mut self, ctx: &Context) {
        self.fill_areas();
        if let Some(p) = self.editor.placement {
            let gesture = ctx.input(|i| i.pointer.any_down());
            if let Some(d) = self.editor.plan(&self.render, &p, self.now, gesture) {
                ctx.request_repaint_after(d);
            }
        }
    }
}

/// Digit pressed, wherever the keyboard needs the shift key for them (AZERTY).
fn digit(ctx: &Context) -> Option<u8> {
    const DIGITS: [Key; 10] = [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    let of = |k: Key| DIGITS.iter().position(|d| *d == k).map(|n| n as u8);
    ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } if !modifiers.command && !modifiers.ctrl && !modifiers.alt => {
                of(*key).or(physical_key.and_then(of))
            }
            _ => None,
        })
    })
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        if cfg!(target_os = "macos") {
            self.right_click.translate(&mut input.events);
        }
    }

    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.now = ctx.input(|i| i.time);
        self.receive(ctx);
        let now = self.now;
        self.notices.retain(|n| n.until > now);
        if let Some(n) = self.notices.iter().map(|n| n.until).reduce(f64::min) {
            ctx.request_repaint_after(Duration::from_secs_f64((n - now).max(0.05)));
        }
        if self.saving.is_empty()
            && !self.pasting
            && let Some(job) = self.waiting_export.take()
        {
            self.tasks.push(task::start_export(self.dirs.catalog.clone(), job, &self.out));
        }
        self.updates.observe(matches!(self.status, Status::Ready), matches!(self.status, Status::Failed(_)));
        if self.updates.trial.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.close(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        // A click starts another gesture than the keys pressed just before.
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.commit();
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect());
        if !dropped.is_empty() && matches!(self.status, Status::Ready) {
            self.ask_import(dropped);
        }
        view::top::show(self, ui, frame);
        if matches!(self.status, Status::Ready) {
            self.updates.drawn();
        }

        // The gesture of this frame is complete: records it if it is over.
        let down = ctx.input(|i| i.pointer.any_down());
        let step = self.editor.session.as_mut().and_then(|s| s.observe(self.now, down));
        self.save(step, false);
        if self.editor.session.as_ref().is_some_and(|s| s.pending()) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.plan(&ctx);
        self.show_large();
        if let Some(ids) = self.gallery.end_frame() {
            self.thumbs.want(ids);
        }
        if self.prefs != self.saved_prefs && !down {
            if let Err(e) = self.prefs.save(&self.dirs.config) {
                self.error(format!("Préférences non enregistrées : {e:#}"));
            }
            if self.prefs.look != self.saved_prefs.look {
                self.shelf.check();
            }
            self.saved_prefs = self.prefs.clone();
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::VIEWER.to_normalized_gamma_f32()
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn on_exit(&mut self) {
        self.commit(); // the thread of the catalogue finishes its saves before it stops
        self.tasks.iter().for_each(Task::cancel);
        self.updates.leave();
    }
}
