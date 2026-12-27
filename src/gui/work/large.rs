//! Images of the large view of the library. One thread reads the previews held by the
//! files, another one develops the edited photos, one at a time. When it has nothing better
//! to do, it makes the thumbnails that do not show the settings of their photo.
use super::load::Failure;
use super::render::Remote;
use super::{Event, Out, starting};
use crate::core::{Core, Id, Origin, Request, Response, Target};
use crate::params::{Edit, Look};
use crate::{media, raw};
use eframe::egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub photo: Id,
    pub path: PathBuf,
    /// Long side, in pixels.
    pub long: u32,
    pub look: Look,
    /// Changes when the settings may have changed.
    pub stamp: u64,
    /// Settings shown by the image already there, and its long side.
    pub have: Option<(String, u32)>,
}

impl Want {
    fn same(&self, o: &Want) -> bool {
        (self.photo, self.long, self.stamp, &self.path, self.look) == (o.photo, o.long, o.stamp, &o.path, o.look)
    }
}

pub enum Answer {
    /// `last`: no better image follows. `version` tells the settings shown.
    Image { image: ColorImage, version: String, last: bool },
    /// What the caller has is still right.
    Same,
    Failed(Failure),
}

struct Job {
    want: Want,
    edit: Edit,
    version: String,
    /// The small image does not show these settings yet.
    thumbnail: bool,
}

#[derive(Default)]
struct Queue {
    wanted: Vec<Want>,
    /// Everything on screen or about to be, by priority.
    ids: Vec<Id>,
    develop: Vec<Job>,
    developing: Option<(Want, String)>,
    /// Photos whose thumbnail has other settings: the last one first.
    outdated: Vec<(Id, PathBuf)>,
    /// The next of them.
    small: Option<(Id, PathBuf, Edit)>,
    stop: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

pub struct Large {
    queue: Shared,
}

impl Large {
    pub fn start(dir: PathBuf, render: Remote, out: Out) -> Large {
        let queue = Shared::default();
        let (q, o) = (queue.clone(), out.clone());
        std::thread::Builder::new().name("grandes".into()).spawn(move || read(&q, &dir, &o)).unwrap();
        let q = queue.clone();
        std::thread::Builder::new().name("developpement".into()).spawn(move || develop(&q, &render, &out)).unwrap();
        Large { queue }
    }

    /// Replaces what was asked before. `ids`: all the photos to keep ready, by priority.
    pub fn want(&self, wanted: Vec<Want>, ids: Vec<Id>) {
        let mut q = self.queue.0.lock().unwrap();
        q.develop.retain(|j| ids.contains(&j.want.photo));
        (q.wanted, q.ids) = (wanted, ids);
        self.queue.1.notify_all();
    }
}

/// Thumbnails waiting to be made again; the others are asked for when they are next shown.
const OUTDATED: usize = 200;

impl Large {
    pub fn outdated(&self, photo: Id, path: PathBuf) {
        let mut q = self.queue.0.lock().unwrap();
        q.outdated.retain(|o| o.0 != photo);
        q.outdated.push((photo, path));
        if q.outdated.len() > OUTDATED {
            q.outdated.remove(0);
        }
        self.queue.1.notify_all();
    }
}

impl Drop for Large {
    fn drop(&mut self) {
        self.queue.0.lock().unwrap().stop = true;
        self.queue.1.notify_all();
    }
}

fn wait<T>((queue, wake): &(Mutex<Queue>, Condvar), mut next: impl FnMut(&mut Queue) -> Option<T>) -> Option<T> {
    let mut q = queue.lock().unwrap();
    loop {
        if q.stop {
            return None;
        }
        if let Some(t) = next(&mut q) {
            return Some(t);
        }
        q = wake.wait(q).unwrap();
    }
}

fn failure(path: &Path, e: anyhow::Error) -> Answer {
    Answer::Failed(Failure { missing: !path.is_file(), message: format!("{e:#}") })
}

fn screen(img: image::DynamicImage, long: u32) -> ColorImage {
    let img = if img.width().max(img.height()) > long { img.thumbnail(long, long) } else { img }.to_rgb8();
    let px = img.pixels().map(|p| Color32::from_rgb(p.0[0], p.0[1], p.0[2])).collect();
    ColorImage::new([img.width() as usize, img.height() as usize], px)
}

/// Any preview at least this long is worth showing before a better one.
const FIRST: u32 = 1024;

fn read(shared: &Shared, dir: &Path, out: &Out) {
    enum Next {
        Large(Want),
        Small(Id, PathBuf),
    }
    let mut core: Option<Core> = None;
    // What did not work is not tried again until the settings change.
    let mut tried: HashMap<Id, Edit> = HashMap::new();
    let next = |q: &mut Queue| {
        if !q.wanted.is_empty() {
            return Some(Next::Large(q.wanted.remove(0)));
        }
        let (id, path) = if q.small.is_none() { q.outdated.pop()? } else { return None };
        Some(Next::Small(id, path))
    };
    while let Some(n) = wait(shared, next) {
        let w = match n {
            Next::Large(w) => w,
            Next::Small(id, path) => {
                if core.is_none() {
                    core = Core::open(dir, Origin::Gui).ok();
                }
                let Some(Ok(Response::Edit { edit, .. })) = core.as_mut().map(|c| c.execute(Request::GetEdit { photo: id })) else { continue };
                if tried.get(&id) != Some(&edit) && path.is_file() {
                    tried.insert(id, edit.clone());
                    shared.0.lock().unwrap().small = Some((id, path, edit));
                    shared.1.notify_all();
                }
                continue;
            }
        };
        let send = |answer| out.send(Event::Large { photo: w.photo, stamp: w.stamp, long: w.long, answer });
        if core.is_none() {
            core = Core::open(dir, Origin::Gui).ok();
        }
        let edit = match core.as_mut().map(|c| c.execute(Request::GetEdit { photo: w.photo })) {
            Some(Ok(Response::Edit { edit, saved, .. })) => (saved && edit != Edit::default()).then_some(edit),
            _ => None,
        };
        let edited = edit.is_some();
        let edit = edit.unwrap_or(starting(w.look));
        let version = match serde_json::to_string(&edit) {
            Ok(j) => format!("{edited} {j}"),
            Err(_) => String::new(),
        };
        let have = w.have.as_ref().filter(|h| h.0 == version).map_or(0, |h| h.1);
        if have >= w.long {
            send(Answer::Same);
        } else if !w.path.is_file() {
            send(failure(&w.path, anyhow::anyhow!("fichier introuvable")));
        } else if edited || !preview(shared, &w, &version, have, &send) {
            let thumbnail = edited
                && core.as_mut().is_some_and(|c| {
                    let r = c.execute(Request::Thumbnails { photos: Target::Photos(vec![w.photo]) });
                    matches!(r, Ok(Response::Thumbnails { thumbnails }) if thumbnails.iter().any(|t| !t.current))
                });
            let mut q = shared.0.lock().unwrap();
            let busy = q.developing.as_ref().is_some_and(|d| d.0.same(&w) && d.1 == version);
            if !busy && q.ids.contains(&w.photo) {
                q.develop.retain(|j| j.want.photo != w.photo);
                q.develop.push(Job { want: w.clone(), edit, version, thumbnail });
                shared.1.notify_all();
            }
        }
        // Asked again meanwhile, because another photo changed.
        shared.0.lock().unwrap().wanted.retain(|o| !o.same(&w));
    }
}

/// Sends the images the camera left in the file. False if they are too small.
fn preview(shared: &Shared, w: &Want, version: &str, have: u32, send: &impl Fn(Answer)) -> bool {
    let image = |i, last| Answer::Image { image: screen(i, w.long), version: version.to_owned(), last };
    let long = |i: &image::DynamicImage| i.width().max(i.height());
    // A slight enlargement is not visible.
    let enough = |n: u32| n as f32 >= w.long as f32 * 0.87;
    let mut best = have;
    if have == 0
        && let Ok(Some(i)) = media::preview(&w.path, FIRST.min(w.long))
    {
        best = long(&i);
        let last = enough(best);
        if last || best >= FIRST {
            send(image(i, last));
        }
        if last {
            return true;
        }
    }
    if !shared.0.lock().unwrap().ids.contains(&w.photo) {
        return true; // no longer on screen
    }
    match media::preview(&w.path, w.long) {
        Ok(Some(i)) if long(&i) > best && long(&i) as f32 >= w.long as f32 * 0.6 => {
            send(image(i, true));
            true
        }
        _ => false,
    }
}

fn develop(shared: &Shared, render: &Remote, out: &Out) {
    enum Next {
        Large(Job),
        Small(Id, PathBuf, Edit),
    }
    loop {
        let next = wait(shared, |q| {
            if q.develop.is_empty() {
                return q.small.take().map(|(id, path, edit)| Next::Small(id, path, edit));
            }
            let rank = |j: &Job| q.ids.iter().position(|i| *i == j.want.photo);
            let first = (0..q.develop.len()).min_by_key(|&i| rank(&q.develop[i]))?;
            let j = q.develop.remove(first);
            q.developing = Some((j.want.clone(), j.version.clone()));
            Some(Next::Large(j))
        });
        let Job { want: w, edit, version, thumbnail } = match next {
            None => return,
            Some(Next::Large(j)) => j,
            Some(Next::Small(id, path, edit)) => {
                shared.1.notify_all(); // to prepare the next one
                if let Ok(src) = raw::load(&path) {
                    render.thumbnail(id, Arc::new(src), edit);
                }
                // The images being edited come first: no pile of decoded photos meanwhile.
                while render.behind() && {
                    let q = shared.0.lock().unwrap();
                    !q.stop && q.develop.is_empty()
                } {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                continue;
            }
        };
        let answer = match raw::load(&w.path) {
            Err(e) => Some(failure(&w.path, e)),
            // The user may have moved on while it was decoded.
            Ok(_) if !shared.0.lock().unwrap().ids.contains(&w.photo) => None,
            Ok(src) => {
                let src = Arc::new(src);
                let image = render.develop(src.clone(), edit.clone(), w.long as usize);
                if thumbnail && image.is_some() {
                    render.thumbnail(w.photo, src, edit);
                }
                image.map(|image| Answer::Image { image, version, last: true })
            }
        };
        shared.0.lock().unwrap().developing = None;
        if let Some(answer) = answer {
            out.send(Event::Large { photo: w.photo, stamp: w.stamp, long: w.long, answer });
        }
    }
}

// ---------------------------------------------------------------- on screen

#[derive(Default)]
pub struct Item {
    pub texture: Option<TextureHandle>,
    pub failure: Option<Failure>,
    version: String,
    /// Long side of the image shown.
    shown: u32,
    /// Long side for which nothing better will come.
    settled: u32,
    stamp: Option<u64>,
}

/// The images kept on the graphics card: the photo shown and its neighbours.
#[derive(Default)]
pub struct Shelf {
    items: HashMap<Id, Item>,
    asked: (Vec<Want>, Vec<Id>),
    stamp: u64,
}

impl Shelf {
    pub fn get(&self, id: Id) -> Option<&Item> {
        self.items.get(&id)
    }

    /// The settings or the files may have changed: looks at them again. What is shown stays
    /// until then.
    pub fn check(&mut self) {
        self.stamp += 1;
    }

    /// Nothing better is coming for this photo.
    pub fn settled(&self, id: Id) -> bool {
        self.items.get(&id).is_some_and(|i| i.stamp == Some(self.stamp) && i.settled > 0)
    }

    /// `photos`: by priority. Forgets the others; returns what to ask for, when it changed.
    pub fn want(&mut self, photos: Vec<(Id, PathBuf)>, long: u32, look: Look) -> Option<(Vec<Want>, Vec<Id>)> {
        let ids: Vec<Id> = photos.iter().map(|p| p.0).collect();
        self.items.retain(|i, _| ids.contains(i));
        let mut wanted = vec![];
        for (photo, path) in photos {
            let i = self.items.entry(photo).or_default();
            if i.settled < long || i.stamp != Some(self.stamp) {
                let size = if i.settled >= long { i.settled } else { i.shown };
                let have = (size > 0 && i.failure.is_none()).then(|| (i.version.clone(), size));
                wanted.push(Want { photo, path, long, look, stamp: self.stamp, have });
            }
        }
        let asked = (wanted, ids);
        (asked != self.asked).then(|| {
            self.asked = asked.clone();
            asked
        })
    }

    pub fn accept(&mut self, ctx: &Context, photo: Id, stamp: u64, long: u32, answer: Answer) {
        let Some(i) = self.items.get_mut(&photo) else { return }; // the user moved on
        match answer {
            Answer::Same => (i.settled, i.stamp) = (long, Some(stamp)),
            Answer::Failed(f) => *i = Item { failure: Some(f), settled: long, stamp: Some(stamp), ..Default::default() },
            Answer::Image { image, version, last } => {
                i.shown = image.width().max(image.height()) as u32;
                i.texture = Some(ctx.load_texture("grande", image, TextureOptions::LINEAR));
                (i.version, i.failure) = (version, None);
                (i.settled, i.stamp) = if last { (long, Some(stamp)) } else { (0, i.stamp) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_images_never_replace_another_photo() {
        let ctx = Context::default();
        let mut s = Shelf::default();
        let ask = |s: &mut Shelf, ids: &[Id]| s.want(ids.iter().map(|i| (*i, PathBuf::from(i.to_string()))).collect(), 1000, Look::Camera);
        let image = |last| Answer::Image { image: ColorImage::filled([8, 4], Color32::RED), version: "a".into(), last };
        let (w, _) = ask(&mut s, &[1, 2]).unwrap();
        assert_eq!(w.len(), 2);
        assert!(ask(&mut s, &[1, 2]).is_none(), "asked once");
        s.accept(&ctx, 1, 0, 1000, image(false));
        let (w, _) = ask(&mut s, &[1, 2]).unwrap();
        assert_eq!((w.len(), w[0].have.clone()), (2, Some(("a".into(), 8))), "a first image, the sharp one follows");
        s.accept(&ctx, 1, 0, 1000, image(true));
        assert!(s.settled(1) && ask(&mut s, &[1, 2]).unwrap().0.len() == 1);
        // Moved on: what comes for the photo that left is dropped, memory stays bounded.
        ask(&mut s, &[2, 3]);
        s.accept(&ctx, 1, 0, 1000, image(true));
        assert!(s.get(1).is_none() && s.items.len() == 2 && s.get(2).unwrap().texture.is_none());
        // Settings changed: the image stays while they are looked at.
        s.accept(&ctx, 2, 0, 1000, image(true));
        s.check();
        assert!(s.get(2).unwrap().texture.is_some() && !s.settled(2));
        let (w, _) = ask(&mut s, &[2, 3]).unwrap();
        assert_eq!(w[0].have, Some(("a".into(), 1000)));
        s.accept(&ctx, 2, 1, 1000, Answer::Same);
        assert!(s.settled(2));
    }
}
