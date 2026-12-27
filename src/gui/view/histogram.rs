//! Histogram, with clipping warnings in its corners.
use super::theme;
use super::widgets::number;
use crate::gui::app::App;
use eframe::egui::{Color32, Mesh, Rect, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, Role, pos2, vec2};

const COLORS: [Color32; 3] = [Color32::from_rgb(104, 30, 28), Color32::from_rgb(28, 90, 35), Color32::from_rgb(30, 38, 108)];

/// Area below a curve of 256 values from 0 to 1.
pub fn filled(values: &[f32], area: Rect, height: f32, fill: Color32) -> Shape {
    let mut m = Mesh::default();
    for (i, v) in values.iter().enumerate() {
        let x = area.left() + area.width() * i as f32 / (values.len() - 1) as f32;
        m.colored_vertex(pos2(x, area.bottom() - v * height), fill);
        m.colored_vertex(pos2(x, area.bottom()), fill);
        if i > 0 {
            let k = 2 * i as u32;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    Shape::mesh(m)
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 78.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, theme::VIEWER);
    if let Some(h) = &app.editor.histogram {
        let area = rect.shrink2(vec2(1.0, 2.0));
        for (c, color) in h.channels.iter().zip(COLORS) {
            // Colours add up where the channels overlap.
            let [r, g, b, _] = color.to_array();
            p.add(filled(c, area, area.height() - 6.0, Color32::from_rgba_premultiplied(r, g, b, 0)));
        }
        for (high, amount) in [(false, h.crushed), (true, h.clipped)] {
            let x = if high { rect.right() - 11.0 } else { rect.left() + 11.0 };
            let c = pos2(x, rect.top() + 10.0);
            let name = if high { "Hautes lumières brûlées" } else { "Ombres bouchées" };
            let r = ui.interact(Rect::from_center_size(c, vec2(20.0, 18.0)), ui.scope_id().with(name), Sense::click());
            r.widget_info(|| WidgetInfo::selected(Role::Button, true, app.editor.clipping, name));
            // Below one pixel in a thousand, it is not worth a warning.
            let warn = amount >= 1e-3;
            let color = match (warn, high) {
                (true, true) => Color32::from_rgb(235, 80, 70),
                (true, false) => Color32::from_rgb(90, 130, 245),
                _ => theme::RAIL,
            };
            let tri = vec![c + vec2(0.0, -4.5), c + vec2(5.0, 4.0), c + vec2(-5.0, 4.0)];
            p.add(Shape::convex_polygon(tri, color, Stroke::NONE));
            if r.hovered() || r.has_focus() || app.editor.clipping {
                p.rect_stroke(r.rect, 3.0, Stroke::new(1.0, theme::FAINT), StrokeKind::Inside);
            }
            let percent = number(amount as f64 * 100.0, if amount < 0.1 { 1 } else { 0 }, false);
            if r.on_hover_text(format!("{name} : {percent}\u{a0}% de la photo\nClic : montrer ces zones (J)")).clicked() {
                app.editor.clipping ^= true;
            }
        }
    }
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
}
