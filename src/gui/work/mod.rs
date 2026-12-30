//! Work done away from the interface thread. Each thread reports through [`Event`].
pub mod catalog;
pub mod detect;
pub mod files;
#[cfg(target_os = "macos")]
pub mod quit;
pub mod large;
pub mod load;
pub mod render;
pub mod task;
pub mod thumbs;
pub mod update;

use crate::core::{Error, Id, Photo, Progress, Request, Response};
use crate::params::Edit;
use crate::raw::Source;
use eframe::egui;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use super::model::session::Step;

pub enum Event {
    /// The catalogue is ready; messages to show, in French. `to_library`: see
    /// [`crate::core::Core::moves_to_library`].
    CatalogReady { messages: Vec<String>, to_library: bool },
    /// The catalogue of an older version is being upgraded.
    Upgrading(crate::migrate::Stage),
    /// An older catalogue is back in service, for another program: this one must close.
    TakenBack,
    CatalogFailed(Error),
    /// Another program, or another thread, changed the catalogue.
    ChangedElsewhere,
    /// Answer to [`catalog::Ask::Run`].
    Done { purpose: catalog::Purpose, request: Request, result: Result<Response, Error> },
    /// Photos to open together, in order.
    Photos { purpose: catalog::Purpose, photos: Vec<Photo>, failed: Vec<String> },
    /// `stamp`: see [`catalog::Ask::Settings`].
    Settings { photo: Id, stamp: u64, result: Result<catalog::Settings, Error> },
    Saved { photo: Id },
    /// Settings found after going back to the unedited photo: those held by the DNG.
    Reverted { photo: Id, step: Step },
    /// Another program changed the settings meanwhile: nothing was written.
    SaveConflict { photo: Id, name: String, mine: Step, theirs: Step },
    SaveFailed { photo: Id, mine: Step, message: String },
    Loaded { photo: Id, result: Result<Arc<Source>, load::Failure> },
    Rendered(render::Picture),
    /// The graphics card failed, with the technical details; the CPU took over.
    EngineFailed(String),
    /// Engine in use for the preview, as shown in the preferences.
    Engine(String),
    /// `outdated`: it does not show the settings of the photo.
    Thumbnail { photo: Id, result: Result<egui::ColorImage, String>, size: u32, outdated: bool },
    ThumbnailStored(Id),
    /// See [`large::Want`].
    Large { photo: Id, stamp: u64, long: u32, answer: large::Answer },
    TaskProgress { task: u64, progress: Progress },
    TaskDone { task: u64, outcome: task::Outcome },
    Picked { purpose: files::Purpose, paths: Vec<PathBuf> },
    Adapters(Vec<String>),
    Update(update::News),
    Detection(detect::News),
    /// Message for the user, in French.
    Notice(String),
}

/// Sends events and wakes the interface up.
#[derive(Clone)]
pub struct Out {
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
}

impl Out {
    pub fn new(ctx: egui::Context) -> (Out, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        (Out { tx, ctx }, rx)
    }

    pub fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }
}

/// Settings a photo opens with: its own, or the starting ones chosen in the preferences.
pub fn starting(look: crate::params::Look) -> Edit {
    Edit { look, ..Default::default() }
}
