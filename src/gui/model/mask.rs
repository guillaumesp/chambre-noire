//! Handles of the masks. Positions are fractions of the corrected image, as in the settings.
use crate::params::{Shape, Stroke};

type P = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// Center of an ellipse, or middle of a gradient.
    Center,
    /// End of an axis of the ellipse: axis 0 or 1, on either side.
    Axis(u8, bool),
    /// Beyond the first axis.
    Rotate,
    From,
    To,
}

/// Brush settings, kept from one stroke to the next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush {
    pub radius: f32,
    pub hardness: f32,
    pub flow: f32,
    pub erase: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Brush { radius: 0.04, hardness: 0.3, flow: 0.8, erase: false }
    }
}

impl Brush {
    pub const RADIUS: std::ops::RangeInclusive<f32> = 0.002..=0.3;

    pub fn resize(&mut self, factor: f32) {
        self.radius = (self.radius * factor).clamp(*Self::RADIUS.start(), *Self::RADIUS.end());
    }

    /// Makes the edge softer, or harder when negative.
    pub fn soften(&mut self, by: f32) {
        self.hardness = (self.hardness - by).clamp(0.0, 1.0);
    }

    pub fn start(&self, p: P, erase: bool) -> Stroke {
        Stroke { points: vec![p], radius: self.radius, hardness: self.hardness, flow: self.flow, erase }
    }
}

/// Keeps the size of the brush on screen when the zoom changes.
#[derive(Clone, Copy, Debug, Default)]
pub struct OnScreen {
    /// Points on screen for the long side of the photo, and radius of the brush, last time.
    seen: Option<(f32, f32)>,
    /// Radius without its limits: zooming in then out gives back the same brush.
    wanted: f32,
}

impl OnScreen {
    pub fn follow(&mut self, b: &mut Brush, long: f32) {
        if self.seen.is_none_or(|(_, radius)| radius != b.radius) {
            self.wanted = b.radius; // changed by the user
        }
        if let Some((before, _)) = self.seen.filter(|s| s.0 != long) {
            self.wanted *= before / long;
            b.radius = self.wanted.clamp(*Brush::RADIUS.start(), *Brush::RADIUS.end());
        }
        self.seen = Some((long, b.radius));
    }
}

fn dims(image: (usize, usize)) -> (f32, f32, f32) {
    let (w, h) = (image.0 as f32, image.1 as f32);
    (w, h, w.max(h))
}

/// Distance, as a fraction of the long side.
fn distance(a: P, b: P, image: (usize, usize)) -> f32 {
    let (w, h, long) = dims(image);
    ((a[0] - b[0]) * w).hypot((a[1] - b[1]) * h) / long
}

/// Extends a stroke; points too close to the last one are left out.
pub fn extend(s: &mut Stroke, p: P, image: (usize, usize)) {
    if s.points.last().is_none_or(|&l| distance(l, p, image) > s.radius * 0.12) {
        s.points.push(p);
    }
}

/// Point of an ellipse at `t` radians, with its radii multiplied by `k`.
pub fn on_ellipse(center: P, radius: P, angle: f32, t: f32, k: f32, image: (usize, usize)) -> P {
    let (w, h, long) = dims(image);
    let (s, c) = angle.to_radians().sin_cos();
    let (u, v) = (t.cos() * radius[0] * k * long, t.sin() * radius[1] * k * long);
    [center[0] + (u * c - v * s) / w, center[1] + (u * s + v * c) / h]
}

/// Point → coordinates along the axes of the ellipse, as fractions of the long side.
fn along_axes(center: P, angle: f32, p: P, image: (usize, usize)) -> P {
    let (w, h, long) = dims(image);
    let (s, c) = angle.to_radians().sin_cos();
    let (dx, dy) = ((p[0] - center[0]) * w / long, (p[1] - center[1]) * h / long);
    [dx * c + dy * s, -dx * s + dy * c]
}

/// How far beyond the edge of the ellipse the rotation handle is, relative to its radius.
pub const ROTATE_AT: f32 = 1.25;

pub fn handles(shape: &Shape, image: (usize, usize)) -> Vec<(Handle, P)> {
    use std::f32::consts::{FRAC_PI_2, PI};
    match shape {
        Shape::Radial { center, radius, angle, .. } => {
            let at = |t, k| on_ellipse(*center, *radius, *angle, t, k, image);
            vec![
                (Handle::Axis(0, true), at(0.0, 1.0)),
                (Handle::Axis(0, false), at(PI, 1.0)),
                (Handle::Axis(1, true), at(FRAC_PI_2, 1.0)),
                (Handle::Axis(1, false), at(-FRAC_PI_2, 1.0)),
                (Handle::Rotate, at(0.0, ROTATE_AT)),
                (Handle::Center, *center),
            ]
        }
        Shape::Linear { from, to } => vec![
            (Handle::From, *from),
            (Handle::To, *to),
            (Handle::Center, [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5]),
        ],
        Shape::Brush { .. } | Shape::Auto { .. } => vec![],
    }
}

const MIN_RADIUS: f32 = 0.005;

/// Moves a handle to `p`.
pub fn drag(shape: &mut Shape, handle: Handle, p: P, image: (usize, usize)) {
    match shape {
        Shape::Radial { center, radius, angle, .. } => match handle {
            Handle::Center => *center = p,
            Handle::Axis(i, _) => {
                let i = i as usize;
                radius[i] = along_axes(*center, *angle, p, image)[i].abs().clamp(MIN_RADIUS, 2.0);
            }
            Handle::Rotate => {
                let q = along_axes(*center, 0.0, p, image);
                if q[0].hypot(q[1]) > 1e-4 {
                    *angle = q[1].atan2(q[0]).to_degrees();
                }
            }
            _ => {}
        },
        Shape::Linear { from, to } => {
            // Both ends at the same place would not define a direction.
            let apart = |a: P, b: P| distance(a, b, image) > MIN_RADIUS;
            match handle {
                Handle::From if apart(p, *to) => *from = p,
                Handle::To if apart(*from, p) => *to = p,
                Handle::Center => {
                    let d = [p[0] - (from[0] + to[0]) * 0.5, p[1] - (from[1] + to[1]) * 0.5];
                    for q in [from, to] {
                        *q = [q[0] + d[0], q[1] + d[1]];
                    }
                }
                _ => {}
            }
        }
        Shape::Brush { .. } | Shape::Auto { .. } => {}
    }
}

/// Ellipse drawn from its center to a corner.
pub fn radial(center: P, corner: P, image: (usize, usize)) -> Shape {
    let d = along_axes(center, 0.0, corner, image);
    Shape::Radial { center, radius: d.map(|v| v.abs().clamp(MIN_RADIUS, 2.0)), angle: 0.0, feather: 0.6 }
}

/// Mask made by a simple click, or from the keyboard.
pub fn default_radial(center: P) -> Shape {
    Shape::Radial { center, radius: [0.18, 0.14], angle: 0.0, feather: 0.6 }
}

pub fn default_linear(at: P) -> Shape {
    Shape::Linear { from: [at[0], at[1] - 0.1], to: [at[0], at[1] + 0.1] }
}

/// A gesture shorter than this is a click.
pub fn is_click(a: P, b: P, image: (usize, usize)) -> bool {
    distance(a, b, image) < 0.01
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: (usize, usize) = (6000, 4000);

    fn near(a: P, b: P) -> bool {
        (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3
    }

    #[test]
    fn every_handle_follows_the_pointer() {
        let shapes = [
            Shape::Radial { center: [0.4, 0.5], radius: [0.2, 0.1], angle: 30.0, feather: 0.5 },
            Shape::Linear { from: [0.2, 0.2], to: [0.5, 0.7] },
        ];
        for shape in shapes {
            for (handle, p) in handles(&shape, IMAGE) {
                let mut s = shape.clone();
                drag(&mut s, handle, p, IMAGE);
                for (a, b) in handles(&shape, IMAGE).iter().zip(handles(&s, IMAGE)) {
                    assert!(near(a.1, b.1), "{handle:?} in place changes nothing: {a:?} {b:?}");
                }
                if !matches!(handle, Handle::Axis(..) | Handle::Rotate) {
                    let q = [p[0] + 0.05, p[1] - 0.04];
                    drag(&mut s, handle, q, IMAGE);
                    let now = handles(&s, IMAGE).into_iter().find(|h| h.0 == handle).unwrap().1;
                    assert!(near(now, q), "{handle:?}");
                }
            }
        }
    }

    #[test]
    fn handles_lie_on_the_edge_drawn_by_the_engine() {
        // The mask is about to vanish on the handles: overlay on a black image.
        use crate::engine::{BrushCache, View, render};
        use crate::params::{Edit, Mask};
        let src = crate::raw::Source::from_pixels(600, 400, vec![[0; 3]; 600 * 400], crate::color::CameraColor {
            matrices: vec![(6504.0, crate::color::XYZ_TO_SRGB)],
            neutral: [1.0; 3],
        });
        let shape = Shape::Radial { center: [0.45, 0.5], radius: [0.25, 0.1], angle: 25.0, feather: 0.1 };
        let e = Edit { masks: vec![Mask::new("m", shape.clone())], ..Default::default() };
        let px = render(&src, &e, View::full(&src, &e, 600), &mut BrushCache::default(), Some(0));
        let red = |p: P| px[(p[1] * 400.0) as usize * 600 + (p[0] * 600.0) as usize][0];
        let Shape::Radial { center, radius, angle, .. } = shape else { unreachable!() };
        for t in 0..12 {
            let t = t as f32 / 12.0 * std::f32::consts::TAU;
            let at = |k| on_ellipse(center, radius, angle, t, k, (600, 400));
            assert!(red(at(0.85)) > 0.4, "{t}");
            assert!(red(at(1.05)) < 0.05, "{t}");
        }
    }

    #[test]
    fn gradients_never_collapse() {
        let mut s = Shape::Linear { from: [0.2, 0.2], to: [0.5, 0.5] };
        drag(&mut s, Handle::From, [0.5, 0.5], IMAGE);
        assert_eq!(s, Shape::Linear { from: [0.2, 0.2], to: [0.5, 0.5] });
        let mut s = radial([0.5, 0.5], [0.5, 0.5], IMAGE);
        drag(&mut s, Handle::Axis(0, true), [0.5, 0.5], IMAGE);
        assert!(matches!(s, Shape::Radial { radius: [a, b], .. } if a > 0.0 && b > 0.0));
    }

    #[test]
    fn strokes_leave_out_useless_points() {
        let mut s = Brush::default().start([0.5, 0.5], false);
        for i in 0..100 {
            extend(&mut s, [0.5 + i as f32 * 1e-4, 0.5], IMAGE);
        }
        assert!((2..6).contains(&s.points.len()), "{}", s.points.len());
    }
}
