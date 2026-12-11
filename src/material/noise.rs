//! Deterministic lattice noise in logical paper coordinates.

#[inline]
pub fn random(seed: u32, index: u32) -> u32 {
    let a = seed.wrapping_add(index.wrapping_add(1).wrapping_mul(0x6D2B79F5));
    let mut v = (a ^ (a >> 15)).wrapping_mul(a | 1);
    v ^= v.wrapping_add((v ^ (v >> 7)).wrapping_mul(v | 61));
    v ^ (v >> 14)
}

#[inline]
fn vertex(seed: u32, stride: i64, x: i64, y: i64) -> f32 {
    (f64::from(random(seed, (y * stride + x) as u32)) * (2.0 / 4294967296.0) - 1.0) as f32
}

#[inline]
pub fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

pub fn point(x: f64, y: f64, sx: f64, sy: f64, width: f64, seed: u32) -> f64 {
    let (x, y) = (x / sx, y / sy);
    let (ix, iy) = (x.floor() as i64, y.floor() as i64);
    let (dx, dy) = (x - ix as f64, y - iy as f64);
    let stride = (width / sx).ceil() as i64 + 3;
    let mix = |row| {
        let left = f64::from(vertex(seed, stride, ix, row));
        left + (f64::from(vertex(seed, stride, ix + 1, row)) - left) * dx * dx * (3.0 - 2.0 * dx)
    };
    let top = mix(iy);
    top + (mix(iy + 1) - top) * dy * dy * (3.0 - 2.0 * dy)
}

pub struct Field {
    across: Vec<f32>,
    width: usize,
    rows: Vec<(usize, f32)>,
}

impl Field {
    pub fn new(x: &[f32], y: &[f32], sx: f64, sy: f64, width: f64, seed: u32) -> Self {
        let stride = (width / sx).ceil() as i64 + 3;
        let columns: Vec<_> = x.iter().map(|x| coordinate(*x, sx as f32)).collect();
        let yr = y.iter().map(|y| coordinate(*y, sy as f32));
        let start = yr.clone().next().unwrap().0;
        let end = yr.clone().next_back().unwrap().0;
        let left = columns[0].0;
        let right = columns.last().unwrap().0;
        let mut across = Vec::with_capacity((end + 2 - start) as usize * x.len());
        let mut lattice = Vec::with_capacity((right + 2 - left) as usize);
        for row in start..end + 2 {
            lattice.clear();
            lattice.extend((left..right + 2).map(|col| vertex(seed, stride, col, row)));
            across.extend(columns.iter().map(|&(col, t)| {
                let k = (col - left) as usize;
                let a = lattice[k];
                a + (lattice[k + 1] - a) * t
            }));
        }
        Self {
            across,
            width: x.len(),
            rows: yr
                .map(|(row, t)| ((row - start) as usize * x.len(), t))
                .collect(),
        }
    }

    pub fn row(&self, y: usize) -> Row<'_> {
        let (start, t) = self.rows[y];
        let middle = start + self.width;
        Row {
            top: &self.across[start..middle],
            bottom: &self.across[middle..middle + self.width],
            t,
        }
    }
}

fn coordinate(pixel: f32, step: f32) -> (i64, f32) {
    let value = pixel / step;
    let cell = value.floor();
    (cell as i64, smooth(value - cell))
}

pub struct Row<'a> {
    top: &'a [f32],
    bottom: &'a [f32],
    t: f32,
}

impl Row<'_> {
    #[inline]
    pub fn at(&self, x: usize) -> f32 {
        let top = self.top[x];
        top + (self.bottom[x] - top) * self.t
    }
}
