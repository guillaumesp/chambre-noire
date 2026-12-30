//! Finding the subject or the sky, and the download of what it needs, away from the interface.
use super::{Event, Out};
use crate::core::Id;
use crate::coverage::Coverage;
use crate::detect;
use crate::params::{Area, Edit};
use crate::raw::Source;
use crate::update::Failure;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub enum News {
    Progress { id: u64, done: u64 },
    Downloaded { id: u64, result: Result<(), Failure> },
    Found { id: u64, photo: Id, area: Area, result: Result<Coverage, String> },
}

/// What does the work; replaced in tests, which have no model.
#[derive(Clone, Copy)]
pub struct Engine {
    pub installed: fn(&Path, Area) -> bool,
    pub download: fn(&Path, Area, &mut dyn FnMut(u64) -> bool) -> Result<(), Failure>,
    pub find: fn(&Path, &Source, &Edit, Area) -> anyhow::Result<Coverage>,
}

impl Default for Engine {
    fn default() -> Self {
        Engine {
            installed: |folder, area| detect::model(area).is_installed(folder),
            download: |folder, area, on| detect::model(area).download(folder, on),
            find: detect::find,
        }
    }
}

pub fn download(engine: Engine, folder: PathBuf, area: Area, id: u64, cancel: Arc<AtomicBool>, out: &Out) {
    let out = out.clone();
    let _ = std::thread::Builder::new().name("modele".into()).spawn(move || {
        let mut last = None;
        let result = (engine.download)(&folder, area, &mut |done| {
            let step = done / 1_000_000;
            if last != Some(step) {
                last = Some(step);
                out.send(Event::Detection(News::Progress { id, done }));
            }
            !cancel.load(Ordering::Relaxed)
        });
        out.send(Event::Detection(News::Downloaded { id, result }));
    });
}

/// A model is a file from elsewhere: whatever it does, the interface gets an answer.
pub fn guarded<T>(f: impl FnOnce() -> anyhow::Result<T>) -> Result<T, String> {
    let work = std::panic::AssertUnwindSafe(|| f().map_err(|e| format!("{e:#}")));
    std::panic::catch_unwind(work).unwrap_or_else(|_| Err("arrêt inattendu".into()))
}

pub struct Search {
    pub photo: Id,
    pub src: Arc<Source>,
    pub edit: Edit,
    pub area: Area,
}

pub fn find(engine: Engine, folder: PathBuf, s: Search, id: u64, out: &Out) {
    let out = out.clone();
    let _ = std::thread::Builder::new().name("detection".into()).spawn(move || {
        let result = guarded(|| (engine.find)(&folder, &s.src, &s.edit, s.area));
        out.send(Event::Detection(News::Found { id, photo: s.photo, area: s.area, result }));
    });
}
