//! Long tasks followed by a progress bar: import, export, search of missing files.
use super::catalog::current;
use super::detect::{Engine, guarded};
use super::{Event, Out};
use crate::core::{Core, Error, Id, Origin, Progress, Request, Response};
use crate::export::{Options, export};
use crate::coverage::Coverage;
use crate::gui::model::session::Batch;
use crate::params::{Area, LensCorrection, Look};
use crate::raw;
use crate::renderer::{Choice, Renderer};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub struct ExportJob {
    pub photos: Vec<(Id, PathBuf)>,
    pub options: Options,
    pub choice: Choice,
    /// Starting look of the photos never edited.
    pub look: Look,
}

#[derive(Clone, Debug, Default)]
pub struct ExportReport {
    pub written: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
    pub warnings: Vec<(PathBuf, String)>,
    /// Photos left when the user cancelled.
    pub remaining: usize,
    pub engine: String,
    pub took: Duration,
}

/// An area found on a photo, seen through these lens corrections.
pub type Found = (Id, Area, LensCorrection, Coverage);

pub enum Outcome {
    /// Everything is ready to paste. `None`: cancelled. Then the photos where nothing could be searched.
    Areas(Option<(Batch, Vec<Found>)>, Vec<String>),
    Library(Request, Result<Response, Error>),
    Exported(ExportReport),
}

#[derive(Clone)]
pub struct Task {
    pub id: u64,
    pub title: String,
    cancel: Arc<AtomicBool>,
    pub progress: Option<Progress>,
}

impl Task {
    fn new(title: String) -> Task {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Task { id: NEXT.fetch_add(1, Ordering::Relaxed), title, cancel: Arc::default(), progress: None }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn fraction(&self) -> f32 {
        self.progress.as_ref().map_or(0.0, |p| p.done as f32 / p.total.max(1) as f32)
    }
}

fn spawn(title: String, out: &Out, work: impl FnOnce(&Task, &Out) -> Outcome + Send + 'static) -> Task {
    let task = Task::new(title);
    let (t, out) = (task.clone(), out.clone());
    std::thread::Builder::new()
        .name("tache".into())
        .spawn(move || {
            let outcome = work(&t, &out);
            out.send(Event::TaskDone { task: t.id, outcome });
        })
        .unwrap();
    task
}

/// Runs a long command of the library with its own access, so that editing goes on meanwhile.
pub fn library(title: impl Into<String>, dir: PathBuf, request: Request, out: &Out) -> Task {
    spawn(title.into(), out, move |t, out| {
        let mut last: Option<Instant> = None;
        let mut progress = |p: &Progress| {
            if last.is_none_or(|l| l.elapsed() > Duration::from_millis(50)) {
                last = Some(Instant::now());
                out.send(Event::TaskProgress { task: t.id, progress: p.clone() });
            }
            !t.is_cancelled()
        };
        let result = Core::open(&dir, Origin::Gui).and_then(|mut c| c.execute_with(request.clone(), &mut progress));
        Outcome::Library(request, result)
    })
}

/// Finds the areas needed by the masks to paste. Changes nothing.
pub fn find_areas(dir: PathBuf, engine: Engine, models: PathBuf, batch: Batch, look: Look, out: &Out) -> Task {
    spawn("Recherche des masques".into(), out, move |t, out| {
        let (mut found, mut failed) = (vec![], vec![]);
        let mut core = match Core::open(&dir, Origin::Gui) {
            Ok(c) => c,
            Err(e) => return Outcome::Areas(None, vec![e.message]),
        };
        let total = batch.photos.len();
        for (done, (id, path)) in batch.photos.iter().enumerate() {
            out.send(Event::TaskProgress { task: t.id, progress: Progress { done, total, current: path.clone() } });
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let edit = current(&mut core, *id, look).map(|c| batch.on(&c.0.edit));
            let result = edit.map_err(|e| e.message).and_then(|edit| {
                // One photo in memory at a time.
                let src = guarded(|| raw::load(path))?;
                for area in batch.areas() {
                    if t.is_cancelled() {
                        break;
                    }
                    found.push((*id, area, edit.lens, guarded(|| (engine.find)(&models, &src, &edit, area))?));
                }
                Ok(())
            });
            if t.is_cancelled() {
                return Outcome::Areas(None, vec![]);
            }
            failed.extend(result.err().map(|e| format!("{name} : {e}")));
        }
        Outcome::Areas(Some((batch, found)), failed)
    })
}

pub fn start_export(dir: PathBuf, job: ExportJob, out: &Out) -> Task {
    spawn("Export".into(), out, move |t, out| {
        let start = Instant::now();
        let mut report = ExportReport::default();
        let total = job.photos.len();
        let mut core = match Core::open(&dir, Origin::Gui) {
            Ok(c) => c,
            Err(e) => {
                report.failed = job.photos.into_iter().map(|p| (p.1, e.message.clone())).collect();
                return Outcome::Exported(report);
            }
        };
        let mut renderer = Renderer::new(&job.choice);
        report.engine = renderer.adapter().map_or("Processeur".into(), |a| a.to_string());
        let engine = renderer.take_warnings().into_iter().map(|w| (PathBuf::from("Moteur de calcul"), w));
        report.warnings.extend(engine);
        for (done, (id, path)) in job.photos.into_iter().enumerate() {
            out.send(Event::TaskProgress { task: t.id, progress: Progress { done, total, current: path.clone() } });
            if t.is_cancelled() {
                report.remaining = total - done;
                break;
            }
            let written = current(&mut core, id, job.look).map_err(|e| e.message).and_then(|(step, _, mut warnings)| {
                if !path.is_file() {
                    return Err("fichier introuvable".into());
                }
                let (p, w) = export(&path, None, &step.edit, &job.options, &mut renderer).map_err(|e| format!("{e:#}"))?;
                warnings.extend(w);
                Ok((p, warnings))
            });
            match written {
                Ok((p, w)) => {
                    report.written.push(p);
                    report.warnings.extend(w.into_iter().map(|w| (path.clone(), w)));
                }
                Err(e) => report.failed.push((path, e)),
            }
        }
        report.took = start.elapsed();
        Outcome::Exported(report)
    })
}
