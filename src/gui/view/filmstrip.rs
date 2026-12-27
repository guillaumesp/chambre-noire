//! Photos opened together, below the image.
use super::theme;
use crate::core::Photo;
use crate::gui::app::{App, Gallery};
use eframe::egui::{self, Align2, Frame, Margin, Panel, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, Role, pos2, vec2};

const CELL: egui::Vec2 = vec2(108.0, 74.0);
const GAP: f32 = 4.0;

pub fn show(app: &mut App, ui: &mut Ui) {
    let frame = Frame::new().fill(theme::PANEL).inner_margin(Margin { left: 8, right: 8, top: 5, bottom: 7 });
    Panel::bottom("bande").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(&app.film.title);
            ui.label(egui::RichText::new(format!("{} / {}", app.film.at + 1, app.film.photos.len())).color(theme::FAINT));
        });
        let film = &mut app.film;
        if let Some(i) = strip(ui, &mut app.gallery, &film.photos, film.at, &mut film.reveal) {
            app.show_photo(i);
        }
    });
}

/// Returns the photo chosen, other than the current one.
pub fn strip(ui: &mut Ui, gallery: &mut Gallery, photos: &[Photo], at: usize, reveal: &mut bool) -> Option<usize> {
    let mut open = None;
    let n = photos.len();
    let mut area = ScrollArea::horizontal().id_salt("bande").auto_shrink([false, true]).scroll_source(egui::scroll_area::ScrollSource::ALL);
    if std::mem::take(reveal) {
        let x = at as f32 * (CELL.x + GAP) + CELL.x * 0.5 - ui.available_width() * 0.5;
        area = area.horizontal_scroll_offset(x.clamp(0.0, (n as f32 * (CELL.x + GAP) - ui.available_width()).max(0.0)));
    }
    area.show_viewport(ui, |ui, view| {
        ui.set_width(n as f32 * (CELL.x + GAP) - GAP);
        ui.set_height(CELL.y);
        let origin = ui.min_rect().min;
        let first = (view.left() / (CELL.x + GAP)).floor().max(0.0) as usize;
        let last = ((view.right() / (CELL.x + GAP)).ceil().max(0.0) as usize).min(n);
        for i in first..last {
            let rect = Rect::from_min_size(origin + vec2(i as f32 * (CELL.x + GAP), 0.0), CELL);
            if cell(gallery, ui, &photos[i], i, i == at, rect) {
                open = Some(i);
            }
        }
    });
    open.filter(|&i| i != at)
}

fn cell(gallery: &mut Gallery, ui: &mut Ui, p: &Photo, i: usize, current: bool, rect: Rect) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(("photo", i)), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, current, &p.name));
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, if current || r.hovered() { theme::RAISED } else { theme::VIEWER });
    match gallery.get(p.id, CELL.x * ui.pixels_per_point()) {
        Some(t) => paint_fitted(painter, &t, rect.shrink(4.0)),
        None => drop(painter.text(rect.center(), Align2::CENTER_CENTER, &p.name, egui::FontId::proportional(10.0), theme::FAINT)),
    }
    badges(painter, p, rect);
    if current {
        painter.rect_stroke(rect, 3.0, Stroke::new(2.0, theme::BRIGHT), StrokeKind::Inside);
    } else if r.has_focus() {
        painter.rect_stroke(rect, 3.0, Stroke::new(1.0, theme::LAMP), StrokeKind::Inside);
    }
    r.on_hover_text(&p.name).clicked()
}

pub fn fitted(t: &egui::TextureHandle, rect: Rect) -> Rect {
    let size = t.resolution_vec2();
    let k = (rect.width() / size.x).min(rect.height() / size.y);
    Rect::from_center_size(rect.center(), size * k)
}

pub fn paint_fitted(p: &egui::Painter, t: &egui::TextureHandle, rect: Rect) {
    let r = fitted(t, rect);
    paint_tinted(p, t, r, egui::Color32::WHITE);
}

pub fn paint_tinted(p: &egui::Painter, t: &egui::TextureHandle, r: Rect, tint: egui::Color32) {
    p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
}

/// Edited, missing.
pub fn badges(p: &egui::Painter, photo: &Photo, rect: Rect) {
    if photo.edited {
        p.circle(rect.right_top() + vec2(-9.0, 9.0), 4.0, theme::LAMP, Stroke::new(1.5, theme::VIEWER));
    }
    if photo.missing {
        let c = rect.left_top() + vec2(10.0, 10.0);
        p.circle(c, 7.0, theme::ERROR, Stroke::new(1.0, theme::VIEWER));
        p.text(c, Align2::CENTER_CENTER, "!", egui::FontId::proportional(12.0), theme::VIEWER);
    }
}
