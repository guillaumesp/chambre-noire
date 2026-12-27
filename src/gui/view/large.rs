//! One photo of the library, large, with the strip of its neighbours.
use super::filmstrip::{fitted, paint_tinted, strip};
use super::icons::{self, Icon};
use super::{theme, top, viewer};
use crate::core::Photo;
use crate::gui::app::App;
use crate::sidecar::Flag;
use eframe::egui::{
    self, Align, CentralPanel, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Panel, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};

pub fn show(app: &mut App, ui: &mut Ui, frame: &eframe::Frame) {
    let Some((p, at)) = app.library.large.and_then(|id| app.library.at(id)).map(|i| (app.library.photos[i].clone(), i)) else { return };
    let bar = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 5));
    Panel::top("barre de la photo").frame(bar).show(ui, |ui| title(app, ui, &p, at));
    let n = app.library.photos.len();
    if n > 1 {
        let film = Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(8, 6));
        Panel::bottom("bande de la bibliotheque").frame(film).show(ui, |ui| {
            let l = &mut app.library;
            if let Some(i) = strip(ui, &mut app.gallery, &l.photos, at, &mut l.reveal) {
                l.open(l.photos[i].id);
            }
        });
    }
    CentralPanel::default().frame(Frame::new().fill(theme::VIEWER)).show(ui, |ui| {
        let all = ui.max_rect();
        image(app, ui, &p, all, frame);
        for (by, icon, name, x, on) in [
            (-1, Icon::Previous, "Photo précédente", all.left() + 26.0, at > 0),
            (1, Icon::Next, "Photo suivante", all.right() - 26.0, at + 1 < n),
        ] {
            if on && arrow(ui, Rect::from_center_size(pos2(x, all.center().y), vec2(36.0, 64.0)), icon, name) {
                app.library.step(by);
            }
        }
    });
}

fn title(app: &mut App, ui: &mut Ui, p: &Photo, at: usize) {
    ui.horizontal(|ui| {
        if ui.button("Grille").on_hover_text("Revenir à la grille (Échap)").clicked() {
            app.library.close();
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            super::library::panel_toggle(app, ui);
            super::library::edit_button(app, ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(4.0);
                let place = format!("{} / {}", at + 1, app.library.photos.len());
                ui.add(egui::Label::new(RichText::new(&p.name).size(15.0).color(theme::BRIGHT)).truncate()).on_hover_text(&p.path);
                ui.label(RichText::new(place).color(theme::FAINT));
                ui.add(egui::Label::new(RichText::new(top::shot_line(p)).color(theme::FAINT)).truncate());
            });
        });
    });
}

fn image(app: &mut App, ui: &mut Ui, p: &Photo, all: Rect, frame: &eframe::Frame) {
    let area = all.shrink(12.0);
    // Steps, so that resizing the window does not start again at each pixel.
    let long = area.width().max(area.height()) * ui.pixels_per_point();
    app.library.pixels = (long.max(1.0) as u32).next_multiple_of(256).clamp(512, 3840);
    let failure = app.shelf.get(p.id).and_then(|i| i.failure.clone());
    if let Some(f) = failure {
        if viewer::explain(app, ui, all, frame, &f, p) {
            app.shelf.check();
        }
        return;
    }
    let r = ui.interact(all, ui.scope_id().with("grande"), Sense::click());
    let sharp = app.shelf.get(p.id).and_then(|i| i.texture.clone());
    // The thumbnail at once, whatever the speed of browsing.
    let Some(t) = sharp.or_else(|| app.gallery.get(p.id, 512.0)) else {
        r.widget_info(|| WidgetInfo::labeled(Role::Image, true, &p.name));
        ui.put(Rect::from_center_size(area.center(), vec2(24.0, 24.0)), egui::Spinner::new());
        return;
    };
    r.widget_info(|| WidgetInfo::labeled(Role::Image, true, &p.name));
    let place = fitted(&t, area);
    let faded = p.marks.flag == Flag::Rejected;
    paint_tinted(ui.painter(), &t, place, if faded { Color32::from_white_alpha(110) } else { Color32::WHITE });
    if !app.shelf.settled(p.id) {
        let g = ui.painter().layout_no_wrap("Chargement…".into(), FontId::proportional(12.0), theme::TEXT);
        // Only when it takes long: quick ones would make it blink.
        let since = ui.ctx().animate_bool_with_time(ui.scope_id().with(("attente", p.id)), true, 0.6);
        if since >= 1.0 {
            let at = Rect::from_min_size(all.left_bottom() + vec2(12.0, -34.0), g.size() + vec2(14.0, 6.0));
            ui.painter().rect_filled(at, 3.0, Color32::from_black_alpha(150));
            ui.painter().galley(at.min + vec2(7.0, 3.0), g, theme::TEXT);
        }
    }
    if r.double_clicked() {
        app.library.close();
    }
    r.context_menu(|ui| super::library::menu(app, ui));
}

fn arrow(ui: &mut Ui, rect: Rect, icon: Icon, name: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(name), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let near = r.hovered() || r.has_focus();
    ui.painter().rect_filled(rect, CornerRadius::same(4), Color32::from_black_alpha(if near { 170 } else { 90 }));
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
    }
    let color = if near { theme::BRIGHT } else { theme::TEXT };
    icons::paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(20.0, 20.0)), icon, color);
    r.on_hover_text(name).clicked()
}
