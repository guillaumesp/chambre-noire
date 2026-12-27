//! Curve editor.
use super::histogram::filled;
use super::theme;
use super::widgets::{Param, choices};
use crate::gui::app::App;
use crate::gui::model::curve::{self, Channel};
use crate::params::Edit;
use eframe::egui::{Color32, Key, Pos2, RichText, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, Role, pos2, vec2};

fn color(c: Channel) -> Color32 {
    match c {
        Channel::Rgb => theme::BRIGHT,
        Channel::Red => Color32::from_rgb(226, 104, 96),
        Channel::Green => Color32::from_rgb(110, 190, 116),
        Channel::Blue => Color32::from_rgb(112, 146, 236),
    }
}

pub fn show(app: &mut App, ui: &mut Ui, e: &mut Edit) {
    if choices(ui, &mut app.editor.channel, &Channel::ALL) {
        app.editor.point = None;
    }
    let channel = app.editor.channel;
    let side = ui.available_width();
    let (rect, r) = ui.allocate_exact_size(vec2(side, side * 0.62), Sense::click_and_drag());
    r.widget_info(|| WidgetInfo::labeled(Role::Canvas, ui.is_enabled(), "Courbe"));
    let area = rect.shrink(8.0);
    let screen = |p: [f32; 2]| pos2(area.left() + p[0] * area.width(), area.bottom() - p[1] * area.height());
    let value = |p: Pos2| [(p.x - area.left()) / area.width(), (area.bottom() - p.y) / area.height()];
    let near = |c: &crate::params::Curve, at: Pos2| {
        let d = |i: &usize| screen(c.0[*i]).distance(at);
        (0..c.0.len()).min_by(|a, b| d(a).total_cmp(&d(b))).filter(|i| d(i) < 12.0)
    };

    let c = channel.of_mut(&mut e.curves);
    let origin = ui.input(|i| i.pointer.press_origin());
    if r.drag_started() || (r.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed())) {
        // Taken where the button went down: the pointer may have moved since.
        if let Some(at) = origin.or(r.interact_pointer_pos())
            && ui.input(|i| i.pointer.primary_down())
        {
            app.editor.point = near(c, at).or_else(|| curve::add(c, value(at)));
        }
    } else if r.dragged()
        && let (Some(i), Some(at)) = (app.editor.point, r.interact_pointer_pos())
        && i < c.0.len()
    {
        curve::shift(c, i, value(at));
    }
    let removed = r.double_clicked() || r.secondary_clicked();
    if removed && let Some(i) = r.interact_pointer_pos().and_then(|at| near(c, at)) {
        curve::remove(c, i);
        app.editor.point = None;
    }
    if r.has_focus()
        && ui.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace))
        && let Some(i) = app.editor.point.take()
    {
        curve::remove(c, i);
    }

    let p = ui.painter();
    p.rect_filled(rect, 3.0, theme::VIEWER);
    if let Some(h) = &app.editor.histogram {
        let shown = |i: usize| match channel {
            Channel::Rgb => h.channels.iter().map(|c| c[i]).sum::<f32>() / 3.0,
            Channel::Red => h.channels[0][i],
            Channel::Green => h.channels[1][i],
            Channel::Blue => h.channels[2][i],
        };
        let values: Vec<f32> = (0..256).map(shown).collect();
        p.add(filled(&values, area, area.height() * 0.8, Color32::from_gray(42)));
    }
    for i in 0..=4 {
        let t = i as f32 / 4.0;
        let line = Stroke::new(1.0, theme::LINE);
        p.line_segment([screen([t, 0.0]), screen([t, 1.0])], line);
        p.line_segment([screen([0.0, t]), screen([1.0, t])], line);
    }
    p.line_segment([screen([0.0, 0.0]), screen([1.0, 1.0])], Stroke::new(1.0, theme::RAIL));
    // The other channels stay visible, dimmed.
    for (other, _) in Channel::ALL {
        let c = other.of(&e.curves);
        if other != channel && c.is_identity() {
            continue;
        }
        let stroke = if other == channel { Stroke::new(1.8, color(other)) } else { Stroke::new(1.0, color(other).gamma_multiply(0.45)) };
        let lut = c.lut(129);
        let line = lut.iter().enumerate().map(|(i, v)| screen([i as f32 / 128.0, *v])).collect();
        p.add(Shape::line(line, stroke));
    }
    let c = channel.of(&e.curves);
    let hover = r.hover_pos().and_then(|at| near(c, at));
    for (i, q) in c.0.iter().enumerate() {
        let selected = app.editor.point == Some(i);
        let radius = if selected || hover == Some(i) { 5.0 } else { 4.0 };
        p.circle(screen(*q), radius, if selected { color(channel) } else { theme::VIEWER }, Stroke::new(1.6, color(channel)));
    }
    let edge = if r.has_focus() { theme::LAMP } else { theme::LINE };
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, edge), StrokeKind::Inside);

    let selected = app.editor.point.filter(|&i| i < c.0.len());
    match selected {
        Some(i) => {
            let q = c.0[i];
            let (mut x, mut y) = ((q[0] * 255.0).round(), (q[1] * 255.0).round());
            let a = Param::new("Entrée").range(0.0..=255.0).default(x).show(ui, &mut x);
            let b = Param::new("Sortie").range(0.0..=255.0).default(x).show(ui, &mut y);
            if a || b {
                curve::shift(channel.of_mut(&mut e.curves), i, [x / 255.0, y / 255.0]);
            }
        }
        None => {
            ui.label(RichText::new("Cliquez pour ajouter un point, double-cliquez pour en retirer un.").small().color(theme::FAINT));
        }
    }
}
