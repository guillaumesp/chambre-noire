//! Edition of the points of a tone curve.
use crate::params::{Curve, Curves};

/// Closest two points may be, horizontally.
const GAP: f32 = 0.01;
const MAX_POINTS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Channel {
    #[default]
    Rgb,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [(Channel, &str); 4] =
        [(Channel::Rgb, "RVB"), (Channel::Red, "R"), (Channel::Green, "V"), (Channel::Blue, "B")];

    pub fn of(self, c: &Curves) -> &Curve {
        match self {
            Channel::Rgb => &c.rgb,
            Channel::Red => &c.r,
            Channel::Green => &c.g,
            Channel::Blue => &c.b,
        }
    }

    pub fn of_mut(self, c: &mut Curves) -> &mut Curve {
        match self {
            Channel::Rgb => &mut c.rgb,
            Channel::Red => &mut c.r,
            Channel::Green => &mut c.g,
            Channel::Blue => &mut c.b,
        }
    }
}

/// Adds a point, and returns its rank; an existing point close enough is used instead.
pub fn add(c: &mut Curve, p: [f32; 2]) -> Option<usize> {
    let p = p.map(|v| v.clamp(0.0, 1.0));
    if let Some(i) = c.0.iter().position(|q| (q[0] - p[0]).abs() < 2.0 * GAP) {
        return Some(i);
    }
    if c.0.len() >= MAX_POINTS {
        return None;
    }
    let i = c.0.partition_point(|q| q[0] < p[0]);
    c.0.insert(i, p);
    Some(i)
}

/// Moves a point, which stays between its neighbours.
pub fn shift(c: &mut Curve, i: usize, p: [f32; 2]) {
    let lo = if i == 0 { 0.0 } else { c.0[i - 1][0] + GAP };
    let hi = if i + 1 == c.0.len() { 1.0 } else { c.0[i + 1][0] - GAP };
    c.0[i] = [p[0].clamp(lo, hi.max(lo)), p[1].clamp(0.0, 1.0)];
}

/// Removes a point; both ends always remain.
pub fn remove(c: &mut Curve, i: usize) -> bool {
    let inner = i > 0 && i + 1 < c.0.len();
    if inner {
        c.0.remove(i);
    }
    inner
}

pub fn value(c: &Curve, x: f32) -> f32 {
    let lut = c.lut(256);
    lut[((x.clamp(0.0, 1.0) * 255.0).round()) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_stay_sorted_and_apart() {
        let mut c = Curve::default();
        let i = add(&mut c, [0.5, 0.7]).unwrap();
        assert_eq!((i, c.0.len()), (1, 3));
        assert_eq!(add(&mut c, [0.505, 0.2]), Some(1), "same point");
        shift(&mut c, 1, [2.0, -1.0]);
        assert_eq!(c.0[1], [1.0 - GAP, 0.0]);
        shift(&mut c, 0, [0.2, 0.1]);
        shift(&mut c, 1, [0.0, 0.5]);
        assert!(c.0.windows(2).all(|w| w[1][0] >= w[0][0] + GAP - 1e-6), "{c:?}");
        assert!(c.lut(64).iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn ends_cannot_be_removed_and_points_are_limited() {
        let mut c = Curve::default();
        assert!(!remove(&mut c, 0) && !remove(&mut c, 1));
        for i in 1..40 {
            add(&mut c, [i as f32 / 40.0, 0.5]);
        }
        assert_eq!(c.0.len(), MAX_POINTS);
        assert!(remove(&mut c, 3));
        assert_eq!(c.0.len(), MAX_POINTS - 1);
    }
}
