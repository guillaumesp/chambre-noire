//! Drives the real window for a few seconds, with a real mouse gesture, and prints what the
//! user would feel. Usage: gui_probe DATA_DIR OUTPUT_PREFIX auto|gpu|cpu PHOTO
use chambre_noire::gui::app::{App, Launch, graphics};
use chambre_noire::gui::editor::Texture;
use chambre_noire::gui::model::prefs::{Dirs, Prefs};
use chambre_noire::gui::model::viewport::Zoom;
use chambre_noire::renderer::{Choice, Mode, Settings};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, ViewportBuilder, ViewportCommand, pos2, vec2};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Open,
    Drag(&'static str),
    Final(&'static str),
    Zoom,
    Capture,
    Done,
}

struct Probe {
    app: App,
    out: String,
    start: Instant,
    since: Instant,
    phase: Phase,
    after: &'static str,
    last: Option<Instant>,
    frames: Vec<f32>,
    work: Vec<f32>,
    pictures: usize,
    shown: u64,
    took: Vec<f32>,
    exposure: f32,
    changes: usize,
    marks: std::collections::BTreeMap<&'static str, u128>,
    logic: Duration,
    image: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
}

/// Slider "Exposition" in the default layout, on a photo without masks.
fn slider(ctx: &egui::Context, t: f32) -> Pos2 {
    pos2(ctx.content_rect().width() - 140.0 + 45.0 * (t * 9.0).sin(), 367.0)
}

fn spread(v: &mut [f32]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    v.sort_by(f32::total_cmp);
    let at = |q: f32| v[((v.len() - 1) as f32 * q) as usize];
    format!("median {:.1} ms, 95 % {:.1} ms, max {:.1} ms", at(0.5), at(0.95), at(1.0))
}

impl Probe {
    fn go(&mut self, p: Phase) {
        self.phase = p;
        self.since = Instant::now();
        self.last = None;
        self.marks.clear();
        self.changes = 0;
        (self.frames, self.work, self.took, self.pictures) = (vec![], vec![], vec![], 0);
        self.shown = self.app.editor.main.shown;
    }
}

impl eframe::App for Probe {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The real mouse stays out of it.
        raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerButton { .. } | Event::PointerGone | Event::MouseWheel { .. }));
        let t = self.since.elapsed().as_secs_f32();
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        match self.phase {
            Phase::Drag(_) => {
                let p = slider(ctx, t);
                raw.events.push(Event::PointerMoved(p));
                if self.last.is_none() {
                    raw.events.push(button(p, true));
                }
            }
            Phase::Final(_) if self.last.is_none() => {
                // Always the same value, to compare the images of several runs.
                let p = slider(ctx, 0.01);
                raw.events.extend([Event::PointerMoved(p), button(p, false)]);
            }
            _ => {}
        }
    }

    fn logic(&mut self, ctx: &egui::Context, f: &mut eframe::Frame) {
        let t = Instant::now();
        self.app.logic(ctx, f);
        self.logic = t.elapsed();
    }

    fn ui(&mut self, ui: &mut egui::Ui, f: &mut eframe::Frame) {
        let t = Instant::now();
        self.app.ui(ui, f);
        let work = (self.logic + t.elapsed()).as_secs_f32() * 1000.0;
        if let Some(l) = self.last {
            self.frames.push(l.elapsed().as_secs_f32() * 1000.0);
            self.work.push(work);
        }
        self.last = Some(Instant::now());
        let e = &self.app.editor;
        let exposure = e.session.as_ref().map_or(0.0, |s| s.edit.tone.exposure);
        self.changes += (exposure != std::mem::replace(&mut self.exposure, exposure)) as usize;
        if e.main.is_current() && self.app.all_saved() && !self.marks.contains_key("main+saved") {
            self.marks.insert("main+saved", self.since.elapsed().as_millis());
        }
        if e.main.is_current() && !self.marks.contains_key("main") {
            self.marks.insert("main", self.since.elapsed().as_millis());
        }
        if self.app.all_saved() && !self.marks.contains_key("saved") {
            self.marks.insert("saved", self.since.elapsed().as_millis());
        }
        if e.main.shown != self.shown {
            self.shown = e.main.shown;
            self.pictures += 1;
            self.took.push(e.took.as_secs_f32() * 1000.0);
        }
        let ctx = ui.ctx().clone();
        let settled = e.settled() && self.app.all_saved() && !self.app.engine.is_empty();
        let spent = self.since.elapsed();
        match self.phase {
            Phase::Open if settled => {
                println!("opened in {:.2} s; engine: {}", self.start.elapsed().as_secs_f32(), self.app.engine);
                let i = f.wgpu_render_state().map(|s| (s.adapter.get_info(), s.target_format));
                println!("window: {:?}, scale {}", i.map(|(i, t)| (i.name, i.backend, i.device_type, t)), ctx.pixels_per_point());
                let l = e.main.layer.as_ref().unwrap();
                println!("texture shared: {}; image {:?}", matches!(l.texture, Texture::Native { .. }), e.placement.unwrap().rect().size() * ctx.pixels_per_point());
                println!("frames while opening: {}", spread(&mut self.frames));
                self.go(Phase::Drag("fit"));
            }
            Phase::Drag(name) if spent > Duration::from_secs(3) => {
                assert!(self.changes > 20, "the slider was not found");
                let n = self.frames.len() as f32 / spent.as_secs_f32();
                println!("[{name}] frames while dragging: {n:.0}/s, interval {}", spread(&mut self.frames));
                println!("[{name}] interface work: {}", spread(&mut self.work));
                println!("[{name}] images: {:.0}/s, render {}", self.pictures as f32 / spent.as_secs_f32(), spread(&mut self.took));
                self.go(Phase::Final(name));
            }
            Phase::Final(name) if settled && spent > Duration::from_millis(60) => {
                println!("[{name}] final image after release: {:?} ms, render {:.0} ms", self.marks, self.app.editor.took.as_secs_f32() * 1000.0);
                self.after = name;
                self.go(Phase::Capture);
                let to = self.image.clone();
                ctx.request_screenshot(move |i| *to.lock().unwrap() = Some(i));
            }
            Phase::Capture => {
                let image = self.image.lock().unwrap().take();
                if let Some(i) = image {
                    let px: Vec<u8> = i.pixels().iter().flat_map(|p| p.to_array()).collect();
                    let p = format!("{}-{}.png", self.out, self.after);
                    image::RgbaImage::from_raw(i.resolution()[0] as u32, i.resolution()[1] as u32, px).unwrap().save(p).unwrap();
                    if self.after == "fit" {
                        let e = &mut self.app.editor;
                        e.viewport.zoom_at(&e.placement.unwrap(), e.placement.unwrap().area.center(), 1.0);
                        self.go(Phase::Zoom);
                    } else {
                        self.go(Phase::Done);
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
            Phase::Zoom if settled && spent > Duration::from_millis(100) => {
                assert!(e.viewport.zoom != Zoom::Fit);
                println!("[100 %] first image: {:.0} ms", e.took.as_secs_f32() * 1000.0);
                self.go(Phase::Drag("100"));
            }
            _ => {}
        }
        if self.start.elapsed() > Duration::from_secs(90) {
            println!("too long in {:?}", self.phase);
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        ctx.request_repaint();
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [dir, out, mode, photo] = a.as_slice() else { panic!("gui_probe DATA_DIR OUTPUT_PREFIX auto|gpu|cpu PHOTO") };
    let dirs = Dirs::below(&PathBuf::from(dir));
    let mode = match mode.as_str() {
        "cpu" => Mode::Cpu,
        "gpu" => Mode::Gpu,
        _ => Mode::Auto,
    };
    let c = Choice { mode, adapter: None };
    Prefs { renderer: Settings { preview: c.clone(), export: c }, ..Default::default() }.save(&dirs.config).unwrap();
    let launch = Launch { dirs, paths: vec![photo.into()], picker: None, update: None };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_title("Chambre noire (mesure)").with_inner_size(vec2(1440.0, 900.0)),
        wgpu_options: graphics(),
        ..Default::default()
    };
    let start = Instant::now();
    let r = eframe::run_native(
        "chambre-noire-mesure",
        options,
        Box::new(move |cc| {
            println!("window ready in {:.2} s", start.elapsed().as_secs_f32());
            Ok(Box::new(Probe {
                app: App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch),
                out: out.clone(),
                start,
                since: Instant::now(),
                phase: Phase::Open,
                after: "",
                last: None,
                frames: vec![],
                work: vec![],
                pictures: 0,
                shown: 0,
                took: vec![],
                exposure: 0.0,
                changes: 0,
                marks: Default::default(),
                logic: Duration::ZERO,
                image: Arc::default(),
            }))
        }),
    );
    if let Err(e) = r {
        println!("no window: {e}");
    }
}
