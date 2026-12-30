//! Masks: list and settings in the panel, handles on the image.
use super::icons::{self, Icon};
use super::widgets::{Param, Rail, group, mark};
use super::{adjust, theme};
use crate::engine::Frame;
use crate::gui::app::{App, Detecting, Goal};
use crate::gui::editor::{Drag, Tool};
use crate::gui::model::keys::keys;
use crate::gui::model::mask::{self, Brush, Handle};
use crate::gui::model::session::{Page, free_name};
use crate::gui::model::viewport::Placement;
use crate::params::{Area, Shape};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Layout, Painter, PointerButton, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};

const ROW: f32 = 28.0;
const GAP: f32 = 2.0;
/// Side of the icon buttons.
const BUTTON: f32 = 26.0;

/// What the sliders adjust: the whole photo, or one of its masks.
pub fn zones(app: &mut App, ui: &mut Ui) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = GAP;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Zone réglée").color(theme::FAINT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let e = &mut app.editor;
                let open = e.adding || (e.tool.draws() && e.extending.is_none());
                if ui.add(egui::Button::selectable(open, "+ Masque")).on_hover_text("Limiter des réglages à une partie de la photo").clicked() {
                    e.adding = !open;
                    e.extending = None;
                    if e.tool.draws() {
                        (e.tool, e.grip) = (Tool::None, None);
                    }
                }
            });
        });
        if app.editor.extending.is_none() && (app.editor.adding || app.editor.tool.draws()) {
            shapes(app, ui, "Nouveau masque");
        }
        detection(app, ui);
        list(app, ui);
    });
}

/// What a new shape can be, with the end of its name for screen readers.
const KINDS: [(Icon, &str, &str, &str); 5] = [
    (Icon::Subject, "Sujet", "du sujet", "Trouvé automatiquement : personne, animal, objet principal"),
    (Icon::Sky, "Ciel", "du ciel", "Trouvé automatiquement"),
    (Icon::Brush, "Pinceau", "au pinceau", "Peignez la zone à retoucher"),
    (Icon::Radial, "Radial", "radial", "Tracez une ellipse sur l’image"),
    (Icon::Linear, "Linéaire", "linéaire", "Tracez un dégradé sur l’image"),
];

pub fn icon(shape: &Shape) -> Icon {
    match shape {
        Shape::Radial { .. } => Icon::Radial,
        Shape::Linear { .. } => Icon::Linear,
        Shape::Brush { .. } => Icon::Brush,
        Shape::Auto { target: Area::Subject, .. } => Icon::Subject,
        Shape::Auto { target: Area::Sky, .. } => Icon::Sky,
    }
}

/// Choice of a shape. `what` begins the name of each button.
fn shapes(app: &mut App, ui: &mut Ui, what: &str) {
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let n = KINDS.len() as f32;
        let w = (ui.available_width() - 4.0 * (n - 1.0)) / n;
        for (icon, name, full, hint) in KINDS {
            let on = matches!((icon, app.editor.tool), (Icon::Radial, Tool::NewRadial) | (Icon::Linear, Tool::NewLinear));
            let free = !matches!(icon, Icon::Subject | Icon::Sky) || !app.detection.busy();
            ui.add_enabled_ui(free, |ui| {
                let (rect, r) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
                r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), on, format!("{what} {full}")));
                let v = ui.style().interact_selectable(&r, on);
                ui.painter().rect(rect, 4.0, v.weak_bg_fill, if r.has_focus() { v.bg_stroke } else { Stroke::NONE }, StrokeKind::Inside);
                icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.center().x, rect.top() + 16.0), vec2(20.0, 20.0)), icon, v.text_color());
                ui.painter().text(pos2(rect.center().x, rect.bottom() - 10.0), Align2::CENTER_CENTER, name, FontId::proportional(11.5), v.text_color());
                if r.on_hover_text(hint).clicked() {
                    chosen = Some(icon);
                }
            });
        }
    });
    match chosen {
        Some(Icon::Radial) => app.editor.set_tool(Tool::NewRadial),
        Some(Icon::Linear) => app.editor.set_tool(Tool::NewLinear),
        Some(Icon::Brush) => app.add_mask(Shape::Brush { strokes: vec![] }),
        Some(Icon::Subject) => app.add_area(Area::Subject),
        Some(Icon::Sky) => app.add_area(Area::Sky),
        _ => {}
    }
    if app.editor.tool.draws() {
        ui.label(RichText::new("Tracez-le sur l’image, ou Entrée pour le placer au centre.").small().color(theme::FAINT));
    }
    ui.add_space(3.0);
}

/// Search in progress, or why it failed.
fn detection(app: &mut App, ui: &mut Ui) {
    let mut stop = false;
    match app.detection.stage.clone() {
        Detecting::Idle => return,
        Detecting::Searching(area) => drop(ui.horizontal(|ui| {
            ui.spinner();
            ui.label(match area {
                Area::Subject => "Recherche du sujet…",
                Area::Sky => "Recherche du ciel…",
            });
        })),
        Detecting::Downloading { area, done } => drop(ui.horizontal(|ui| {
            let total = crate::detect::model(area).size;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                stop = ui.button("Annuler").on_hover_text("Arrêter le téléchargement du modèle").clicked();
                let text = format!("Modèle : {:.0} / {:.0} Mo", done as f64 / 1e6, total as f64 / 1e6);
                ui.add(egui::ProgressBar::new(done as f32 / total as f32).desired_width(ui.available_width()).desired_height(18.0).fill(Color32::from_gray(96)).text(text));
            });
        })),
        Detecting::Failed(message) => {
            ui.add(egui::Label::new(RichText::new(message).color(theme::ERROR)).wrap());
            stop = ui.button("Fermer").clicked();
        }
    }
    if stop {
        app.cancel_detection();
    }
}

/// Name of a zone, on the left of its row. `right` is the room kept for its buttons.
struct Row<'a> {
    icon: Icon,
    name: &'a str,
    full_name: String,
    selected: bool,
    enabled: bool,
    changed: bool,
    right: f32,
}

impl Row<'_> {
    /// Returns the click area of the name, and the place of the buttons.
    fn show(&self, ui: &mut Ui, id: usize, naming: bool) -> (Response, Rect) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let (left, right) = rect.split_left_right_at_x(rect.right() - self.right);
        let r = ui.interact(left, ui.scope_id().with(("zone", id)), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), self.selected, &self.full_name));
        if self.selected || r.hovered() {
            ui.painter().rect_filled(rect, 4.0, if self.selected { Color32::from_gray(66) } else { theme::RAISED });
        }
        if r.has_focus() {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
        }
        let color = match () {
            _ if !self.enabled => theme::FAINT.gamma_multiply(0.8),
            _ if self.selected || r.hovered() => theme::BRIGHT,
            _ => theme::TEXT,
        };
        let y = rect.center().y;
        let icon = if self.enabled { theme::TEXT } else { color };
        icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.left() + 16.0, y), vec2(15.0, 15.0)), self.icon, icon);
        if !naming {
            let x = rect.left() + NAME;
            let text = egui::WidgetText::from(self.name).into_galley(ui, Some(egui::TextWrapMode::Truncate), left.right() - 18.0 - x, egui::TextStyle::Body);
            let end = x + text.size().x;
            ui.painter().galley(pos2(x, y - text.size().y * 0.5), text, color);
            if self.changed {
                mark(ui, pos2(end + 10.0, y));
            }
        }
        (r, right)
    }
}

/// Start of the names, from the left of the row.
const NAME: f32 = 32.0;

fn list(app: &mut App, ui: &mut Ui) {
    enum Act {
        Select(Option<usize>),
        Copy(usize),
        Delete(usize),
        Rename(usize, String),
    }
    let mut act = None;
    let (zone, start) = (app.editor.zone(), app.editor.start());
    let e = &mut app.editor;
    let Some(s) = &mut e.session else { return };
    let changed = Page::ALL.iter().any(|p| p.modified(&s.edit, &start));
    let photo = Row { icon: Icon::Photo, name: "Photo entière", full_name: "Photo entière".into(), selected: zone.is_none(), enabled: true, changed, right: 0.0 };
    if photo.show(ui, usize::MAX, false).0.on_hover_text("Régler toute la photo (Échap)").clicked() {
        act = Some(Act::Select(None));
    }

    // A long list scrolls: the settings need the room more. The half row tells that there is more.
    let rows = (ui.available_height() * 0.28 / (ROW + GAP)).floor().clamp(3.0, 8.0) + 0.5;
    let n = s.edit.masks.len();
    let bar = if n as f32 > rows { 8.0 } else { 0.0 };
    // Brings the mask in view when it has just been chosen, by a key for instance, or when the
    // list gets shorter.
    let seen = ui.scope_id().with("zone vue");
    let now = (zone, rows as usize);
    let moved = ui.data_mut(|d| d.get_temp(seen) != Some(now));
    ui.data_mut(|d| d.insert_temp(seen, now));
    ScrollArea::vertical().id_salt("zones").max_height(rows * (ROW + GAP)).auto_shrink([false, true]).show(ui, |ui| {
        ui.set_width(ui.available_width() - bar);
        for (i, m) in s.edit.masks.iter_mut().enumerate() {
            let selected = zone == Some(i);
            let naming = e.renaming == Some(i);
            let row = Row {
                icon: icon(&m.shape),
                name: &m.name,
                full_name: format!("Masque {}", m.name),
                selected,
                enabled: m.enabled,
                changed: Page::ALL.iter().any(|p| p.modified_mask(m)),
                right: BUTTON * if selected { 4.0 } else { 1.0 },
            };
            let (r, buttons) = row.show(ui, i, naming);
            if selected && moved {
                ui.scroll_to_rect(r.rect, None);
            }
            if naming {
                // Kept apart until validated: Escape leaves the name unchanged.
                let id = ui.scope_id().with("nom");
                let mut name = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| m.name.clone());
                let area = Rect::from_min_max(r.rect.min + vec2(NAME - 4.0, 2.0), r.rect.max - vec2(4.0, 2.0));
                let t = ui.new_child(UiBuilder::new().id_salt("nom").max_rect(area)).add_sized(area.size(), egui::TextEdit::singleline(&mut name).hint_text("Nom du masque"));
                if !t.has_focus() && !t.lost_focus() {
                    t.request_focus();
                }
                ui.data_mut(|d| d.insert_temp(id, name.clone()));
                if t.lost_focus() {
                    ui.data_mut(|d| d.remove::<String>(id));
                    e.renaming = None;
                    if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !name.trim().is_empty() {
                        act = Some(Act::Rename(i, name.trim().to_owned()));
                    }
                }
            } else {
                if r.clicked() {
                    act = Some(Act::Select(Some(i)));
                }
                if r.double_clicked() {
                    e.renaming = Some(i);
                }
                r.on_hover_text(format!("{}\nDouble-clic : renommer", m.name));
            }
            let mut ui = ui.new_child(UiBuilder::new().id_salt(("actions", i)).max_rect(buttons).layout(Layout::left_to_right(Align::Center)));
            ui.spacing_mut().item_spacing.x = 0.0;
            if selected {
                if icons::button(&mut ui, Icon::Invert, "Inverser", m.invert, "Agir en dehors de la zone").clicked() {
                    m.invert ^= true;
                }
                if icons::button(&mut ui, Icon::Copy, "Dupliquer", false, "").clicked() {
                    act = Some(Act::Copy(i));
                }
                if icons::button(&mut ui, Icon::Trash, "Supprimer", false, "Suppr").clicked() {
                    act = Some(Act::Delete(i));
                }
            }
            let (icon, hint) = if m.enabled { (Icon::Eye, "Masque actif") } else { (Icon::EyeOff, "Masque inactif") };
            if icons::button(&mut ui, icon, &format!("Activer {}", m.name), false, hint).clicked() {
                m.enabled ^= true;
            }
        }
    });
    match act {
        Some(Act::Select(Some(i))) => e.select_mask(i),
        Some(Act::Select(None)) => (e.tool, e.grip) = (Tool::None, None),
        Some(Act::Copy(i)) => {
            app.change(|e| {
                let mut m = e.masks[i].clone();
                m.name = free_name(&e.masks, &format!("{} (copie)", m.name));
                e.masks.insert(i + 1, m);
            });
            app.editor.select_mask(i + 1);
        }
        Some(Act::Delete(i)) => app.delete_mask(i),
        Some(Act::Rename(i, name)) => app.change(|e| e.masks[i].name = name),
        None => {}
    }
}

/// Shapes of a mask, and the settings of the selected one.
fn area(app: &mut App, ui: &mut Ui, i: usize) {
    let mut delete = None;
    let e = &mut app.editor;
    let Some(m) = e.session.as_mut().and_then(|s| s.edit.masks.get_mut(i)) else { return };
    let n = m.parts.len() + 1;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = GAP;
        for k in 0..n {
            let (kind, name) = m.shapes().nth(k).map(|s| (icon(s), s.name())).expect("a shape");
            let subtract = k > 0 && m.parts[k - 1].subtract;
            let sign = if subtract { "moins" } else { "plus" };
            let row = Row {
                icon: kind,
                name,
                full_name: format!("Forme {} : {name}, en {sign}", k + 1),
                selected: n > 1 && e.part == k,
                enabled: true,
                changed: false,
                right: if n > 1 { 2.0 * BUTTON } else { 0.0 },
            };
            let (r, buttons) = row.show(ui, usize::MAX - 1 - k, false);
            if n == 1 {
                continue;
            }
            if r.clicked() {
                (e.part, e.grip) = (k, None);
                if e.tool.draws() {
                    (e.tool, e.extending) = (Tool::Mask, None);
                }
            }
            let mut ui = ui.new_child(UiBuilder::new().id_salt(("forme", k)).max_rect(buttons).layout(Layout::left_to_right(Align::Center)));
            ui.spacing_mut().item_spacing.x = 0.0;
            let (icon, hint) = if subtract { (Icon::Minus, "Retirée de la zone") } else { (Icon::Plus, "Ajoutée à la zone") };
            if k == 0 {
                // The first one is what the others change.
                let rect = Rect::from_center_size(buttons.left_center() + vec2(BUTTON * 0.5, 0.0), vec2(16.0, 16.0));
                icons::paint(ui.painter(), rect, icon, theme::FAINT);
                ui.add_space(BUTTON);
            } else if icons::button(&mut ui, icon, &format!("Ajouter ou retirer la forme {}", k + 1), false, hint).clicked() {
                m.parts[k - 1].subtract ^= true;
            }
            if icons::button(&mut ui, Icon::Trash, &format!("Supprimer la forme {}", k + 1), false, "").clicked() {
                delete = Some(k);
            }
        }
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let w = (ui.available_width() - 4.0) / 2.0;
            for (subtract, icon, name, hint) in [
                (false, Icon::Plus, "Ajouter", "Étendre la zone avec une autre forme, ou au pinceau"),
                (true, Icon::Minus, "Retirer", "Enlever une forme de la zone, ou la gommer au pinceau"),
            ] {
                let on = e.extending == Some(subtract);
                let b = egui::Button::selectable(on, (icons::atom(icon), name)).frame_when_inactive(true);
                if ui.add_sized([w, 26.0], b).on_hover_text(hint).clicked() {
                    (e.adding, e.grip) = (false, None);
                    e.tool = Tool::Mask;
                    e.extending = (!on).then_some(subtract);
                }
            }
        });
    });
    if let Some(k) = delete {
        return app.delete_shape(i, k);
    }
    if let Some(subtract) = app.editor.extending {
        ui.add_space(2.0);
        shapes(app, ui, if subtract { "Retirer du masque :" } else { "Ajouter au masque :" });
    }
    ui.add_space(4.0);
    let mut missing = None;
    let e = &mut app.editor;
    let part = e.part;
    if let Some(s) = e.session.as_mut().and_then(|s| s.edit.masks.get_mut(i)?.shapes_mut().nth(part)) {
        if s.is_pending()
            && let Shape::Auto { target, .. } = s
        {
            missing = Some(*target);
        }
        shape(ui, s, &mut e.brush, &mut e.overlay);
    }
    if let Some(area) = missing.filter(|_| !app.detection.busy()) {
        ui.label(RichText::new("Ce masque vient d’une autre photo : sa zone reste à trouver sur celle-ci.").small().color(theme::FAINT));
        if ui.button("Trouver la zone").clicked() {
            app.look_for(area, Goal::Fill);
        }
    }
}

/// Settings of a mask on the current tab.
pub fn settings(app: &mut App, ui: &mut Ui, i: usize) {
    if app.editor.page == Page::Light {
        group(ui, "Zone du masque", false, |ui| area(app, ui, i));
    }
    let e = &mut app.editor;
    let page = e.page;
    let Some(m) = e.session.as_mut().and_then(|s| s.edit.masks.get_mut(i)) else { return };
    let of = " du masque";
    let changed = page.modified_mask(m);
    let reset = match page {
        Page::Light => group(ui, "Lumière", changed, |ui| adjust::light(ui, &mut m.tone, of)),
        Page::Color => group(ui, "Couleur", changed, |ui| {
            Param::new("Température").full_name(format!("Température{of}")).rail(Rail::Colors(&adjust::COLD_WARM)).show(ui, &mut m.temp);
            Param::new("Teinte").full_name(format!("Teinte{of}")).rail(Rail::Colors(&adjust::GREEN_MAGENTA)).show(ui, &mut m.tint);
            Param::new("Saturation").full_name(format!("Saturation{of}")).show(ui, &mut m.tone.saturation);
        }),
        Page::Detail => group(ui, "Relief", changed, |ui| adjust::texture(ui, &mut m.tone, of)),
    };
    if reset {
        app.reset_mask(i, &[page]);
    }
}

fn shape(ui: &mut Ui, shape: &mut Shape, b: &mut Brush, overlay: &mut bool) {
    match shape {
        Shape::Radial { feather, .. } => {
            let mut v = (*feather * 100.0).round();
            if Param::new("Progressivité").range(0.0..=100.0).default(60.0).show(ui, &mut v) {
                *feather = v / 100.0;
            }
        }
        Shape::Linear { .. } => {}
        Shape::Auto { .. } => {
            ui.label(RichText::new("Pour corriger ses bords : Ajouter ou Retirer, puis Pinceau.").small().color(theme::FAINT));
        }
        Shape::Brush { strokes } => {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut b.erase, false, "Peindre");
                ui.selectable_value(&mut b.erase, true, "Gommer").on_hover_text(keys("Ou maintenez Ctrl ou Alt en peignant"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!strokes.is_empty(), egui::Button::new("Tout effacer")).clicked() {
                        strokes.clear();
                    }
                });
            });
            // In thousandths of the long side of the photo.
            let mut radius = b.radius * 1000.0;
            let range = *Brush::RADIUS.start() * 1000.0..=*Brush::RADIUS.end() * 1000.0;
            if Param::new("Taille").range(range).default(40.0).log().hint(&keys("Touches − et +, ou Ctrl + molette sur l’image")).show(ui, &mut radius) {
                b.radius = radius / 1000.0;
            }
            for (name, v, d) in [("Dureté", &mut b.hardness, 30.0), ("Débit", &mut b.flow, 80.0)] {
                let mut p = (*v * 100.0).round();
                let hint = if name == "Dureté" { "Maj + molette sur l’image : bord plus ou moins diffus" } else { "" };
                if Param::new(name).range(0.0..=100.0).default(d).hint(hint).show(ui, &mut p) {
                    *v = p / 100.0;
                }
            }
        }
    }
    ui.checkbox(overlay, "Montrer la zone en rouge").on_hover_text("Touche O");
}

struct Space {
    frame: Frame,
    image: (usize, usize),
    place: Placement,
}

impl Space {
    fn new(app: &App, place: &Placement) -> Option<Space> {
        let image = app.editor.image()?;
        Some(Space { frame: Frame::new(image, &app.editor.displayed()?.geometry), image, place: *place })
    }
    fn mask(&self, p: Pos2) -> [f32; 2] {
        self.frame.to_mask(self.place.to_image(p))
    }
    fn screen(&self, m: [f32; 2]) -> Pos2 {
        self.place.to_screen(self.frame.from_mask(m))
    }
    /// Points for a length given as a fraction of the long side.
    fn length(&self, r: f32) -> f32 {
        r * self.image.0.max(self.image.1) as f32 * self.place.scale
    }
}

/// The brush removes: chosen in the panel, or for as long as a key is held.
fn erases(b: &Brush, ctx: &egui::Context) -> bool {
    b.erase || ctx.input(|i| i.modifiers.command || i.modifiers.alt)
}

pub fn interact(app: &mut App, ui: &Ui, r: &Response, place: &Placement) {
    let Some(space) = Space::new(app, place) else { return };
    let start = r.drag_started_by(PointerButton::Primary).then(|| ui.input(|i| i.pointer.press_origin())).flatten();
    let at = r.interact_pointer_pos();
    let image = space.image;

    if app.editor.tool.draws() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let radial = app.editor.tool == Tool::NewRadial;
        if r.clicked() && let Some(p) = at {
            let c = space.mask(p);
            return app.add_mask(if radial { mask::default_radial(c) } else { mask::default_linear(c) });
        }
        if let Some(p) = start {
            app.editor.grip = Some(Drag::NewMask { start: space.mask(p) });
        }
        if let (Some(Drag::NewMask { start }), Some(p), true) = (app.editor.grip.clone(), at, r.drag_stopped()) {
            let end = space.mask(p);
            app.editor.grip = None;
            let shape = match (mask::is_click(start, end, image), radial) {
                (true, true) => mask::default_radial(start),
                (true, false) => mask::default_linear(start),
                (false, true) => mask::radial(start, end, image),
                (false, false) => Shape::Linear { from: start, to: end },
            };
            app.add_mask(shape);
        }
        return;
    }

    let Some(i) = app.editor.zone() else { return };
    let e = &mut app.editor;
    let part = e.part;
    let Some(shape) = e.session.as_mut().and_then(|s| s.edit.masks.get_mut(i)?.shapes_mut().nth(part)) else { return };
    if let Shape::Brush { strokes } = shape {
        // The circle replaces the pointer, but only over the image: it is not drawn on the panels.
        if r.hover_pos().is_some_and(|p| r.rect.contains(p)) {
            ui.ctx().set_cursor_icon(CursorIcon::None);
        }
        let erase = erases(&e.brush, ui.ctx());
        if r.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed())
            && let Some(p) = at
        {
            strokes.push(e.brush.start(space.mask(p), erase));
            e.grip = Some(Drag::Stroke);
        } else if let (Some(Drag::Stroke), Some(p)) = (&e.grip, at)
            && let Some(s) = strokes.last_mut()
        {
            mask::extend(s, space.mask(p), image);
        }
        return;
    }
    let handles = mask::handles(shape, image);
    let nearest = |p: Pos2| {
        let d = |h: &&(Handle, [f32; 2])| space.screen(h.1).distance(p);
        handles.iter().min_by(|a, b| d(a).total_cmp(&d(b))).filter(|h| d(h) < 14.0).copied()
    };
    if let Some(p) = start
        && let Some((handle, h)) = nearest(p)
    {
        // Keeps the distance between the pointer and the handle: nothing jumps.
        let q = space.mask(p);
        e.grip = Some(Drag::Handle { handle, offset: [h[0] - q[0], h[1] - q[1]] });
    }
    if let (Some(Drag::Handle { handle, offset }), Some(p)) = (&e.grip, at) {
        let q = space.mask(p);
        mask::drag(shape, *handle, [q[0] + offset[0], q[1] + offset[1]], image);
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if r.hover_pos().is_some_and(|p| nearest(p).is_some()) {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
}

pub fn paint(app: &App, p: &Painter, r: &Response, place: &Placement) {
    let Some(space) = Space::new(app, place) else { return };
    let light = Stroke::new(1.5, Color32::from_white_alpha(230));
    let faint = Stroke::new(1.0, Color32::from_white_alpha(130));
    let dark = Stroke::new(3.0, Color32::from_black_alpha(90));
    // White over dark: visible on any image.
    let line = |pts: Vec<Pos2>, s: Stroke| {
        p.line(pts.clone(), dark);
        p.line(pts, s);
    };
    let outline = |shape: &Shape| match shape {
        Shape::Radial { center, radius, angle, feather } => {
            let ring = |k: f32| -> Vec<Pos2> {
                (0..=72).map(|i| i as f32 / 72.0 * std::f32::consts::TAU).map(|t| space.screen(mask::on_ellipse(*center, *radius, *angle, t, k, space.image))).collect()
            };
            line(ring(1.0), light);
            if *feather > 0.02 && *feather < 0.98 {
                line(ring(1.0 - feather), faint);
            }
            let a = space.screen(mask::on_ellipse(*center, *radius, *angle, 0.0, 1.0, space.image));
            let b = space.screen(mask::on_ellipse(*center, *radius, *angle, 0.0, mask::ROTATE_AT, space.image));
            line(vec![a, b], faint);
        }
        Shape::Linear { from, to } => {
            // Lines perpendicular to the gradient, on the photo itself.
            let (a, b) = (space.screen(*from), space.screen(*to));
            let d = (b - a).normalized();
            let across = vec2(-d.y, d.x) * 4000.0;
            line(vec![a - across, a + across], light);
            line(vec![b - across, b + across], faint);
            line(vec![a, b], faint);
        }
        Shape::Brush { .. } | Shape::Auto { .. } => {}
    };
    if let (Some(Drag::NewMask { start }), Some(at)) = (&app.editor.grip, r.interact_pointer_pos()) {
        let end = space.mask(at);
        if !mask::is_click(*start, end, space.image) {
            outline(&if app.editor.tool == Tool::NewRadial { mask::radial(*start, end, space.image) } else { Shape::Linear { from: *start, to: end } });
        }
        return;
    }
    if app.editor.tool.draws() {
        return;
    }
    let Some(shape) = app.editor.shape() else { return };
    if let Shape::Brush { .. } = shape {
        if let Some(at) = r.hover_pos().or(r.interact_pointer_pos().filter(|_| app.editor.grip.is_some())) {
            let radius = space.length(app.editor.brush.radius);
            p.circle_stroke(at, radius, dark);
            p.circle_stroke(at, radius, light);
            p.circle_stroke(at, radius * app.editor.brush.hardness.min(0.98), faint);
            // What the stroke does to the area: erasing a shape that is taken away gives back.
            let mask = app.editor.zone().and_then(|i| app.editor.session.as_ref()?.edit.masks.get(i));
            let negative = mask.zip(app.editor.part.checked_sub(1)).is_some_and(|(m, k)| m.parts.get(k).is_some_and(|p| p.subtract));
            let erase = erases(&app.editor.brush, p.ctx()) != negative;
            p.line_segment([at - vec2(4.0, 0.0), at + vec2(4.0, 0.0)], light);
            if !erase {
                p.line_segment([at - vec2(0.0, 4.0), at + vec2(0.0, 4.0)], light);
            }
        }
        return;
    }
    outline(shape);
    for (h, q) in mask::handles(shape, space.image) {
        let c = space.screen(q);
        let hot = r.hover_pos().is_some_and(|p| p.distance(c) < 14.0);
        let fill = if hot { theme::LAMP } else { Color32::WHITE };
        let radius = if h == Handle::Center { 6.0 } else { 5.0 };
        p.circle(c, radius, fill, Stroke::new(1.5, Color32::from_black_alpha(180)));
        if h == Handle::Rotate {
            p.circle_stroke(pos2(c.x, c.y), 2.0, Stroke::new(1.0, Color32::from_black_alpha(200)));
        }
    }
}
