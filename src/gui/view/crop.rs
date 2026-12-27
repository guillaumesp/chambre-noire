//! Crop tool: panel, and frame on the image.
use super::icons::{self, Icon};
use super::theme;
use super::widgets::Param;
use crate::gui::app::App;
use crate::gui::editor::{Drag, Tool};
use crate::gui::model::crop::{Grip, RATIOS, Ratio};
use crate::gui::model::viewport::Placement;
use eframe::egui::{self, Color32, CursorIcon, Painter, Rect, Response, Stroke, StrokeKind, Ui, pos2};

pub fn panel(app: &mut App, ui: &mut Ui) {
    let e = &mut app.editor;
    let (Some(image), Some(s), Some(tool)) = (e.src.as_ref().map(|s| s.size()), &mut e.session, &mut e.crop) else { return };
    let g = &mut s.edit.geometry;
    ui.add_space(10.0);
    title(ui, "Proportions");
    ui.horizontal(|ui| {
        let current = RATIOS.iter().find(|r| r.0 == tool.ratio).map_or("", |r| r.1);
        let before = (tool.ratio, tool.portrait);
        let c = egui::ComboBox::from_id_salt("proportions").selected_text(current).width(150.0).show_ui(ui, |ui| {
            for (r, name) in RATIOS {
                ui.selectable_value(&mut tool.ratio, r, name);
            }
        });
        c.response.accessible_name("Proportions");
        ui.add_enabled_ui(!matches!(tool.ratio, Ratio::Free | Ratio::Fixed(1.0)), |ui| {
            if icons::button(ui, Icon::Swap, "Portrait ou paysage", false, "").clicked() {
                tool.portrait ^= true;
            }
        });
        if before != (tool.ratio, tool.portrait) {
            tool.apply_ratio(image, g);
        }
    });
    ui.add_space(12.0);
    title(ui, "Redressement");
    let mut angle = g.angle;
    if Param::new("Angle").range(-45.0..=45.0).decimals(1).suffix("°").hint("Le cadre se réduit pour ne laisser aucun coin vide").show(ui, &mut angle) {
        tool.set_angle(image, g, angle);
    }
    ui.add_space(12.0);
    title(ui, "Rotation");
    ui.horizontal(|ui| {
        if icons::button(ui, Icon::TurnLeft, "Quart de tour à gauche", false, "").clicked() {
            tool.turn(g, false);
        }
        if icons::button(ui, Icon::TurnRight, "Quart de tour à droite", false, "").clicked() {
            tool.turn(g, true);
        }
    });
    ui.add_space(10.0);
    let size = crate::engine::Frame::new(image, g).size;
    ui.label(egui::RichText::new(format!("{} × {} pixels", size.0, size.1)).color(theme::FAINT));
    ui.add_space(12.0);
    if ui.add_sized([ui.available_width(), 30.0], super::widgets::primary("Terminer")).on_hover_text("Entrée ou Échap").clicked() {
        e.tool = Tool::None;
    }
}

fn title(ui: &mut Ui, name: &str) {
    ui.label(egui::RichText::new(name).color(theme::BRIGHT));
}

fn frame(p: &Placement, c: [f32; 4]) -> Rect {
    let (w, h) = (p.image.0 as f32, p.image.1 as f32);
    Rect::from_min_max(p.to_screen([c[0] * w, c[1] * h]), p.to_screen([c[2] * w, c[3] * h]))
}

fn grip_at(r: Rect, at: egui::Pos2) -> Option<Grip> {
    const REACH: f32 = 12.0;
    if !r.expand(REACH).contains(at) {
        return None;
    }
    let side = |v: f32, lo: f32, hi: f32| {
        let (a, b) = ((v - lo).abs(), (v - hi).abs());
        if a.min(b) > REACH { 0 } else if a <= b { -1 } else { 1 }
    };
    match (side(at.x, r.left(), r.right()), side(at.y, r.top(), r.bottom())) {
        (0, 0) => Some(Grip::Move),
        (x, y) => Some(Grip::Side(x, y)),
    }
}

pub fn interact(app: &mut App, ui: &Ui, r: &Response, place: &Placement) {
    let e = &mut app.editor;
    let (Some(image), Some(s), Some(tool)) = (e.src.as_ref().map(|s| s.size()), &mut e.session, &mut e.crop) else { return };
    let g = &mut s.edit.geometry;
    let screen = frame(place, g.crop);
    let fraction = |p| {
        let q = place.to_image(p);
        [q[0] / place.image.0 as f32, q[1] / place.image.1 as f32]
    };
    if r.drag_started_by(egui::PointerButton::Primary)
        && let Some(at) = ui.input(|i| i.pointer.press_origin())
        && let Some(grip) = grip_at(screen, at)
    {
        e.grip = Some(Drag::Crop { grip, from: g.crop, start: fraction(at) });
    }
    if let (Some(Drag::Crop { grip, from, start }), Some(at)) = (&e.grip, r.interact_pointer_pos())
        && r.dragged()
    {
        let q = fraction(at);
        tool.drag(image, g, *grip, *from, [q[0] - start[0], q[1] - start[1]]);
    }
    let grip = match &e.grip {
        Some(Drag::Crop { grip, .. }) => Some(*grip),
        _ => r.hover_pos().and_then(|at| grip_at(screen, at)),
    };
    let cursor = match grip {
        Some(Grip::Move) => CursorIcon::Grab,
        Some(Grip::Side(0, _)) => CursorIcon::ResizeVertical,
        Some(Grip::Side(_, 0)) => CursorIcon::ResizeHorizontal,
        Some(Grip::Side(x, y)) if x == y => CursorIcon::ResizeNwSe,
        Some(_) => CursorIcon::ResizeNeSw,
        None => return,
    };
    ui.ctx().set_cursor_icon(cursor);
}

pub fn paint(app: &App, p: &Painter, place: &Placement) {
    let Some(s) = &app.editor.session else { return };
    let r = frame(place, s.edit.geometry.crop);
    let all = place.rect().intersect(p.clip_rect());
    let shade = Color32::from_black_alpha(165);
    for out in [
        Rect::from_min_max(all.min, pos2(all.right(), r.top())),
        Rect::from_min_max(pos2(all.left(), r.bottom()), all.max),
        Rect::from_min_max(pos2(all.left(), r.top()), pos2(r.left(), r.bottom())),
        Rect::from_min_max(pos2(r.right(), r.top()), pos2(all.right(), r.bottom())),
    ] {
        if out.is_positive() {
            p.rect_filled(out, 0.0, shade);
        }
    }
    let straightening = p.ctx().input(|i| i.pointer.primary_down()) && app.editor.grip.is_none();
    let n = if straightening { 8 } else { 3 };
    for i in 1..n {
        let t = i as f32 / n as f32;
        let line = Stroke::new(1.0, Color32::from_white_alpha(70));
        p.vline(r.left() + r.width() * t, r.y_range(), line);
        p.hline(r.x_range(), r.top() + r.height() * t, line);
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::from_white_alpha(220)), StrokeKind::Middle);
    let thick = Stroke::new(3.0, Color32::WHITE);
    let l = 16.0f32.min(r.width() * 0.3).min(r.height() * 0.3);
    for (x, dx) in [(r.left(), l), (r.right(), -l)] {
        for (y, dy) in [(r.top(), l), (r.bottom(), -l)] {
            p.line_segment([pos2(x, y), pos2(x + dx, y)], thick);
            p.line_segment([pos2(x, y), pos2(x, y + dy)], thick);
        }
    }
    let c = r.center();
    for (a, b) in [(pos2(c.x - l * 0.5, r.top()), pos2(c.x + l * 0.5, r.top())), (pos2(c.x - l * 0.5, r.bottom()), pos2(c.x + l * 0.5, r.bottom()))] {
        p.line_segment([a, b], thick);
    }
    for x in [r.left(), r.right()] {
        p.line_segment([pos2(x, c.y - l * 0.5), pos2(x, c.y + l * 0.5)], thick);
    }
}
