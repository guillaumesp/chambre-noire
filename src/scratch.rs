//! Buffer pool: avoids asking the system for hundreds of MB again at every render.
use crate::color::V3;

#[derive(Default)]
pub struct Scratch {
    planes: Vec<Vec<f32>>,
    colors: Vec<Vec<V3>>,
}

fn take<T: Copy>(pool: &mut Vec<Vec<T>>, n: usize, zero: T) -> Vec<T> {
    // The smallest sufficient buffer, otherwise drop one and allocate.
    let i = (0..pool.len()).filter(|&i| pool[i].len() >= n).min_by_key(|&i| pool[i].len());
    match i {
        Some(i) => {
            let mut v = pool.swap_remove(i);
            v.truncate(n);
            v
        }
        None => {
            pool.pop();
            vec![zero; n]
        }
    }
}

impl Scratch {
    /// Buffer of `n` values with arbitrary content.
    pub fn plane(&mut self, n: usize) -> Vec<f32> {
        take(&mut self.planes, n, 0.0)
    }

    pub fn color(&mut self, n: usize) -> Vec<V3> {
        take(&mut self.colors, n, [0.0; 3])
    }

    pub fn give(&mut self, v: Vec<f32>) {
        self.planes.push(v);
    }

    pub fn give_color(&mut self, v: Vec<V3>) {
        self.colors.push(v);
    }
}
