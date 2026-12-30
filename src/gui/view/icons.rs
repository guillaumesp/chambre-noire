//! Icons, drawn as lines so that they stay sharp at any scale. Those of the masks are SVG
//! files of `assets/icons`, white: they take the colour of their place.
use super::theme;
use std::collections::HashMap;
use eframe::egui::{
    self, Atom, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, Role, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Undo,
    Redo,
    Crop,
    /// Sliders.
    Adjust,
    /// The whole photo.
    Photo,
    Radial,
    Linear,
    Brush,
    Subject,
    Sky,
    Plus,
    Minus,
    Eyedropper,
    Eye,
    EyeOff,
    Trash,
    Copy,
    Invert,
    TurnLeft,
    TurnRight,
    Swap,
    Panel,
    Compare,
    Reset,
    /// Group of collections: a folder.
    Group,
    NewGroup,
    NewCollection,
    Flag,
    /// The same, filled.
    FlagOn,
    Cross,
    NoFlag,
    Star,
    StarOn,
    Previous,
    Next,
    Grid,
    Up,
    Down,
    /// Panel on the right.
    PanelRight,
}

fn svg(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Radial => include_str!("../../../assets/icons/radial.svg"),
        Icon::Linear => include_str!("../../../assets/icons/linear.svg"),
        Icon::Brush => include_str!("../../../assets/icons/brush.svg"),
        Icon::Subject => include_str!("../../../assets/icons/subject.svg"),
        Icon::Sky => include_str!("../../../assets/icons/sky.svg"),
        Icon::Plus => include_str!("../../../assets/icons/plus.svg"),
        Icon::Minus => include_str!("../../../assets/icons/minus.svg"),
        _ => return None,
    })
}

/// The drawing at `side` pixels.
fn drawn(svg: &str, side: u32) -> Option<egui::ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let mut map = tiny_skia::Pixmap::new(side, side)?;
    let k = side as f32 / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut map.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied([side as usize; 2], map.data()))
}

/// Drawn once for each size on screen.
fn paint_svg(p: &Painter, rect: Rect, icon: Icon, svg: &str, color: Color32) {
    type Drawn = HashMap<(Icon, u32), egui::TextureHandle>;
    let (ctx, ppp) = (p.ctx(), p.ctx().pixels_per_point());
    let side = (rect.width() * ppp).round().clamp(1.0, 512.0) as u32;
    let id = egui::Id::unique("icones svg");
    let known = ctx.data(|d| d.get_temp::<Drawn>(id).and_then(|m| m.get(&(icon, side)).cloned()));
    let texture = known.or_else(|| {
        let t = ctx.load_texture(format!("{icon:?} {side}"), drawn(svg, side)?, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Drawn>(id).insert((icon, side), t.clone()));
        Some(t)
    });
    // On whole pixels, else it would be blurred.
    let min = (rect.min.to_vec2() * ppp).round() / ppp;
    let place = Rect::from_min_size(min.to_pos2(), egui::Vec2::splat(side as f32 / ppp));
    if let Some(t) = texture {
        p.image(t.id(), place, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color);
    }
}

pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    if let Some(s) = svg(icon) {
        return paint_svg(p, rect, icon, s, color);
    }
    let s = rect.width() / 16.0;
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * s;
    let line = Stroke::new(1.4 * s, color);
    let path = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|q| at(q.0, q.1)).collect(), line));
    };
    let arc = |c: (f32, f32), r: f32, a: f32, b: f32| -> Vec<Pos2> {
        (0..=20).map(|i| (a + (b - a) * i as f32 / 20.0).to_radians()).map(|t| at(c.0 + r * t.cos(), c.1 + r * t.sin())).collect()
    };
    let frame = |a: (f32, f32), b: (f32, f32)| {
        p.rect_stroke(Rect::from_min_max(at(a.0, a.1), at(b.0, b.1)), 1.5 * s, line, StrokeKind::Middle);
    };
    match icon {
        Icon::Undo | Icon::Redo => {
            let m = |x: f32| if icon == Icon::Undo { x } else { 16.0 - x };
            path(&[(m(5.5), 3.0), (m(2.5), 6.0), (m(5.5), 9.0)]);
            let mut pts = vec![at(m(2.5), 6.0)];
            pts.extend((0..=12).map(|i| (-90.0 + 180.0 * i as f32 / 12.0f32).to_radians()).map(|t| at(m(9.5 + 3.8 * t.cos()), 9.6 + 3.6 * t.sin())));
            pts.push(at(m(5.5), 13.2));
            p.add(Shape::line(pts, line));
        }
        Icon::Crop => {
            path(&[(4.5, 1.5), (4.5, 11.5), (14.5, 11.5)]);
            path(&[(1.5, 4.5), (11.5, 4.5), (11.5, 14.5)]);
        }
        Icon::Adjust => {
            for (y, knob) in [(5.0, 10.0), (11.0, 6.0)] {
                path(&[(1.5, y), (knob - 1.8, y)]);
                path(&[(knob + 1.8, y), (14.5, y)]);
                p.circle_stroke(at(knob, y), 1.8 * s, line);
            }
        }
        Icon::Photo => {
            frame((2.0, 3.0), (14.0, 13.0));
            path(&[(2.0, 11.0), (5.5, 7.5), (8.0, 10.0), (10.0, 8.0), (14.0, 11.5)]);
        }
        Icon::Radial | Icon::Linear | Icon::Brush | Icon::Subject | Icon::Sky | Icon::Plus | Icon::Minus => unreachable!("SVG files"),
        Icon::Eyedropper => {
            path(&[(2.5, 13.5), (3.5, 10.5), (8.5, 5.5), (10.5, 7.5), (5.5, 12.5), (2.5, 13.5)]);
            path(&[(7.5, 4.5), (11.5, 8.5)]);
            p.line_segment([at(10.5, 5.5), at(13.0, 3.0)], Stroke::new(3.0 * s, color));
        }
        Icon::Eye | Icon::EyeOff => {
            let lid = |up: f32| -> Vec<Pos2> {
                (0..=16).map(|i| i as f32 / 16.0).map(|t| at(1.5 + 13.0 * t, 8.0 - up * 4.3 * (std::f32::consts::PI * t).sin())).collect()
            };
            p.add(Shape::line(lid(1.0), line));
            p.add(Shape::line(lid(-1.0), line));
            p.circle_filled(at(8.0, 8.0), 2.0 * s, color);
            if icon == Icon::EyeOff {
                path(&[(3.0, 13.5), (13.0, 2.5)]);
            }
        }
        Icon::Trash => {
            path(&[(2.5, 4.5), (13.5, 4.5)]);
            path(&[(6.0, 4.5), (6.0, 2.5), (10.0, 2.5), (10.0, 4.5)]);
            path(&[(4.0, 4.5), (4.7, 13.5), (11.3, 13.5), (12.0, 4.5)]);
        }
        Icon::Copy => {
            frame((5.5, 5.5), (13.5, 13.5));
            path(&[(3.5, 10.5), (2.5, 10.5), (2.5, 2.5), (10.5, 2.5), (10.5, 3.5)]);
        }
        Icon::Invert => {
            p.circle_stroke(at(8.0, 8.0), 5.5 * s, line);
            let mut half = arc((8.0, 8.0), 5.5, -90.0, 90.0);
            half.push(at(8.0, 2.5));
            p.add(Shape::convex_polygon(half, color, Stroke::NONE));
        }
        Icon::TurnLeft | Icon::TurnRight | Icon::Reset => {
            let m = |x: f32| if icon == Icon::TurnRight { 16.0 - x } else { x };
            let pts = (0..=24)
                .map(|i| (-150.0 + 290.0 * i as f32 / 24.0f32).to_radians())
                .map(|t| at(m(8.0 + 5.0 * t.cos()), 8.5 + 5.0 * t.sin()))
                .collect();
            p.add(Shape::line(pts, line));
            path(&[(m(3.2), 2.2), (m(3.4), 6.2), (m(7.2), 5.4)]);
        }
        Icon::Swap => {
            path(&[(2.5, 5.5), (13.0, 5.5), (10.5, 3.0)]);
            path(&[(13.5, 10.5), (3.0, 10.5), (5.5, 13.0)]);
        }
        Icon::Panel => {
            frame((2.0, 3.0), (14.0, 13.0));
            path(&[(6.0, 3.0), (6.0, 13.0)]);
        }
        Icon::PanelRight => {
            frame((2.0, 3.0), (14.0, 13.0));
            path(&[(10.0, 3.0), (10.0, 13.0)]);
        }
        Icon::Flag | Icon::FlagOn | Icon::NoFlag => {
            if icon == Icon::FlagOn {
                for q in [[(4.0, 2.5), (12.5, 2.5), (10.7, 5.6), (4.0, 5.6)], [(4.0, 5.6), (10.7, 5.6), (12.5, 8.8), (4.0, 8.8)]] {
                    p.add(Shape::convex_polygon(q.iter().map(|q| at(q.0, q.1)).collect(), color, Stroke::NONE));
                }
            }
            path(&[(4.0, 14.2), (4.0, 2.5), (12.5, 2.5), (10.7, 5.6), (12.5, 8.8), (4.0, 8.8)]);
            if icon == Icon::NoFlag {
                path(&[(2.0, 14.0), (14.0, 2.0)]);
            }
        }
        Icon::Cross => {
            path(&[(3.8, 3.8), (12.2, 12.2)]);
            path(&[(12.2, 3.8), (3.8, 12.2)]);
        }
        Icon::Star | Icon::StarOn => {
            let tip = |i: usize| {
                let (r, a) = (if i % 2 == 0 { 6.4 } else { 2.9 }, (i as f32 * 36.0 - 90.0f32).to_radians());
                at(8.0 + r * a.cos(), 8.5 + r * a.sin())
            };
            if icon == Icon::StarOn {
                let mut m = egui::Mesh::default();
                m.colored_vertex(at(8.0, 8.5), color);
                (0..10).for_each(|i| m.colored_vertex(tip(i), color));
                (0..10).for_each(|i| m.add_triangle(0, 1 + i, 1 + (i + 1) % 10));
                p.add(m);
            }
            p.add(Shape::closed_line((0..10).map(tip).collect(), Stroke::new(1.1 * s, color)));
        }
        Icon::Previous => path(&[(10.2, 2.7), (4.9, 8.0), (10.2, 13.3)]),
        Icon::Next => path(&[(5.8, 2.7), (11.1, 8.0), (5.8, 13.3)]),
        Icon::Grid => {
            for (x, y) in [(2.5, 2.5), (9.3, 2.5), (2.5, 9.3), (9.3, 9.3)] {
                frame((x, y), (x + 4.4, y + 4.4));
            }
        }
        Icon::Up => {
            path(&[(8.0, 13.5), (8.0, 2.7)]);
            path(&[(4.0, 6.7), (8.0, 2.7), (12.0, 6.7)]);
        }
        Icon::Down => {
            path(&[(8.0, 2.7), (8.0, 13.5)]);
            path(&[(4.0, 9.5), (8.0, 13.5), (12.0, 9.5)]);
        }
        Icon::Group => path(&[(2.0, 13.0), (2.0, 3.0), (6.4, 3.0), (7.8, 4.8), (14.0, 4.8), (14.0, 13.0), (2.0, 13.0)]),
        Icon::NewGroup | Icon::NewCollection => {
            match icon {
                Icon::NewGroup => path(&[(8.5, 13.0), (1.5, 13.0), (1.5, 3.0), (5.9, 3.0), (7.3, 4.8), (13.5, 4.8), (13.5, 7.5)]),
                _ => {
                    path(&[(8.5, 13.0), (1.5, 13.0), (1.5, 3.0), (13.5, 3.0), (13.5, 7.5)]);
                    path(&[(1.5, 10.5), (4.8, 7.5), (7.5, 10.0)]);
                }
            }
            path(&[(12.5, 9.5), (12.5, 15.0)]);
            path(&[(9.8, 12.2), (15.2, 12.2)]);
        }
        Icon::Compare => {
            frame((2.0, 3.0), (14.0, 13.0));
            p.rect_filled(Rect::from_min_max(at(8.0, 3.0), at(14.0, 13.0)), 0.0, color.gamma_multiply(0.55));
            path(&[(8.0, 1.5), (8.0, 14.5)]);
        }
    }
}

/// Icon to put before the text of a button, in the colour of this text.
pub fn atom<'a>(icon: Icon) -> Atom<'a> {
    Atom::paint(egui::Vec2::splat(ATOM), move |ui, args| paint(ui.painter(), args.rect, icon, args.fallback_text_color))
}

/// Side of the icons made by [`atom`].
pub const ATOM: f32 = 13.0;

/// Square button with an icon. `name` serves screen readers and tests, and begins the tooltip.
pub fn button(ui: &mut Ui, icon: Icon, name: &str, on: bool, hint: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(egui::Vec2::splat(26.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), on, name));
    if ui.is_rect_visible(rect) {
        let v = ui.style().interact(&r);
        let idle = !(r.hovered() || r.has_focus() || on);
        if !idle {
            let fill = if on { ui.visuals().selection.bg_fill } else { v.weak_bg_fill };
            ui.painter().rect(rect, 4.0, fill, if r.has_focus() { v.bg_stroke } else { Stroke::NONE }, StrokeKind::Inside);
        }
        let color = if on || !idle { theme::BRIGHT } else { theme::TEXT };
        paint(ui.painter(), Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0)), icon, color);
        if on {
            let y = rect.bottom() - 1.0;
            ui.painter().line_segment([pos2(rect.left() + 5.0, y), pos2(rect.right() - 5.0, y)], Stroke::new(2.0, theme::LAMP));
        }
    }
    r.on_hover_text(if hint.is_empty() { name.to_owned() } else { format!("{name}\n{hint}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_svg_file_draws_something() {
        for icon in [Icon::Radial, Icon::Linear, Icon::Brush, Icon::Subject, Icon::Sky, Icon::Plus, Icon::Minus] {
            for side in [15, 32] {
                let image = drawn(svg(icon).unwrap(), side).unwrap_or_else(|| panic!("{icon:?}"));
                assert!(image.pixels().iter().filter(|p| p.a() > 100).count() as u32 >= side / 2, "{icon:?}");
            }
        }
    }
}
