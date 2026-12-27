//! Thumbnails and measures of the photos, with their own access to the library.
use super::{Event, Out};
use crate::core::{Core, Id, Origin, Request, Response, Target};
use crate::params::Edit;
use crate::raw::Source;
use eframe::egui::{Color32, ColorImage};
use rayon::prelude::*;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct Queue {
    /// With the long side needed, in pixels.
    wanted: Vec<(Id, u32)>,
    store: VecDeque<(Id, Edit, Vec<u8>)>,
    /// Only the latest photo opened is measured.
    measure: Option<(Id, Arc<Source>)>,
    stop: bool,
}

pub struct Thumbs {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Thumbs {
    pub fn start(dir: PathBuf, out: Out) -> Thumbs {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let q = queue.clone();
        std::thread::Builder::new().name("vignettes".into()).spawn(move || run(&q, &dir, &out)).unwrap();
        Thumbs { queue }
    }

    fn change(&self, f: impl FnOnce(&mut Queue)) {
        f(&mut self.queue.0.lock().unwrap());
        self.queue.1.notify_one();
    }

    /// Photos whose thumbnail is missing on screen; replaces the previous list.
    pub fn want(&self, wanted: Vec<(Id, u32)>) {
        self.change(|q| q.wanted = wanted);
    }

    /// Keeps a thumbnail showing the settings `edit`.
    pub fn store(&self, photo: Id, edit: Edit, jpeg: Vec<u8>) {
        self.change(|q| {
            q.store.retain(|s| s.0 != photo);
            q.store.push_back((photo, edit, jpeg));
        });
    }

    pub fn measure(&self, photo: Id, src: Arc<Source>) {
        self.change(|q| q.measure = Some((photo, src)));
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.change(|q| q.stop = true);
    }
}

fn scaled(img: &image::RgbImage, size: u32) -> (u32, u32) {
    let k = size as f32 / img.width().max(img.height()) as f32;
    let side = |n: u32| ((n as f32 * k).round() as u32).max(1);
    (side(img.width()), side(img.height()))
}

fn decode(jpeg: &[u8], size: u32) -> anyhow::Result<ColorImage> {
    let img = image::load_from_memory(jpeg)?.to_rgb8();
    let img = if img.width().max(img.height()) > size {
        let (w, h) = scaled(&img, size);
        image::imageops::thumbnail(&img, w, h)
    } else {
        img
    };
    let px = img.pixels().map(|p| Color32::from_rgb(p.0[0], p.0[1], p.0[2])).collect();
    Ok(ColorImage::new([img.width() as usize, img.height() as usize], px))
}

fn run((queue, wake): &(Mutex<Queue>, Condvar), dir: &Path, out: &Out) {
    enum Job {
        Show(Vec<(Id, u32)>),
        Store(Id, Edit, Vec<u8>),
        Measure(Id, Arc<Source>),
    }
    // Opened with the first job, once the main access created the catalogue.
    let mut core: Option<Core> = None;
    loop {
        let job = {
            let mut q = queue.lock().unwrap();
            loop {
                if q.stop {
                    return;
                }
                if let Some((p, e, j)) = q.store.pop_front() {
                    break Job::Store(p, e, j);
                }
                if !q.wanted.is_empty() {
                    let n = q.wanted.len().min(8);
                    break Job::Show(q.wanted.drain(..n).collect());
                }
                if let Some((p, s)) = q.measure.take() {
                    break Job::Measure(p, s);
                }
                q = wake.wait(q).unwrap();
            }
        };
        if core.is_none() {
            core = Core::open(dir, Origin::Gui).ok();
        }
        let Some(c) = &mut core else { continue };
        match job {
            Job::Store(photo, edit, jpeg) => match c.store_thumbnail(photo, &edit, &jpeg) {
                Ok(true) => out.send(Event::ThumbnailStored(photo)),
                Ok(false) => eprintln!("thumbnail of photo {photo}: the cache is not available"),
                Err(e) => eprintln!("thumbnail of photo {photo}: {e}"),
            },
            // Failures only delay the measures used to learn a style.
            Job::Measure(photo, src) => {
                if let Err(e) = c.record_context(photo, &src) {
                    eprintln!("measures of photo {photo}: {e}");
                }
            }
            Job::Show(ids) => {
                let mut read = |ids: Vec<Id>| match c.execute(Request::Thumbnails { photos: Target::Photos(ids) }) {
                    Ok(Response::Thumbnails { thumbnails }) => Ok(thumbnails),
                    Ok(_) => unreachable!(),
                    Err(e) => Err(e.message),
                };
                let found = read(ids.iter().map(|i| i.0).collect()).unwrap_or_else(|_| {
                    // One by one: a photo that left the library must not hide the others.
                    let mut found = vec![];
                    for &(id, size) in &ids {
                        match read(vec![id]) {
                            Ok(t) => found.extend(t),
                            Err(e) => out.send(Event::Thumbnail { photo: id, result: Err(e), size, outdated: false }),
                        }
                    }
                    found
                });
                found.into_par_iter().for_each(|t| {
                    let size = ids.iter().find(|i| i.0 == t.photo).map_or(512, |i| i.1);
                    let outdated = !t.current && t.jpeg.is_some();
                    let result = match (&t.jpeg, t.error) {
                        (Some(j), _) => decode(j, size).map_err(|e| format!("{e:#}")),
                        (None, e) => Err(e.unwrap_or_default()),
                    };
                    out.send(Event::Thumbnail { photo: t.photo, result, size, outdated });
                });
            }
        }
    }
}
