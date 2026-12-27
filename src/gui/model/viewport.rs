//! Zoom and position of the image on screen.
use crate::engine::View;
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    Fit,
    /// Screen pixels per image pixel.
    Scale(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub zoom: Zoom,
    /// Image point at the middle of the screen, as fractions.
    pub center: [f32; 2],
}

impl Default for Viewport {
    fn default() -> Self {
        Viewport { zoom: Zoom::Fit, center: [0.5, 0.5] }
    }
}

pub const MIN_SCALE: f32 = 0.05;
pub const MAX_SCALE: f32 = 8.0;

/// Where the image is on screen, for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Area available, in points.
    pub area: Rect,
    /// Size of the output image, in pixels.
    pub image: (usize, usize),
    /// Points per image pixel.
    pub scale: f32,
    /// Position of the top left corner of the image.
    pub origin: Pos2,
    pub pixels_per_point: f32,
}

impl Viewport {
    pub fn place(&self, area: Rect, image: (usize, usize), pixels_per_point: f32) -> Placement {
        let ppp = pixels_per_point.max(0.1);
        let (w, h) = (image.0 as f32, image.1 as f32);
        let fit = (area.width() / w).min(area.height() / h).min(1.0 / ppp);
        let scale = match self.zoom {
            Zoom::Fit => fit,
            Zoom::Scale(s) => s / ppp,
        };
        let size = vec2(w, h) * scale;
        // An axis that fits is centered; the other never shows a gap.
        let start = |lo: f32, len: f32, size: f32, c: f32| {
            if size <= len { lo + (len - size) * 0.5 } else { (lo + len * 0.5 - c * size).clamp(lo + len - size, lo) }
        };
        let c = if self.zoom == Zoom::Fit { [0.5, 0.5] } else { self.center };
        let origin = pos2(
            start(area.left(), area.width(), size.x, c[0]),
            start(area.top(), area.height(), size.y, c[1]),
        );
        // Whole screen pixels: at 100 %, one pixel of the image is exactly one of the screen.
        let origin = pos2((origin.x * ppp).round() / ppp, (origin.y * ppp).round() / ppp);
        Placement { area, image, scale, origin, pixels_per_point: ppp }
    }

    pub fn pan(&mut self, p: &Placement, delta: Vec2) {
        if self.zoom == Zoom::Fit {
            return;
        }
        let c = p.to_image(p.area.center() - delta);
        self.center = p.clamp_center(c);
    }

    /// Changes the scale, keeping the image point under `at` in place.
    pub fn zoom_at(&mut self, p: &Placement, at: Pos2, scale: f32) {
        let anchor = p.to_image(at);
        let scale = scale.clamp(MIN_SCALE, MAX_SCALE);
        self.zoom = Zoom::Scale(scale);
        let points = scale / p.pixels_per_point;
        let d = (p.area.center() - at) / points;
        let q = Placement { scale: points, ..*p };
        self.center = q.clamp_center([anchor[0] + d.x, anchor[1] + d.y]);
    }

    /// Between the whole image and 100 %.
    pub fn toggle(&mut self, p: &Placement, at: Pos2) {
        match self.zoom {
            Zoom::Fit => self.zoom_at(p, at, 1.0),
            Zoom::Scale(_) => self.zoom = Zoom::Fit,
        }
    }
}

impl Placement {
    pub fn rect(&self) -> Rect {
        Rect::from_min_size(self.origin, vec2(self.image.0 as f32, self.image.1 as f32) * self.scale)
    }

    /// Screen pixels per image pixel.
    pub fn zoom(&self) -> f32 {
        self.scale * self.pixels_per_point
    }

    /// Output image pixels → screen.
    pub fn to_screen(&self, p: [f32; 2]) -> Pos2 {
        self.origin + vec2(p[0], p[1]) * self.scale
    }

    pub fn to_image(&self, p: Pos2) -> [f32; 2] {
        let d = (p - self.origin) / self.scale;
        [d.x, d.y]
    }

    /// Center that shows no gap, as fractions of the image.
    fn clamp_center(&self, c: [f32; 2]) -> [f32; 2] {
        let half = self.area.size() / self.scale * 0.5;
        let clamp = |c: f32, half: f32, n: f32| if 2.0 * half >= n { 0.5 } else { c.clamp(half, n - half) / n };
        [clamp(c[0], half.x, self.image.0 as f32), clamp(c[1], half.y, self.image.1 as f32)]
    }

    /// Area to render: what is visible, at the resolution of the screen divided by `reduction`.
    pub fn view(&self, reduction: f32) -> Option<View> {
        let visible = self.rect().intersect(self.area);
        if visible.width() <= 0.0 || visible.height() <= 0.0 {
            return None;
        }
        let (a, b) = (self.to_image(visible.min), self.to_image(visible.max));
        let (w, h) = (self.image.0 as f32, self.image.1 as f32);
        let (x0, y0) = ((a[0] + 1e-3).floor().clamp(0.0, w - 1.0), (a[1] + 1e-3).floor().clamp(0.0, h - 1.0));
        let (x1, y1) = ((b[0] - 1e-3).ceil().clamp(x0 + 1.0, w), (b[1] - 1e-3).ceil().clamp(y0 + 1.0, h));
        let k = (self.zoom() / reduction.max(1.0)).min(1.0);
        let out = |n: f32| ((n * k).round() as usize).max(1);
        Some(View { x: x0, y: y0, w: x1 - x0, h: y1 - y0, out_w: out(x1 - x0), out_h: out(y1 - y0) })
    }

    /// Screen area covered by a render.
    pub fn screen_rect(&self, v: &View) -> Rect {
        Rect::from_min_max(self.to_screen([v.x, v.y]), self.to_screen([v.x + v.w, v.y + v.h]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_size(pos2(200.0, 40.0), vec2(900.0, 600.0))
    }

    #[test]
    fn fit_shows_the_whole_image_centered() {
        let p = Viewport::default().place(area(), (7000, 4000), 1.5);
        assert!(area().contains_rect(p.rect().shrink(0.5)));
        assert!((p.rect().center() - area().center()).length() < 1.0);
        let v = p.view(1.0).unwrap();
        assert_eq!((v.x, v.y, v.w, v.h), (0.0, 0.0, 7000.0, 4000.0));
        assert_eq!(v.out_w, 1350, "resolution of the screen, not of the points");
        assert_eq!(p.view(3.0).unwrap().out_w, 450);
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let p = Viewport::default().place(area(), (300, 200), 2.0);
        assert_eq!(p.rect().size(), vec2(150.0, 100.0));
        assert_eq!(p.view(1.0).unwrap().out_w, 300);
    }

    #[test]
    fn full_size_is_pixel_exact() {
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let mut v = Viewport::default();
            let p = v.place(area(), (7000, 4000), ppp);
            v.toggle(&p, pos2(640.0, 333.0));
            let p = v.place(area(), (7000, 4000), ppp);
            assert!((p.zoom() - 1.0).abs() < 1e-6);
            let view = p.view(1.0).unwrap();
            assert_eq!((view.out_w as f32, view.out_h as f32), (view.w, view.h));
            let r = p.screen_rect(&view).min.to_vec2() * ppp;
            assert!((r - r.round()).length() < 0.01, "{ppp}: {r:?}");
            assert!(p.screen_rect(&view).contains_rect(area().shrink(1.0)));
        }
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let mut v = Viewport::default();
        let p = v.place(area(), (7000, 4000), 1.0);
        let at = pos2(500.0, 300.0);
        let before = p.to_image(at);
        v.zoom_at(&p, at, 0.6);
        let after = v.place(area(), (7000, 4000), 1.0).to_image(at);
        assert!((before[0] - after[0]).abs() < 2.0 && (before[1] - after[1]).abs() < 2.0, "{before:?} {after:?}");
    }

    #[test]
    fn panning_stops_at_the_edges() {
        let mut v = Viewport { zoom: Zoom::Scale(1.0), center: [0.5, 0.5] };
        for _ in 0..200 {
            let p = v.place(area(), (7000, 4000), 1.0);
            v.pan(&p, vec2(500.0, 500.0));
        }
        let p = v.place(area(), (7000, 4000), 1.0);
        assert_eq!(p.origin, area().min);
        assert_eq!(p.to_image(area().min), [0.0, 0.0]);
        // The way back is immediate: nothing piled up beyond the edge.
        v.pan(&p, vec2(-10.0, 0.0));
        assert!((v.place(area(), (7000, 4000), 1.0).origin.x - (area().left() - 10.0)).abs() < 1.0);
    }
}
