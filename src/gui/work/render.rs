//! Thread that renders the images of the viewer. Only the latest request of each kind is
//! kept: those overtaken by a new one are never computed.
use super::{Event, Out};
use crate::core::Id;
use crate::engine::View;
use crate::gui::model::histogram::{Histogram, mark_clipping};
use crate::params::Edit;
use crate::raw::Source;
use crate::renderer::{Choice, Renderer, Shown};
use eframe::egui::{Color32, ColorImage};
use eframe::egui_wgpu::RenderState;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Current settings.
    Main,
    /// Without the edits, for comparison.
    Before,
    /// Whole image behind the main one while moving around at 100 %.
    Backdrop,
}

pub struct Shot {
    pub photo: Id,
    pub src: Arc<Source>,
    pub edit: Edit,
    pub view: View,
    pub overlay: Option<usize>,
    pub clipping: bool,
    /// Copied to the answer, to tell which request it answers.
    pub stamp: u64,
}

pub struct Picture {
    pub kind: Kind,
    pub photo: Id,
    pub stamp: u64,
    pub view: View,
    pub content: Content,
    pub took: Duration,
}

pub enum Content {
    Image(Shown),
    Histogram(Histogram),
}

#[derive(Default)]
struct Queue {
    main: Option<Shot>,
    before: Option<Shot>,
    backdrop: Option<Shot>,
    histogram: Option<Shot>,
    thumbnails: Vec<(Id, Arc<Source>, Edit)>,
    large: Option<(Arc<Source>, Edit, usize, Sender<ColorImage>)>,
    choice: Option<Choice>,
    stop: bool,
}

pub struct Render {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

/// Long side of the image measured by the histogram.
const MEASURED: usize = 512;
const THUMBNAIL: usize = 512;

type Store = Box<dyn Fn(Id, Edit, Vec<u8>) + Send>;

impl Render {
    /// `store` receives the thumbnails rendered.
    pub fn start(choice: Choice, state: Option<RenderState>, out: Out, store: Store) -> Render {
        let queue = Arc::new((Mutex::new(Queue { choice: Some(choice), ..Default::default() }), Condvar::new()));
        let q = queue.clone();
        std::thread::Builder::new().name("rendu".into()).spawn(move || run(&q, state, &out, &store)).unwrap();
        Render { queue }
    }

    fn change(&self, f: impl FnOnce(&mut Queue)) {
        f(&mut self.queue.0.lock().unwrap());
        self.queue.1.notify_one();
    }

    pub fn show(&self, kind: Kind, shot: Shot) {
        self.change(|q| match kind {
            Kind::Main => q.main = Some(shot),
            Kind::Before => q.before = Some(shot),
            Kind::Backdrop => q.backdrop = Some(shot),
        });
    }

    pub fn measure(&self, shot: Shot) {
        self.change(|q| q.histogram = Some(shot));
    }

    pub fn thumbnail(&self, photo: Id, src: Arc<Source>, edit: Edit) {
        self.change(|q| {
            q.thumbnails.retain(|t| t.0 != photo);
            q.thumbnails.push((photo, src, edit));
        });
    }

    pub fn remote(&self) -> Remote {
        Remote { queue: self.queue.clone() }
    }

    /// Forgets what is no longer on screen.
    pub fn forget(&self) {
        self.change(|q| (q.main, q.before, q.backdrop, q.histogram) = (None, None, None, None));
    }

    pub fn configure(&self, choice: Choice) {
        self.change(|q| q.choice = Some(choice));
    }
}

/// Access for the thread that prepares the large images.
pub struct Remote {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Remote {
    /// The whole photo; waits for the result, `None` if the application is closing.
    pub fn develop(&self, src: Arc<Source>, edit: Edit, long: usize) -> Option<ColorImage> {
        let (tx, rx) = channel();
        {
            let mut q = self.queue.0.lock().unwrap();
            if q.stop {
                return None;
            }
            q.large = Some((src, edit, long, tx));
        }
        self.queue.1.notify_one();
        rx.recv().ok()
    }

    /// Thumbnails not made yet: each holds a decoded photo.
    pub fn behind(&self) -> bool {
        let q = self.queue.0.lock().unwrap();
        !q.stop && !q.thumbnails.is_empty()
    }

    pub fn thumbnail(&self, photo: Id, src: Arc<Source>, edit: Edit) {
        let mut q = self.queue.0.lock().unwrap();
        if !q.stop {
            q.thumbnails.push((photo, src, edit));
            self.queue.1.notify_one();
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        self.change(|q| q.stop = true);
    }
}

/// The device of the interface is used when it is the one asked for: images then stay on the
/// graphics card.
fn renderer(choice: &Choice, state: Option<&RenderState>) -> Renderer {
    #[cfg(feature = "gpu")]
    if choice.mode != crate::renderer::Mode::Cpu
        && let Some(s) = state
    {
        use eframe::wgpu::{Backend, DeviceType};
        let i = s.adapter.get_info();
        let named = choice.adapter.as_ref().is_none_or(|a| a.to_lowercase().contains(&i.name.to_lowercase()));
        let api = match i.backend {
            Backend::Vulkan => "vulkan",
            Backend::Metal => "metal",
            Backend::Dx12 => "directx 12",
            _ => "",
        };
        let same_api = choice.adapter.as_ref().is_none_or(|a| a.to_lowercase().contains(api));
        let hardware = i.device_type != DeviceType::Cpu && !i.name.contains("Microsoft Basic Render");
        if named && same_api && !api.is_empty() && (hardware || choice.mode == crate::renderer::Mode::Gpu) {
            return Renderer::shared(s.device.clone(), s.queue.clone());
        }
    }
    let _ = state;
    Renderer::new(choice)
}

fn jpeg(r: &mut Renderer, src: &Source, e: &Edit) -> Option<Vec<u8>> {
    let v = View::full(src, e, THUMBNAIL);
    let px: Vec<u8> = r.render(src, e, v, None).as_flattened().iter().map(|&v| crate::export::to_8_bits(v)).collect();
    let mut out = vec![];
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    image::ImageEncoder::write_image(enc, &px, v.out_w as u32, v.out_h as u32, image::ExtendedColorType::Rgb8).ok()?;
    Some(out)
}

fn run((queue, wake): &(Mutex<Queue>, Condvar), state: Option<RenderState>, out: &Out, store: &Store) {
    enum Job {
        Configure(Choice),
        Show(Kind, Shot),
        Measure(Shot),
        Thumbnail(Id, Arc<Source>, Edit),
        Large(Arc<Source>, Edit, usize, Sender<ColorImage>),
    }
    let mut r = Renderer::cpu();
    loop {
        let job = {
            let mut q = queue.lock().unwrap();
            loop {
                if q.stop {
                    q.large = None; // nobody waits for it any more
                    return;
                }
                if let Some(c) = q.choice.take() {
                    break Job::Configure(c);
                }
                if let Some(s) = q.main.take() {
                    break Job::Show(Kind::Main, s);
                }
                if let Some(s) = q.before.take() {
                    break Job::Show(Kind::Before, s);
                }
                if let Some(s) = q.backdrop.take() {
                    break Job::Show(Kind::Backdrop, s);
                }
                if let Some(s) = q.histogram.take() {
                    break Job::Measure(s);
                }
                if let Some((s, e, long, reply)) = q.large.take() {
                    break Job::Large(s, e, long, reply);
                }
                if let Some((p, s, e)) = q.thumbnails.pop() {
                    break Job::Thumbnail(p, s, e);
                }
                q = wake.wait(q).unwrap();
            }
        };
        let start = Instant::now();
        match job {
            Job::Configure(c) => {
                r = renderer(&c, state.as_ref());
                out.send(Event::Engine(r.adapter().map_or("Processeur".into(), |a| a.to_string())));
            }
            Job::Show(kind, s) => {
                let shown = if s.clipping {
                    let px = r.render(&s.src, &s.edit, s.view, s.overlay);
                    Shown::Pixels { w: s.view.out_w, h: s.view.out_h, rgba: mark_clipping(&px) }
                } else {
                    r.show(&s.src, &s.edit, s.view, s.overlay)
                };
                let took = start.elapsed();
                out.send(Event::Rendered(Picture {
                    kind,
                    photo: s.photo,
                    stamp: s.stamp,
                    view: s.view,
                    content: Content::Image(shown),
                    took,
                }));
            }
            Job::Measure(s) => {
                let view = View::full(&s.src, &s.edit, MEASURED);
                let h = Histogram::measure(&r.render(&s.src, &s.edit, view, None));
                out.send(Event::Rendered(Picture {
                    kind: Kind::Main,
                    photo: s.photo,
                    stamp: s.stamp,
                    view,
                    content: Content::Histogram(h),
                    took: start.elapsed(),
                }));
            }
            Job::Large(src, edit, long, reply) => {
                let v = View::full(&src, &edit, long);
                let px = r.render(&src, &edit, v, None);
                let px = px.iter().map(|p| p.map(crate::export::to_8_bits)).map(|[r, g, b]| Color32::from_rgb(r, g, b)).collect();
                let _ = reply.send(ColorImage::new([v.out_w, v.out_h], px));
            }
            Job::Thumbnail(photo, src, edit) => {
                if let Some(j) = jpeg(&mut r, &src, &edit) {
                    store(photo, edit, j);
                }
            }
        }
        for w in r.take_warnings() {
            out.send(Event::EngineFailed(w));
            out.send(Event::Engine("Processeur".into()));
        }
    }
}
