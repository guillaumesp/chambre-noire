//! Main flows of the interface, without a window. Every test works in its own temporary
//! folder; photos are small DNG files made here.
#![cfg(feature = "gui")]
use chambre_noire::core::{Code, Core, Id, Origin, Request, Response, SetEdit, Storage};
use chambre_noire::dng::{embedded_edit, write_dng};
use chambre_noire::gui::app::{App, Launch, Status, Tab};
use chambre_noire::gui::editor::{Compare, Tool};
use chambre_noire::gui::model::crop::is_filled;
use chambre_noire::gui::model::prefs::{Dirs, FileFormat, ImportMode, Prefs};
use chambre_noire::gui::model::library::Place;
use chambre_noire::gui::model::session::{Page, Step};
use chambre_noire::gui::model::tree::ancestors;
use chambre_noire::gui::model::viewport::Zoom;
use chambre_noire::gui::view::dialogs::Dialog;
use chambre_noire::gui::work::files::{Picker, Purpose};
use chambre_noire::settings::Assistant;
use chambre_noire::sidecar::{Flag, Label};
#[path = "common/releases.rs"]
mod releases;
#[path = "common/v4.rs"]
mod v4;
use chambre_noire::gui::model::update::{Memory, Stage, Updating};
use chambre_noire::update::install::{Folder, Message, Pending, Start, at_start, window_lock};
use chambre_noire::update::package::{MAIN, PROGRAMS};
use chambre_noire::update::{Kind, Setup, Version};
use releases::{Site, entries, newer, programs, zip};
use chambre_noire::coverage::Coverage;
use chambre_noire::gui::work::detect::Engine;
use chambre_noire::params::{Area, Edit, Look, Part, Shape, WhiteBalance, sidecar_path};
use chambre_noire::renderer::{Choice, Mode, Settings};
use eframe::egui::accesskit::Role;
use eframe::egui::{CursorIcon, Event, Key, MouseWheelSource, MouseWheelUnit, TouchPhase, Modifiers, PointerButton, Pos2, Rect, ViewportCommand, ViewportEvent, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, HarnessBuilder};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const W: u16 = 240;
const H: u16 = 160;

/// Uncompressed DNG: a grey ramp, warmer at the bottom. `seed` makes it unique.
fn photo(seed: u32) -> Vec<u8> {
    let s = |v: &[u16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let l = |v: &[u32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let mut b = b"II\x2a\0\0\0\0\0".to_vec();
    for y in 0..H as u32 {
        for x in 0..W as u32 {
            let v = 60 + x * 40 + y * 10 + (x * 7 + y * 13) % 40;
            b.extend((if y % 2 == 0 && x % 2 == 0 { v + y * 8 } else { v } as u16).to_le_bytes());
        }
    }
    let mut tags: Vec<(u16, u16, Vec<u8>)> = vec![
        (0x00fe, 4, l(&[0])),
        (0x0100, 3, s(&[W])),
        (0x0101, 3, s(&[H])),
        (0x0102, 3, s(&[16])),
        (0x0103, 3, s(&[1])),
        (0x0106, 3, s(&[32803])),
        (0x010f, 2, b"Test\0".to_vec()),
        (0x0110, 2, b"Camera\0".to_vec()),
        (0x0111, 4, l(&[8])),
        (0x0112, 3, s(&[1])),
        (0x0115, 3, s(&[1])),
        (0x0116, 3, s(&[H])),
        (0x0117, 4, l(&[W as u32 * H as u32 * 2])),
        (0x011c, 3, s(&[1])),
        (0x0131, 2, format!("seed {seed}\0").into_bytes()),
        (0x828d, 3, s(&[2, 2])),
        (0x828e, 1, vec![0, 1, 1, 2]),
        (0xc612, 1, vec![1, 4, 0, 0]),
        (0xc614, 2, b"Test Camera\0".to_vec()),
        (0xc61a, 3, s(&[10])),
        (0xc61d, 3, s(&[14000])),
        (0xc61f, 4, l(&[0, 0])),
        (0xc620, 4, l(&[W as u32, H as u32])),
        (0xc621, 10, l(&[1, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0, 1, 0, 1, 0, 1, 1, 1])),
        (0xc628, 5, l(&[1, 2, 1, 1, 2, 3])),
        (0xc65a, 3, s(&[21])),
    ];
    tags.sort_by_key(|t| t.0);
    let size = |t: u16| [1, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8][t as usize];
    let mut table = (tags.len() as u16).to_le_bytes().to_vec();
    for (tag, ty, mut d) in tags {
        table.extend(tag.to_le_bytes());
        table.extend(ty.to_le_bytes());
        table.extend((d.len() as u32 / size(ty)).to_le_bytes());
        if d.len() <= 4 {
            d.resize(4, 0);
            table.extend(d);
        } else {
            table.extend((b.len() as u32).to_le_bytes());
            b.extend(d);
            b.resize(b.len().next_multiple_of(2), 0);
        }
    }
    table.extend([0; 4]);
    let at = b.len() as u32;
    b.extend(table);
    b[4..8].copy_from_slice(&at.to_le_bytes());
    b
}

const RADIAL: &str = "Nouveau masque radial";
const LINEAR: &str = "Nouveau masque linéaire";
const BRUSH: &str = "Nouveau masque au pinceau";
const SUBJECT: &str = "Nouveau masque du sujet";
const SKY: &str = "Nouveau masque du ciel";

struct Lab {
    dir: tempfile::TempDir,
}

struct Ui {
    h: Harness<'static, App>,
}

impl Lab {
    fn new() -> Lab {
        let lab = Lab { dir: tempfile::tempdir().unwrap() };
        // Same results on every machine.
        let cpu = Choice { mode: Mode::Cpu, adapter: None };
        Prefs { renderer: Settings { preview: cpu.clone(), export: cpu }, ..Default::default() }.save(&lab.dirs().config).unwrap();
        lab
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(p)
    }
    fn dirs(&self) -> Dirs {
        Dirs::below(&self.path("data"))
    }
    fn photo(&self, name: &str, seed: u32) -> PathBuf {
        let p = self.path("photos").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, photo(seed)).unwrap();
        p
    }
    fn core(&self, o: Origin) -> Core {
        Core::open(&self.dirs().catalog, o).unwrap()
    }
    /// New catalogues keep the edits to themselves; this one keeps them beside the photos.
    fn beside_photos(self) -> Lab {
        drop(self.core(Origin::Gui));
        let db = rusqlite::Connection::open(self.dirs().catalog.join("catalogue.db")).unwrap();
        db.execute("UPDATE settings SET value = 'sidecars' WHERE name = 'storage'", []).unwrap();
        self
    }
    fn launch_with(&self, paths: &[&Path], picker: Option<Picker>, b: HarnessBuilder<App>) -> Ui {
        let launch = Launch { dirs: self.dirs(), paths: paths.iter().map(|p| p.to_path_buf()).collect(), picker, update: None };
        let h = b.with_step_dt(1.0 / 60.0).with_max_steps(8).build_eframe(|cc| App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch));
        let mut ui = Ui { h };
        ui.wait("the catalogue", |a| !matches!(a.status, Status::Opening | Status::Upgrading(_)));
        ui
    }
    fn launch(&self, paths: &[&Path]) -> Ui {
        self.launch_with(paths, None, Harness::builder().with_size(vec2(1300.0, 860.0)))
    }
    /// Opens these photos and waits for the image.
    fn open(&self, paths: &[&Path]) -> Ui {
        let mut ui = self.launch(paths);
        ui.settle();
        ui
    }
    fn edit(&self, photo: Id) -> (Edit, bool) {
        match self.core(Origin::Gui).execute(Request::GetEdit { photo }).unwrap() {
            Response::Edit { edit, saved, .. } => (edit, saved),
            _ => unreachable!(),
        }
    }
    /// Journal entries that changed settings.
    fn entries(&self) -> usize {
        let Response::Journal { entries } = self.core(Origin::Gui).execute(Request::Journal { after: 0, limit: None }).unwrap() else { unreachable!() };
        entries.iter().filter(|e| e.command == "set_edits").count()
    }
    /// Another program changes the settings, with the agreement of the user.
    fn change_elsewhere(&self, photo: Id, edit: Edit) {
        let mut c = self.core(Origin::Mcp);
        let mut approval = None;
        for _ in 0..2 {
            let edits = vec![SetEdit { photo, edit: Some(edit.clone()), approval: approval.take() }];
            let Response::Changed(r) = c.execute(Request::SetEdits { edits, automatic: false }).unwrap() else { unreachable!() };
            approval = r.conflicts.first().map(|c| c.approval.clone());
        }
        assert_eq!(self.edit(photo).0, edit);
    }
}

fn exposure(v: f32) -> Edit {
    let mut e = Edit { look: Look::Camera, ..Default::default() };
    e.tone.exposure = v;
    e
}

impl Ui {
    fn app(&self) -> &App {
        self.h.state()
    }
    fn wait(&mut self, what: &str, f: impl Fn(&App) -> bool) {
        let start = Instant::now();
        loop {
            self.h.step();
            if f(self.h.state()) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(3));
        }
        self.h.run_steps(2);
    }
    /// Waits for the image and the saves.
    fn settle(&mut self) {
        self.wait("the image", |a| a.editor.settled() && a.all_saved());
    }
    fn steps(&mut self, n: usize) {
        self.h.run_steps(n);
    }
    fn edit(&self) -> Edit {
        self.app().editor.session.as_ref().unwrap().edit.clone()
    }
    fn photo(&self) -> Id {
        self.app().editor.photo.as_ref().unwrap().id
    }
    fn click(&mut self, label: &str) {
        // Plain text, such as the title of a window, may read the same.
        let mut all = self.h.query_all_by_label(label).filter(|n| n.accesskit_node().role() != Role::Label);
        let node = all.next().unwrap_or_else(|| panic!("nothing to click named {label:?}"));
        assert!(all.next().is_none(), "several controls named {label:?}");
        node.click();
        drop(all);
        self.steps(3);
    }
    fn double_click_at(&mut self, p: Pos2) {
        // Long enough for the previous clicks not to count.
        self.steps(40);
        self.click_at(p);
        self.click_at(p);
        self.steps(2);
    }
    /// Clicks at a position on screen, without any widget name.
    fn click_at(&mut self, p: Pos2) {
        self.drag(&[p]);
    }
    /// Full gesture through these positions; the application sees each of them.
    fn drag(&mut self, path: &[Pos2]) {
        self.press(path);
        self.release(path[path.len() - 1]);
    }
    fn press(&mut self, path: &[Pos2]) {
        self.h.event(Event::PointerMoved(path[0]));
        self.steps(1);
        self.button(path[0], true);
        for p in &path[1..] {
            self.h.event(Event::PointerMoved(*p));
            self.steps(1);
        }
    }
    fn release(&mut self, p: Pos2) {
        self.button(p, false);
        self.steps(2);
    }
    fn wheel(&mut self, at: Pos2, y: f32) {
        self.wheel_with(Modifiers::NONE, at, y);
    }
    fn wheel_with(&mut self, modifiers: Modifiers, at: Pos2, y: f32) {
        self.h.event(Event::ModifiersChanged(modifiers));
        self.h.event(Event::PointerMoved(at));
        self.steps(1);
        self.h.event(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, y),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers,
        });
        self.steps(2);
        if modifiers != Modifiers::NONE {
            // Until the smoothed movement and its action are over.
            self.steps(40);
            self.h.event(Event::ModifiersChanged(Modifiers::NONE));
            self.steps(1);
        }
    }
    fn button(&mut self, pos: Pos2, pressed: bool) {
        self.h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        self.steps(1);
    }
    fn key(&mut self, m: Modifiers, k: Key) {
        self.h.key_press_modifiers(m, k);
        self.steps(3);
    }
    /// Position on screen of a point of the image, in fractions.
    fn at(&self, x: f32, y: f32) -> Pos2 {
        let r = self.app().editor.placement.unwrap().rect();
        pos2(r.left() + r.width() * x, r.top() + r.height() * y)
    }
    fn slider(&self, name: &str) -> Rect {
        self.h.get_by_role_and_label(Role::Slider, name).rect()
    }
    fn set(&mut self, name: &str, v: f64) {
        self.h.get_by_role_and_label(Role::Slider, name).set_value_accesskit(v);
        self.steps(3);
    }
    fn scroll_to(&mut self, label: &str) {
        // Not the title of the group, which may read the same.
        self.h.query_all_by_label(label).find(|n| n.accesskit_node().role() != Role::Label).unwrap().scroll_to_me();
        self.steps(40);
    }
    fn curve(&self) -> Rect {
        self.h.get_by_role_and_label(Role::Canvas, "Courbe").rect()
    }
    fn has(&self, label: &str) -> bool {
        self.h.query_all_by_label(label).next().is_some()
    }
    fn zone(&self) -> Option<usize> {
        self.app().editor.zone()
    }
    /// Adds a mask in the middle of the image.
    fn add_mask(&mut self, kind: &str) {
        if !self.has(kind) {
            self.click("+ Masque");
        }
        self.click(kind);
        if self.app().editor.tool.draws() {
            self.key(Modifiers::NONE, Key::Enter);
        }
    }
    /// Middle of the first control whose name begins like this.
    fn place_of(&self, name: &str) -> Pos2 {
        let mut all = self.h.query_all_by_label_contains(name).filter(|n| n.accesskit_node().role() != Role::Label);
        let node = all.find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with(name)));
        node.unwrap_or_else(|| panic!("nothing named {name:?}")).rect().center()
    }
    fn click_on(&mut self, name: &str) {
        let at = self.place_of(name);
        self.click_at(at);
        self.steps(2);
    }
    fn menu_of(&mut self, name: &str) {
        self.click(&format!("Actions pour {name}"));
    }
    fn type_text(&mut self, text: &str) {
        self.h.event(Event::Text(text.into()));
        self.steps(2);
    }
    /// Groups and collections, indented, with their number of photos.
    fn tree(&self) -> Vec<String> {
        let nodes = &self.app().library.nodes;
        let depth = |id| ancestors(nodes, id).len();
        nodes.iter().map(|n| format!("{}{} {}", "-".repeat(depth(n.id)), n.name, n.photos)).collect()
    }
    fn wait_tree(&mut self, tree: &[&str]) {
        let start = Instant::now();
        while self.tree() != tree {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}\n{:?}", self.tree(), tree);
            self.steps(1);
            std::thread::sleep(Duration::from_millis(3));
        }
        self.steps(3);
    }
    /// The folder given by the picker, with the last choices.
    fn import_folder(&mut self) {
        self.key(Modifiers::COMMAND, Key::O);
        self.click("Choisir un dossier…");
        self.wait("the folder", |a| matches!(a.dialogs.first(), Some(Dialog::Import(f)) if !f.sources.is_empty()));
        self.click("Importer");
    }
    fn says(&self, text: &str) -> bool {
        self.app().notices.iter().any(|n| n.text.contains(text))
    }
}

// ---------------------------------------------------------------- settings

#[test]
fn a_photo_is_opened_edited_and_found_again() {
    let lab = Lab::new().beside_photos();
    let file = lab.photo("a.dng", 1);
    let original = std::fs::read(&file).unwrap();
    let mut ui = lab.open(&[&file]);
    assert!(ui.app().tab == Tab::Edition && ui.app().film.photos.len() == 1);
    let id = ui.photo();
    assert_eq!(ui.edit(), exposure(0.0));

    // One gesture: many images, a single entry in the journal.
    let r = ui.slider("Exposition");
    let c = r.center();
    ui.press(&[c, c + vec2(4.0, 0.0), c + vec2(9.0, 0.0), c + vec2(15.0, 0.0), c + vec2(22.0, 0.0)]);
    let moved = ui.edit().tone.exposure;
    assert!(moved > 0.3, "{moved}");
    assert_eq!(lab.entries(), 0, "nothing is saved before the end of the gesture");
    ui.release(c + vec2(22.0, 0.0));
    ui.settle();
    assert_eq!((lab.entries(), lab.edit(id)), (1, (exposure(moved), true)));

    ui.set("Contraste", 20.0);
    ui.settle();
    assert_eq!(ui.edit().tone.contrast, 20.0);
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit(), exposure(moved));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit(), exposure(0.0));
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    assert_eq!(ui.edit(), exposure(moved));
    ui.settle();
    assert_eq!(lab.edit(id).0, exposure(moved));
    drop(ui);

    let ui = lab.open(&[&file]);
    assert_eq!((ui.photo(), ui.edit()), (id, exposure(moved)));
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert!(sidecar_path(&file).is_file());
}

#[test]
fn sliders_reset_on_double_click_and_numbers_can_be_typed() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    let field = |ui: &Ui, name: &str| ui.h.get_by_role_and_label(Role::SpinButton, name).rect().center();
    let at = field(&ui, "Exposition");
    ui.click_at(at);
    ui.steps(3);
    ui.h.event(Event::Text("1,25".into()));
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.settle();
    assert_eq!(ui.edit(), exposure(1.25));
    let c = ui.slider("Exposition").left_center() + vec2(30.0, 0.0);
    ui.double_click_at(c);
    ui.settle();
    assert_eq!(ui.edit(), exposure(0.0));
}

#[test]
fn the_last_change_survives_a_photo_switch_and_closing() {
    let lab = Lab::new();
    let (a, b) = (lab.photo("a.dng", 1), lab.photo("b.dng", 2));
    let mut ui = lab.open(&[&a, &b]);
    assert_eq!(ui.app().film.photos.len(), 2);
    let first = ui.photo();
    // The button is still down when the photo changes.
    let c = ui.slider("Exposition").center();
    ui.press(&[c, c + vec2(8.0, 0.0), c + vec2(20.0, 0.0)]);
    let e = ui.edit();
    ui.h.key_press(Key::ArrowRight);
    ui.wait("the second photo", |a| a.film.at == 1);
    ui.release(c);
    ui.settle();
    assert_eq!(lab.edit(first).0, e);
    assert_eq!(ui.edit(), exposure(0.0), "the gesture does not go on on the next photo");

    let second = ui.photo();
    let c = ui.slider("Exposition").center();
    ui.press(&[c, c + vec2(-8.0, 0.0), c + vec2(-20.0, 0.0)]);
    let e = ui.edit();
    assert!(e.tone.exposure < 0.0);
    drop({
        let mut ui = ui;
        eframe::App::on_exit(ui.h.state_mut());
        ui
    });
    assert_eq!(lab.edit(second).0, e);
}

#[test]
fn a_gesture_stops_when_the_photo_changes() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1), &lab.photo("b.dng", 2)]);
    let c = ui.slider("Exposition").center();
    ui.press(&[c, c + vec2(8.0, 0.0), c + vec2(20.0, 0.0)]);
    // The next photo is there before the next frame: its sliders take over at once.
    ui.h.state_mut().show_photo(1);
    ui.app().flush().recv_timeout(Duration::from_secs(60)).unwrap();
    for x in [22.0, 25.0, 30.0] {
        ui.h.event(Event::PointerMoved(c + vec2(x, 0.0)));
        ui.steps(1);
        assert!(ui.app().editor.session.is_some(), "too slow to test anything");
    }
    ui.release(c + vec2(30.0, 0.0));
    ui.settle();
    assert_eq!(ui.edit(), exposure(0.0));
}

#[test]
fn settings_are_copied_pasted_and_reset() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1), &lab.photo("b.dng", 2)]);
    ui.set("Exposition", 1.0);
    ui.h.event(Event::Copy);
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.settle();
    ui.h.event(Event::Paste("Réglages Chambre noire".into()));
    ui.steps(2);
    ui.settle();
    assert_eq!(ui.edit(), exposure(1.0));
    ui.click("Tout remettre à zéro");
    ui.settle();
    assert_eq!((ui.edit(), lab.edit(ui.photo()).1), (exposure(0.0), false));
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.settle();
    assert_eq!(lab.edit(ui.photo()), (exposure(1.0), true));
}

#[test]
fn white_balance_follows_the_eyedropper() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.key(Modifiers::NONE, Key::W);
    assert_eq!(ui.app().editor.tool, Tool::Eyedropper);
    ui.click_at(ui.at(0.5, 0.8));
    ui.settle();
    assert!(matches!(ui.edit().wb, WhiteBalance::Custom { .. }), "{:?}", ui.edit().wb);
    assert_eq!(ui.app().editor.tool, Tool::None);
}

#[test]
fn curves_are_edited_with_the_mouse() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.click("R");
    let r = ui.curve();
    let p = r.center();
    ui.drag(&[p, p - vec2(0.0, 10.0), p - vec2(0.0, 30.0)]);
    ui.settle();
    let c = ui.edit().curves;
    assert_eq!((c.r.0.len(), c.rgb.0.len()), (3, 2));
    assert!(c.r.0[1][1] > c.r.0[1][0] + 0.05, "{:?}", c.r);
    ui.double_click_at(p - vec2(0.0, 30.0));
    ui.settle();
    assert!(ui.edit().curves.r.is_identity(), "{:?}", ui.edit().curves.r);
}

#[test]
fn cropping_straightening_and_turning() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.key(Modifiers::NONE, Key::R);
    ui.settle();
    let (a, b) = (ui.at(0.0, 0.0), ui.at(0.25, 0.25));
    ui.drag(&[a, a + (b - a) * 0.5, b]);
    ui.settle();
    let g = ui.edit().geometry;
    assert!((g.crop[0] - 0.25).abs() < 0.02 && (g.crop[1] - 0.25).abs() < 0.02 && g.crop[2..] == [1.0, 1.0], "{g:?}");

    ui.set("Angle", 8.0);
    ui.click("Quart de tour à droite");
    ui.settle();
    let g = ui.edit().geometry;
    assert_eq!((g.angle, g.turns), (8.0, 1));
    assert!(is_filled((W as usize, H as usize), &g, g.crop), "no empty corner: {g:?}");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.settle();
    assert_eq!(ui.app().editor.tool, Tool::None);
    let p = ui.app().editor.placement.unwrap();
    assert!(p.image.1 > p.image.0, "the image is now upright");
    // Three entries: frame, angle, turn.
    assert_eq!(lab.entries(), 3);

    let framed = ui.edit();
    ui.click("Recadrer");
    assert_eq!(ui.app().editor.tool, Tool::Crop);
    assert!(!ui.has("Zone réglée") && !ui.has("Tout remettre à zéro"));
    ui.click("Annuler le cadre");
    ui.settle();
    assert_eq!(ui.edit(), exposure(0.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.settle();
    assert_eq!(lab.edit(ui.photo()).0, framed);
    ui.click("Régler");
    assert_eq!(ui.app().editor.tool, Tool::None);
}

#[test]
fn every_kind_of_mask_is_drawn_renamed_copied_and_deleted() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.key(Modifiers::NONE, Key::M);
    ui.click(RADIAL);
    ui.drag(&[ui.at(0.5, 0.5), ui.at(0.6, 0.6), ui.at(0.7, 0.7)]);
    ui.click("+ Masque");
    ui.click(LINEAR);
    ui.drag(&[ui.at(0.5, 0.2), ui.at(0.5, 0.4), ui.at(0.5, 0.6)]);
    ui.click("+ Masque");
    ui.click(BRUSH);
    ui.drag(&[ui.at(0.2, 0.2), ui.at(0.3, 0.2), ui.at(0.4, 0.3)]);
    ui.set("Exposition du masque", 1.5);
    ui.settle();
    let m = ui.edit().masks;
    assert_eq!(m.len(), 3);
    let Shape::Radial { center, radius, .. } = m[0].shape else { panic!() };
    assert!((center[0] - 0.5).abs() < 0.02 && radius[0] > 0.15, "{:?}", m[0].shape);
    let Shape::Linear { from, to } = m[1].shape else { panic!() };
    assert!((from[1] - 0.2).abs() < 0.02 && (to[1] - 0.6).abs() < 0.02);
    let Shape::Brush { strokes } = &m[2].shape else { panic!() };
    assert!(strokes.len() == 1 && strokes[0].points.len() >= 2 && !strokes[0].erase);
    assert_eq!((m[2].tone.exposure, m[0].tone.exposure), (1.5, 0.0));

    // The eraser adds a stroke that removes.
    ui.click("Gommer");
    ui.drag(&[ui.at(0.2, 0.2), ui.at(0.25, 0.2)]);
    let Shape::Brush { strokes } = &ui.edit().masks[2].shape else { panic!() };
    assert!(strokes.len() == 2 && strokes[1].erase);

    let name = m[2].name.clone();
    let at = ui.h.get_by_label(&format!("Masque {name}")).rect().center();
    ui.double_click_at(at);
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.h.event(Event::Text("Ciel".into()));
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::Enter);
    assert_eq!(ui.edit().masks[2].name, "Ciel");

    ui.click("Dupliquer");
    assert_eq!(ui.edit().masks.len(), 4);
    ui.click("Inverser");
    assert!(ui.edit().masks[3].invert);
    ui.click("Supprimer");
    assert_eq!((ui.edit().masks.len(), ui.zone()), (3, None), "back to the photo");
    ui.click("Activer Ciel");
    assert!(!ui.edit().masks[2].enabled && ui.zone().is_none());

    // Moving the radial mask by its centre.
    ui.click(&format!("Masque {}", m[0].name));
    ui.drag(&[ui.at(center[0], center[1]), ui.at(0.45, 0.45), ui.at(0.4, 0.4)]);
    let Shape::Radial { center, .. } = ui.edit().masks[0].shape else { panic!() };
    assert!((center[0] - 0.4).abs() < 0.03, "{center:?}");
    ui.settle();
    assert_eq!(lab.edit(ui.photo()).0, ui.edit());
}

/// Finds the left half of any photo, without a model.
fn fake_detection(ui: &mut Ui, installed: bool) {
    let d = &mut ui.h.state_mut().detection;
    // The download leaves a file: from then on the model is there.
    let there = |folder: &Path, _: Area| folder.join("essai").is_file();
    d.engine = Engine {
        installed: if installed { |_, _| true } else { there },
        download: |folder, _, on| {
            on(1_000_000);
            std::fs::create_dir_all(folder)?;
            Ok(std::fs::write(folder.join("essai"), b"")?)
        },
        find: |_, _, _, area| {
            let left: Vec<f32> = (0..W as usize * H as usize).map(|i| f32::from(i % (W as usize) < W as usize / 2)).collect();
            Ok(Coverage::new(W as usize, H as usize, &if area == Area::Sky { left } else { vec![0.0; left.len()] }))
        },
    };
}

#[test]
fn the_sky_is_found_then_corrected_with_other_shapes() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    fake_detection(&mut ui, false);
    ui.click("+ Masque");
    ui.click(SKY);
    assert!(ui.edit().masks.is_empty() && matches!(ui.app().dialogs[..], [Dialog::Model { .. }]), "asks before any download");
    ui.click("Pas maintenant");
    assert!(ui.app().dialogs.is_empty() && !ui.app().detection.busy());
    ui.click(SKY);
    ui.click("Télécharger");
    ui.wait("the sky", |a| a.editor.zone().is_some());
    ui.settle();
    let m = ui.edit().masks.remove(0);
    assert!(m.name == "Ciel" && matches!(m.shape, Shape::Auto { target: Area::Sky, .. }) && !m.shape.is_pending());

    // Added with the brush, then taken away with an ellipse.
    ui.click("Ajouter");
    ui.click("Ajouter au masque : au pinceau");
    ui.drag(&[ui.at(0.7, 0.5), ui.at(0.8, 0.5), ui.at(0.9, 0.5)]);
    ui.click("Retirer");
    ui.click("Retirer du masque : radial");
    ui.drag(&[ui.at(0.2, 0.5), ui.at(0.25, 0.6), ui.at(0.3, 0.7)]);
    ui.settle();
    let m = ui.edit().masks.remove(0);
    assert_eq!((ui.edit().masks.len(), m.parts.len(), ui.app().editor.part, ui.zone()), (1, 2, 2, Some(0)));
    assert!(matches!(&m.parts[0], Part { shape: Shape::Brush { strokes }, subtract: false } if strokes.len() == 1));
    assert!(matches!(m.parts[1], Part { shape: Shape::Radial { .. }, subtract: true }));
    assert_eq!(lab.edit(ui.photo()).0.masks[0], m, "kept with the photo");

    // Each shape can be chosen, turned around and removed.
    ui.click("Forme 2 : Pinceau, en plus");
    assert!(ui.app().editor.brushing());
    ui.click("Ajouter ou retirer la forme 2");
    assert!(ui.edit().masks[0].parts[0].subtract);
    ui.click("Supprimer la forme 3");
    ui.click("Supprimer la forme 2");
    assert!(ui.edit().masks[0].parts.is_empty());
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit().masks[0].parts.len(), 1);
    // Giving up a shape stays on the mask.
    ui.click("Retirer");
    ui.click("Retirer du masque : linéaire");
    ui.key(Modifiers::NONE, Key::Escape);
    assert_eq!((ui.zone(), ui.app().editor.tool, ui.app().editor.extending), (Some(0), Tool::Mask, None));

    ui.click("+ Masque");
    ui.click(SUBJECT);
    ui.wait("the answer", |a| !a.detection.busy());
    assert!(ui.edit().masks.len() == 1 && ui.says("Aucun sujet"));
}

#[test]
fn a_mask_from_another_photo_finds_its_own_area() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1), &lab.photo("b.dng", 2)]);
    fake_detection(&mut ui, true);
    ui.click("+ Masque");
    ui.click(SKY);
    ui.wait("the sky", |a| a.editor.zone().is_some());
    ui.set("Exposition du masque", 1.0);
    ui.settle();
    ui.h.state_mut().paste.masks = true;
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    ui.h.key_press(Key::ArrowRight);
    ui.wait("the second photo", |a| a.film.at == 1);
    ui.settle();
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    ui.wait("the area", |a| a.editor.session.as_ref().is_some_and(|s| s.edit.masks.first().is_some_and(|m| m.is_active())));
    ui.settle();
    let e = ui.edit();
    assert_eq!((lab.edit(ui.photo()).0, e.masks[0].tone.exposure), (e, 1.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert!(ui.edit().masks.is_empty(), "a single step");
}

/// Four photos; the first one is open, with settings and the sky as a mask, and copied from the library.
fn copied_in_the_library(lab: &Lab, installed: bool) -> (Ui, Vec<Id>) {
    let files: Vec<PathBuf> = (1..=4).map(|i| lab.photo(&format!("{}.dng", ["a", "b", "c", "d"][i - 1]), i as _)).collect();
    let mut ui = lab.open(&files.iter().map(|f| f.as_path()).collect::<Vec<_>>());
    let ids: Vec<Id> = ui.app().film.photos.iter().map(|p| p.id).collect();
    fake_detection(&mut ui, true);
    ui.click("+ Masque");
    ui.click(SKY);
    ui.wait("the sky", |a| a.editor.zone().is_some());
    ui.set("Exposition du masque", 1.0);
    ui.click("Photo entière");
    ui.set("Contraste", 30.0);
    // Not saved yet: the copy takes it all the same.
    fake_detection(&mut ui, installed);
    ui.key(Modifiers::NONE, Key::G);
    ui.wait("the grid", |a| a.library.photos.len() == 4);
    ui.pick(&ids[..1]);
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    ui.wait("the copy", |a| a.clipboard.is_some());
    assert_eq!(ui.app().clipboard.as_ref().unwrap().tone.contrast, 30.0);
    (ui, ids)
}

impl Ui {
    fn pick(&mut self, ids: &[Id]) {
        let l = &mut self.h.state_mut().library;
        l.selected = ids.iter().copied().collect();
        self.steps(2);
    }
    /// The panel of information may show the name too.
    fn photo_menu(&mut self, name: &str) {
        self.h.query_all_by_label(name).min_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).unwrap().click_secondary();
        self.steps(3);
    }
    fn paste_on(&mut self, ids: &[Id]) {
        self.pick(ids);
        self.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    }
}

#[test]
fn settings_are_pasted_on_many_photos_at_once() {
    let lab = Lab::new();
    let (mut ui, ids) = copied_in_the_library(&lab, true);
    let before = lab.entries();
    let first = lab.edit(ids[0]);
    // The photo open in the other tab is part of them.
    ui.paste_on(&ids);
    ui.wait("the paste", |a| a.all_saved());
    assert!(ui.says("Réglages collés sur 3 photos"), "the first one already has them");
    assert_eq!(lab.entries(), before + 1);
    for &p in &ids[1..] {
        let (e, saved) = lab.edit(p);
        assert!(saved && e.tone.contrast == 30.0 && e.masks.is_empty(), "masks only when asked for");
    }
    assert_eq!(lab.edit(ids[0]), first, "its own mask is kept");

    // Cancelled, then done again, all together.
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.wait("the undo", |a| a.library.history.undone.len() == 1);
    assert!(ids[1..].iter().all(|&p| !lab.edit(p).1));
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    ui.wait("the redo", |a| a.library.history.done.len() == 1);
    assert!(ids[1..].iter().all(|&p| lab.edit(p).0.tone.contrast == 30.0));
    ui.paste_on(&ids);
    ui.wait("the answer", |a| a.all_saved());
    assert!(ui.says("Ces photos ont déjà ces réglages."));
    // Same from the menu of the selection.
    ui.h.state_mut().clipboard = None;
    ui.pick(&ids[..1]);
    ui.photo_menu("a.dng");
    ui.click("Copier les réglages");
    ui.wait("the copy", |a| a.clipboard.is_some());
    ui.h.state_mut().clipboard.as_mut().unwrap().vibrance = 7.0;
    ui.pick(&ids[2..]);
    ui.photo_menu("c.dng");
    assert!(!ui.has("Copier les réglages"), "only from one photo");
    ui.click("Coller les réglages");
    ui.wait("the paste", |a| a.all_saved());
    assert!([ids[2], ids[3]].iter().all(|&p| lab.edit(p).0.vibrance == 7.0) && lab.edit(ids[1]).0.vibrance == 0.0);
    ui.pick(&ids[..2]);
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    assert!(ui.says("Choisissez une seule photo"));
}

#[test]
fn the_open_photo_follows_a_paste_made_in_the_library() {
    let lab = Lab::new();
    let (mut ui, ids) = copied_in_the_library(&lab, true);
    ui.h.state_mut().clipboard.as_mut().unwrap().tone.contrast = -20.0;
    ui.paste_on(&ids);
    ui.wait("the paste", |a| a.all_saved() && a.editor.session.as_ref().unwrap().edit.tone.contrast == -20.0);
    assert!(!ui.says("autre programme"));
    // Going on with it is no conflict.
    ui.key(Modifiers::NONE, Key::D);
    ui.settle();
    assert_eq!(ui.edit().tone.contrast, -20.0);
    ui.set("Contraste", 5.0);
    ui.settle();
    assert!(ui.app().dialogs.is_empty() && lab.edit(ui.photo()).0.tone.contrast == 5.0);
}

#[test]
fn thumbnails_follow_a_paste_and_its_undo() {
    let lab = Lab::new();
    let (mut ui, ids) = copied_in_the_library(&lab, true);
    let current = |lab: &Lab| {
        let r = lab.core(Origin::Gui).execute(Request::Thumbnails { photos: ids.clone().into() });
        let Ok(Response::Thumbnails { thumbnails }) = r else { panic!() };
        thumbnails.iter().filter(|t| t.current).count()
    };
    let shown = |ui: &mut Ui| ids[3..].iter().map(|&p| ui.h.state_mut().gallery.get(p, 100.0).map(|t| t.id())).collect::<Vec<_>>();
    ui.wait("the thumbnails", |_| current(&lab) == 4);
    ui.steps(60);
    let before = shown(&mut ui);
    assert!(before.iter().all(|t| t.is_some()));
    ui.h.state_mut().clipboard.as_mut().unwrap().tone.exposure = -3.0;
    ui.paste_on(&ids);
    ui.wait("the paste", |a| a.all_saved());
    ui.wait("their thumbnails", |_| current(&lab) == 4);
    ui.steps(60);
    let after = shown(&mut ui);
    assert_ne!(before, after);
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.wait("the undo", |a| a.library.history.undone.len() == 1);
    ui.wait("their thumbnails", |_| current(&lab) == 4);
    ui.steps(60);
    assert_ne!(shown(&mut ui), after);
}

#[test]
fn a_paste_on_many_photos_finds_the_sky_of_each() {
    let lab = Lab::new();
    let (mut ui, ids) = copied_in_the_library(&lab, false);
    ui.h.state_mut().paste.masks = true;
    ui.paste_on(&ids[1..]);
    assert!(matches!(ui.app().dialogs[..], [Dialog::Model { .. }]));
    ui.click("Pas maintenant");
    assert!(ids[1..].iter().all(|&p| !lab.edit(p).1) && ui.app().all_saved());
    ui.paste_on(&ids[1..]);
    ui.click("Télécharger");
    ui.wait("the paste", |a| !a.library.history.done.is_empty() && a.all_saved());
    for &p in &ids[1..] {
        let m = &lab.edit(p).0.masks[0];
        assert!(m.is_active() && m.tone.exposure == 1.0);
    }
    assert_eq!(ui.app().library.history.done.len(), 1);

    // A photo out of reach does not stop the others, and a cancelled paste changes nothing.
    ui.h.state_mut().clipboard.as_mut().unwrap().tone.contrast = 12.0;
    std::fs::remove_file(lab.path("photos/c.dng")).unwrap();
    ui.paste_on(&ids[1..]);
    ui.wait("the second paste", |a| a.all_saved());
    assert!(ui.says("non calculé sur 1 photo"));
    assert!([ids[1], ids[3]].iter().all(|&p| lab.edit(p).0.tone.contrast == 12.0 && lab.edit(p).0.masks[0].is_active()));
    ui.h.state_mut().clipboard.as_mut().unwrap().tone.contrast = 50.0;
    ui.h.state_mut().detection.engine.find = |_, _, _, _| {
        std::thread::sleep(Duration::from_millis(300));
        Ok(Coverage::new(1, 1, &[1.0]))
    };
    ui.paste_on(&ids[1..]);
    ui.app().tasks.iter().for_each(|t| t.cancel());
    ui.wait("the end", |a| a.all_saved());
    assert!(ui.says("aucune photo n’a été changée") && lab.edit(ids[1]).0.tone.contrast == 12.0);
}

#[test]
fn the_brush_follows_the_wheel_and_the_keys() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.key(Modifiers::NONE, Key::M);
    ui.click(BRUSH);
    ui.settle();
    let at = ui.at(0.5, 0.5);
    let state = |ui: &Ui| (ui.app().editor.brush, ui.app().editor.placement.unwrap().zoom());
    let (first, zoom) = state(&ui);

    // Ctrl sizes the brush, and nothing else.
    ui.wheel_with(Modifiers::COMMAND, at, 40.0);
    let (larger, z) = state(&ui);
    assert!(larger.radius > first.radius * 1.1 && larger.hardness == first.hardness && z == zoom, "{larger:?}");
    ui.wheel_with(Modifiers::COMMAND, at, -80.0);
    assert!(state(&ui).0.radius < first.radius * 0.9 && state(&ui).1 == zoom);

    // Shift softens the edge, and nothing else.
    let (before, _) = state(&ui);
    ui.wheel_with(Modifiers::SHIFT, at, 40.0);
    let (softer, z) = state(&ui);
    assert!((before.hardness - softer.hardness - 0.05).abs() < 0.005 && softer.radius == before.radius && z == zoom, "{softer:?}");
    ui.wheel_with(Modifiers::SHIFT, at, -80.0);
    assert!(state(&ui).0.hardness > before.hardness);

    // Alone, the wheel zooms; so does a pinch. The brush keeps its size on screen.
    let on_screen = |(b, zoom): (chambre_noire::gui::model::mask::Brush, f32)| b.radius * zoom;
    let brush = state(&ui).0;
    let size = on_screen(state(&ui));
    ui.wheel(at, 100.0);
    ui.steps(40);
    let (b, wheeled) = state(&ui);
    assert!(b.hardness == brush.hardness && wheeled > zoom);
    assert!((on_screen((b, wheeled)) / size - 1.0).abs() < 1e-3);
    ui.h.event(Event::Zoom(1.5));
    ui.steps(2);
    let (b, pinched) = state(&ui);
    assert!((on_screen((b, pinched)) / size - 1.0).abs() < 1e-3 && pinched > wheeled * 1.4);
    // Back to the whole image, even from beyond the smallest brush.
    ui.h.event(Event::Zoom(20.0));
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::Z);
    let (b, z) = state(&ui);
    assert!(z == zoom && (b.radius / brush.radius - 1.0).abs() < 1e-3, "{b:?}");

    // Ctrl erases for as long as it is held.
    ui.h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    ui.drag(&[ui.at(0.5, 0.5), ui.at(0.52, 0.5)]);
    ui.h.event(Event::ModifiersChanged(Modifiers::NONE));
    ui.drag(&[ui.at(0.5, 0.5), ui.at(0.52, 0.5)]);
    let Shape::Brush { strokes } = &ui.edit().masks[0].shape else { panic!() };
    assert_eq!(strokes.iter().map(|s| s.erase).collect::<Vec<_>>(), [true, false]);
}

#[test]
fn the_pointer_is_hidden_by_the_brush_over_the_image_only() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.key(Modifiers::NONE, Key::M);
    ui.click(BRUSH);
    ui.settle();
    let hidden = |ui: &Ui| ui.h.output().platform_output.cursor_icon == CursorIcon::None;
    let (image, panel) = (ui.at(0.5, 0.5), ui.slider("Taille").center());
    for (at, expected) in [(image, true), (panel, false), (image, true)] {
        ui.h.event(Event::PointerMoved(at));
        ui.steps(2);
        assert_eq!(hidden(&ui), expected, "{at:?}");
    }
    // Also in the middle of a stroke that leaves the image.
    ui.press(&[image, panel]);
    ui.steps(1);
    assert!(!hidden(&ui));
    ui.release(panel);
}

#[test]
fn a_zone_never_changes_the_settings_of_another() {
    const PHOTO: &str = "Photo entière";
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.add_mask(RADIAL);
    ui.set("Exposition du masque", 1.5);
    assert!(!ui.has("Exposition"), "only one zone at a time");
    let first = ui.edit().masks[0].clone();
    ui.add_mask(LINEAR);
    ui.set("Contraste du masque", 30.0);
    let second = ui.edit().masks[1].clone();

    ui.click(PHOTO);
    assert_eq!((ui.zone(), ui.app().editor.tool), (None, Tool::None));
    ui.set("Exposition", -0.5);
    ui.settle();
    let e = ui.edit();
    assert_eq!((e.tone.exposure, &e.masks), (-0.5, &vec![first.clone(), second.clone()]));
    assert_eq!(lab.edit(ui.photo()).0, e);

    ui.click(&format!("Masque {}", first.name));
    assert_eq!(ui.zone(), Some(0));
    ui.set("Exposition du masque", 1.0);
    let e = ui.edit();
    assert_eq!((e.tone.exposure, e.masks[0].tone.exposure, &e.masks[1]), (-0.5, 1.0, &second));

    // Undoing the creation of the mask being adjusted leads to the photo, not to another mask.
    ui.add_mask(BRUSH);
    assert_eq!(ui.zone(), Some(2));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!((ui.edit().masks.len(), ui.zone()), (2, None));
    // The mask is followed when the list changes above it.
    ui.click(&format!("Masque {}", first.name));
    ui.click("Dupliquer");
    ui.click(&format!("Masque {}", second.name));
    assert_eq!(ui.zone(), Some(2));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!((ui.edit().masks.len(), ui.zone()), (2, Some(1)));
}

#[test]
fn keys_go_from_the_photo_to_the_masks_and_back() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    // Without any mask: offers to add one.
    ui.key(Modifiers::NONE, Key::M);
    assert!(ui.has(RADIAL) && ui.app().editor.tool == Tool::None);
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(!ui.has(RADIAL));
    ui.key(Modifiers::NONE, Key::M);
    ui.click(LINEAR);
    assert!(ui.has("Tracez-le sur l’image, ou Entrée pour le placer au centre."));
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(!ui.has(RADIAL) && ui.app().editor.tool == Tool::None && ui.edit().masks.is_empty());

    ui.add_mask(RADIAL);
    ui.add_mask(LINEAR);
    assert!(!ui.has(RADIAL), "folded once the mask is there");
    ui.click("Masque Radial");
    for back in [Key::Escape, Key::M] {
        ui.key(Modifiers::NONE, back);
        assert_eq!(ui.zone(), None);
        ui.key(Modifiers::NONE, Key::M);
        assert_eq!(ui.zone(), Some(0), "the mask used last");
    }
    ui.key(Modifiers::NONE, Key::W);
    assert_eq!((ui.app().editor.tool, ui.zone()), (Tool::Eyedropper, None));
    ui.key(Modifiers::NONE, Key::M);
    ui.key(Modifiers::NONE, Key::Delete);
    assert_eq!((ui.edit().masks.len(), ui.zone()), (1, None));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!((ui.edit().masks.len(), ui.zone()), (2, None));
}

#[test]
fn each_zone_and_group_is_reset_on_its_own() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    let enabled = |ui: &Ui, name: &str| !ui.h.get_by_label(name).accesskit_node().is_disabled();
    assert!(!ui.has("Remettre à zéro Lumière") && !enabled(&ui, "Tout remettre à zéro"));
    ui.set("Exposition", 1.0);
    ui.click("Couleur");
    ui.set("Vibrance", 20.0);
    ui.set("Saturation", 10.0);
    ui.click("Détail");
    ui.set("Clarté", 15.0);
    ui.set("Netteté", 25.0);
    ui.click("Remettre à zéro Relief");
    assert_eq!((ui.edit().tone.clarity, ui.edit().sharpen), (0.0, 25.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit().tone.clarity, 15.0);
    ui.click("Couleur");
    ui.click("Remettre à zéro Intensité");
    let e = ui.edit();
    assert_eq!((e.vibrance, e.tone.saturation, e.tone.clarity, e.tone.exposure), (0.0, 0.0, 15.0, 1.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    let photo = ui.edit();
    assert_eq!((photo.vibrance, photo.tone.saturation), (20.0, 10.0));

    // The same tabs, for a mask.
    ui.add_mask(RADIAL);
    ui.set("Température du masque", 12.0);
    ui.set("Saturation du masque", 8.0);
    ui.click("Lumière");
    ui.set("Progressivité", 30.0);
    ui.set("Ombres du masque", 40.0);
    let edited = ui.edit();
    ui.click("Remettre à zéro Lumière");
    let m = ui.edit().masks[0].clone();
    assert_eq!((m.tone.shadows, m.temp, m.tone.saturation), (0.0, 12.0, 8.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit(), edited);
    ui.click("Remettre à zéro");
    let e = ui.edit();
    let mut clean = edited.clone();
    (clean.masks[0].temp, clean.masks[0].tone) = (0.0, Default::default());
    assert_eq!(e, clean, "shape and photo are kept");
    assert!(!enabled(&ui, "Remettre à zéro"));
    ui.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(ui.edit(), edited);

    ui.click("Photo entière");
    ui.click("Tout remettre à zéro");
    ui.settle();
    assert_eq!(ui.edit(), exposure(0.0));
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.settle();
    assert_eq!(lab.edit(ui.photo()).0, edited);
}

/// Pixels of the colour of the marks in this rectangle.
fn lamp(image: &image::RgbaImage, r: Rect) -> usize {
    let lit = |x: u32, y: u32| image.get_pixel_checked(x, y).is_some_and(|p| p[0] > 190 && (110..180).contains(&p[1]) && p[2] < 110);
    (r.top() as u32..r.bottom() as u32).flat_map(|y| (r.left() as u32..r.right() as u32).map(move |x| (x, y))).filter(|p| lit(p.0, p.1)).count()
}

/// The Macs of GitHub may have no graphics card at all, not even emulated.
#[cfg(feature = "gpu")]
fn no_drawing() -> bool {
    let none = cfg!(target_os = "macos") && chambre_noire::renderer::adapters().is_empty();
    if none {
        eprintln!("no graphics card, not even emulated: nothing checked");
    }
    none
}

#[test]
#[cfg(feature = "gpu")]
fn changed_zones_and_tabs_are_marked_and_the_tab_is_kept() {
    if no_drawing() {
        return;
    }
    let lab = Lab::new();
    let b = Harness::builder().with_size(vec2(1300.0, 860.0)).with_render_cursor(false).wgpu();
    let mut ui = lab.launch_with(&[&lab.photo("a.dng", 1), &lab.photo("b.dng", 2)], None, b);
    ui.settle();
    // Photo, mask, then the three tabs; the underline of the current tab is left out.
    let marks = |ui: &mut Ui| {
        ui.h.event(Event::PointerMoved(ui.at(0.5, 0.5)));
        ui.steps(3);
        let image = ui.h.render().unwrap();
        let mut found = vec![];
        for (role, name) in [(Role::Button, "Photo entière"), (Role::Button, "Masque Radial"), (Role::Tab, "Lumière"), (Role::Tab, "Couleur"), (Role::Tab, "Détail")] {
            let r = ui.h.query_by_role_and_label(role, name).map(|n| n.rect());
            found.push(r.is_some_and(|r| lamp(&image, r.with_max_y(r.bottom() - 4.0)) > 8));
        }
        found
    };
    assert_eq!(marks(&mut ui), [false; 5]);
    ui.click("Couleur");
    ui.set("Vibrance", 20.0);
    assert_eq!(marks(&mut ui), [true, false, false, true, false]);
    ui.click("Détail");
    ui.set("Texture", 20.0);
    assert_eq!(marks(&mut ui), [true, false, false, true, true]);
    ui.add_mask(RADIAL);
    assert_eq!(ui.app().editor.page, Page::Detail, "kept from a zone to another");
    assert_eq!(marks(&mut ui), [true, false, false, false, false]);
    ui.set("Clarté du masque", 20.0);
    assert_eq!(marks(&mut ui), [true, true, false, false, true]);
    // The notice about automatic settings shows whatever the zone and the tab.
    const NOTICE: &str = "Réglages posés automatiquement. Votre première modification les fera vôtres.";
    assert!(!ui.has(NOTICE));
    ui.settle();
    ui.h.state_mut().editor.automatic = true;
    ui.steps(2);
    assert!(ui.has(NOTICE));
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(ui.has(NOTICE));
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.settle();
    assert_eq!((ui.app().film.at, ui.app().editor.page), (1, Page::Detail), "kept from a photo to another");
    assert_eq!(marks(&mut ui), [false; 5]);
}

#[test]
fn many_masks_leave_room_for_the_settings() {
    let lab = Lab::new();
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.launch_with(&[&file], None, Harness::builder().with_size(vec2(940.0, 600.0)));
    ui.settle();
    for _ in 0..12 {
        ui.add_mask(BRUSH);
    }
    ui.steps(30);
    let rect = |ui: &Ui, role, name: &str| ui.h.get_by_role_and_label(role, name).rect();
    let photo = rect(&ui, Role::Button, "Photo entière");
    let tab = rect(&ui, Role::Tab, "Lumière");
    assert!(tab.top() - photo.bottom() < 120.0, "{photo:?} {tab:?}");
    assert!(tab.bottom() < 380.0, "{tab:?}");
    let shown = |ui: &Ui, name: &str| {
        let r = rect(ui, Role::Button, name);
        r.top() >= photo.bottom() - 1.0 && r.bottom() <= tab.top() + 1.0
    };
    assert!(shown(&ui, "Masque Pinceau 12") && !shown(&ui, "Masque Pinceau"));
    // Back to the first one with the keyboard: the list follows.
    ui.scroll_to("Masque Pinceau");
    ui.click("Masque Pinceau");
    ui.key(Modifiers::NONE, Key::Escape);
    ui.scroll_to("Masque Pinceau 12");
    assert!(!shown(&ui, "Masque Pinceau"));
    ui.key(Modifiers::NONE, Key::M);
    ui.steps(30);
    assert!(ui.zone() == Some(0) && shown(&ui, "Masque Pinceau"));
}

#[test]
fn everything_is_reachable_in_a_small_window() {
    let lab = Lab::new();
    let files = [lab.photo("a.dng", 1), lab.photo("b.dng", 2)];
    let mut ui = lab.launch_with(&[&files[0], &files[1]], None, Harness::builder().with_size(vec2(940.0, 600.0)));
    ui.settle();
    let footer = ui.h.get_by_label("Tout remettre à zéro").rect();
    assert!(footer.bottom() > 570.0 && footer.bottom() <= 600.0, "the panel goes down to the bottom: {footer:?}");
    let strip = ui.h.get_by_label("b.dng").rect();
    assert!(strip.right() <= 940.0 - 316.0 + 1.0, "the thumbnails stay on its left: {strip:?}");
    let bottom = footer.top();
    for (tab, last) in [("Lumière", "Courbe"), ("Couleur", "Intensité Ombres"), ("Détail", "Aberration chromatique")] {
        ui.click(tab);
        let top = ui.h.get_by_role_and_label(Role::Tab, tab).rect().bottom();
        ui.scroll_to(last);
        let r = ui.h.query_all_by_label(last).find(|n| n.accesskit_node().role() != Role::Label).unwrap().rect();
        assert!(r.top() >= top && r.bottom() <= bottom, "{last}: {r:?} between {top} and {bottom}");
    }
}

#[test]
fn presets_are_previewed_applied_saved_and_deleted() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    let name = ui.app().presets.items[0].preset.name.clone();
    ui.h.get_by_label(&name).hover();
    ui.steps(3);
    assert!(ui.app().editor.hovered.is_some());
    assert_eq!(ui.edit(), exposure(0.0), "only the image changes");
    ui.click(&name);
    ui.settle();
    let applied = ui.edit();
    assert!(applied != exposure(0.0));

    ui.click("Enregistrer un preset…");
    ui.h.get_by_label("Nom du preset").type_text("Été");
    ui.steps(2);
    ui.click("Enregistrer");
    let own = |ui: &Ui| ui.app().presets.items.iter().find(|i| i.preset.name == "Été").is_some();
    assert!(own(&ui));
    drop(ui);
    let mut ui = lab.open(&[&lab.photo("b.dng", 2)]);
    ui.click("Été");
    ui.settle();
    assert_eq!(ui.edit().tone, applied.tone);
    ui.click("Supprimer Été");
    assert!(own(&ui), "asks first");
    ui.click("Supprimer");
    assert!(!own(&ui));
}

#[test]
fn lightroom_presets_are_imported_with_their_warnings() {
    let lab = Lab::new();
    let xmp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/lightroom-preset.xmp");
    let picker: Picker = Box::new(move |p| if *p == Purpose::ImportPresets { vec![xmp.clone()] } else { vec![] });
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.launch_with(&[&file], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.settle();
    let n = ui.app().presets.items.len();
    ui.click("Importer de Lightroom…");
    ui.steps(3);
    assert_eq!(ui.app().presets.items.len(), n + 1);
    assert!(matches!(ui.app().dialogs[0], Dialog::Report { .. }));
    ui.click("Fermer");
    assert!(ui.app().dialogs.is_empty());
}

#[test]
fn zoom_pan_and_comparison() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.set("Exposition", -2.0);
    let at = ui.at(0.5, 0.5);
    ui.h.event(Event::PointerMoved(at));
    ui.key(Modifiers::NONE, Key::A);
    ui.settle();
    assert!(ui.app().editor.compare == Compare::Before && ui.app().editor.before.layer.is_some());
    ui.key(Modifiers::NONE, Key::C);
    ui.settle();
    assert_eq!(ui.app().editor.compare, Compare::Split);
    ui.key(Modifiers::NONE, Key::C);
    for _ in 0..4 {
        ui.h.event(Event::Zoom(1.5));
        ui.steps(2);
    }
    ui.settle();
    assert!(ui.app().editor.viewport.zoom != Zoom::Fit);
    let before = ui.app().editor.placement.unwrap().rect().min;
    ui.drag(&[at, at + vec2(20.0, 0.0), at + vec2(40.0, 10.0)]);
    let moved = ui.app().editor.placement.unwrap().rect().min - before;
    assert!((moved - vec2(40.0, 10.0)).length() < 1.5, "{moved:?}");
}

// ---------------------------------------------------------------- other programs

#[test]
fn changes_made_by_another_program_appear() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    lab.change_elsewhere(ui.photo(), exposure(2.0));
    ui.wait("the change", |a| a.editor.session.as_ref().unwrap().edit.tone.exposure == 2.0);
    assert!(ui.says("autre programme") && ui.app().dialogs.is_empty());
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.settle();
    assert_eq!(lab.edit(ui.photo()).0, exposure(0.0));
}

#[test]
fn a_conflict_is_settled_by_the_user() {
    for mine in [true, false] {
        let lab = Lab::new();
        let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
        let id = ui.photo();
        let c = ui.slider("Exposition").center();
        ui.press(&[c, c + vec2(8.0, 0.0), c + vec2(20.0, 0.0)]);
        let e = ui.edit();
        lab.change_elsewhere(id, exposure(-3.0));
        ui.steps(3);
        ui.release(c + vec2(20.0, 0.0));
        ui.wait("the question", |a| matches!(a.dialogs.first(), Some(Dialog::Conflict { .. })));
        assert_eq!(lab.edit(id).0, exposure(-3.0), "nothing is replaced without an answer");
        ui.click(if mine { "Garder les miens" } else { "Prendre les autres" });
        ui.settle();
        let want = if mine { e } else { exposure(-3.0) };
        assert_eq!((ui.edit(), lab.edit(id).0), (want.clone(), want));
    }
}

#[test]
fn a_dng_changed_in_other_software_asks_which_settings_to_keep() {
    let lab = Lab::new();
    let (raw, dng) = (lab.photo("a.dng", 1), lab.path("photos/b.dng"));
    write_dng(&raw, &dng, &exposure(0.5), None, false).unwrap();
    // As Lightroom would do.
    let mut bytes = std::fs::read(&dng).unwrap();
    let (from, to) = (b"crs:Exposure2012=\"+0.50\"", b"crs:Exposure2012=\"-1.20\"");
    let at = bytes.windows(from.len()).position(|w| w == from).unwrap();
    bytes[at..at + to.len()].copy_from_slice(to);
    std::fs::write(&dng, &bytes).unwrap();
    assert!(embedded_edit(&dng).unwrap().unwrap().external.is_some());

    let mut ui = lab.launch(&[&dng]);
    ui.wait("the question", |a| matches!(a.dialogs.first(), Some(Dialog::External { .. })) && a.editor.settled());
    ui.click("Garder les réglages d’ici");
    ui.settle();
    assert_eq!(ui.edit(), exposure(0.5));
    drop(ui);
    let mut ui = lab.open(&[&dng]);
    ui.steps(5);
    assert!(ui.app().dialogs.is_empty(), "asked once only");
    // Another change: a new question.
    let to = b"crs:Exposure2012=\"-0.80\"";
    bytes[at..at + to.len()].copy_from_slice(to);
    std::fs::write(&dng, &bytes).unwrap();
    drop(ui);
    let mut ui = lab.launch(&[&dng]);
    ui.wait("the question", |a| matches!(a.dialogs.first(), Some(Dialog::External { .. })) && a.editor.settled());
    ui.click("Reprendre ceux de l’autre logiciel");
    ui.settle();
    assert_eq!(lab.edit(ui.photo()).0.tone.exposure, -0.8);
}

#[test]
fn a_damaged_catalogue_is_explained_and_replaced() {
    let lab = Lab::new().beside_photos();
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.open(&[&file]);
    ui.set("Exposition", 1.0);
    ui.settle();
    drop(ui);
    let db = lab.dirs().catalog.join("catalogue.db");
    // The last thread to close the catalogue tidies this file away.
    let start = Instant::now();
    while lab.dirs().catalog.join("catalogue.db-wal").exists() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::write(&db, [7u8; 40000]).unwrap();
    let mut ui = lab.launch(&[&file]);
    assert!(matches!(ui.app().status, Status::Failed(_)));
    ui.click("Repartir d’un catalogue vide");
    ui.wait("the photo", |a| a.editor.settled());
    assert_eq!(ui.edit(), exposure(1.0), "settings come back from the file beside the photo");
}

#[test]
fn a_catalogue_of_another_version_is_replaced_when_the_user_asks() {
    let lab = Lab::new().beside_photos();
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.open(&[&file]);
    ui.set("Exposition", 1.0);
    ui.settle();
    let id = ui.photo();
    drop(ui);
    {
        let mut c = lab.core(Origin::Gui);
        let mark = Request::Mark {
            photos: vec![id].into(), rating: Some(4), flag: Some(Flag::Picked), label: Some(Label::Red),
            add_keywords: vec!["mer".into()], remove_keywords: vec![],
        };
        c.execute(mark).unwrap();
        c.execute(Request::CreateCollection { name: "Mer".into(), parent: None, photos: Some(vec![id].into()) }).unwrap();
    }
    let data = lab.dirs().catalog;
    let db = data.join("catalogue.db");
    let backups: Vec<PathBuf> = std::fs::read_dir(data.join("sauvegardes")).unwrap().flatten().map(|e| e.path()).collect();
    for f in backups.iter().chain([&db]) {
        let c = rusqlite::Connection::open(f).unwrap();
        c.pragma_update(None, "user_version", 2).unwrap();
        c.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(())).unwrap();
    }
    let before = std::fs::read(&db).unwrap();

    let picker: Picker = { let f = lab.path("photos"); Box::new(move |_| vec![f.clone()]) };
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    assert!(matches!(ui.app().status, Status::Failed(_)));
    assert!(ui.has("Le catalogue vient d’une autre version") && !ui.has("Réessayer"));
    ui.h.get_by_label("Quitter").click();
    ui.steps(1);
    assert!(commands(&ui).contains(&ViewportCommand::Close));
    assert!(std::fs::read(&db).unwrap() == before, "untouched until the click");

    // Another program still uses it: nothing is deleted, and it can be tried again.
    let other = std::fs::File::open(data.join("catalogue.lock")).unwrap();
    other.lock_shared().unwrap();
    ui.click("Supprimer l’ancien catalogue et en créer un nouveau");
    ui.wait("the refusal", |a| matches!(&a.status, Status::Failed(e) if e.code == Code::Busy));
    assert!(std::fs::read(&db).unwrap() == before);
    drop(other);
    ui.click("Réessayer");
    ui.wait("the question again", |a| matches!(&a.status, Status::Failed(e) if e.code == Code::OtherVersion));
    ui.click("Supprimer l’ancien catalogue et en créer un nouveau");
    ui.wait("the new catalogue", |a| matches!(a.status, Status::Ready) && a.library.loaded);
    assert!(ui.app().library.photos.is_empty() && ui.app().library.nodes.is_empty());
    assert!(backups.iter().all(|b| b.is_file()));

    ui.import_folder();
    ui.wait("the photo", |a| a.library.photos.len() == 1 && matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
    ui.click("Fermer");
    let p = ui.app().library.photos[0].clone();
    assert_eq!((p.marks.rating, p.marks.flag, p.marks.label, p.marks.keywords), (4, Flag::Picked, Label::Red, vec!["mer".to_owned()]));
    assert!(p.edited);
    assert_eq!(lab.edit(p.id).0, exposure(1.0));
}

#[test]
fn a_missing_photo_can_be_found_again() {
    let lab = Lab::new();
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.open(&[&file]);
    ui.set("Exposition", 1.0);
    ui.settle();
    drop(ui);
    let moved = lab.path("ailleurs.dng");
    std::fs::rename(&file, &moved).unwrap();
    let picker: Picker = Box::new(move |_| vec![moved.clone()]);
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.wait("the library", |a| a.library.photos.first().is_some_and(|p| p.missing));
    ui.click("Tout éditer");
    ui.wait("the message", |a| a.editor.failure.as_ref().is_some_and(|f| f.missing));
    ui.click("Indiquer son nouvel emplacement…");
    ui.settle();
    assert_eq!(ui.edit(), exposure(1.0));
}

// ---------------------------------------------------------------- library and export

#[test]
fn a_folder_is_added_browsed_and_edited() {
    let lab = Lab::new();
    for i in 0..5 {
        lab.photo(&format!("p{i}.dng"), i);
    }
    let folder = lab.path("photos");
    let picker: Picker = Box::new(move |_| vec![folder.clone()]);
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.wait("the library", |a| a.library.loaded);
    ui.import_folder();
    ui.wait("the photos", |a| a.library.photos.len() == 5 && matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
    ui.click("Fermer");
    ui.click("p1.dng");
    ui.h.get_by_label("p3.dng").click_modifiers(Modifiers::COMMAND);
    ui.steps(3);
    assert_eq!(ui.app().library.selected.len(), 2);
    ui.click("Éditer ces photos");
    ui.settle();
    assert_eq!(ui.app().film.photos.len(), 2);

    // A collection made elsewhere shows up, and can be edited as a whole, like its group.
    let ids: Vec<Id> = ui.app().film.photos.iter().map(|p| p.id).collect();
    {
        let mut c = lab.core(Origin::Mcp);
        let Response::Created { id: group, .. } = c.execute(Request::CreateGroup { name: "Voyage".into(), parent: None }).unwrap() else { panic!() };
        for (name, photos) in [("Oiseaux", &ids[..1]), ("Tout", &ids[..])] {
            c.execute(Request::CreateCollection { name: name.into(), parent: Some(group), photos: Some(photos.to_vec().into()) }).unwrap();
        }
    }
    ui.key(Modifiers::NONE, Key::G);
    ui.wait("the collections", |a| a.library.nodes.len() == 3);
    ui.click("Déplier Voyage");
    ui.click_on("Collection Oiseaux, 1 photo");
    ui.wait("its photo", |a| a.library.loaded && a.library.photos.len() == 1);
    ui.click("Éditer la collection");
    ui.settle();
    assert!(ui.app().film.title == "Voyage › Oiseaux" && ui.app().film.photos.len() == 1);
    ui.key(Modifiers::NONE, Key::G);
    ui.steps(3);
    ui.click_on("Groupe Voyage, 2 photos");
    ui.wait("the photos of the group, once each", |a| a.library.loaded && a.library.photos.len() == 2);
    ui.click("Éditer le groupe");
    ui.settle();
    assert!(ui.app().film.title == "Voyage" && ui.app().film.photos.len() == 2);
}

/// Voyages { Norvège { Lofoten, Oslo }, Jura }, Animaux {}, Portfolio; four photos in the
/// library, the first one in Oslo.
fn library_with_a_tree(lab: &Lab) -> Vec<Id> {
    let files: Vec<PathBuf> = (0..4).map(|i| lab.photo(&format!("p{i}.dng"), i)).collect();
    let mut c = lab.core(Origin::Gui);
    let Response::FilesAdded { photos, .. } = c.execute(Request::AddFiles { paths: files }).unwrap() else { panic!() };
    let mut add = |name: &str, parent, group, photos: &[Id]| {
        let name = name.to_owned();
        let r = if group { Request::CreateGroup { name, parent } } else { Request::CreateCollection { name, parent, photos: Some(photos.to_vec().into()) } };
        let Response::Created { id, .. } = c.execute(r).unwrap() else { panic!() };
        Some(id)
    };
    let v = add("Voyages", None, true, &[]);
    let n = add("Norvège", v, true, &[]);
    add("Lofoten", n, false, &[]);
    add("Oslo", n, false, &photos[..1]);
    add("Jura", v, false, &[]);
    add("Animaux", None, true, &[]);
    add("Portfolio", None, false, &[]);
    photos
}

#[test]
fn collections_are_filled_and_arranged_with_the_mouse() {
    let lab = Lab::new();
    library_with_a_tree(&lab);
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.loaded && a.library.nodes.len() == 7);
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 0", "Animaux 0", "Portfolio 0"]);
    assert!(ui.has("Groupe Voyages, 1 photo") && !ui.has("Groupe Norvège, 1 photo"), "folded");

    // Three selected photos on a collection: none is missing, and it can be undone.
    ui.click("p1.dng");
    for p in ["p2.dng", "p3.dng"] {
        ui.h.get_by_label(p).click_modifiers(Modifiers::COMMAND);
        ui.steps(2);
    }
    let (from, to) = (ui.place_of("p2.dng"), ui.place_of("Collection Portfolio"));
    ui.press(&[from, from - vec2(12.0, 0.0), to + vec2(20.0, 0.0), to]);
    assert!(ui.app().library.photos.len() == 4);
    ui.release(to);
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 0", "Animaux 0", "Portfolio 3"]);
    assert!(ui.says("3 photos ajoutées à « Portfolio »") && ui.app().library.selected.len() == 3);
    assert_eq!(ui.app().library.place, Place::All, "the grid stays where it was");
    ui.drag(&[from, from - vec2(12.0, 0.0), to]);
    ui.wait("the answer", |a| a.notices.iter().any(|n| n.text == "Déjà dans « Portfolio »"));
    ui.click("Annuler");
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 0", "Animaux 0", "Portfolio 0"]);
    assert!(ui.says("Annulé"));
    ui.click("Rétablir");
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 0", "Animaux 0", "Portfolio 3"]);

    // A photo that is not selected goes alone. Escape gives up.
    let one = ui.place_of("p0.dng");
    ui.press(&[one, one - vec2(12.0, 0.0), to]);
    ui.key(Modifiers::NONE, Key::Escape);
    ui.release(to);
    ui.steps(20);
    assert_eq!(ui.app().library.nodes[6].photos, 3);
    // A group refuses photos, and opens when the pointer stays: its collections are then reached.
    let group = ui.place_of("Groupe Voyages");
    ui.press(&[one, one - vec2(12.0, 0.0), group]);
    ui.steps(20);
    assert!(!ui.has("Collection Jura, 0 photo"), "not at once");
    ui.steps(25);
    assert!(ui.has("Collection Jura, 0 photo"));
    ui.release(group);
    ui.steps(20);
    assert_eq!(ui.app().library.nodes[0].photos, 1, "nothing dropped on the group");
    let jura = ui.place_of("Collection Jura");
    ui.drag(&[one, one - vec2(12.0, 0.0), jura]);
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 1", "Animaux 0", "Portfolio 3"]);

    // Collections and groups: into a group, between two others, back to the main list.
    let (from, to) = (ui.place_of("Collection Portfolio"), ui.place_of("Groupe Animaux"));
    ui.drag(&[from, from - vec2(0.0, 10.0), to]);
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 1", "Animaux 3", "-Portfolio 3"]);
    assert!(ui.says("« Portfolio » déplacé dans « Animaux »"));
    let (from, to) = (ui.place_of("Collection Portfolio"), ui.place_of("Collection Jura"));
    ui.drag(&[from, from - vec2(0.0, 10.0), to - vec2(0.0, 10.0)]);
    ui.wait_tree(&["Voyages 4", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Portfolio 3", "-Jura 1", "Animaux 0"]);
    let (from, to) = (ui.place_of("Groupe Norvège"), ui.place_of("Groupe Voyages"));
    ui.drag(&[from, from - vec2(0.0, 10.0), to - vec2(0.0, 12.0)]);
    ui.wait_tree(&["Norvège 1", "-Lofoten 0", "-Oslo 1", "Voyages 4", "-Portfolio 3", "-Jura 1", "Animaux 0"]);
    let from = ui.place_of("Collection Portfolio");
    let header = ui.place_of("Nouvelle collection") - vec2(110.0, 0.0);
    ui.drag(&[from, from - vec2(0.0, 10.0), header]);
    ui.wait_tree(&["Norvège 1", "-Lofoten 0", "-Oslo 1", "Voyages 1", "-Jura 1", "Animaux 0", "Portfolio 3"]);
    // Never into itself; on its own place, nothing happens.
    let journal = |lab: &Lab| {
        let Response::Journal { entries } = lab.core(Origin::Gui).execute(Request::Journal { after: 0, limit: None }).unwrap() else { panic!() };
        entries.len()
    };
    let n = journal(&lab);
    let (from, to) = (ui.place_of("Groupe Voyages"), ui.place_of("Collection Jura"));
    ui.drag(&[from, from + vec2(0.0, 10.0), to]);
    ui.drag(&[from, from + vec2(0.0, 10.0), from + vec2(0.0, 3.0)]);
    ui.steps(20);
    assert_eq!(journal(&lab), n);
    // One step after the other.
    for _ in 0..4 {
        ui.key(Modifiers::COMMAND, Key::Z);
        ui.wait("the undo", |a| a.notices.iter().any(|n| n.text.starts_with("Annulé")));
        ui.quiet();
    }
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 1", "Animaux 0", "Portfolio 3"]);
    drop(ui);
    // What was open is remembered.
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.loaded && a.library.nodes.len() == 7);
    assert!(ui.has("Collection Jura, 1 photo") && !ui.has("Collection Oslo, 1 photo"));
}

#[test]
fn everything_about_collections_is_reachable_without_dragging() {
    let lab = Lab::new();
    library_with_a_tree(&lab);
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.loaded && a.library.nodes.len() == 7);

    // Created in place, then shown; a name already used is refused as it is typed.
    ui.menu_of("Voyages");
    ui.click("Nouvelle collection ici…");
    ui.type_text("jura");
    assert!(ui.has("Groupe Norvège, 1 photo"), "the group opened");
    ui.key(Modifiers::NONE, Key::Enter);
    assert!(ui.app().library.tree.draft.is_some() && ui.app().library.nodes.len() == 7);
    ui.type_text(" d'hiver");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait("the collection", |a| a.library.nodes.len() == 8);
    ui.steps(5);
    assert_eq!(ui.app().library.title(), "Voyages › jura d'hiver");
    assert!(ui.says("Collection « jura d'hiver » créée"));
    // Next to what is shown.
    ui.click("Nouveau groupe de collections");
    ui.type_text("Suisse");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "-Jura 0", "-jura d'hiver 0", "-Suisse 0", "Animaux 0", "Portfolio 0"]);
    ui.click("Nouvelle collection");
    ui.type_text("Alpes");
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(ui.app().library.tree.draft.is_none() && ui.app().library.nodes.len() == 9);

    // Renamed from the keyboard, letters never act as shortcuts; or from the menu.
    ui.key(Modifiers::NONE, Key::F2);
    for k in [Key::D, Key::G, Key::X] {
        ui.key(Modifiers::NONE, k);
    }
    ui.type_text("Valais");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait("the name", |a| a.library.nodes[6].name == "Valais");
    assert!(ui.app().tab == Tab::Library);
    ui.menu_of("Portfolio");
    ui.click("Renommer…");
    ui.type_text("Choix");
    ui.click_on("Toutes les photos"); // leaving the field keeps the name
    ui.wait("the name", |a| a.library.nodes[8].name == "Choix");

    // Moved from a list of groups; up and down.
    ui.menu_of("Choix");
    ui.click("Déplacer dans…");
    assert!(ui.has("Norvège"));
    ui.click("Norvège");
    ui.click("Déplacer");
    ui.wait_tree(&["Voyages 1", "-Norvège 1", "--Lofoten 0", "--Oslo 1", "--Choix 0", "-Jura 0", "-jura d'hiver 0", "-Valais 0", "Animaux 0"]);
    ui.menu_of("Animaux");
    ui.click("Monter");
    ui.wait("the order", |a| a.library.nodes[0].name == "Animaux");
    ui.menu_of("Voyages");
    ui.click("Déplacer dans…");
    assert!(!ui.has("Norvège") && !ui.has("Valais"), "not into itself");
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(ui.app().dialogs.is_empty());

    // Photos are added and removed from the menu.
    ui.click("p1.dng");
    ui.h.get_by_label("p2.dng").click_modifiers(Modifiers::COMMAND);
    ui.steps(2);
    ui.menu_of("Choix");
    ui.click("Ajouter les 2 photos choisies");
    ui.wait("the photos", |a| a.library.nodes.iter().any(|n| n.name == "Choix" && n.photos == 2));
    ui.click_on("Collection Choix, 2 photos");
    ui.wait("its photos", |a| a.library.loaded && a.library.photos.len() == 2);
    ui.click("p1.dng");
    ui.menu_of("Choix");
    ui.click("Retirer la photo choisie");
    ui.wait("the removal", |a| a.library.photos.len() == 1);
    assert!(ui.says("1 photo retirée de « Choix »"));

    // A collection goes at once, a group asks first; both can be undone.
    ui.menu_of("jura d'hiver");
    ui.click("Supprimer");
    ui.wait("the deletion", |a| a.library.nodes.len() == 8);
    ui.menu_of("Voyages");
    ui.click("Supprimer…");
    ui.wait("the question", |a| matches!(a.dialogs.first(), Some(Dialog::Confirm { .. })));
    assert_eq!(ui.app().library.nodes.len(), 8);
    ui.click("Supprimer");
    ui.wait("the deletion", |a| a.library.nodes.len() == 1);
    assert!(ui.app().library.place == Place::All && ui.says("Groupe « Voyages » supprimé"));
    ui.click("Annuler");
    ui.wait("the undo", |a| a.library.nodes.len() == 8);
    assert!(lab.path("photos/p0.dng").is_file());

    // A group opens as a whole in the edition tab, whatever is shown.
    ui.menu_of("Voyages");
    ui.click("Éditer le groupe");
    ui.settle();
    assert!(ui.app().film.title == "Voyages" && ui.app().film.photos.len() == 2);
}

/// Deep nesting, long names and a thousand elements.
#[test]
fn a_large_tree_stays_readable_and_quick() {
    let lab = Lab::new();
    library_with_a_tree(&lab);
    let mut open = std::collections::BTreeSet::new();
    {
        let db = rusqlite::Connection::open(lab.dirs().catalog.join("catalogue.db")).unwrap();
        let add = |kind: &str, parent: Option<i64>, name: String, i: i64| {
            db.execute("INSERT INTO nodes(kind, parent, name, position) VALUES (?, ?, ?, ?)", rusqlite::params![kind, parent, name, i]).unwrap();
            db.last_insert_rowid()
        };
        db.execute_batch("BEGIN").unwrap();
        for i in 0..90 {
            let g = add("group", None, format!("Groupe {i}"), 100 + i);
            open.insert(g);
            for j in 0..10 {
                add("collection", Some(g), format!("Une collection au nom vraiment très long, numéro {i}.{j}"), j);
            }
        }
        let mut parent = None;
        for i in 0..30 {
            parent = Some(add("group", parent, format!("Niveau {i}"), 300));
            open.extend(parent);
        }
        db.execute_batch("COMMIT").unwrap();
    }
    let mut prefs = Prefs::load(&lab.dirs().config).0;
    prefs.open_groups = open;
    prefs.save(&lab.dirs().config).unwrap();
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.nodes.len() == 1027);
    let start = Instant::now();
    ui.steps(100);
    let each = start.elapsed() / 100;
    println!("1027 nodes, all open: {each:?} a frame");
    assert!(each < Duration::from_millis(60), "{each:?}");
    // Only the visible lines are drawn. During a drag, the list follows the pointer.
    assert!(ui.has("Collection Portfolio, 0 photo") && !ui.has("Groupe Niveau 29, 0 photo"));
    let from = ui.place_of("Collection Portfolio");
    let bottom = pos2(from.x, 795.0);
    ui.press(&[from, from + vec2(0.0, 10.0), bottom]);
    ui.steps(80);
    assert!(ui.app().library.tree.offset > 300.0, "{}", ui.app().library.tree.offset);
    ui.key(Modifiers::NONE, Key::Escape);
    ui.release(bottom);
    assert_eq!(ui.app().library.nodes[6].name, "Portfolio");
    ui.wheel(pos2(from.x, 300.0), -50000.0);
    ui.steps(60);
    let (deep, panel) = (ui.h.get_by_label("Groupe Niveau 29, 0 photo").rect(), ui.h.get_by_label("Replier Niveau 29").rect());
    assert!(panel.left() < deep.left() + deep.width() * 0.45, "the name keeps some room: {panel:?} in {deep:?}");
    // Chosen from the search of the dialog.
    ui.menu_of("Niveau 29");
    ui.click("Déplacer dans…");
    ui.h.get_by_label("Chercher un groupe").focus();
    ui.steps(2);
    ui.type_text("niveau 1");
    ui.click("Niveau 0 › Niveau 1");
    ui.click("Déplacer");
    ui.wait("the move", |a| ancestors(&a.library.nodes, a.library.nodes.iter().find(|n| n.name == "Niveau 29").unwrap().id).len() == 2);
}

/// Name, capture date, camera, lens, ISO, rating, flag, colour, tags.
type Card = (&'static str, &'static str, &'static str, &'static str, u32, u8, Flag, Label, &'static [&'static str]);

const CARDS: [Card; 6] = [
    ("a.dng", "2024-01-10 08:00:00", "Sony A7 IV", "FE 35 mm", 100, 5, Flag::Picked, Label::Red, &["Mer", "Voyage"]),
    ("b.dng", "2025-07-14 10:30:00", "Sony A7 IV", "FE 85 mm", 400, 3, Flag::None, Label::None, &["Forêt"]),
    ("c.dng", "2025-07-15 11:00:00", "Sony A7 V", "FE 35 mm", 100, 0, Flag::None, Label::Blue, &[]),
    ("d.dng", "2025-12-24 20:00:00", "Sony A7 V", "", 12800, 0, Flag::None, Label::None, &["Voyage"]),
    ("e.dng", "2025-03-01 09:00:00", "", "FE 85 mm", 0, 1, Flag::Picked, Label::None, &[]),
    ("f.dng", "", "Sony A7 IV", "FE 35 mm", 200, 0, Flag::Rejected, Label::None, &["Voyage"]),
];

/// Photos with these data and marks, the first three in the collection "Choix"; the latest
/// photos first.
fn library_of_cards(lab: &Lab) -> Vec<Id> {
    let mut prefs = Prefs::load(&lab.dirs().config).0;
    prefs.sort.descending = true;
    prefs.save(&lab.dirs().config).unwrap();
    let files: Vec<PathBuf> = CARDS.iter().enumerate().map(|(i, c)| lab.photo(c.0, i as u32)).collect();
    let mut c = lab.core(Origin::Gui);
    let Response::FilesAdded { photos, .. } = c.execute(Request::AddFiles { paths: files }).unwrap() else { panic!() };
    for (id, card) in photos.iter().zip(CARDS) {
        let mark = Request::Mark {
            photos: vec![*id].into(),
            rating: Some(card.5),
            flag: Some(card.6),
            label: Some(card.7),
            add_keywords: card.8.iter().map(|k| k.to_string()).collect(),
            remove_keywords: vec![],
        };
        c.execute(mark).unwrap();
    }
    c.execute(Request::CreateCollection { name: "Choix".into(), parent: None, photos: Some(photos[..3].to_vec().into()) }).unwrap();
    let db = rusqlite::Connection::open(lab.dirs().catalog.join("catalogue.db")).unwrap();
    for (i, (id, c)) in photos.iter().zip(CARDS).enumerate() {
        db.execute(
            "UPDATE photos SET taken = nullif(?, ''), camera = ?, lens = ?, iso = nullif(?, 0), added = ? WHERE id = ?",
            rusqlite::params![c.1, c.2, c.3, c.4, 1000 - i as i64, id],
        )
        .unwrap();
    }
    photos
}

impl Ui {
    /// First letters of the photos listed, in order.
    fn shown(&self) -> String {
        self.app().library.photos.iter().map(|p| &p.name[..1]).collect()
    }
    fn wait_shown(&mut self, names: &str) {
        let start = Instant::now();
        while self.shown() != names {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?} instead of {names:?}", self.shown());
            self.steps(1);
            std::thread::sleep(Duration::from_millis(3));
        }
        self.steps(3);
    }
    fn selected(&self) -> String {
        let l = &self.app().library;
        l.photos.iter().filter(|p| l.selected.contains(&p.id)).map(|p| &p.name[..1]).collect()
    }
    fn large(&self) -> Option<&str> {
        let l = &self.app().library;
        l.large.and_then(|id| l.photo(id)).map(|p| &p.name[..1])
    }
    /// Types in a field reached by a click.
    fn fill(&mut self, field: &str, text: &str) {
        let at = self.h.query_all_by_label(field).find(|n| n.accesskit_node().role() == Role::TextInput).unwrap_or_else(|| panic!("no field {field}")).rect();
        self.click_at(at.center());
        self.steps(2);
        self.key(Modifiers::COMMAND, Key::A);
        self.type_text(text);
    }
    fn choose(&mut self, list: &str, value: &str) {
        let at = self.h.get_by_role_and_label(Role::ComboBox, list).rect().center();
        self.click_at(at);
        self.steps(4);
        self.click(value);
        self.steps(4);
    }
    fn wait_mark(&mut self, name: &str, what: impl Fn(&chambre_noire::sidecar::Marks) -> bool) {
        self.wait("the mark", |a| a.library.photos.iter().any(|p| p.name == name && what(&p.marks)));
    }
    /// The commands sent are done, and their result shown.
    fn quiet(&mut self) {
        // An answer may lead to another command, such as listing the photos again.
        for _ in 0..3 {
            self.steps(1);
            let done = self.app().flush();
            self.wait("the commands", |_| done.try_recv().is_ok());
        }
    }
    fn text(&self, part: &str) -> bool {
        self.h.query_all_by_label_contains(part).next().is_some()
    }
}

#[test]
fn the_library_is_filtered_and_sorted() {
    let lab = Lab::new();
    library_of_cards(&lab);
    let mut ui = lab.launch(&[]);
    // The rejected one is hidden.
    ui.wait_shown("dcbea");
    ui.wait("the counts", |a| a.library.facets.is_some());
    assert!(ui.text("5 affichées sur 6"));
    ui.click("Montrer les rejetées");
    ui.wait_shown("dcbeaf");
    assert!(ui.text("6 photos"));
    ui.click("Montrer les photos sans drapeau");
    ui.wait_shown("eaf");
    ui.click("Montrer les rejetées");
    ui.wait_shown("ea");
    ui.click("Montrer les retenues");
    ui.wait_shown("");
    assert!(ui.text("Aucune photo ne correspond aux filtres"));
    ui.click("Revoir toutes les photos");
    ui.wait_shown("dcbea");
    assert!(!ui.has("Effacer les filtres"));

    // Name or tag, without accents or case. The letters typed are not shortcuts.
    ui.click("a.dng");
    ui.fill("Chercher un nom ou un tag", "foret");
    ui.wait_shown("b");
    ui.fill("Chercher un nom ou un tag", "px");
    ui.wait_shown("");
    ui.fill("Chercher un nom ou un tag", "voyage");
    ui.wait_shown("da");
    ui.key(Modifiers::NONE, Key::Enter);
    assert!(ui.app().tab == Tab::Library && ui.app().library.photos.iter().all(|p| p.marks.flag != Flag::Rejected));
    ui.click("3 étoiles ou plus");
    ui.wait_shown("a");
    ui.click("Effacer les filtres");
    ui.wait_shown("dcbea");
    ui.click("3 étoiles ou plus");
    ui.wait_shown("ba");
    ui.click("3 étoiles ou plus");
    ui.wait_shown("dcbea");

    // The others, together, with the values of the library.
    ui.click("Plus de filtres");
    ui.choose("Boîtier", "Sony A7 IV");
    ui.wait_shown("ba");
    ui.choose("Objectif", "FE 85 mm");
    ui.wait_shown("b");
    assert!(ui.has("Plus de filtres (2)"));
    ui.choose("Objectif", "Tous");
    ui.wait_shown("ba");
    ui.choose("Boîtier", "Tous");
    ui.choose("ISO", "100");
    ui.wait_shown("ca");
    ui.choose("ISO", "Tous");
    ui.choose("Tag", "Voyage");
    ui.wait_shown("da");
    ui.choose("Tag", "Tous");
    ui.choose("Couleur", "Bleu");
    ui.wait_shown("c");
    ui.choose("Couleur", "Tous");
    ui.fill("Prises à partir du", "2025");
    ui.wait_shown("dcbe");
    ui.fill("Prises jusqu’au", "14/07/2025");
    ui.wait_shown("be");
    ui.fill("Prises jusqu’au", "14/07/2");
    ui.wait_shown("dcbe");

    // With the collection shown.
    ui.click_on("Collection Choix, 3 photos");
    ui.wait_shown("cb");
    assert!(ui.text("2 affichées sur 3"));
    ui.click("Effacer les filtres");
    ui.wait_shown("cba");
    ui.choose("Trier par", "Ordre manuel");
    ui.click("Ordre décroissant");
    ui.wait_shown("abc");
    // A place without its own order keeps the usual one.
    ui.click("Toutes les photos");
    ui.wait_shown("aebcd");

    ui.click("Plus de filtres");
    // Without a value: last, both ways.
    for (key, up, down) in [
        ("Date d’ajout", "edcba", "abcde"),
        ("Nom", "abcde", "edcba"),
        ("Note", "ebacd", "abedc"),
        ("Boîtier", "abcde", "dcbae"),
        ("Objectif", "acebd", "becad"),
        ("ISO", "acbde", "dbcae"),
    ] {
        ui.choose("Trier par", key);
        if ui.app().library.sort.descending {
            ui.click("Ordre décroissant");
        }
        ui.quiet();
        let got = ui.shown();
        ui.click("Ordre croissant");
        ui.quiet();
        assert_eq!((got.as_str(), ui.shown().as_str()), (up, down), "{key}");
    }
    ui.choose("Trier par", "Nom");
    ui.click("Ordre décroissant");
    ui.wait_shown("abcde");
    ui.click("Montrer les photos sans drapeau");
    ui.wait_shown("ae");
    ui.quiet();
    drop(ui);
    // The order is remembered, not the filters.
    let mut ui = lab.launch(&[]);
    ui.wait_shown("abcde");
}

#[test]
fn photos_are_ranked_with_the_panel_and_the_keys() {
    let lab = Lab::new().beside_photos();
    library_of_cards(&lab);
    let mut ui = lab.launch(&[]);
    ui.wait_shown("dcbea");
    assert!(ui.text("Sélectionnez une ou plusieurs photos"));
    ui.click("d.dng");
    ui.wait("the collections of the photo", |a| a.library.inside.as_ref().is_some_and(|i| i.1.is_some()));
    assert!(ui.has("24/12/2025 à 20:00") && ui.has("Sony A7 V") && ui.has("Aucune collection"));

    // Keys, then the panel. The same star, the same colour take them away.
    ui.key(Modifiers::NONE, Key::P);
    ui.wait_mark("d.dng", |m| m.flag == Flag::Picked);
    ui.key(Modifiers::NONE, Key::Num4);
    ui.wait_mark("d.dng", |m| m.rating == 4);
    ui.click("Noter 4 étoiles");
    ui.wait_mark("d.dng", |m| m.rating == 0);
    ui.click("Noter 2 étoiles");
    ui.click("Vert");
    ui.wait_mark("d.dng", |m| (m.rating, m.label) == (2, Label::Green));
    ui.click("Vert");
    ui.click("Sans");
    ui.wait_mark("d.dng", |m| (m.label, m.flag) == (Label::None, Flag::None));
    // The digits of a French keyboard, without the shift key.
    let digit = |key, physical| Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers: Modifiers::NONE };
    ui.h.event(digit(Key::Quote, Key::Num3));
    ui.steps(2);
    ui.wait_mark("d.dng", |m| m.rating == 3);
    ui.quiet();
    let sidecar: serde_json::Value = serde_json::from_slice(&std::fs::read(sidecar_path(&lab.path("photos").join("d.dng"))).unwrap()).unwrap();
    assert!(sidecar.to_string().contains("\"rating\":3"), "{sidecar}");

    // Tags: typed, already used, removed. Several at once with commas; typing is not ranking.
    ui.fill("Ajouter un tag", "Paxu 5, voyage");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait_mark("d.dng", |m| m.keywords == ["Voyage", "Paxu 5"] && m.rating == 3 && m.flag == Flag::None);
    ui.type_text("neige");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait_mark("d.dng", |m| m.keywords.len() == 3);
    ui.click("Enlever le tag Paxu 5");
    ui.click("Ajouter le tag Forêt");
    ui.wait_mark("d.dng", |m| m.keywords == ["Voyage", "neige", "Forêt"]);

    // Several photos: what differs says so.
    ui.click("d.dng");
    ui.h.get_by_label("a.dng").click_modifiers(Modifiers::COMMAND);
    ui.steps(3);
    assert_eq!(ui.selected(), "da");
    assert!(ui.has("2 photos") && ui.has("valeurs différentes"));
    assert!(ui.h.get_by_label("Enlever le tag Mer").rect().width() > 20.0);
    ui.click("Noter 1 étoile");
    ui.wait("both", |a| a.notices.iter().any(|n| n.text == "Note 1 : 2 photos"));
    assert!(ui.app().library.photos.iter().filter(|p| p.marks.rating == 1).count() == 3);
    // The check of the library has a button of that name while it lasts.
    ui.wait("the end of the check", |a| a.tasks.is_empty());
    ui.click("Annuler");
    ui.wait_mark("a.dng", |m| m.rating == 5);
    ui.wait_mark("d.dng", |m| m.rating == 3);
    ui.click("Rétablir");
    ui.wait_mark("a.dng", |m| m.rating == 1);
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.wait_mark("a.dng", |m| m.rating == 5);

    // Flags under the thumbnails: only that photo, not the selection.
    ui.click("Retenir c.dng");
    ui.wait_mark("c.dng", |m| m.flag == Flag::Picked);
    assert_eq!(ui.selected(), "da");
    ui.click("Enlever le drapeau de c.dng");
    ui.wait_mark("c.dng", |m| m.flag == Flag::None);
    ui.click("Rejeter c.dng");
    ui.wait_shown("dbea");
    ui.wait("the message", |a| a.notices.iter().any(|n| n.text == "1 photo rejetée et masquée"));
    // The check of the library has a button of that name while it lasts.
    ui.wait("the end of the check", |a| a.tasks.is_empty());
    ui.click("Annuler");
    ui.wait_shown("dcbea");
    assert_eq!(ui.selected(), "c", "the photo that came back");
    // A selection hidden at once.
    ui.click("d.dng");
    ui.h.get_by_label("b.dng").click_modifiers(Modifiers::SHIFT);
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::X);
    ui.wait_shown("ea");
    ui.quiet();
    assert!(ui.says("3 photos rejetées et masquées"));
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.wait_shown("dcbea");
    // Many keys in a row: nothing blinks, nothing is lost.
    ui.click("e.dng");
    for k in [Key::P, Key::Num1, Key::Num2, Key::U, Key::P, Key::Num5] {
        ui.h.key_press(k);
        ui.steps(1);
    }
    for _ in 0..30 {
        assert!(ui.app().library.photos.iter().any(|p| p.name == "e.dng" && p.marks.rating == 5 && p.marks.flag == Flag::Picked));
        ui.steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Into a collection, without the mouse going through the tree.
    ui.click("Ajouter à…");
    ui.click("Choix");
    ui.click("Ajouter");
    ui.wait_tree(&["Choix 4"]);
    assert!(ui.says("1 photo ajoutée à « Choix »"));
    ui.click_on("Collection Choix, 4 photos");
    ui.wait_shown("cbea");
    ui.click("e.dng");
    ui.click("Retirer");
    ui.wait_shown("cba");
}

#[test]
fn a_photo_is_shown_large_inside_the_library() {
    let lab = Lab::new();
    let ids = library_of_cards(&lab);
    let mut ui = lab.launch(&[]);
    ui.wait_shown("dcbea");
    ui.click("a.dng");
    let at = ui.place_of("c.dng");
    ui.double_click_at(at);
    assert_eq!((ui.large(), ui.selected().as_str(), ui.app().tab == Tab::Library), (Some("c"), "c", true));
    assert!(ui.has("2 / 5") && !ui.has("Plus de filtres"));
    ui.wait("the image", |a| a.shelf.settled(a.library.large.unwrap()));
    assert!(ui.app().shelf.get(ids[2]).unwrap().texture.is_some());
    // Buttons, then arrows, then the strip.
    ui.click("Photo suivante");
    assert_eq!((ui.large(), ui.selected().as_str()), (Some("b"), "b"));
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.key(Modifiers::NONE, Key::ArrowRight);
    assert_eq!(ui.large(), Some("a"));
    assert!(!ui.has("Photo suivante"), "the last one");
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.key(Modifiers::NONE, Key::ArrowLeft);
    ui.click("Photo précédente");
    assert_eq!(ui.large(), Some("b"));
    ui.click("d.dng");
    assert_eq!(ui.large(), Some("d"));
    // Back in three ways; the photo stays selected.
    ui.key(Modifiers::NONE, Key::Escape);
    assert_eq!((ui.large(), ui.selected().as_str()), (None, "d"));
    let open = |ui: &mut Ui, name: &str| {
        let at = ui.place_of(name);
        ui.double_click_at(at);
        ui.steps(3);
    };
    open(&mut ui, "b.dng");
    ui.click("Grille");
    assert_eq!((ui.large(), ui.selected().as_str()), (None, "b"));
    open(&mut ui, "b.dng");
    ui.wait("the image", |a| a.shelf.settled(a.library.large.unwrap()));
    let image = ui.h.get_by_role_and_label(Role::Image, "b.dng").rect().center();
    ui.double_click_at(image);
    assert_eq!(ui.large(), None);

    // Ranking goes on with the next photo; the last one gives way to the previous.
    open(&mut ui, "c.dng");
    ui.key(Modifiers::NONE, Key::P);
    ui.wait_mark("c.dng", |m| m.flag == Flag::Picked);
    assert_eq!(ui.large(), Some("c"), "still listed");
    ui.key(Modifiers::NONE, Key::X);
    assert_eq!((ui.large(), ui.shown().as_str()), (Some("b"), "dbea"));
    ui.wait("the message", |a| a.notices.iter().any(|n| n.text == "1 photo rejetée et masquée"));
    ui.click("Annuler");
    ui.wait_shown("dcbea");
    assert_eq!(ui.large(), Some("c"), "it is back");
    ui.click("a.dng");
    ui.key(Modifiers::NONE, Key::X);
    assert_eq!(ui.large(), Some("e"));
    ui.quiet();
    for k in ["e", "b", "c", "d"] {
        assert_eq!(ui.large(), Some(k));
        ui.key(Modifiers::NONE, Key::X);
    }
    assert_eq!(ui.large(), None);
    ui.quiet();
    assert!(ui.text("Aucune photo ne correspond aux filtres"));
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.wait_shown("d");
    for n in ["dc", "dcb", "dcbe", "dcbea"] {
        ui.quiet();
        ui.key(Modifiers::COMMAND, Key::Z);
        ui.wait_shown(n);
    }

    // Typing a tag here is not browsing nor ranking.
    open(&mut ui, "b.dng");
    ui.fill("Ajouter un tag", "x");
    ui.key(Modifiers::NONE, Key::ArrowLeft);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.wait_mark("b.dng", |m| m.keywords.contains(&"x".to_owned()) && m.flag == Flag::None);
    assert_eq!(ui.large(), Some("b"));
    ui.key(Modifiers::NONE, Key::Escape);
    assert_eq!(ui.large(), Some("b"), "Escape first leaves the field");
    // To the edition tab and back.
    ui.key(Modifiers::NONE, Key::D);
    ui.settle();
    assert!(ui.app().tab == Tab::Edition && ui.photo() == ids[1] && ui.app().film.photos.len() == 5);
    ui.set("Exposition", 2.0);
    ui.settle();
    ui.key(Modifiers::NONE, Key::G);
    assert_eq!((ui.large(), ui.app().tab == Tab::Library), (Some("b"), true));
    ui.key(Modifiers::NONE, Key::G);
    assert_eq!(ui.large(), None);
    // D and Enter, from the grid; the menu too.
    ui.click("e.dng");
    ui.key(Modifiers::NONE, Key::D);
    ui.settle();
    assert_eq!(ui.photo(), ids[4]);
    ui.key(Modifiers::NONE, Key::G);
    ui.click("a.dng");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.settle();
    assert_eq!(ui.photo(), ids[0]);
    ui.key(Modifiers::NONE, Key::G);
    ui.h.get_by_label("c.dng").click_secondary();
    ui.steps(4);
    ui.click("Voir en grand");
    assert_eq!(ui.large(), Some("c"));
}

#[test]
fn a_missing_photo_does_not_stop_browsing() {
    let lab = Lab::new();
    let ids = library_of_cards(&lab);
    std::fs::remove_file(lab.path("photos").join("c.dng")).unwrap();
    let mut ui = lab.launch(&[]);
    ui.wait_shown("dcbea");
    ui.wait("the check", |a| a.library.photos.iter().any(|p| p.missing));
    let at = ui.place_of("d.dng");
    ui.double_click_at(at);
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.wait("the message", |a| a.shelf.get(ids[2]).is_some_and(|i| i.failure.is_some()));
    assert!(ui.has("Photo introuvable") && ui.has("Indiquer son nouvel emplacement…"));
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.wait("the next one", |a| a.shelf.settled(ids[1]) && a.shelf.get(ids[1]).unwrap().texture.is_some());
    assert_eq!(ui.large(), Some("b"));
    // Found again: its image comes by itself.
    ui.key(Modifiers::NONE, Key::ArrowLeft);
    lab.photo("c.dng", 2);
    ui.click("Réessayer");
    ui.wait("the image", |a| a.shelf.get(ids[2]).is_some_and(|i| i.texture.is_some()));
}

/// The large view shows the edits, as the edition tab does.
#[test]
#[cfg(feature = "gpu")]
fn the_large_view_shows_the_edits() {
    if no_drawing() {
        return;
    }
    let lab = Lab::new();
    let ids = library_of_cards(&lab);
    lab.change_elsewhere(ids[1], exposure(-3.0));
    let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_setup(chambre_noire::gui::app::graphics().wgpu_setup);
    let mut ui = lab.launch_with(&[], None, Harness::builder().with_size(vec2(1300.0, 860.0)).with_render_cursor(false).renderer(renderer));
    ui.wait_shown("dcbea");
    let at = ui.place_of("c.dng");
    ui.double_click_at(at);
    let light = |ui: &mut Ui, name: &str| {
        ui.wait("the image", |a| a.library.large.is_some_and(|l| a.shelf.settled(l)));
        ui.steps(3);
        let c = ui.h.get_by_role_and_label(Role::Image, name).rect().center();
        let image = ui.h.render().unwrap();
        (0..100).map(|i| image.get_pixel(c.x as u32 - 50 + i, c.y as u32)[1] as u32).sum::<u32>() / 100
    };
    let plain = light(&mut ui, "c.dng");
    ui.key(Modifiers::NONE, Key::ArrowRight);
    let dark = light(&mut ui, "b.dng");
    assert!(dark * 2 < plain, "{dark} {plain}");
    // Changed by another program while it is shown.
    lab.change_elsewhere(ids[1], exposure(1.0));
    let start = Instant::now();
    while light(&mut ui, "b.dng") <= plain {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The cache of the thumbnails can be lost, and settings may come from elsewhere.
#[test]
fn thumbnails_catch_up_with_the_edits() {
    let lab = Lab::new();
    let ids = library_of_cards(&lab);
    let light = |lab: &Lab, id: Id| {
        let r = lab.core(Origin::Gui).execute(Request::Thumbnails { photos: vec![id].into() });
        let Ok(Response::Thumbnails { thumbnails }) = r else { panic!() };
        let t = &thumbnails[0];
        let img = image::load_from_memory(t.jpeg.as_ref().unwrap()).unwrap().to_luma8();
        (t.current, img.pixels().map(|p| p.0[0] as u64).sum::<u64>() / img.pixels().len() as u64)
    };
    let plain = light(&lab, ids[1]).1;
    lab.change_elsewhere(ids[1], exposure(-3.0));
    assert_eq!(light(&lab, ids[1]), (false, plain));
    for _ in 0..2 {
        let mut ui = lab.launch(&[]);
        ui.wait_shown("dcbea");
        let start = Instant::now();
        while !light(&lab, ids[1]).0 {
            ui.steps(1);
            std::thread::sleep(Duration::from_millis(20));
            assert!(start.elapsed() < Duration::from_secs(20));
        }
        assert!(light(&lab, ids[1]).1 * 2 < plain);
        drop(ui);
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(lab.dirs().catalog.join(format!("vignettes.db{end}")));
        }
    }
}

#[test]
fn everything_in_the_library_is_reachable_in_a_small_window() {
    let lab = Lab::new();
    library_of_cards(&lab);
    let mut ui = lab.launch_with(&[], None, Harness::builder().with_size(vec2(940.0, 600.0)));
    ui.wait_shown("dcbea");
    ui.click("a.dng");
    ui.click("Plus de filtres");
    let inside = |ui: &Ui, name: &str| {
        let r = ui.h.query_all_by_label(name).find(|n| n.accesskit_node().role() != Role::Label).unwrap_or_else(|| panic!("{name}")).rect();
        assert!(r.left() >= 0.0 && r.right() <= 940.5 && r.bottom() <= 600.5 && r.width() > 8.0, "{name}: {r:?}");
    };
    let bar = ["Éditer la photo", "Ajouter à…", "Taille des vignettes", "Trier par", "Montrer les rejetées", "5 étoiles ou plus", "Couleur", "Prises jusqu’au"];
    for name in bar {
        inside(&ui, name);
    }
    assert!(!ui.has("Noter 1 étoile"), "folded on a narrow window");
    ui.click("Classement et informations");
    ui.steps(20);
    for name in bar.into_iter().chain(["Noter 5 étoiles", "Rejetée", "Violet", "Ajouter un tag"]) {
        inside(&ui, name);
    }
    ui.click("Noter 2 étoiles");
    ui.wait_mark("a.dng", |m| m.rating == 2);
    let at = ui.place_of("d.dng");
    ui.double_click_at(at);
    for name in ["Grille", "Éditer la photo", "Photo suivante", "Noter 5 étoiles"] {
        inside(&ui, name);
    }
    // F leaves the whole window to the photo.
    ui.key(Modifiers::NONE, Key::F);
    ui.steps(20);
    assert!(!ui.has("Noter 5 étoiles") && !ui.has("Nouvelle collection"));
    ui.key(Modifiers::NONE, Key::F);
    ui.steps(20);
    assert!(ui.has("Nouvelle collection"));
}

/// Adds 9994 photos without files. `same`: they all have the thumbnail of the first one.
fn many_photos(lab: &Lab, same: bool) {
    let db = rusqlite::Connection::open(lab.dirs().catalog.join("catalogue.db")).unwrap();
    let print = if same { "f.fingerprint" } else { "printf('%02x', p.id % 256) || printf('%030x', p.id)" };
    db.execute_batch(&format!(
        "BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9994)
         INSERT INTO photos(path, path_key, name, taken, camera, lens, iso, focal, aperture, shutter, added, rating, flag, label, keywords)
         SELECT p.path || i, p.path_key || i, 'DSC' || (10000 + i) || '.ARW', datetime(1600000000 + i * 5003, 'unixepoch'), 'Boîtier ' || (i % 7),
             'Objectif ' || (i % 23), 100 * (1 + i % 40), 35, 2.8, 0.01, i, i % 6, CASE i % 9 WHEN 0 THEN 'rejected' WHEN 1 THEN 'picked' ELSE 'none' END,
             'none', json_array('tag ' || (i % 300), 'lieu ' || (i % 50))
         FROM n, (SELECT * FROM photos WHERE name = 'a.dng') p;
         INSERT INTO files(id, size, mtime, fingerprint, missing)
         SELECT p.id, f.size, f.mtime, {print}, 0 FROM photos p, files f JOIN photos a ON a.id = f.id AND a.name = 'a.dng' WHERE p.name LIKE 'DSC%';
         COMMIT;"
    ))
    .unwrap();
}

/// Ten thousand photos: the interface never waits for them.
#[test]
fn ten_thousand_photos_stay_quick() {
    let lab = Lab::new();
    library_of_cards(&lab);
    many_photos(&lab, true);
    // Those that will be ranked need their files; the others are only listed.
    let first = std::fs::read(lab.path("photos").join("a.dng")).unwrap();
    for i in 2000..3000 {
        std::fs::write(lab.path("photos").join(format!("a.dng{i}")), &first).unwrap();
    }
    let start = Instant::now();
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.photos.len() > 8000);
    let opened = start.elapsed();
    ui.wait("the check of the files", |a| a.tasks.is_empty());
    ui.quiet();
    let n = ui.app().library.photos.len();
    // Time of the answer and of the slowest frame.
    let timed = |ui: &mut Ui, act: &mut dyn FnMut(&mut Ui), done: &dyn Fn(&App) -> bool| {
        let start = Instant::now();
        act(ui);
        let mut worst = Duration::ZERO;
        while !done(ui.app()) {
            let l = &ui.app().library;
            let notices: Vec<_> = ui.app().notices.iter().map(|n| &n.text).collect();
            assert!(start.elapsed() < Duration::from_secs(20), "{} photos, {} selected, {:?}, {notices:?}", l.photos.len(), l.selected.len(), l.filters);
            let f = Instant::now();
            ui.steps(1);
            worst = worst.max(f.elapsed());
            std::thread::sleep(Duration::from_millis(1));
        }
        (start.elapsed(), worst)
    };
    let sort = timed(&mut ui, &mut |ui| ui.click("Ordre décroissant"), &|a| a.library.photos[0].shot.taken.as_deref() < Some("2021"));
    let stars = timed(&mut ui, &mut |ui| ui.click("5 étoiles ou plus"), &|a| a.library.photos.len() < 2000);
    let clear = timed(&mut ui, &mut |ui| ui.click("Effacer les filtres"), &|a| a.library.photos.len() == n);
    let text = timed(&mut ui, &mut |ui| ui.fill("Chercher un nom ou un tag", "lieu 12"), &|a| a.library.photos.len() < n);
    ui.click("Effacer les filtres");
    ui.wait("all", |a| a.library.photos.len() == n);
    let middle = pos2(620.0, 500.0);
    let mut frames = vec![];
    for i in 0..60 {
        ui.wheel(middle, if i < 40 { -900.0 } else { -40000.0 });
        let f = Instant::now();
        ui.steps(1);
        frames.push(f.elapsed());
    }
    frames.sort();
    ui.quiet();
    let memory = ui.app().gallery.memory();
    // Marks on many photos at once: shown at once, then recorded.
    ui.fill("Chercher un nom ou un tag", "DSC12");
    ui.wait("some", |a| a.library.photos.len() < 2500);
    ui.quiet();
    ui.key(Modifiers::NONE, Key::Escape);
    ui.key(Modifiers::COMMAND, Key::A);
    let many = ui.app().library.selected.len();
    let mark = timed(&mut ui, &mut |ui| ui.key(Modifiers::NONE, Key::Num4), &|a| a.notices.iter().any(|n| n.text.starts_with("Note 4")));
    println!("10000 photos: shown in {opened:?}; (answer, slowest frame) sort {sort:?}, stars {stars:?}, clear {clear:?}, text {text:?}");
    println!("scrolling: median {:?}, worst {:?} a frame; {} MB of thumbnails; rating {many} photos {mark:?}", frames[30], frames[59], memory >> 20);
    assert!(many > 300);
    assert!([sort, stars, clear, text].iter().all(|t| t.0 < Duration::from_secs(3)), "too slow");
    assert!(frames[30] < Duration::from_millis(60) && memory < 200 << 20);
    // Seen again at the same place after the large view.
    ui.click("Effacer les filtres");
    ui.wait("all", |a| a.library.photos.len() == n);
    ui.quiet();
    ui.wheel(middle, -30000.0);
    ui.steps(40);
    let top = ui.app().library.top.0;
    assert!(top > 100, "{top}");
    let name = ui.app().library.photos[top + 5].name.clone();
    let at = ui.place_of(&name);
    ui.double_click_at(at);
    assert!(ui.app().library.large.is_some());
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.key(Modifiers::NONE, Key::Escape);
    ui.steps(10);
    assert_eq!(ui.app().library.top.0, top);
    assert_eq!(ui.app().library.at(*ui.app().library.selected.first().unwrap()), Some(top + 6));
    // Further away in the large view: the grid follows.
    let at = ui.place_of(&name);
    ui.double_click_at(at);
    for _ in 0..60 {
        ui.h.key_press(Key::ArrowRight);
        ui.steps(1);
    }
    ui.key(Modifiers::NONE, Key::Escape);
    ui.steps(10);
    let last = ui.app().library.photos[top + 65].name.clone();
    assert!(ui.has(&last) && ui.app().library.top.0 > top);
}

/// Ten thousand different thumbnails already made: time to fill the first screen, and to
/// show each page while scrolling. `cargo test --test gui -- --ignored --nocapture thumbnails_speed`
#[test]
#[ignore]
fn thumbnails_speed() {
    let lab = Lab::new();
    library_of_cards(&lab);
    many_photos(&lab, false);
    // Noise and gradients: about 50 KB, as a real photo.
    let jpeg = |id: u32| {
        let mut v = id.wrapping_mul(2654435761) | 1;
        let image = image::RgbImage::from_fn(512, 341, |x, y| {
            v ^= v << 13;
            v ^= v >> 17;
            v ^= v << 5;
            let g = (x / 3 + y / 4) as u8;
            image::Rgb([g.wrapping_add((v % 28) as u8), g / 2 + (v % 28) as u8, 90 + (v % 28) as u8])
        });
        let mut out = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&image).unwrap();
        out
    };
    let samples: Vec<Vec<u8>> = (0..16).map(jpeg).collect();
    println!("thumbnails of {} KB", samples[0].len() / 1024);
    prefill(&lab, &samples);
    for round in ["first", "second"] {
        let mut ui = lab.launch(&[]);
        ui.wait("the library", |a| a.library.photos.len() > 8000);
        let start = Instant::now();
        ui.wait("the first screen", |a| a.gallery.complete());
        let first = start.elapsed();
        ui.wait("the check of the files", |a| a.tasks.is_empty());
        ui.quiet();
        let mut pages = vec![];
        for _ in 0..60 {
            ui.wheel(pos2(620.0, 500.0), -5000.0);
            let start = Instant::now();
            ui.steps(15); // the end of the movement
            loop {
                ui.steps(1);
                if ui.app().gallery.complete() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            pages.push(start.elapsed());
        }
        pages.sort();
        println!("{round} launch: first screen {first:?}; page after a jump: median {:?}, worst {:?}", pages[30], pages[59]);
    }
}

fn prefill(lab: &Lab, samples: &[Vec<u8>]) {
    use chambre_noire::thumbnails::{Cache, Item, key};
    let db = rusqlite::Connection::open(lab.dirs().catalog.join("catalogue.db")).unwrap();
    let mut s = db.prepare("SELECT id, fingerprint FROM files").unwrap();
    let all: Vec<(i64, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    let mut cache = Cache::new(&lab.dirs().catalog);
    for some in all.chunks(100) {
        let items: Vec<Item> = some.iter().map(|(id, print)| Item { key: key(print, None), photo: None, jpeg: &samples[*id as usize % samples.len()] }).collect();
        assert!(cache.put(&items));
    }
}

#[test]
fn photos_are_exported_with_their_last_settings() {
    let lab = Lab::new();
    let out = lab.path("export");
    std::fs::create_dir_all(&out).unwrap();
    let picker: Picker = { let out = out.clone(); Box::new(move |_| vec![out.clone()]) };
    let (a, b) = (lab.photo("a.dng", 1), lab.photo("b.dng", 2));
    let mut ui = lab.launch_with(&[&a, &b], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.settle();
    ui.set("Exposition", 1.0);
    let formats = [(FileFormat::Jpeg, "JPEG", "jpg"), (FileFormat::Tiff16, "TIFF 16 bits", "tif"), (FileFormat::Png16, "PNG 16 bits", "png"), (FileFormat::Dng, "DNG modifiable", "dng")];
    for (i, (f, name, ext)) in formats.into_iter().enumerate() {
        ui.key(Modifiers::COMMAND, Key::E);
        ui.click(name);
        if i == 0 {
            ui.click("Les 2 photos de la bande");
            ui.click("Choisir…");
            ui.steps(2);
        }
        ui.click("Exporter");
        ui.wait("the export", |a| matches!(a.dialogs.first(), Some(Dialog::Exported(_))));
        let Some(Dialog::Exported(r)) = ui.app().dialogs.first() else { unreachable!() };
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!((r.written.len(), ui.app().prefs.export.format), (if i == 0 { 2 } else { 1 }, f));
        assert!(out.join(format!("a.{ext}")).is_file());
        ui.click("Fermer");
    }
    assert_eq!(embedded_edit(&out.join("a.dng")).unwrap().unwrap().edit, exposure(1.0));
    let size = |n: &str| image::image_dimensions(out.join(n)).unwrap();
    assert_eq!((size("a.jpg"), size("b.png".replace('b', "a").as_str())), ((W as u32, H as u32), (W as u32, H as u32)));
}

#[test]
fn removing_photos_of_a_collection_asks_first() {
    let lab = Lab::new();
    let file = lab.photo("a.dng", 1);
    let mut ui = lab.open(&[&file]);
    let id = ui.photo();
    lab.core(Origin::Gui).execute(Request::CreateCollection { name: "Oiseaux".into(), parent: None, photos: Some(vec![id].into()) }).unwrap();
    ui.key(Modifiers::NONE, Key::G);
    ui.wait("the collection", |a| a.library.nodes.len() == 1 && a.library.photos.len() == 1);
    ui.h.get_by_label("a.dng").click_secondary();
    ui.steps(3);
    ui.click("Retirer de la bibliothèque");
    ui.wait("the question", |a| matches!(a.dialogs.first(), Some(Dialog::Confirm { .. })));
    assert_eq!(ui.app().library.photos.len(), 1);
    ui.click("Retirer");
    ui.wait("the removal", |a| a.library.photos.is_empty());
    assert!(file.is_file());
}

#[test]
fn preferences_are_kept() {
    let lab = Lab::new();
    let mut ui = lab.launch(&[]);
    ui.click("Préférences");
    ui.click("Neutre");
    ui.click("115\u{a0}%");
    ui.click("Fermer");
    ui.steps(3);
    let (p, problem) = Prefs::load(&lab.dirs().config);
    assert_eq!((p.look, p.zoom, problem), (Look::Neutral, 1.15, None));
    ui.key(Modifiers::NONE, Key::F1);
    assert!(matches!(ui.app().dialogs[0], Dialog::Shortcuts));
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(ui.app().dialogs.is_empty());
}

#[test]
fn preferences_tell_where_the_library_is() {
    // A usual folder, then one too long to be shown whole.
    for (folder, whole) in [("Mes photos, été", true), ("un dossier au nom assez long, avec des espaces/et un autre dossier au nom tout aussi long", false)] {
        let lab = Lab::new();
        let mut dirs = lab.dirs();
        dirs.catalog = lab.path(folder);
        let launch = Launch { dirs, paths: vec![], picker: None, update: None };
        let h = Harness::builder().with_size(vec2(940.0, 600.0)).with_step_dt(1.0 / 60.0).with_max_steps(8);
        let mut ui = Ui { h: h.build_eframe(|cc| App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch)) };
        // A row of the preferences waits for where the edits are.
        ui.wait("the catalogue", |a| !matches!(a.status, Status::Opening | Status::Upgrading(_)) && a.storage.is_some());
        ui.click("Préférences");
        let file = lab.path(folder).join("catalogue.db");
        assert!(file.is_file());
        let file = file.to_str().unwrap().trim_start_matches(r"\\?\").replace('/', std::path::MAIN_SEPARATOR_STR);
        assert_eq!(ui.has(&file), whole);
        if !whole {
            let node = ui.h.get_by_label_contains("catalogue.db").accesskit_node();
            let shown = node.value().or(node.label()).unwrap();
            let (a, b) = shown.split_once('…').unwrap();
            assert!(file.starts_with(a) && file.ends_with(b) && b.ends_with("catalogue.db"), "{shown}");
        }
        for name in ["Ouvrir le dossier", "Copier le chemin", "Fermer"] {
            let r = ui.h.get_by_label(name).rect();
            assert!(r.left() > 200.0 && r.right() < 740.5 && r.bottom() < 600.0, "{name}: {r:?}");
        }
        ui.h.get_by_label("Copier le chemin").click();
        let mut copied = None;
        for _ in 0..4 {
            ui.h.step();
            copied = copied.or(ui.h.output().platform_output.commands.iter().find_map(|c| match c {
                eframe::egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            }));
        }
        assert_eq!(copied, Some(file));
    }
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl eframe::egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

#[test]
fn photos_and_folders_can_be_dropped_on_the_window() {
    let lab = Lab::new();
    let (a, b) = (lab.photo("a.dng", 1), lab.photo("b.dng", 2));
    let folder = lab.path("autres");
    std::fs::create_dir(&folder).unwrap();
    std::fs::rename(&b, folder.join("b.dng")).unwrap();
    let mut ui = lab.launch(&[]);
    ui.wait("the library", |a| a.library.loaded && a.library.facets.is_some());
    assert!(ui.has("La bibliothèque est vide"));
    // Several things at once, then one more on the window already open.
    let drop = |paths: &[&Path]| paths.iter().map(|p| std::sync::Arc::new(Dropped(p.to_path_buf())) as _).collect();
    ui.h.input_mut().dropped_files = drop(&[&a, &folder]);
    ui.steps(3);
    let film = lab.path("film.mp4");
    std::fs::write(&film, "film").unwrap();
    ui.h.input_mut().dropped_files = drop(&[&film, &a]);
    ui.steps(3);
    assert!(matches!(ui.app().dialogs.as_slice(), [Dialog::Import(f)] if f.sources.len() == 3));
    ui.click("Importer");
    ui.wait("the photos", |a| a.library.photos.len() == 2 && matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
    assert!(ui.has("2 photos ajoutées") && ui.has("1 fichier d’un autre type ignoré") && ui.text("film.mp4"));
}

/// Report, last import, collections, choices kept for the next time.
#[test]
fn photos_are_imported_from_one_window() {
    let lab = Lab::new();
    let files: Vec<PathBuf> = (0..4).map(|i| lab.photo(&format!("{i}.dng"), i)).collect();
    let copies = lab.path("copies");
    {
        let mut c = lab.core(Origin::Gui);
        let Response::FilesAdded { photos: p, .. } = c.execute(Request::AddFiles { paths: files[..2].to_vec() }).unwrap() else { panic!() };
        let marks = Request::Mark { photos: vec![p[0]].into(), rating: None, flag: Some(Flag::Rejected), label: None, add_keywords: vec![], remove_keywords: vec![] };
        c.execute(marks).unwrap();
        lab.photo("ailleurs.dng", 9);
        c.execute(Request::AddFiles { paths: vec![lab.path("photos/ailleurs.dng")] }).unwrap();
    }
    std::fs::write(lab.path("photos/vide.dng"), "").unwrap();
    std::fs::write(lab.path("photos/note.txt"), "note").unwrap();
    let (all, to) = (files.clone(), copies.clone());
    let picker: Picker = Box::new(move |p| match p {
        Purpose::ImportPhotos => [all.clone(), vec![all[0].with_file_name("vide.dng"), all[0].with_file_name("note.txt")]].concat(),
        Purpose::CopyFolder => vec![to.clone()],
        _ => vec![],
    });
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(940.0, 600.0)));
    ui.wait("the library", |a| a.library.photos.len() == 2);
    ui.click("Importer…");
    let ready = |ui: &Ui| !ui.h.get_by_role_and_label(Role::Button, "Importer").accesskit_node().is_disabled();
    assert!(!ready(&ui) && !ui.has("Ouvrir…") && !ui.has("Ajouter un dossier…"));
    ui.click("Choisir des photos…");
    ui.wait("the photos", |a| matches!(a.dialogs.first(), Some(Dialog::Import(f)) if f.sources.len() == 6));
    assert!(ready(&ui) && ui.has("6 photos"));
    ui.click("Collection de l’import");
    ui.click("Nouvelle collection…");
    assert!(!ready(&ui), "it needs a name");
    ui.fill("Nom de la nouvelle collection", "Été");
    assert!(ready(&ui));
    // What a filter hides must not be missing from the result.
    ui.click("Importer");
    ui.wait("the report", |a| matches!(a.dialogs.first(), Some(Dialog::Report { .. })) && a.library.photos.len() == 3);
    assert!(ui.has("Import terminé, avec des erreurs") && ui.has("2 photos ajoutées") && ui.has("2 photos déjà dans la bibliothèque"));
    assert!(ui.has("1 fichier en erreur, non importé") && ui.text("vide.dng : fichier vide") && ui.text("note.txt"));
    assert!(ui.text("gardez les fichiers d’origine"));
    ui.click("Fermer");
    ui.quiet();
    assert_eq!((ui.app().library.place, ui.shown().as_str(), ui.tree()), (Place::Import, "123", vec!["Été 4".to_owned()]));
    assert!(ui.has("1 photo rejetée est masquée."));
    ui.click("Montrer aussi les rejetées");
    ui.wait("the rejected one", |a| a.library.photos.len() == 4);
    ui.click("Revenir à toutes les photos");
    ui.wait("all the photos", |a| a.library.place == Place::All && a.library.photos.len() == 5);
    ui.click("Dernier import");
    ui.wait("the import", |a| a.library.place == Place::Import && a.library.photos.len() == 4);

    // A copy: duplicates are left out, unless asked otherwise. The collection is not kept.
    ui.key(Modifiers::COMMAND, Key::O);
    assert!(matches!(&ui.app().dialogs[0], Dialog::Import(f) if f.collection.is_none() && !f.copy && f.sources.is_empty()));
    ui.click("Choisir des photos…");
    ui.wait("the photos", |a| matches!(a.dialogs.first(), Some(Dialog::Import(f)) if f.sources.len() == 6));
    ui.scroll_to("Enlever vide.dng");
    ui.click("Enlever vide.dng");
    ui.click("Copier vers");
    assert!(!ready(&ui), "it needs a folder");
    ui.click("Choisir…");
    ui.wait("the folder", |a| matches!(a.dialogs.first(), Some(Dialog::Import(f)) if f.to.is_some()));
    ui.click("Ne pas copier les doublons");
    ui.click("Collection de l’import");
    ui.click("Été");
    ui.click("Importer");
    ui.wait("the report", |a| matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
    let Some(Dialog::Report { title, sections }) = ui.app().dialogs.first() else { panic!() };
    assert_eq!(title, "Import terminé", "{sections:?}");
    ui.click("Fermer");
    ui.quiet();
    assert!(copies.is_dir() && files.iter().all(|f| f.is_file()));
    drop(ui);
    let kept = Prefs::load(&lab.dirs().config).0;
    assert!(kept.import_mode == ImportMode::Copy && !kept.skip_duplicates && kept.copy_to == Some(copies));
}

/// The edits kept in the library only, from the preferences.
#[test]
fn edits_can_stay_in_the_library() {
    let lab = Lab::new().beside_photos();
    let files = [lab.photo("a.dng", 1), lab.photo("b.dng", 2)];
    let mut ui = lab.open(&[&files[0], &files[1]]);
    let id = ui.photo();
    ui.set("Exposition", 1.0);
    ui.settle();
    let sidecar = |f: &PathBuf| std::fs::read(chambre_noire::params::sidecar_path(f)).ok();
    let before = sidecar(&files[0]).unwrap();
    let change = |ui: &mut Ui, to: &str, storage: Storage| {
        ui.click("Préférences");
        ui.click(to);
        assert!(matches!(ui.app().dialogs[0], Dialog::Storage { .. }));
        ui.click("Changer");
        ui.wait("the change", |a| a.storage == Some(storage) && !a.changing_storage());
    };
    ui.click("Préférences");
    assert!(ui.text("Les retouches, notes et tags sont enregistrés à côté de chaque photo."));
    assert!(ui.text("mais perdre la bibliothèque ferait perdre les retouches"));
    // Giving up changes nothing and comes back to the preferences.
    ui.click("Dans la bibliothèque seulement");
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(matches!(ui.app().dialogs.as_slice(), [Dialog::Preferences]) && ui.app().storage == Some(Storage::Sidecars));
    ui.click("Fermer");
    change(&mut ui, "Dans la bibliothèque seulement", Storage::Library);
    assert!(ui.text("Ce fichier contient aussi vos retouches, notes et tags."));
    ui.click("Fermer");
    ui.set("Exposition", 2.0);
    ui.settle();
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.settle();
    ui.set("Contraste", 20.0);
    ui.settle();
    assert_eq!((sidecar(&files[0]).unwrap() == before, sidecar(&files[1])), (true, None));
    assert_eq!(lab.edit(id).0, exposure(2.0));
    let saved = || std::fs::read_dir(lab.dirs().catalog.join("sauvegardes")).map_or(0, |d| d.count());
    let n = saved();
    drop(ui);
    assert!(saved() > n, "backed up on closing");
    // The mode belongs to the catalogue: it is still there, until changed back.
    let n = saved();
    let mut ui = lab.launch(&[]);
    ui.wait("the mode", |a| a.storage == Some(Storage::Library) && a.library.photos.len() == 2);
    drop(ui);
    assert_eq!(saved(), n, "nothing changed since");
    let mut ui = lab.launch(&[]);
    ui.wait("the mode", |a| a.storage == Some(Storage::Library));
    change(&mut ui, "À côté de chaque photo", Storage::Sidecars);
    assert_eq!(Edit::load_sidecar(&files[0]).unwrap(), Some(exposure(2.0)));
    assert!(sidecar(&files[1]).is_some());
}

#[test]
fn a_catalogue_with_the_only_edits_is_never_deleted() {
    let lab = Lab::new();
    lab.photo("a.dng", 1);
    lab.core(Origin::Gui).execute(Request::ChangeStorage { to: Storage::Library }).unwrap();
    let db = lab.dirs().catalog.join("catalogue.db");
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.pragma_update(None, "user_version", 2).unwrap();
        c.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(())).unwrap();
    }
    let before = std::fs::read(&db).unwrap();
    let ui = lab.launch(&[]);
    assert!(matches!(&ui.app().status, Status::Failed(e) if e.code == Code::OtherVersionWithEdits));
    assert!(ui.text("le supprimer les ferait perdre") && !ui.text("Supprimer l’ancien catalogue"));
    drop(ui);
    assert!(std::fs::read(&db).unwrap() == before);
}

/// Library of version 4, with its sidecars.
fn old_library() -> Lab {
    let lab = Lab::new();
    for (i, n) in v4::NAMES.iter().enumerate() {
        lab.photo(n, i as u32);
    }
    for (n, s) in v4::NAMES.iter().zip(v4::SIDECARS) {
        std::fs::write(sidecar_path(&lab.path("photos").join(n)), s).unwrap();
    }
    v4::write_v4(&lab.dirs().catalog.join("catalogue.db"), &lab.path("photos"));
    lab
}

fn moved(ui: &mut Ui) {
    ui.wait("the edits in the library", |a| a.storage == Some(Storage::Library) && a.idle() && a.library.photos.len() == 5);
}

#[test]
fn an_older_library_is_upgraded_then_taken_back() {
    let lab = old_library();
    let db = lab.dirs().catalog.join("catalogue.db");
    let mut ui = lab.launch(&[]);
    moved(&mut ui);
    assert!(ui.text("Bibliothèque mise à niveau. L’ancienne est gardée") && ui.text("Les fichiers .cn.json restent à côté des photos"));
    assert!(ui.app().dialogs.is_empty() && lab.edit(2) == (exposure(1.5), true));
    let rate = Request::Mark { photos: vec![5].into(), rating: Some(5), flag: None, label: None, add_keywords: vec![], remove_keywords: vec![] };
    lab.core(Origin::Mcp).execute(rate).unwrap();
    ui.wait("the rating", |a| a.library.photos.iter().any(|p| p.marks.rating == 5));

    ui.click("Préférences");
    assert!(ui.has("Version 4 (application 0.1.0)") && ui.has(&format!("Chambre noire {}", env!("CARGO_PKG_VERSION"))));
    ui.scroll_to("Revenir à cette version…");
    ui.click("Revenir à cette version…");
    assert!(ui.text("Ce que vous avez fait depuis n’y est pas") && ui.text("La bibliothèque actuelle n’est pas perdue") && ui.text("mettra de nouveau cette bibliothèque à niveau"));
    ui.click("Annuler");
    assert!(matches!(ui.app().dialogs.as_slice(), [Dialog::Preferences]));
    ui.scroll_to("Revenir à cette version…");
    ui.click("Revenir à cette version…");
    ui.click("Revenir et rouvrir");
    ui.wait("the older library", |a| matches!(a.status, Status::Ready));
    moved(&mut ui);
    assert!(ui.text("L’ancienne bibliothèque est de retour") && ui.app().dialogs.is_empty());
    assert!(ui.app().library.photos.iter().all(|p| p.marks.rating < 5), "later work is not in it");

    // For an older application: this one closes and does not upgrade it again.
    ui.click("Préférences");
    let kept = ui.app().safety.as_ref().unwrap().kept.clone();
    assert_eq!(kept.iter().map(|k| k.version).collect::<Vec<_>>(), [5, 4]);
    ui.h.state_mut().dialogs = vec![Dialog::TakeBack(kept[1].clone())];
    ui.steps(3);
    ui.click("Revenir et quitter");
    let start = Instant::now();
    while !commands(&ui).contains(&ViewportCommand::Close) {
        assert!(start.elapsed() < Duration::from_secs(20));
        ui.steps(1);
    }
    drop(ui);
    assert!(std::fs::read(&db).unwrap() == std::fs::read(&kept[1].path).unwrap());
}

#[test]
fn a_failed_upgrade_is_explained_and_tried_again() {
    let lab = old_library();
    let dir = lab.dirs().catalog;
    let before = std::fs::read(dir.join("catalogue.db")).unwrap();
    std::fs::write(dir.join("versions"), b"a file where the folder should be").unwrap();
    let mut ui = lab.launch(&[]);
    assert!(matches!(&ui.app().status, Status::Failed(e) if e.code == Code::UpgradeFailed));
    assert!(ui.has("La bibliothèque n’a pas pu être mise à niveau") && ui.text("intacte et complète") && ui.text("mise-a-niveau.log") && ui.has("Quitter"));
    let place = dir.join("catalogue.db").display().to_string();
    assert!(ui.has(place.trim_start_matches(r"\\?\")));
    assert!(std::fs::read(dir.join("catalogue.db")).unwrap() == before);
    std::fs::remove_file(dir.join("versions")).unwrap();
    ui.click("Réessayer");
    ui.wait("the library", |a| matches!(a.status, Status::Ready));
    moved(&mut ui);
}

#[test]
fn a_newer_library_asks_for_a_newer_application() {
    let lab = Lab::new();
    lab.photo("a.dng", 1);
    drop(lab.core(Origin::Gui));
    let db = lab.dirs().catalog.join("catalogue.db");
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.pragma_update(None, "user_version", 99).unwrap();
        c.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(())).unwrap();
    }
    let before = std::fs::read(&db).unwrap();
    let ui = lab.launch(&[]);
    assert!(matches!(&ui.app().status, Status::Failed(e) if e.code == Code::NewerVersion));
    assert!(ui.text("Mettez l’application à jour") && ui.has("Quitter") && !ui.text("upprimer"));
    drop(ui);
    assert!(std::fs::read(&db).unwrap() == before);
}

#[test]
fn a_second_backup_folder_is_chosen_in_the_preferences() {
    let lab = Lab::new();
    let (second, main) = (lab.path("disque"), lab.dirs().catalog.join("sauvegardes"));
    std::fs::create_dir(&second).unwrap();
    let answers = std::sync::Mutex::new(vec![second.clone(), main.clone()]);
    let picker: Picker = Box::new(move |_| answers.lock().unwrap().pop().into_iter().collect());
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.wait("the library", |a| a.idle());
    ui.click("Préférences");
    ui.scroll_to("Second dossier…");
    ui.click("Second dossier…");
    ui.wait("the refusal", |a| a.notices.iter().any(|n| n.text.contains("déjà dans ce dossier")));
    ui.click("Second dossier…");
    let count = || std::fs::read_dir(&second).unwrap().count();
    ui.wait("the copy", |a| a.safety.as_ref().is_some_and(|s| s.second_folder.is_some()));
    ui.quiet();
    assert_eq!(count(), 1);
    assert!(ui.text("est aussi copiée ici"));
    // Without the disk: said once, nothing else stops.
    std::fs::remove_dir_all(&second).unwrap();
    ui.h.state_mut().run(chambre_noire::gui::work::catalog::Purpose::Command, Request::Backup);
    ui.wait("the warning", |a| a.notices.iter().any(|n| n.text.contains("pas dans le second dossier")));
    assert!(matches!(ui.app().status, Status::Ready));
    ui.click("Ne plus l’utiliser");
    assert!(ui.text("Un second dossier, sur un autre disque"));
}

#[test]
fn claude_is_allowed_in_the_preferences() {
    let lab = Lab::new();
    let config = lab.dirs().config;
    let folder = lab.path("pour Claude");
    let picker: Picker = { let f = folder.clone(); Box::new(move |_| vec![f.clone()]) };
    let mut ui = lab.launch_with(&[], Some(picker), Harness::builder().with_size(vec2(1300.0, 860.0)));
    ui.wait("the library", |a| a.storage.is_some());
    ui.click("Préférences");
    let click = |ui: &mut Ui, name: &str| {
        ui.scroll_to(name);
        ui.click(name);
    };
    let read = || Assistant::load(&config).unwrap();
    // Off at first, the rest out of reach; the program is not beside the tests.
    click(&mut ui, "Lui montrer les photos");
    assert_eq!(read(), Assistant::default());
    assert!(ui.text("Désactivé : tout est refusé à Claude") && ui.text("il manque ce programme") && !ui.has("Copier la commande"));
    click(&mut ui, "Autoriser Claude à utiliser Chambre noire");
    assert_eq!(read(), Assistant { enabled: true, ..Default::default() });
    click(&mut ui, "Lui montrer les photos");
    assert!(read().previews && ui.text("elles sont envoyées à Claude, chez Anthropic"));
    click(&mut ui, "Dossier d’export de Claude…");
    ui.wait("the folder", |a| a.safety.as_ref().is_some_and(|s| s.assistant.export_folder.is_some()));
    assert_eq!(read().export_folder, Some(folder));
    click(&mut ui, "Interdire l’export");
    let slider = ui.h.get_by_role_and_label(Role::Slider, "Vous demander en dessous de cette confiance").rect();
    ui.drag(&[slider.center(), slider.center() + vec2(20.0, 0.0), slider.left_center() + vec2(1.0, 0.0)]);
    ui.steps(3);
    assert_eq!(read(), Assistant { enabled: true, previews: true, export_folder: None, threshold: 0.0 });
    // Changed from the command line meanwhile: only what is clicked here changes.
    Assistant { threshold: 0.8, ..read() }.save(&config).unwrap();
    click(&mut ui, "Autoriser Claude à utiliser Chambre noire");
    assert_eq!(read(), Assistant { enabled: false, previews: true, export_folder: None, threshold: 0.8 });

    // The command, once the program is there.
    let safety = ui.h.state_mut().safety.as_mut().unwrap();
    (safety.server, safety.server_found) = (lab.path("l'app/chambre-noire-mcp.exe"), true);
    ui.steps(3);
    ui.scroll_to("Copier la commande");
    ui.h.get_by_label("Copier la commande").click();
    let mut copied = String::new();
    for _ in 0..4 {
        ui.h.step();
        for c in &ui.h.output().platform_output.commands {
            if let eframe::egui::OutputCommand::CopyText(t) = c {
                copied = t.clone();
            }
        }
    }
    assert!(copied.starts_with("claude mcp add --scope user chambre-noire -e 'CHAMBRE_NOIRE_DIR=") && copied.ends_with("chambre-noire-mcp.exe'"), "{copied}");
    assert!(copied.contains(if cfg!(windows) { "l''app" } else { "l'\\''app" }) && !copied.contains(r"\\?\"), "{copied}");

    // A damaged file allows nothing, and can be replaced from here.
    ui.click("Fermer");
    std::fs::write(config.join("assistant.json"), "{").unwrap();
    ui.click("Préférences");
    assert!(ui.text("Désactivé : tout est refusé à Claude") && ui.text("Autorisations de Claude illisibles"));
    click(&mut ui, "Autoriser Claude à utiliser Chambre noire");
    assert_eq!(read(), Assistant { enabled: true, ..Default::default() });
}

// ---------------------------------------------------------------- updates

/// The application among its programs, and a site that offers a newer version.
struct Updated {
    lab: Lab,
    site: Site,
    pending: Pending,
}

const CLICK: &str = "Installer et redémarrer";
const PAGE: &str = "Page des versions";
/// What the announcement of a new version leads to on this computer.
const OFFERED: &str = if cfg!(target_os = "macos") { PAGE } else { CLICK };

impl Updated {
    fn new() -> Updated {
        let u = Updated { lab: Lab::new(), site: Site::new(), pending: Pending::default() };
        programs(&u.app(), "old");
        u.site.publish(newer(), zip(&entries("new")));
        u
    }
    fn app(&self) -> PathBuf {
        self.lab.path("programmes").to_str().unwrap().trim_start_matches(r"\\?\").into()
    }
    fn setup(&self) -> Setup {
        self.site.setup(&self.app().join(MAIN))
    }
    fn launch_with(&self, setup: Setup, b: HarnessBuilder<App>) -> Ui {
        let Start::Run { trial, message } = at_start(&setup.program) else { panic!() };
        let window = window_lock(&setup.program);
        let update = Some(Updating { setup: Ok(setup), trial, message, window, pending: self.pending.clone() });
        let launch = Launch { dirs: self.lab.dirs(), paths: vec![], picker: None, update };
        let h = b.with_step_dt(1.0 / 60.0).with_max_steps(8).build_eframe(|cc| App::new(&cc.egui_ctx, cc.wgpu_render_state.clone(), launch));
        let mut ui = Ui { h };
        ui.wait("the catalogue", |a| !matches!(a.status, Status::Opening | Status::Upgrading(_)) && !a.updates.checking);
        ui
    }
    fn launch(&self) -> Ui {
        self.launch_with(self.setup(), Harness::builder().with_size(vec2(1300.0, 860.0)))
    }
    fn memory(&self) -> Memory {
        Memory::load(&self.lab.dirs().config)
    }
    /// As if the last check was this many hours ago.
    fn hours_ago(&self, h: i64) {
        let mut m = self.memory();
        m.asked = chambre_noire::catalog::now() - h * 3_600_000;
        m.save(&self.lab.dirs().config).unwrap();
    }
    /// Same as below, after a last click: the window may close at the very next frame.
    fn click_and_close(&self, ui: &mut Ui, label: &str) {
        ui.h.query_all_by_label(label).find(|n| n.accesskit_node().role() == Role::Button).unwrap().click();
        self.wait_closing(ui);
    }
    /// Until the window closes for good.
    fn wait_closing(&self, ui: &mut Ui) {
        let start = Instant::now();
        while !commands(ui).contains(&ViewportCommand::Close) {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", ui.app().updates.stage);
            std::thread::sleep(Duration::from_millis(2));
            ui.steps(1);
        }
        assert!(self.pending.lock().unwrap().is_none(), "not before the window is closed");
        eframe::App::on_exit(ui.h.state_mut());
    }
}

#[test]
fn a_new_version_is_announced_once_a_day_and_never_downloaded_alone() {
    let u = Updated::new();
    let ui = u.launch();
    assert!(ui.has(&format!("Chambre noire {} est disponible.", newer())) && ui.text("Recadrage plus rapide.") && ui.has(OFFERED));
    assert_eq!(u.site.count(), 2, "the announcement and its signature");
    drop(ui);
    // Shown again without asking again.
    let mut ui = u.launch();
    assert!(ui.has(OFFERED) && u.site.count() == 2);
    ui.click("Nouveautés");
    assert!(ui.text("Les vignettes des portraits sont droites."));
    ui.click("Plus tard");
    assert!(!ui.has(OFFERED));
    drop(ui);
    let ui = u.launch();
    assert!(!ui.has(OFFERED) && u.site.count() == 2);
    drop(ui);
    u.hours_ago(23);
    drop(u.launch());
    assert_eq!(u.site.count(), 2);
    u.hours_ago(24);
    let mut ui = u.launch();
    assert!(ui.has(OFFERED) && u.site.count() == 4);
    ui.click("Ignorer");
    drop(ui);
    u.hours_ago(48);
    let mut ui = u.launch();
    assert!(!ui.has(OFFERED) && u.site.count() == 6);
    // Still within reach in the preferences.
    ui.click("Préférences");
    assert!(ui.text(&format!("La version {} est disponible.", newer())));
    ui.click("Fermer");
    // An even newer one is announced.
    let v = Version(newer().0, newer().1 + 1, 0);
    u.site.publish(v, zip(&entries("new")));
    u.hours_ago(48);
    drop(ui);
    assert!(u.launch().has(OFFERED));
    assert_eq!(releases::whose(&u.app()), "old");
}

#[test]
fn without_the_check_nothing_is_asked() {
    let u = Updated::new();
    let (mut p, _) = Prefs::load(&u.lab.dirs().config);
    assert!(p.updates, "on at first");
    p.updates = false;
    p.save(&u.lab.dirs().config).unwrap();
    let mut ui = u.launch();
    ui.steps(20);
    assert!(u.site.count() == 0 && u.memory() == Memory::default() && !ui.has(OFFERED));
    // Only when the user asks.
    ui.click("Préférences");
    ui.scroll_to("Vérifier maintenant");
    ui.click("Vérifier maintenant");
    ui.wait("the answer", |a| !a.updates.checking);
    assert!(u.site.count() == 2 && ui.text("Vérifié le") && ui.has(OFFERED));
    ui.click("Chercher une nouvelle version au démarrage");
    ui.steps(3);
    assert!(Prefs::load(&u.lab.dirs().config).0.updates);
}

#[test]
fn problems_of_the_site_stay_in_the_preferences() {
    let u = Updated::new();
    u.site.answers.lock().unwrap().clear();
    let mut ui = u.launch();
    assert!(ui.app().notices.is_empty() && ui.app().updates.stage == Stage::Idle);
    ui.click("Préférences");
    assert!(ui.text("Aucune version n’est publiée pour l’instant."));
    u.site.publish(newer(), zip(&entries("new")));
    u.site.put("update.json.sig", [0; 64]);
    ui.scroll_to("Vérifier maintenant");
    ui.click("Vérifier maintenant");
    ui.wait("the answer", |a| !a.updates.checking);
    assert!(ui.text("n’est pas signée") && !ui.has(CLICK));
    u.site.publish(Version::current(), zip(&entries("new")));
    ui.click("Vérifier maintenant");
    ui.wait("the answer", |a| !a.updates.checking);
    assert!(ui.text("Vous avez la dernière version."));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_click_downloads_saves_and_closes() {
    let u = Updated::new();
    let photo = u.lab.photo("a.dng", 1);
    let mut ui = u.launch();
    ui.h.state_mut().open_paths(vec![photo]);
    ui.wait("the photo", |a| a.editor.ready());
    ui.settle();
    let id = ui.photo();
    let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
    u.site.hold("nouveau.zip", &gate);
    let held = gate.lock().unwrap();
    ui.click(CLICK);
    ui.wait("the first half", |a| matches!(a.updates.stage, Stage::Downloading(n, _) if n > 0));
    // Work goes on meanwhile, and can be the last thing done.
    let c = ui.slider("Exposition").center();
    ui.press(&[c, c + vec2(8.0, 0.0), c + vec2(20.0, 0.0)]);
    let e = ui.edit();
    drop(held);
    u.wait_closing(&mut ui);
    let o = u.pending.lock().unwrap().clone().unwrap();
    assert!(o.to == newer() && o.from == Version::current() && !o.back && o.catalog == u.lab.dirs().catalog && o.folder == Folder(u.app()));
    drop(ui);
    assert_eq!(u.lab.edit(id).0, e);
    assert_eq!((releases::whose(&u.app()), releases::whose(&u.app().join("mise-a-jour/nouveau"))), ("old".into(), "new".into()), "replaced by another program");
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_download_is_stopped_or_refused_without_a_trace() {
    let u = Updated::new();
    let mut ui = u.launch();
    let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
    u.site.hold("nouveau.zip", &gate);
    let held = gate.lock().unwrap();
    ui.click(CLICK);
    ui.wait("the first half", |a| matches!(a.updates.stage, Stage::Downloading(n, _) if n > 0));
    // The preferences stay within reach meanwhile.
    ui.click("Préférences");
    ui.steps(3);
    assert!(matches!(ui.app().dialogs.first(), Some(Dialog::Preferences)));
    ui.click("Fermer");
    ui.click("Annuler");
    assert!(ui.app().updates.stage == Stage::Idle && ui.has(CLICK));
    drop(held);
    // Its thread lets go of the folder.
    let lock = || std::fs::File::open(u.app().join("mise-a-jour/verrou")).unwrap().try_lock().is_ok();
    ui.wait("the end of the download", |_| lock());
    assert!(!u.app().join("mise-a-jour/archive.zip").exists() && ui.app().updates.stage == Stage::Idle);
    u.site.put("nouveau.zip", "something else");
    ui.click(CLICK);
    ui.wait("the refusal", |a| matches!(&a.updates.stage, Stage::Failed(f) if f.kind == Kind::Refused));
    assert!(ui.text("n’a pas la taille annoncée") && ui.has("Page des versions") && ui.has("Réessayer"));
    ui.click("Fermer");
    assert!(ui.app().updates.stage == Stage::Idle && commands(&ui).is_empty());
    assert_eq!(releases::whose(&u.app()), "old");
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn other_programs_must_be_closed_before_an_update() {
    let u = Updated::new();
    let mut ui = u.launch();
    let other = window_lock(&u.app().join(MAIN));
    ui.click(CLICK);
    assert!(ui.text("Fermez d’abord") && ui.text("l’autre fenêtre de Chambre noire") && u.site.count() == 2, "nothing is downloaded yet");
    ui.steps(3);
    drop(other);
    // Opened during the download: it is not downloaded again.
    let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
    u.site.hold("nouveau.zip", &gate);
    let held = gate.lock().unwrap();
    ui.click("Réessayer");
    ui.wait("the first half", |a| matches!(a.updates.stage, Stage::Downloading(n, _) if n > 0));
    let other = window_lock(&u.app().join(MAIN));
    drop(held);
    ui.wait("the message", |a| matches!(&a.updates.stage, Stage::Failed(f) if f.kind == Kind::Busy));
    let n = u.site.count();
    drop(other);
    u.click_and_close(&mut ui, "Réessayer");
    assert!(u.pending.lock().unwrap().is_some() && u.site.count() == n);
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn an_update_waits_for_the_work_under_way() {
    let u = Updated::new();
    let mut ui = u.launch();
    // Something is being typed.
    let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
    u.site.hold("nouveau.zip", &gate);
    let held = gate.lock().unwrap();
    ui.click(CLICK);
    ui.wait("the first half", |a| matches!(a.updates.stage, Stage::Downloading(n, _) if n > 0));
    ui.key(Modifiers::NONE, Key::F1);
    drop(held);
    ui.wait("the end of the download", |a| a.updates.stage == Stage::Ready);
    ui.key(Modifiers::NONE, Key::Escape);
    assert!(ui.text("est prête") && !commands(&ui).contains(&ViewportCommand::Close));
    u.click_and_close(&mut ui, "Redémarrer");
    assert!(u.pending.lock().unwrap().is_some());
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn an_update_never_costs_settings_that_cannot_be_saved() {
    let u = Updated::new();
    let photo = u.lab.photo("a.dng", 1);
    let mut ui = u.launch();
    ui.h.state_mut().open_paths(vec![photo]);
    ui.wait("the photo", |a| a.editor.ready());
    ui.settle();
    let id = ui.photo();
    u.lab.core(Origin::Mcp).execute(Request::RemoveFromLibrary { photos: vec![id].into(), confirm: true }).unwrap();
    ui.set("Exposition", 1.0);
    ui.wait("the message", |a| matches!(a.dialogs.first(), Some(Dialog::SaveFailed { .. })));
    ui.key(Modifiers::NONE, Key::Escape);
    ui.click(CLICK);
    ui.wait("the question", |a| a.updates.staged.is_some() && matches!(a.dialogs.first(), Some(Dialog::SaveFailed { .. })));
    ui.steps(5);
    assert!(ui.app().updates.stage == Stage::Ready && ui.app().updates.order.is_none() && !commands(&ui).contains(&ViewportCommand::Close));
    ui.click("Quitter sans les enregistrer");
    eframe::App::on_exit(ui.h.state_mut());
    assert!(u.pending.lock().unwrap().is_none(), "leaving is not installing");
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_program_that_cannot_be_replaced_says_so() {
    let u = Updated::new();
    let mut ui = u.launch_with(Setup { trial: false, ..u.setup() }, Harness::builder().with_size(vec2(1300.0, 860.0)));
    assert!(ui.text("est disponible") && ui.text("dossier temporaire") && ui.has("Page des versions") && !ui.has(CLICK));
    ui.click("Préférences");
    assert!(!ui.has(CLICK));
}

/// Announced like elsewhere, but the user downloads it and puts it in place.
#[test]
fn a_mac_leads_to_the_page_of_the_versions() {
    let u = Updated::new();
    let here = chambre_noire::update::platform().unwrap();
    u.site.sign(&releases::manifest(newer(), "nouveau.zip", b"x").replace(here, "macos-arm64"));
    // Never offered there, even if it is found.
    let kept = u.app().join("version-precedente");
    programs(&kept, "older");
    std::fs::write(kept.join("version.json"), serde_json::json!({ "format": 1, "version": "0.0.9", "catalog_version": 5, "files": PROGRAMS }).to_string()).unwrap();
    let files = || std::fs::read_dir(u.app()).unwrap().count();
    let before = files();
    let mut ui = u.launch_with(Setup { platform: Some("macos-arm64"), ..u.setup() }, Harness::builder().with_size(vec2(1300.0, 860.0)));
    assert!(ui.text("est disponible") && ui.text("dossier Applications") && !ui.has(CLICK));
    ui.h.get_by_label(PAGE).click();
    let mut opened = vec![];
    for _ in 0..4 {
        ui.h.step();
        for c in &ui.h.output().platform_output.commands {
            if let eframe::egui::OutputCommand::OpenUrl(o) = c {
                opened.push(o.url.clone());
            }
        }
    }
    assert_eq!(opened, [chambre_noire::update::RELEASES]);
    // Nothing starts, even if it is asked for.
    ui.h.state_mut().install_update();
    ui.steps(3);
    assert!(ui.app().updates.stage == Stage::Idle && u.site.count() == 2);
    ui.click("Préférences");
    ui.scroll_to("Vérifier maintenant");
    assert!(!ui.has(CLICK) && !ui.text("Revenir à la version"));
    assert_eq!((files(), releases::whose(&u.app())), (before, "old".into()));
}

/// Files as an update leaves them once the new version is in place.
fn on_trial(u: &Updated, state: &str) {
    let work = u.app().join("mise-a-jour");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("essai"), b"").unwrap();
    let j = serde_json::json!({ "format": 1, "state": state, "from": "0.0.1", "to": Version::current(), "catalog": u.lab.dirs().catalog, "catalog_version": null, "args": [], "tries": 1, "asked": false, "reason": null, "added": [], "begun": false });
    std::fs::write(work.join("journal.json"), j.to_string()).unwrap();
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn a_new_version_says_that_it_works_once_the_library_is_open() {
    let u = Updated::new();
    on_trial(&u, "trying");
    // The previous application watches.
    let supervisor = std::fs::File::create(u.app().join("mise-a-jour/verrou")).unwrap();
    supervisor.lock().unwrap();
    let trial = u.app().join("mise-a-jour/essai");
    // It cannot open the library: the user is told, and nothing is confirmed.
    std::fs::create_dir_all(u.lab.dirs().catalog).unwrap();
    let db = u.lab.dirs().catalog.join("catalogue.db");
    std::fs::write(&db, vec![b'x'; 8192]).unwrap();
    let mut ui = u.launch();
    ui.steps(5);
    assert!(trial.exists() && u.app().join("mise-a-jour/attente").exists() && ui.has("Revenir à la version précédente"));
    std::fs::remove_file(&db).unwrap();
    ui.click("Réessayer");
    ui.wait("the library", |a| matches!(a.status, Status::Ready) && a.updates.trial.is_none());
    assert!(!trial.exists() && !u.app().join("mise-a-jour/attente").exists());
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_user_goes_back_from_the_preferences() {
    let u = Updated::new();
    let kept = u.app().join("version-precedente");
    programs(&kept, "older");
    let about = |catalog: i64| std::fs::write(kept.join("version.json"), serde_json::json!({ "format": 1, "version": "0.0.9", "catalog_version": catalog, "files": PROGRAMS }).to_string()).unwrap();
    about(4);
    let mut ui = u.launch();
    let ask = |ui: &mut Ui| {
        ui.click("Préférences");
        ui.scroll_to("Revenir à la version 0.0.9…");
        ui.click("Revenir à la version 0.0.9…");
    };
    // Its library is not there any more.
    ask(&mut ui);
    assert!(ui.text("Impossible"));
    ui.click("Revenir et redémarrer");
    assert!(ui.app().updates.order.is_none());
    ui.click("Annuler");
    ui.click("Fermer");
    // Nothing is lost when the library did not change.
    about(5);
    ask(&mut ui);
    assert!(ui.text("Votre bibliothèque ne change pas") && !ui.text("n’y est pas"));
    u.click_and_close(&mut ui, "Revenir et redémarrer");
    let o = u.pending.lock().unwrap().clone().unwrap();
    assert!(o.back && o.to == Version(0, 0, 9) && o.from == Version::current());
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn going_back_tells_what_an_older_library_lacks() {
    let mut u = Updated::new();
    u.lab = old_library();
    programs(&u.app(), "old");
    let kept = u.app().join("version-precedente");
    programs(&kept, "older");
    std::fs::write(kept.join("version.json"), r#"{ "format": 1, "version": "0.1.0", "catalog_version": 4, "files": ["PROGRAM"] }"#.replace("PROGRAM", MAIN)).unwrap();
    let mut ui = u.launch();
    moved(&mut ui);
    ui.click("Préférences");
    ui.scroll_to("Revenir à la version 0.1.0…");
    ui.click("Revenir à la version 0.1.0…");
    assert!(ui.text("Ce que vous avez fait depuis n’y est pas") && ui.text("mise de côté"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "nothing is replaced there")]
fn the_former_version_explains_its_return() {
    let u = Updated::new();
    let m = Message { text: "La mise à jour a été annulée.".into(), error: true, refused: Some(newer()) };
    Folder(u.app()).message(&m);
    let ui = u.launch();
    assert!(ui.says("La mise à jour a été annulée."));
    assert!(u.site.count() == 2 && !ui.has(CLICK), "not offered again by itself");
    drop(ui);
    assert!(u.launch().app().notices.is_empty(), "said once");
}

/// `SHOTS=folder cargo test --test gui -- --ignored captures_of_the_updates`
#[test]
#[ignore]
fn captures_of_the_updates() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let shot = |ui: &mut Ui, name: &str| {
        ui.steps(40);
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    let fail = |text: &str, kind| Stage::Failed(chambre_noire::update::Failure::new(kind, text));
    for (w, h) in [(1440.0, 900.0), (940.0, 600.0)] {
        let u = Updated::new();
        let kept = u.app().join("version-precedente");
        programs(&kept, "older");
        std::fs::write(kept.join("version.json"), serde_json::json!({ "format": 1, "version": "0.2.0", "catalog_version": 5, "files": PROGRAMS }).to_string()).unwrap();
        for i in 0..6 {
            u.lab.photo(&format!("{i}.dng"), i);
        }
        u.lab.core(Origin::Gui).execute(Request::Import(chambre_noire::import::ImportRequest::in_place(u.lab.path("photos")))).unwrap();
        let mut ui = u.launch_with(u.setup(), Harness::builder().with_size(vec2(w, h)).with_render_cursor(false).wgpu());
        ui.wait("the photos", |a| a.library.photos.len() == 6);
        let size = format!("{w}x{h}");
        shot(&mut ui, &format!("1-annonce-{size}"));
        ui.click("Nouveautés");
        shot(&mut ui, &format!("2-nouveautes-{size}"));
        ui.click("Nouveautés");
        for (name, stage) in [
            ("3-telechargement", Stage::Downloading(12_000_000, 27_000_000)),
            ("4-prete", Stage::Ready),
            ("5-fermer", fail("Fermez d’abord, puis réessayez :\n• Claude, qui utilise l’outil MCP de Chambre noire (chambre-noire-mcp)\n• l’autre fenêtre de Chambre noire", Kind::Busy)),
            ("6-refus", fail("Le fichier téléchargé est abîmé ou a été modifié. Il n’est pas utilisé.", Kind::Refused)),
        ] {
            ui.h.state_mut().updates.stage = stage;
            shot(&mut ui, &format!("{name}-{size}"));
        }
        ui.h.state_mut().updates.stage = Stage::Idle;
        ui.steps(3);
        ui.click("Préférences");
        ui.scroll_to("Revenir à la version 0.2.0…");
        shot(&mut ui, &format!("7-preferences-{size}"));
        ui.click("Revenir à la version 0.2.0…");
        shot(&mut ui, &format!("8-revenir-{size}"));
        drop(ui);
        let mut ui = u.launch_with(Setup { trial: false, ..u.setup() }, Harness::builder().with_size(vec2(w, h)).with_render_cursor(false).wgpu());
        shot(&mut ui, &format!("9-ailleurs-{size}"));
        drop(ui);
        rusqlite::Connection::open(u.lab.dirs().catalog.join("catalogue.db")).unwrap().pragma_update(None, "user_version", 99).unwrap();
        shot(&mut u.launch_with(u.setup(), Harness::builder().with_size(vec2(w, h)).with_render_cursor(false).wgpu()), &format!("10-plus-recente-{size}"));
    }
}

/// Commands sent to the window by the last frame.
fn commands(ui: &Ui) -> Vec<ViewportCommand> {
    ui.h.output().viewport_output.values().flat_map(|v| v.commands.clone()).collect()
}

#[test]
fn closing_waits_for_the_last_save() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    let id = ui.photo();
    let c = ui.slider("Exposition").center();
    ui.press(&[c, c + vec2(8.0, 0.0), c + vec2(20.0, 0.0)]);
    let e = ui.edit();
    let close = |ui: &mut Ui| {
        let root = ui.h.input().viewport_id;
        ui.h.input_mut().viewports.get_mut(&root).unwrap().events.push(ViewportEvent::Close);
        ui.steps(1);
    };
    close(&mut ui);
    assert!(commands(&ui).contains(&ViewportCommand::CancelClose), "{:?}", commands(&ui));
    let start = Instant::now();
    while !commands(&ui).contains(&ViewportCommand::Close) {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(2));
        ui.steps(1);
    }
    assert_eq!(lab.edit(id).0, e);
}

#[test]
fn settings_that_cannot_be_saved_are_not_lost() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    let id = ui.photo();
    // The photo leaves the library behind our back: nowhere to record its settings.
    lab.core(Origin::Mcp).execute(Request::RemoveFromLibrary { photos: vec![id].into(), confirm: true }).unwrap();
    ui.set("Exposition", 1.0);
    ui.wait("the message", |a| matches!(a.dialogs.first(), Some(Dialog::SaveFailed { .. })));
    ui.click("Plus tard");
    assert_eq!(ui.edit(), exposure(1.0));
    assert!(!ui.app().all_saved());
}

#[test]
fn the_graphics_card_can_be_tried_again_after_a_failure() {
    let lab = Lab::new();
    let mut ui = lab.open(&[&lab.photo("a.dng", 1)]);
    ui.app().out.send(chambre_noire::gui::work::Event::EngineFailed("device lost".into()));
    ui.steps(3);
    assert!(ui.says("carte graphique") && !ui.says("device lost"));
    ui.click("Réessayer la carte graphique");
    ui.wait("the engine", |a| !a.engine.is_empty() && a.notices.is_empty());
}

/// Image of the window with the photo computed on the device of the interface, then by the CPU.
#[test]
#[cfg(feature = "gpu")]
fn images_left_on_the_graphics_card_have_the_same_colours() {
    if no_drawing() {
        return;
    }
    use chambre_noire::gui::{app::graphics, editor::Texture};
    let look = |mode: Mode| {
        let lab = Lab::new();
        let c = Choice { mode, adapter: None };
        Prefs { renderer: Settings { preview: c.clone(), export: c }, ..Default::default() }.save(&lab.dirs().config).unwrap();
        let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_setup(graphics().wgpu_setup);
        let b = Harness::builder().with_size(vec2(1300.0, 860.0)).with_render_cursor(false).renderer(renderer);
        let mut ui = lab.launch_with(&[&lab.photo("a.dng", 1)], None, b);
        ui.wait("the engine", |a| !a.engine.is_empty());
        ui.settle();
        ui.set("Exposition", 0.5);
        ui.settle();
        let shared = matches!(ui.app().editor.main.layer.as_ref().unwrap().texture, Texture::Native { .. });
        let area = ui.app().editor.placement.unwrap().rect().shrink(3.0);
        (ui.h.render().unwrap(), area, shared, ui.app().engine.clone())
    };
    let (cpu, area, shared, _) = look(Mode::Cpu);
    assert!(!shared);
    let (gpu, gpu_area, shared, engine) = look(Mode::Gpu);
    if engine == "Processeur" {
        return eprintln!("no graphics card, not even emulated: nothing to compare");
    }
    assert!(shared, "the texture does not go through the CPU with {engine}");
    assert_eq!(area, gpu_area);
    let (mut worst, mut levels) = (0, std::collections::BTreeSet::new());
    for y in area.top() as u32..area.bottom() as u32 {
        for x in area.left() as u32..area.right() as u32 {
            let (a, b) = (cpu.get_pixel(x, y), gpu.get_pixel(x, y));
            worst = worst.max((0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap());
            levels.insert(a[1]);
        }
    }
    assert!(levels.len() > 60, "the test photo should have many tones: {}", levels.len());
    assert!(worst <= 2, "difference of {worst} levels with {engine}");
}

/// From the slider to the pixels of the window, with each engine.
#[test]
#[cfg(feature = "gpu")]
fn whites_and_blacks_are_visible_on_screen() {
    if no_drawing() {
        return;
    }
    use chambre_noire::gui::app::graphics;
    for mode in [Mode::Cpu, Mode::Gpu] {
        let lab = Lab::new();
        let c = Choice { mode, adapter: None };
        Prefs { renderer: Settings { preview: c.clone(), export: c }, ..Default::default() }.save(&lab.dirs().config).unwrap();
        let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_setup(graphics().wgpu_setup);
        let b = Harness::builder().with_size(vec2(1300.0, 860.0)).with_render_cursor(false).renderer(renderer);
        let mut ui = lab.launch_with(&[&lab.photo("a.dng", 1)], None, b);
        ui.wait("the engine", |a| !a.engine.is_empty());
        ui.settle();
        let area = ui.app().editor.placement.unwrap().rect().shrink(3.0);
        let mut look = |exposure: f64, whites: f64, blacks: f64| {
            ui.set("Exposition", exposure);
            ui.set("Blancs", whites);
            ui.set("Noirs", blacks);
            ui.settle();
            let image = ui.h.render().unwrap();
            let mut px = vec![];
            for y in area.top() as u32..area.bottom() as u32 {
                px.extend((area.left() as u32..area.right() as u32).map(|x| image.get_pixel(x, y).0[..3].iter().map(|v| *v as i32).sum::<i32>() / 3));
            }
            px
        };
        // Largest move in the expected direction, in levels out of 255.
        let gap = |px: &[i32], start: &[i32], sign: i32| px.iter().zip(start).map(|(a, b)| (a - b) * sign).max().unwrap();
        let start = look(0.0, 0.0, 0.0);
        let whites = [gap(&look(0.0, 100.0, 0.0), &start, 1), gap(&look(0.0, -100.0, 0.0), &start, -1)];
        // The test photo has few dark tones of its own.
        let start = look(-4.0, 0.0, 0.0);
        let blacks = [gap(&look(-4.0, 0.0, 100.0), &start, 1), gap(&look(-4.0, 0.0, -100.0), &start, -1)];
        eprintln!("{}: whites +/- {whites:?}, blacks +/- {blacks:?}", ui.app().engine);
        assert!(whites.iter().all(|m| *m >= 20) && blacks.iter().all(|m| *m >= 10), "{mode:?} {whites:?} {blacks:?}");
    }
}

/// `SHOTS=folder PHOTOS=folder cargo test --test gui -- --ignored captures_of_the_library`
#[test]
#[ignore]
fn captures_of_the_library() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let lab = Lab::new();
    std::fs::create_dir_all(lab.path("photos")).unwrap();
    let originals: Vec<PathBuf> = std::fs::read_dir(std::env::var("PHOTOS").unwrap())
        .unwrap()
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ARW"))
        .collect();
    let files: Vec<PathBuf> = (0..40)
        .map(|i| {
            let to = lab.path("photos").join(format!("DSC0{}.ARW", 5400 + i * 7));
            std::fs::hard_link(&originals[i % originals.len()], &to).unwrap();
            to
        })
        .collect();
    let photos;
    {
        let mut c = lab.core(Origin::Gui);
        let Response::FilesAdded { photos: p, .. } = c.execute(Request::AddFiles { paths: files.clone() }).unwrap() else { panic!() };
        photos = p;
        let tags = ["Voyage", "Montagne", "Mer", "Forêt", "Portrait", "À imprimer", "Famille", "Lumière du soir"];
        for (i, id) in photos.iter().enumerate() {
            let m = Request::Mark {
                photos: vec![*id].into(),
                rating: Some([0, 3, 5, 0, 2, 4, 0][i % 7]),
                flag: Some([Flag::None, Flag::Picked, Flag::None, Flag::None, Flag::Rejected][i % 5]),
                label: Some([Label::None, Label::None, Label::Red, Label::Green, Label::None, Label::Blue, Label::Yellow, Label::Purple][i % 8]),
                add_keywords: vec![tags[i % 8].into(), tags[(i * 3 + 1) % 8].into()],
                remove_keywords: vec![],
            };
            c.execute(m).unwrap();
        }
        let mut add = |name: &str, parent, group, some: &[Id]| {
            let name = name.to_owned();
            let r = if group { Request::CreateGroup { name, parent } } else { Request::CreateCollection { name, parent, photos: Some(some.to_vec().into()) } };
            let Response::Created { id, .. } = c.execute(r).unwrap() else { panic!() };
            Some(id)
        };
        let v = add("Voyages", None, true, &[]);
        let n = add("Norvège, été 2025", v, true, &[]);
        add("Lofoten", n, false, &photos[..12]);
        add("Une collection au nom vraiment très long pour ce panneau", n, false, &photos[4..9]);
        add("Jura", v, false, &photos[20..25]);
        add("Animaux", None, true, &[]);
        add("Portfolio", None, false, &photos[10..18]);
        let mut portrait = exposure(0.3);
        portrait.geometry.turns = 1;
        let edits = vec![
            SetEdit { photo: photos[3], edit: Some(portrait), approval: None },
            SetEdit { photo: photos[5], edit: Some(exposure(1.2)), approval: None },
        ];
        c.execute(Request::SetEdits { edits, automatic: false }).unwrap();
        let mut prefs = Prefs::load(&lab.dirs().config).0;
        prefs.open_groups = [v, n].into_iter().flatten().collect();
        prefs.save(&lab.dirs().config).unwrap();
    }
    let b = Harness::builder().with_size(vec2(1440.0, 900.0)).with_pixels_per_point(1.5).wgpu();
    let mut ui = lab.launch_with(&[], None, b);
    ui.wait("the library", |a| a.library.photos.len() == 32);
    let shot = |ui: &mut Ui, name: &str| {
        for _ in 0..40 {
            ui.steps(1);
            std::thread::sleep(Duration::from_millis(8));
        }
        ui.wait("the images", |a| a.gallery.complete() && a.library.large.is_none_or(|l| a.shelf.settled(l)));
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    // Changing the scale also changes the size, so the size comes last.
    let resize = |ui: &mut Ui, w: f32, h: f32, ppp| {
        ui.h.set_pixels_per_point(ppp);
        ui.steps(2);
        ui.h.set_size(vec2(w, h));
        ui.steps(4);
    };
    let large = |ui: &mut Ui, i: usize| {
        let id = photos[i];
        ui.h.state_mut().library.open(id);
        let start = Instant::now();
        ui.wait("a sharp image", |a| a.shelf.settled(id));
        println!("photo {i} sharp after {:?}", start.elapsed());
    };
    ui.wait("the first screen", |a| a.gallery.complete());
    (0..150).for_each(|_| {
        ui.steps(1);
        std::thread::sleep(Duration::from_millis(10));
    });
    shot(&mut ui, "20-grille");
    let (from, to) = (ui.place_of("DSC05421.ARW"), ui.place_of("Collection Jura"));
    ui.press(&[from, from - vec2(12.0, 0.0), to]);
    shot(&mut ui, "21-glisser");
    ui.key(Modifiers::NONE, Key::Escape);
    ui.release(to);
    ui.click("DSC05421.ARW");
    shot(&mut ui, "22-une-photo");
    ui.h.get_by_label("DSC05449.ARW").click_modifiers(Modifiers::SHIFT);
    ui.click("Plus de filtres");
    shot(&mut ui, "23-plusieurs-et-filtres");
    let at = ui.h.get_by_role_and_label(Role::ComboBox, "Tag").rect().center();
    ui.click_at(at);
    shot(&mut ui, "24-liste-des-tags");
    ui.click("Montagne");
    ui.fill("Prises jusqu’au", "2001");
    ui.wait("nothing", |a| a.library.photos.is_empty());
    shot(&mut ui, "25-aucun-resultat");
    ui.click("Effacer les filtres");
    ui.click("Plus de filtres");
    ui.wait("all", |a| a.library.photos.len() == 32);
    large(&mut ui, 0);
    shot(&mut ui, "26-grande-paysage");
    large(&mut ui, 1);
    large(&mut ui, 3);
    shot(&mut ui, "27-grande-portrait");
    large(&mut ui, 5);
    ui.wait("its neighbours", |a| a.library.around().iter().all(|p| a.shelf.settled(p.id)));
    let (first, wait) = (Instant::now(), ui.app().library.around()[1].id);
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.wait("the neighbour", |a| a.shelf.settled(wait));
    println!("neighbour already prepared: {:?}", first.elapsed());
    ui.key(Modifiers::NONE, Key::X);
    shot(&mut ui, "28-rejetee");
    ui.key(Modifiers::COMMAND, Key::Z);
    ui.key(Modifiers::NONE, Key::Escape);
    ui.click_on("Groupe Voyages");
    ui.wait("the group", |a| a.library.loaded);
    shot(&mut ui, "29-groupe");
    ui.click("Toutes les photos");
    ui.wait("all", |a| a.library.photos.len() == 32);
    ui.click("DSC05421.ARW");
    ui.click("Ajouter à…");
    shot(&mut ui, "30-ajouter-a");
    ui.click("Annuler");
    for size in [110.0, 340.0] {
        ui.h.state_mut().prefs.thumbnails = size;
        shot(&mut ui, &format!("31-vignettes-{size}"));
    }
    println!("{} MB of thumbnails", ui.app().gallery.memory() >> 20);
    ui.h.state_mut().prefs.thumbnails = 180.0;
    resize(&mut ui, 1920.0, 1080.0, 1.0);
    shot(&mut ui, "32-1920x1080");
    large(&mut ui, 0);
    shot(&mut ui, "32-1920x1080-grande");
    ui.key(Modifiers::NONE, Key::Escape);
    resize(&mut ui, 940.0, 600.0, 1.5);
    shot(&mut ui, "33-940x600");
    ui.click("Plus de filtres");
    ui.click("Classement et informations");
    shot(&mut ui, "34-940x600-tout-ouvert");
    ui.click("Plus de filtres");
    large(&mut ui, 5);
    shot(&mut ui, "35-940x600-grande");
    ui.key(Modifiers::NONE, Key::F);
    shot(&mut ui, "36-940x600-sans-panneaux");
    drop(ui);
    // A catalogue of another version.
    rusqlite::Connection::open(lab.dirs().catalog.join("catalogue.db")).unwrap().pragma_update(None, "user_version", 2).unwrap();
    let b = Harness::builder().with_size(vec2(1440.0, 900.0)).with_pixels_per_point(1.5).wgpu();
    let mut ui = lab.launch_with(&[], None, b);
    for (w, h) in [(1440.0, 900.0), (940.0, 600.0)] {
        resize(&mut ui, w, h, 1.5);
        ui.steps(10);
        ui.h.render().unwrap().save(out.join(format!("37-autre-version-{w}x{h}.png"))).unwrap();
    }
}

/// `SHOTS=folder PHOTOS=folder cargo test --test gui -- --ignored captures_of_the_flags`
#[test]
#[ignore]
fn captures_of_the_flags() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let lab = Lab::new();
    std::fs::create_dir_all(lab.path("photos")).unwrap();
    let from = PathBuf::from(std::env::var("PHOTOS").unwrap()).join("DSC05462.ARW");
    let files: Vec<PathBuf> = ["a", "b", "c"].iter().map(|n| lab.path("photos").join(format!("{n}.ARW"))).collect();
    files.iter().for_each(|f| std::fs::hard_link(&from, f).unwrap());
    {
        let mut c = lab.core(Origin::Gui);
        let Response::FilesAdded { photos, .. } = c.execute(Request::AddFiles { paths: files }).unwrap() else { panic!() };
        for (id, flag) in photos.into_iter().zip([Flag::Picked, Flag::None, Flag::Rejected]) {
            c.execute(Request::Mark { photos: vec![id].into(), rating: None, flag: Some(flag), label: None, add_keywords: vec![], remove_keywords: vec![] }).unwrap();
        }
    }
    let b = Harness::builder().with_size(vec2(1440.0, 900.0)).with_pixels_per_point(1.5).with_render_cursor(false).wgpu();
    let mut ui = lab.launch_with(&[], None, b);
    ui.click("Montrer les rejetées");
    ui.wait("the photos", |a| a.library.photos.len() == 3 && a.gallery.complete());
    let shot = |ui: &mut Ui, name: &str| {
        ui.quiet();
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    for (photo, name) in [("a.ARW", "1-retenue"), ("b.ARW", "2-sans"), ("c.ARW", "3-rejetee")] {
        ui.click(photo);
        shot(&mut ui, name);
    }
    ui.h.get_by_label("a.ARW").click_modifiers(Modifiers::COMMAND);
    shot(&mut ui, "4-plusieurs");
    ui.h.get_by_label("a.ARW").click_secondary();
    ui.steps(3);
    shot(&mut ui, "5-menu");
    ui.key(Modifiers::NONE, Key::Escape);
    ui.click("Préférences");
    shot(&mut ui, "6-preferences-1440x900");
    ui.h.set_size(vec2(940.0, 600.0));
    ui.steps(3);
    shot(&mut ui, "7-preferences-940x600");
    ui.click("Copier le chemin");
    shot(&mut ui, "8-chemin-copie");
    ui.click("Fermer");
    ui.click("Classement et informations");
    shot(&mut ui, "9-panneau-940x600");
}

/// `SHOTS=folder PHOTOS=folder cargo test --test gui -- --ignored areas_with_the_models`: downloads
/// the models for good, and shows what they find on the first photo, then on the others by pasting.
#[test]
#[ignore]
fn areas_with_the_models() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    let lab = Lab::new();
    let mut copies = vec![];
    std::fs::create_dir_all(lab.path("photos")).unwrap();
    for f in std::fs::read_dir(std::env::var("PHOTOS").unwrap()).unwrap().flatten() {
        let to = lab.path("photos").join(f.file_name());
        std::fs::copy(f.path(), &to).unwrap();
        copies.push(to);
    }
    copies.sort();
    let b = Harness::builder().with_size(vec2(1440.0, 900.0)).with_pixels_per_point(1.25).wgpu();
    let mut ui = lab.launch_with(&copies.iter().map(|c| c.as_path()).collect::<Vec<_>>(), None, b);
    ui.settle();
    let shot = |ui: &mut Ui, name: &str| {
        for _ in 0..30 {
            ui.steps(1);
            std::thread::sleep(Duration::from_millis(8));
        }
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    let found = |ui: &mut Ui, what: &str| {
        let start = Instant::now();
        while ui.app().detection.busy() {
            assert!(start.elapsed() < Duration::from_secs(300), "{what}");
            ui.steps(1);
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("{what}: {:.1?}, {:?}", start.elapsed(), ui.app().detection.stage);
        ui.settle();
    };
    ui.click("+ Masque");
    shot(&mut ui, "1-choix");
    ui.click(SKY);
    shot(&mut ui, "2-question");
    ui.click("Télécharger");
    ui.steps(5);
    shot(&mut ui, "3-telechargement");
    found(&mut ui, "sky");
    shot(&mut ui, "4-ciel");
    ui.click("Retirer");
    shot(&mut ui, "5-retirer");
    ui.click("Retirer du masque : au pinceau");
    ui.drag(&[ui.at(0.3, 0.2), ui.at(0.4, 0.25), ui.at(0.5, 0.2)]);
    ui.click("Ajouter");
    ui.click("Ajouter au masque : radial");
    ui.drag(&[ui.at(0.5, 0.75), ui.at(0.55, 0.8), ui.at(0.62, 0.85)]);
    ui.settle();
    shot(&mut ui, "6-compose");
    ui.set("Exposition du masque", -1.2);
    ui.settle();
    shot(&mut ui, "7-regle");
    ui.click("+ Masque");
    ui.click(SUBJECT);
    ui.click("Télécharger");
    found(&mut ui, "subject");
    shot(&mut ui, "8-sujet");
    assert_eq!(ui.edit().masks.len(), 2);
    let ids: Vec<Id> = ui.app().film.photos.iter().map(|p| p.id).collect();
    ui.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    ui.key(Modifiers::NONE, Key::G);
    ui.wait("the grid", |a| a.library.photos.len() == ids.len());
    ui.h.state_mut().paste.masks = true;
    ui.pick(&ids[1..]);
    let name = ui.app().film.photos[1].name.clone();
    ui.photo_menu(&name);
    shot(&mut ui, "9-menu");
    let start = Instant::now();
    ui.click("Coller les réglages");
    shot(&mut ui, "10-recherche");
    ui.wait("the paste", |a| a.all_saved());
    eprintln!("{} photos: {:.1?}", ids.len() - 1, start.elapsed());
    shot(&mut ui, "11-colle");
    assert!(ids[1..].iter().all(|&p| lab.edit(p).0.masks.iter().all(|m| m.is_active())));
    for i in 1..ids.len() {
        ui.pick(&ids[i..=i]);
        ui.key(Modifiers::NONE, Key::D);
        ui.settle();
        ui.h.state_mut().editor.select_mask(0);
        ui.h.state_mut().editor.overlay = true;
        ui.settle();
        shot(&mut ui, &format!("12-{i}-ciel"));
        ui.h.state_mut().editor.select_mask(1);
        ui.settle();
        shot(&mut ui, &format!("12-{i}-sujet"));
        ui.key(Modifiers::NONE, Key::G);
    }
}

/// `SHOTS=folder PHOTOS=folder cargo test --test gui -- --ignored screenshots`: images of the
/// interface with real photos, copied beforehand.
#[test]
#[ignore]
fn screenshots() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let lab = Lab::new();
    let mut files = vec![];
    std::fs::create_dir_all(lab.path("photos")).unwrap();
    for f in std::fs::read_dir(std::env::var("PHOTOS").unwrap()).unwrap().flatten() {
        let to = lab.path("photos").join(f.file_name());
        std::fs::copy(f.path(), &to).unwrap();
        files.push(to);
    }
    files.sort();
    let paths: Vec<&Path> = files.iter().map(|f| f.as_path()).collect();
    let dest = lab.path("export");
    std::fs::create_dir_all(&dest).unwrap();
    let picker: Picker = Box::new(move |_| vec![dest.clone()]);
    let (w, h, ppp) = (1440.0, 900.0, 1.5);
    let b = Harness::builder().with_size(vec2(w, h)).with_pixels_per_point(ppp).wgpu();
    let mut ui = lab.launch_with(&paths, Some(picker), b);
    ui.settle();
    let shot = |ui: &mut Ui, name: &str| {
        ui.wait("the image", |a| a.film.photos.is_empty() || a.editor.settled());
        // Thumbnails and the end of the animations.
        for _ in 0..40 {
            ui.steps(1);
            std::thread::sleep(Duration::from_millis(8));
        }
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    // Changing the scale also changes the size, so the size comes last.
    let resize = |ui: &mut Ui, size, ppp| {
        ui.h.set_pixels_per_point(ppp);
        ui.steps(2);
        ui.h.set_size(size);
        ui.steps(2);
    };
    shot(&mut ui, "01-edition");
    ui.key(Modifiers::NONE, Key::ArrowRight);
    ui.settle();
    ui.set("Exposition", 0.6);
    ui.set("Hautes lumières", -45.0);
    let r = ui.curve();
    ui.drag(&[r.center(), r.center() - vec2(0.0, 10.0), r.center() - vec2(8.0, 18.0)]);
    shot(&mut ui, "02-lumiere");
    ui.click("Couleur");
    ui.set("Vibrance", 25.0);
    ui.click("Bleu");
    ui.set("Intensité Ombres", 40.0);
    ui.set("Teinte Ombres", 230.0);
    shot(&mut ui, "02-couleur");
    ui.click("Détail");
    ui.set("Netteté", 30.0);
    shot(&mut ui, "02-detail");
    ui.click("Lumière");
    ui.key(Modifiers::NONE, Key::C);
    shot(&mut ui, "03-comparer");
    ui.key(Modifiers::NONE, Key::C);
    ui.key(Modifiers::NONE, Key::R);
    ui.set("Angle", 4.0);
    ui.settle();
    let (a, b) = (ui.at(0.96, 0.95), ui.at(0.85, 0.85));
    ui.drag(&[a, b, b]);
    shot(&mut ui, "04-recadrer");
    ui.key(Modifiers::NONE, Key::Enter);
    ui.key(Modifiers::NONE, Key::M);
    ui.click(RADIAL);
    shot(&mut ui, "05-nouveau-masque");
    ui.drag(&[ui.at(0.5, 0.5), ui.at(0.6, 0.6), ui.at(0.72, 0.75)]);
    ui.set("Exposition du masque", 0.8);
    ui.key(Modifiers::NONE, Key::O);
    shot(&mut ui, "05-masque-radial");
    ui.key(Modifiers::NONE, Key::O);
    ui.click("+ Masque");
    ui.click(LINEAR);
    ui.drag(&[ui.at(0.5, 0.05), ui.at(0.5, 0.2), ui.at(0.52, 0.4)]);
    shot(&mut ui, "06-masque-lineaire");
    ui.click("+ Masque");
    ui.click(BRUSH);
    ui.drag(&[ui.at(0.2, 0.7), ui.at(0.3, 0.6), ui.at(0.4, 0.7), ui.at(0.5, 0.65)]);
    shot(&mut ui, "07-masque-pinceau");
    ui.click("Couleur");
    ui.set("Température du masque", 20.0);
    shot(&mut ui, "07-masque-couleur");
    ui.click("Détail");
    shot(&mut ui, "07-masque-detail");
    ui.click("Lumière");
    ui.key(Modifiers::NONE, Key::Escape);
    let at = ui.at(0.5, 0.5);
    ui.h.event(Event::PointerMoved(at));
    ui.steps(2);
    ui.key(Modifiers::NONE, Key::Z);
    shot(&mut ui, "08-taille-reelle");
    ui.key(Modifiers::NONE, Key::Z);
    ui.key(Modifiers::COMMAND, Key::E);
    ui.click("Choisir…");
    shot(&mut ui, "09-export");
    ui.click("Exporter");
    ui.wait("the export", |a| matches!(a.dialogs.first(), Some(Dialog::Exported(_))));
    shot(&mut ui, "10-bilan");
    ui.click("Fermer");
    ui.click("Préférences");
    ui.wait("the cards", |a| a.adapters.as_ref().is_some_and(|a| !a.is_empty()));
    shot(&mut ui, "11-preferences");
    ui.click("Fermer");
    ui.key(Modifiers::NONE, Key::F1);
    shot(&mut ui, "12-raccourcis");
    ui.click("Fermer");
    ui.key(Modifiers::NONE, Key::G);
    shot(&mut ui, "13-bibliotheque");
    ui.key(Modifiers::NONE, Key::D);
    for (w, h, ppp) in [(940.0, 600.0, 2.0), (1920.0, 1080.0, 1.0)] {
        resize(&mut ui, vec2(w, h), ppp);
        shot(&mut ui, &format!("14-fenetre-{w}x{h}"));
    }
    resize(&mut ui, vec2(1280.0, 800.0), 1.5);
    ui.key(Modifiers::NONE, Key::J);
    shot(&mut ui, "15-ecretage");
    ui.key(Modifiers::NONE, Key::J);
    for _ in 0..9 {
        ui.add_mask(BRUSH);
    }
    ui.click("Activer Pinceau 8");
    for (w, h, ppp) in [(1280.0, 800.0, 1.5), (940.0, 600.0, 2.0)] {
        resize(&mut ui, vec2(w, h), ppp);
        shot(&mut ui, &format!("15-beaucoup-de-masques-{w}x{h}"));
    }
    resize(&mut ui, vec2(1280.0, 800.0), 1.5);
    ui.key(Modifiers::NONE, Key::Escape);
    ui.app().out.send(chambre_noire::gui::work::Event::EngineFailed("device lost".into()));
    let theirs = Step { edit: exposure(1.0), saved: true };
    let mine = Step { edit: ui.edit(), saved: true };
    let photo = ui.photo();
    ui.h.state_mut().dialog(Dialog::Conflict { photo, name: "DSC05462.ARW".into(), mine: Box::new(mine), theirs: Box::new(theirs) });
    shot(&mut ui, "16-conflit");
    ui.click("Garder les miens");
    shot(&mut ui, "17-message");
    // Started again: a photo still in memory is shown even if its file is gone.
    drop(ui);
    std::fs::rename(&files[0], lab.path("ailleurs.ARW")).unwrap();
    let b = Harness::builder().with_size(vec2(1280.0, 800.0)).with_pixels_per_point(1.5).wgpu();
    let mut ui = lab.launch_with(&[], None, b);
    ui.wait("the library", |a| a.library.photos.iter().any(|p| p.missing));
    ui.click("Tout éditer");
    ui.wait("a photo", |a| a.editor.failure.is_some() || a.editor.settled());
    if ui.app().editor.failure.is_none() {
        ui.key(Modifiers::NONE, Key::ArrowRight);
        ui.wait("the message", |a| a.editor.failure.is_some());
    }
    ui.steps(20);
    ui.h.render().unwrap().save(out.join("18-introuvable.png")).unwrap();
}

/// `SHOTS=folder PHOTOS=folder cargo test --test gui -- --ignored captures_of_the_import`
#[test]
#[ignore]
fn captures_of_the_import() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    for (w, h) in [(1440.0, 900.0), (940.0, 600.0)] {
        let lab = Lab::new();
        std::fs::create_dir_all(lab.path("Carte SD/DCIM")).unwrap();
        let originals: Vec<PathBuf> = std::fs::read_dir(std::env::var("PHOTOS").unwrap()).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "ARW")).collect();
        let files: Vec<PathBuf> = (0..9)
            .map(|i| {
                let to = lab.path("Carte SD/DCIM").join(format!("DSC0{}.ARW", 5400 + i * 7));
                if i < 2 {
                    std::fs::hard_link(&originals[i % originals.len()], &to).unwrap();
                } else {
                    std::fs::write(&to, photo(i as u32)).unwrap();
                }
                to
            })
            .collect();
        std::fs::write(files[8].with_file_name("DSC06000.ARW"), "").unwrap();
        for i in 0..16 {
            std::fs::write(files[8].with_file_name(format!("DSC0{}.JPG", 5400 + i)), "jpeg").unwrap();
        }
        let (dir, photos, to) = (lab.path("Carte SD"), files.clone(), lab.path("Photos/Originaux"));
        let picker: Picker = Box::new(move |p| match p {
            Purpose::ImportFolder => vec![dir.clone()],
            Purpose::ImportPhotos => photos.clone(),
            _ => vec![to.clone()],
        });
        let b = Harness::builder().with_size(vec2(w, h)).with_pixels_per_point(1.0).wgpu();
        let mut ui = lab.launch_with(&[], Some(picker), b);
        ui.wait("the library", |a| a.library.loaded && a.library.facets.is_some());
        let shot = |ui: &mut Ui, name: &str| {
            for _ in 0..3 {
                ui.quiet();
                ui.steps(20);
            }
            ui.wait("the images", |a| a.gallery.complete());
            ui.h.render().unwrap().save(out.join(format!("{name}-{w}.png"))).unwrap();
        };
        shot(&mut ui, "1-vide");
        ui.key(Modifiers::COMMAND, Key::O);
        shot(&mut ui, "2-importer-rien");
        ui.click("Choisir un dossier…");
        ui.steps(5);
        shot(&mut ui, "3-importer-dossier");
        ui.click("Annuler");
        ui.key(Modifiers::COMMAND, Key::O);
        ui.click("Choisir des photos…");
        ui.steps(5);
        ui.click("Copier vers");
        ui.click("Choisir…");
        ui.steps(5);
        ui.click("Collection de l’import");
        shot(&mut ui, "4-importer-liste");
        ui.click("Nouvelle collection…");
        ui.fill("Nom de la nouvelle collection", "Sortie du dimanche");
        shot(&mut ui, "5-importer-photos-copie-collection");
        ui.click("Importer");
        ui.wait("the report", |a| matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
        ui.click("Fermer");
        ui.quiet();
        let ids: Vec<Id> = ui.app().library.photos.iter().take(2).map(|p| p.id).collect();
        ui.h.state_mut().mark(ids, chambre_noire::gui::model::library::Mark::flag(Flag::Rejected));
        ui.quiet();
        ui.key(Modifiers::COMMAND, Key::O);
        ui.click("Choisir un dossier…");
        ui.steps(5);
        ui.click("Importer");
        ui.wait("the report", |a| matches!(a.dialogs.first(), Some(Dialog::Report { .. })));
        shot(&mut ui, "6-bilan");
        ui.click("Fermer");
        shot(&mut ui, "7-dernier-import");
        ui.click("Préférences");
        shot(&mut ui, "8-preferences-a-cote");
        ui.click("Dans la bibliothèque seulement");
        shot(&mut ui, "9-confirmation");
        ui.click("Changer");
        ui.wait("the change", |a| a.storage == Some(Storage::Library) && !a.changing_storage());
        shot(&mut ui, "10-preferences-bibliotheque");
        ui.click("À côté de chaque photo");
        shot(&mut ui, "11-confirmation-retour");
    }
}

/// `SHOTS=folder cargo test --test gui -- --ignored captures_of_the_upgrade`
#[test]
#[ignore]
fn captures_of_the_upgrade() {
    let out = PathBuf::from(std::env::var("SHOTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let lab = old_library();
    let dir = lab.dirs().catalog;
    let launch = |w: f32, h: f32| lab.launch_with(&[], None, Harness::builder().with_size(vec2(w, h)).with_render_cursor(false).wgpu());
    let shot = |ui: &mut Ui, name: &str| {
        ui.steps(40);
        ui.h.render().unwrap().save(out.join(format!("{name}.png"))).unwrap();
    };
    std::fs::write(dir.join("versions"), b"").unwrap();
    for (w, h) in [(1440.0, 900.0), (940.0, 600.0)] {
        shot(&mut launch(w, h), &format!("2-echec-{w}x{h}"));
    }
    std::fs::remove_file(dir.join("versions")).unwrap();
    let mut ui = launch(1440.0, 900.0);
    moved(&mut ui);
    shot(&mut ui, "3-apres");
    let status = std::mem::replace(&mut ui.h.state_mut().status, Status::Upgrading(chambre_noire::migrate::Stage::Verify));
    shot(&mut ui, "1-en-cours");
    ui.h.state_mut().status = status;
    ui.h.state_mut().set_second_folder(Some(lab.path("photos")));
    ui.steps(3);
    ui.click("Préférences");
    shot(&mut ui, "4-preferences-1440x900");
    ui.scroll_to("Revenir à cette version…");
    ui.click("Revenir à cette version…");
    shot(&mut ui, "5-revenir");
    drop(ui);
    let mut ui = launch(940.0, 600.0);
    moved(&mut ui);
    ui.click("Préférences");
    shot(&mut ui, "6-preferences-940x600");
    ui.scroll_to("Ouvrir le dossier des versions");
    shot(&mut ui, "7-preferences-940x600-bas");
    ui.scroll_to("Autoriser Claude à utiliser Chambre noire");
    shot(&mut ui, "10-claude-940x600-desactive");
    ui.click("Autoriser Claude à utiliser Chambre noire");
    ui.scroll_to("Lui montrer les photos");
    ui.click("Lui montrer les photos");
    let safety = ui.h.state_mut().safety.as_mut().unwrap();
    (safety.server, safety.server_found) = (PathBuf::from(r"C:\Programmes\Chambre noire\chambre-noire-mcp.exe"), true);
    ui.steps(3);
    ui.scroll_to("Copier la commande");
    shot(&mut ui, "11-claude-940x600-active");
    ui.scroll_to("Revenir à cette version…");
    ui.click("Revenir à cette version…");
    shot(&mut ui, "8-revenir-940x600");
    drop(ui);
    rusqlite::Connection::open(dir.join("catalogue.db")).unwrap().pragma_update(None, "user_version", 99).unwrap();
    shot(&mut launch(1440.0, 900.0), "9-plus-recente");
}
