//! The image, and what the pointer does on it.
use super::widgets::primary;
use super::{crop, masks, theme, top};
use crate::core::Photo;
use crate::engine::white_balance_at;
use crate::gui::app::App;
use crate::gui::editor::{Compare, Drag, Layer, Tool};
use crate::gui::model::viewport::Zoom;
use crate::gui::work::files::Purpose;
use crate::gui::work::load::Failure;
use crate::params::WhiteBalance;
use eframe::egui::{
    self, Align2, CentralPanel, Color32, CursorIcon, FontId, Frame, Key, Margin, Painter, Panel, PointerButton, Pos2, Rect, Response, RichText, Sense, Stroke, Ui,
    WidgetInfo, Role, pos2, vec2,
};

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    CentralPanel::default().frame(Frame::new().fill(theme::VIEWER)).show(ui, |ui| {
        let bar = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(8, 4));
        Panel::top("affichage").frame(bar).show(ui, |ui| top::image_bar(app, ui));
        let all = ui.available_rect_before_wrap();
        // Some room around the crop frame, to reach its corners.
        let area = all.shrink(if app.editor.tool == Tool::Crop { 26.0 } else { 8.0 });
        let r = ui.interact(all, ui.scope_id().with("image"), Sense::click_and_drag());
        r.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Photo"));
        if app.editor.failure.is_some() {
            app.editor.placement = None;
            return failure(app, ui, all, frame);
        }
        let Some(size) = app.editor.output_size() else {
            app.editor.placement = None;
            return waiting(app, ui, all);
        };
        let ppp = ui.pixels_per_point();
        let place = app.editor.viewport.place(area, size, ppp);
        app.editor.placement = Some(place);
        interact(app, ui, &r);
        app.editor.tidy();

        // The view may just have moved, and the settings changed.
        let size = app.editor.output_size().unwrap_or(size);
        let place = app.editor.viewport.place(area, size, ppp);
        app.editor.placement = Some(place);
        app.editor.keep_brush_size();
        let p = ui.painter().with_clip_rect(all);
        paint(app, &p, place.rect(), area);
        match app.editor.tool {
            Tool::Crop => crop::paint(app, &p, &place),
            Tool::Mask | Tool::NewRadial | Tool::NewLinear => masks::paint(app, &p, &r, &place),
            _ => {}
        }
        if app.editor.main.layer.is_none() && app.editor.before.layer.is_none() {
            waiting(app, ui, all);
        }
    });
}

fn draw(p: &Painter, l: &Layer, image: Rect, clip: Rect) {
    let at = |q: Pos2| image.min + vec2(q.x * image.width(), q.y * image.height());
    let rect = Rect::from_min_max(at(l.part.min), at(l.part.max));
    p.with_clip_rect(clip.intersect(p.clip_rect())).image(l.texture.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

fn paint(app: &App, p: &Painter, image: Rect, area: Rect) {
    let e = &app.editor;
    let clip = area.expand(1.0);
    if let Some(l) = e.backdrop.layer.as_ref().filter(|_| e.viewport.zoom != Zoom::Fit) {
        draw(p, l, image, clip);
    }
    let visible = image.intersect(area);
    let x = visible.left() + visible.width() * e.split;
    let (left, right) = (Rect::from_min_max(clip.min, pos2(x, clip.bottom())), Rect::from_min_max(pos2(x, clip.top()), clip.max));
    match e.compare {
        Compare::Off => e.main.layer.iter().for_each(|l| draw(p, l, image, clip)),
        Compare::Before => e.before.layer.iter().for_each(|l| draw(p, l, image, clip)),
        Compare::Split => {
            e.before.layer.iter().for_each(|l| draw(p, l, image, left));
            e.main.layer.iter().for_each(|l| draw(p, l, image, right));
            p.vline(x, visible.y_range(), Stroke::new(3.0, Color32::from_black_alpha(110)));
            p.vline(x, visible.y_range(), Stroke::new(1.0, Color32::WHITE));
            p.circle(pos2(x, visible.center().y), 7.0, Color32::WHITE, Stroke::new(1.5, Color32::from_black_alpha(160)));
        }
    }
    let tag = |at: Pos2, align: Align2, text: &str| {
        let g = p.layout_no_wrap(text.into(), FontId::proportional(12.5), theme::BRIGHT);
        let r = align.anchor_size(at, g.size() + vec2(14.0, 6.0));
        p.rect_filled(r, 3.0, Color32::from_black_alpha(150));
        p.galley(r.min + vec2(7.0, 3.0), g, theme::BRIGHT);
    };
    match e.compare {
        Compare::Before => tag(visible.left_top() + vec2(10.0, 10.0), Align2::LEFT_TOP, "Avant"),
        Compare::Split => {
            tag(visible.left_top() + vec2(10.0, 10.0), Align2::LEFT_TOP, "Avant");
            tag(visible.right_top() + vec2(-10.0, 10.0), Align2::RIGHT_TOP, "Après");
        }
        Compare::Off => {}
    }
}

fn interact(app: &mut App, ui: &Ui, r: &Response) {
    let Some(place) = app.editor.placement else { return };
    let e = &mut app.editor;
    let input = |f: fn(&egui::InputState) -> bool| ui.input(f);
    if !input(|i| i.pointer.any_down()) && !r.drag_stopped() {
        e.grip = None;
    }

    if let Some(at) = r.hover_pos().filter(|_| e.tool != Tool::Crop) {
        let (mut zoom, wheel) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
        if e.brushing() {
            // With Ctrl the wheel sizes the brush, with Shift it softens its edge. A pinch, which
            // comes with the wheel and Ctrl in the same number, still zooms.
            let (pinch, shift) = ui.input(|i| {
                let pinches = i.events.iter().filter_map(|e| if let egui::Event::Zoom(f) = e { Some(*f) } else { None });
                (if i.multi_touch().is_some() { zoom } else { pinches.product() }, i.modifiers.shift)
            });
            e.brush.resize(zoom / pinch);
            zoom = pinch;
            if shift {
                // Shift turns the wheel sideways. A notch is 40 points: 5 %.
                e.brush.soften(wheel.x / 800.0);
            }
        }
        let factor = zoom * (wheel.y * 0.004).exp();
        if factor != 1.0 {
            // Coming close to the whole image snaps to it.
            let fit = crate::gui::model::viewport::Viewport::default().place(place.area, place.image, place.pixels_per_point).zoom();
            let wanted = place.zoom() * factor;
            if factor < 1.0 && wanted <= fit * 1.02 {
                e.viewport.zoom = Zoom::Fit;
            } else if e.viewport.zoom != Zoom::Fit || factor > 1.0 {
                e.viewport.zoom_at(&place, at, wanted);
            }
        }
    }

    // Moving around: with the middle button, the space bar, or when no tool uses the pointer.
    let hand = input(|i| i.key_down(Key::Space));
    let moves = hand || r.dragged_by(PointerButton::Middle) || (e.tool == Tool::None && e.compare != Compare::Split);
    let zoomed = e.viewport.zoom != Zoom::Fit;
    if moves && r.dragged() && matches!(e.grip, None | Some(Drag::Pan)) {
        e.grip = Some(Drag::Pan);
        e.viewport.pan(&place, r.drag_delta());
    }
    if e.grip == Some(Drag::Pan) || hand {
        if zoomed && (r.hovered() || r.dragged()) {
            ui.ctx().set_cursor_icon(if r.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        return;
    }

    if e.compare == Compare::Split {
        let visible = place.rect().intersect(place.area);
        let x = visible.left() + visible.width() * e.split;
        let near = |p: Pos2| (p.x - x).abs() < 14.0;
        if r.drag_started() {
            let on_line = ui.input(|i| i.pointer.press_origin()).is_some_and(near);
            e.grip = Some(if on_line { Drag::Split } else { Drag::Pan });
        }
        if let (Some(Drag::Split), Some(p)) = (&e.grip, r.interact_pointer_pos()) {
            e.split = ((p.x - visible.left()) / visible.width()).clamp(0.02, 0.98);
        }
        if e.grip == Some(Drag::Split) || r.hover_pos().is_some_and(near) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            return;
        }
        if e.tool == Tool::None {
            return;
        }
    }

    match e.tool {
        Tool::None => {
            if r.double_clicked()
                && let Some(at) = r.interact_pointer_pos()
            {
                e.viewport.toggle(&place, at);
            }
            if zoomed && r.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
        }
        Tool::Eyedropper => {
            if r.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
            if r.clicked()
                && let Some(at) = r.interact_pointer_pos()
            {
                pick_white(app, place.to_image(at));
            }
        }
        Tool::Crop => crop::interact(app, ui, r, &place),
        _ => masks::interact(app, ui, r, &place),
    }
}

fn pick_white(app: &mut App, p: [f32; 2]) {
    let e = &app.editor;
    let (Some(src), Some(edit)) = (&e.src, e.displayed()) else { return };
    match white_balance_at(src, &edit, p) {
        Some((temp, tint)) => {
            let temp = temp.clamp(crate::color::TEMP_MIN, crate::color::TEMP_MAX).round();
            let wb = WhiteBalance::Custom { temp, tint: tint.clamp(-150.0, 150.0).round() };
            app.change(|e| e.wb = wb);
            app.editor.tool = Tool::None;
        }
        None => app.notice("Zone trop claire ou trop sombre pour la balance des blancs : essayez ailleurs."),
    }
}

/// Thumbnail in place of the image, until the first render.
fn waiting(app: &mut App, ui: &mut Ui, area: Rect) {
    let Some(p) = &app.editor.photo else { return };
    let id = p.id;
    let painter = ui.painter().with_clip_rect(area);
    if let Some(t) = app.gallery.get(id, 512.0) {
        super::filmstrip::paint_fitted(&painter, &t, area.shrink(8.0));
    }
    let r = Rect::from_center_size(pos2(area.center().x, area.bottom() - 40.0), vec2(150.0, 30.0));
    painter.rect_filled(r, 4.0, Color32::from_black_alpha(170));
    ui.place(Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(16.0, 16.0)), egui::Spinner::new().size(14.0));
    painter.text(pos2(r.left() + 36.0, r.center().y), Align2::LEFT_CENTER, "Développement…", FontId::proportional(13.0), theme::BRIGHT);
}

fn failure(app: &mut App, ui: &mut Ui, area: Rect, frame: &eframe::Frame) {
    let (Some(f), Some(p)) = (app.editor.failure.clone(), app.editor.photo.clone()) else { return };
    if explain(app, ui, area, frame, &f, &p) {
        app.show_photo(app.film.at);
    }
}

/// Why there is no image, and what can be done. True to try again.
pub fn explain(app: &mut App, ui: &mut Ui, area: Rect, frame: &eframe::Frame, f: &Failure, p: &Photo) -> bool {
    let mut again = false;
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(20.0)));
    ui.vertical_centered(|ui| {
        ui.set_max_width(520.0);
        ui.add_space(area.height() * 0.3);
        let title = if f.missing { "Photo introuvable" } else { "Photo illisible" };
        ui.label(RichText::new(title).heading().color(theme::BRIGHT));
        ui.label(&p.path);
        ui.add_space(6.0);
        if f.missing {
            ui.label("Le fichier a été déplacé, ou son disque est débranché. Ses réglages sont conservés.");
            ui.add_space(10.0);
            if ui.add(primary("Indiquer son nouvel emplacement…")).clicked() {
                app.pick(Purpose::Locate(p.id), Some(frame));
            }
            if ui.button("Chercher toutes les photos manquantes dans un dossier…").clicked() {
                app.pick(Purpose::LocateFolder, Some(frame));
            }
        } else {
            ui.label("Ce fichier est abîmé ou son format n’est pas pris en charge.");
            ui.label(RichText::new(&f.message).small().color(theme::FAINT));
        }
        again = ui.button("Réessayer").clicked();
    });
    again
}
