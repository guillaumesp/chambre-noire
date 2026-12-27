//! Rules of the crop tool. Rectangles are fractions of the image after quarter turns.
use crate::engine::{Frame, inscribed_crop};
use crate::params::Geometry;

pub type Rect4 = [f32; 4];
pub const FULL: Rect4 = [0.0, 0.0, 1.0, 1.0];
/// Smallest side, as a fraction.
const MIN: f32 = 0.03;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Ratio {
    #[default]
    Free,
    /// Proportions of the photo.
    Original,
    /// Long side over short side.
    Fixed(f32),
}

pub const RATIOS: [(Ratio, &str); 9] = [
    (Ratio::Free, "Libre"),
    (Ratio::Original, "D’origine"),
    (Ratio::Fixed(1.0), "1 : 1"),
    (Ratio::Fixed(5.0 / 4.0), "5 : 4"),
    (Ratio::Fixed(4.0 / 3.0), "4 : 3"),
    (Ratio::Fixed(3.0 / 2.0), "3 : 2"),
    (Ratio::Fixed(7.0 / 5.0), "7 : 5"),
    (Ratio::Fixed(16.0 / 9.0), "16 : 9"),
    (Ratio::Fixed(65.0 / 24.0), "65 : 24"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    /// Sides moved: -1 is left or top, 1 is right or bottom, 0 is none.
    Side(i8, i8),
    Move,
}

pub struct CropTool {
    pub ratio: Ratio,
    /// Portrait or landscape, for fixed ratios.
    pub portrait: bool,
    /// Crop chosen by the user, which straightening reduces as needed. `None`: as large as possible.
    wanted: Option<Rect4>,
}

/// Size of the image after quarter turns.
pub fn turned(image: (usize, usize), g: &Geometry) -> (f32, f32) {
    if g.turns % 2 == 1 { (image.1 as f32, image.0 as f32) } else { (image.0 as f32, image.1 as f32) }
}

/// True if the crop shows no empty corner.
pub fn is_filled(image: (usize, usize), g: &Geometry, c: Rect4) -> bool {
    let (w, h) = turned(image, g);
    let frame = Frame::new(image, &Geometry { crop: FULL, ..*g });
    let slack = 0.75 / w.min(h);
    [[c[0], c[1]], [c[2], c[1]], [c[0], c[3]], [c[2], c[3]]].iter().all(|p| {
        let m = frame.to_mask([p[0] * w, p[1] * h]);
        m.iter().all(|v| (-slack..=1.0 + slack).contains(v))
    })
}

/// Moves the crop inside the frame, then reduces it around its center until no corner is empty.
pub fn fill(image: (usize, usize), g: &Geometry, c: Rect4) -> Rect4 {
    let (w, h) = ((c[2] - c[0]).min(1.0), (c[3] - c[1]).min(1.0));
    let (x, y) = (c[0].clamp(0.0, 1.0 - w), c[1].clamp(0.0, 1.0 - h));
    let c = [x, y, x + w, y + h];
    if is_filled(image, g, c) {
        return c;
    }
    let (cx, cy) = (x + w * 0.5, y + h * 0.5);
    let at = |k: f32| [cx - w * 0.5 * k, cy - h * 0.5 * k, cx + w * 0.5 * k, cy + h * 0.5 * k];
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let k = 0.5 * (lo + hi);
        if is_filled(image, g, at(k)) { lo = k } else { hi = k }
    }
    let r = at(lo);
    if r[2] - r[0] < MIN || r[3] - r[1] < MIN { inscribed_crop(image, g.turns, g.angle) } else { r }
}

impl CropTool {
    pub fn new(image: (usize, usize), g: &Geometry) -> CropTool {
        let largest = g.crop == FULL || g.crop == inscribed_crop(image, g.turns, g.angle);
        let (w, h) = turned(image, g);
        CropTool {
            ratio: Ratio::Free,
            portrait: (g.crop[3] - g.crop[1]) * h > (g.crop[2] - g.crop[0]) * w,
            wanted: (!largest).then_some(g.crop),
        }
    }

    /// Width over height, in pixels.
    pub fn aspect(&self, image: (usize, usize), g: &Geometry) -> Option<f32> {
        let long_over_short = match self.ratio {
            Ratio::Free => return None,
            Ratio::Original => {
                let (w, h) = turned(image, g);
                w.max(h) / w.min(h)
            }
            Ratio::Fixed(r) => r,
        };
        Some(if self.portrait { 1.0 / long_over_short } else { long_over_short })
    }

    pub fn set_angle(&mut self, image: (usize, usize), g: &mut Geometry, angle: f32) {
        g.angle = angle.clamp(-45.0, 45.0);
        let largest = if g.angle == 0.0 { FULL } else { inscribed_crop(image, g.turns, g.angle) };
        g.crop = match self.wanted {
            Some(c) => fill(image, g, c),
            None if self.aspect(image, g).is_some() => self.with_aspect(image, g, largest),
            None => largest,
        };
    }

    /// Quarter turn; the framing follows the image.
    pub fn turn(&mut self, g: &mut Geometry, clockwise: bool) {
        let turn = |c: Rect4| {
            if clockwise { [1.0 - c[3], c[0], 1.0 - c[1], c[2]] } else { [c[1], 1.0 - c[2], c[3], 1.0 - c[0]] }
        };
        g.turns = (g.turns + if clockwise { 1 } else { 3 }) % 4;
        g.crop = turn(g.crop);
        self.wanted = self.wanted.map(turn);
        self.portrait = !self.portrait;
    }

    /// Applies the chosen proportions, with the same center and, if possible, the same area.
    pub fn apply_ratio(&mut self, image: (usize, usize), g: &mut Geometry) {
        if self.aspect(image, g).is_some() {
            g.crop = self.with_aspect(image, g, g.crop);
            self.wanted = Some(g.crop);
        }
    }

    fn with_aspect(&self, image: (usize, usize), g: &Geometry, c: Rect4) -> Rect4 {
        let Some(aspect) = self.aspect(image, g) else { return c };
        let (iw, ih) = turned(image, g);
        let k = aspect * ih / iw; // proportions of the fractions
        let area = (c[2] - c[0]) * (c[3] - c[1]);
        let (mut w, mut h) = ((area * k).sqrt(), (area / k).sqrt());
        let over = w.max(h).max(1.0);
        (w, h) = (w / over, h / over);
        let (cx, cy) = ((c[0] + c[2]) * 0.5, (c[1] + c[3]) * 0.5);
        fill(image, g, [cx - w * 0.5, cy - h * 0.5, cx + w * 0.5, cy + h * 0.5])
    }

    pub fn reset(&mut self, g: &mut Geometry) {
        *g = Geometry::default();
        *self = CropTool { ratio: Ratio::Free, portrait: false, wanted: None };
    }

    /// Drags a grip by `d` from the crop `from` held when the gesture began.
    pub fn drag(&mut self, image: (usize, usize), g: &mut Geometry, grip: Grip, from: Rect4, d: [f32; 2]) {
        let mut c = from;
        match grip {
            Grip::Move => {
                let d = [d[0].clamp(-from[0], 1.0 - from[2]), d[1].clamp(-from[1], 1.0 - from[3])];
                c = [from[0] + d[0], from[1] + d[1], from[2] + d[0], from[3] + d[1]];
            }
            Grip::Side(sx, sy) => {
                match sx {
                    -1 => c[0] = (from[0] + d[0]).clamp(0.0, from[2] - MIN),
                    1 => c[2] = (from[2] + d[0]).clamp(from[0] + MIN, 1.0),
                    _ => {}
                }
                match sy {
                    -1 => c[1] = (from[1] + d[1]).clamp(0.0, from[3] - MIN),
                    1 => c[3] = (from[3] + d[1]).clamp(from[1] + MIN, 1.0),
                    _ => {}
                }
                if let Some(aspect) = self.aspect(image, g) {
                    let (iw, ih) = turned(image, g);
                    let k = aspect * ih / iw;
                    let (mut w, mut h) = (c[2] - c[0], c[3] - c[1]);
                    match (sx, sy) {
                        (0, _) => w = h * k,
                        (_, 0) => h = w / k,
                        _ if w / k > h => h = w / k,
                        _ => w = h * k,
                    }
                    // The opposite side, or the middle, stays where it is, within the frame.
                    let room = |s: i8, a: f32, b: f32| match s {
                        -1 => b,
                        1 => 1.0 - a,
                        _ => (a + b).min(2.0 - a - b),
                    };
                    let over = (w / room(sx, from[0], from[2])).max(h / room(sy, from[1], from[3])).max(1.0);
                    (w, h) = (w / over, h / over);
                    let place = |s: i8, a: f32, b: f32, n: f32| match s {
                        -1 => (b - n, b),
                        1 => (a, a + n),
                        _ => ((a + b - n) * 0.5, (a + b + n) * 0.5),
                    };
                    (c[0], c[2]) = place(sx, from[0], from[2], w);
                    (c[1], c[3]) = place(sy, from[1], from[3], h);
                }
            }
        }
        // Stops at the edge of a straightened image instead of showing empty corners.
        if g.angle != 0.0 && !is_filled(image, g, c) {
            if !is_filled(image, g, from) {
                c = fill(image, g, c);
            } else {
                let (mut lo, mut hi) = (0.0, 1.0);
                let at = |k: f32| std::array::from_fn(|i| from[i] + (c[i] - from[i]) * k);
                for _ in 0..20 {
                    let k = 0.5 * (lo + hi);
                    if is_filled(image, g, at(k)) { lo = k } else { hi = k }
                }
                c = at(lo);
            }
        }
        g.crop = c;
        self.wanted = Some(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: (usize, usize) = (6000, 4000);

    fn aspect_of(g: &Geometry) -> f32 {
        let (w, h) = turned(IMAGE, g);
        (g.crop[2] - g.crop[0]) * w / ((g.crop[3] - g.crop[1]) * h)
    }

    #[test]
    fn straightening_leaves_no_empty_corner_and_can_go_back() {
        let mut g = Geometry::default();
        let mut t = CropTool::new(IMAGE, &g);
        for a in [-45.0, -12.0, -0.3, 0.3, 5.0, 45.0] {
            t.set_angle(IMAGE, &mut g, a);
            assert!(is_filled(IMAGE, &g, g.crop), "{a}");
        }
        t.set_angle(IMAGE, &mut g, 0.0);
        assert_eq!(g, Geometry::default());

        // A framing chosen by hand comes back too.
        t.drag(IMAGE, &mut g, Grip::Side(-1, -1), FULL, [0.1, 0.05]);
        let chosen = g.crop;
        t.set_angle(IMAGE, &mut g, 20.0);
        assert!(is_filled(IMAGE, &g, g.crop) && g.crop != chosen);
        t.set_angle(IMAGE, &mut g, 0.0);
        assert_eq!(g.crop, chosen);
    }

    #[test]
    fn ratios_hold_for_every_grip_and_orientation() {
        for (ratio, _) in &RATIOS[1..] {
            for portrait in [false, true] {
                for angle in [0.0, 7.0] {
                    let mut g = Geometry::default();
                    let mut t = CropTool::new(IMAGE, &g);
                    t.set_angle(IMAGE, &mut g, angle);
                    (t.ratio, t.portrait) = (*ratio, portrait);
                    t.apply_ratio(IMAGE, &mut g);
                    let want = t.aspect(IMAGE, &g).unwrap();
                    assert!((aspect_of(&g) / want - 1.0).abs() < 1e-3, "{ratio:?} {portrait} {angle}: {}", aspect_of(&g));
                    for sx in -1..=1 {
                        for sy in -1..=1 {
                            for d in [[0.1, 0.07], [-0.2, 0.3], [0.9, -0.9]] {
                                let mut g = g;
                                let from = g.crop;
                                let grip = if (sx, sy) == (0, 0) { Grip::Move } else { Grip::Side(sx, sy) };
                                t.drag(IMAGE, &mut g, grip, from, d);
                                let c = g.crop;
                                assert!((aspect_of(&g) / want - 1.0).abs() < 2e-3, "{grip:?} {d:?}: {}", aspect_of(&g));
                                assert!(c.iter().all(|v| (-1e-4..=1.0001).contains(v)), "{grip:?} {d:?} {c:?}");
                                assert!(is_filled(IMAGE, &g, c), "{grip:?} {d:?} {c:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn four_turns_are_none() {
        let mut g = Geometry { crop: [0.1, 0.2, 0.5, 0.9], angle: 2.0, turns: 0 };
        let start = g;
        let mut t = CropTool::new(IMAGE, &g);
        t.turn(&mut g, true);
        // The same part of the photo stays in the frame.
        let (a, b) = (Frame::new(IMAGE, &start), Frame::new(IMAGE, &g));
        let m = |f: &Frame| f.to_mask([f.size.0 as f32 * 0.5, f.size.1 as f32 * 0.5]);
        assert!((m(&a)[0] - m(&b)[0]).abs() < 0.03 && (m(&a)[1] - m(&b)[1]).abs() < 0.03, "{:?} {:?}", m(&a), m(&b));
        assert_eq!((a.size.0.abs_diff(b.size.1) <= 1, g.turns), (true, 1));
        t.turn(&mut g, false);
        assert!(g.crop.iter().zip(start.crop).all(|(a, b)| (a - b).abs() < 1e-5));
        for _ in 0..4 {
            t.turn(&mut g, true);
        }
        assert_eq!(g.turns, 0);
    }

    #[test]
    fn crops_keep_a_minimal_size() {
        let mut g = Geometry::default();
        let mut t = CropTool::new(IMAGE, &g);
        t.drag(IMAGE, &mut g, Grip::Side(1, 1), FULL, [-5.0, -5.0]);
        assert!(g.crop[2] >= MIN - 1e-6 && g.crop[3] >= MIN - 1e-6);
    }
}
