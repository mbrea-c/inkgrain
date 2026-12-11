//! Physical print-head addresses and the integral of overlapping ink spots.

use crate::{InkSource, PageSize, Rgb, printer_width};
use anyhow::{Result, ensure};
use std::sync::LazyLock;

const RADIUS: f64 = 1.5;
const SIGMA: f64 = 0.37;
const UNIT: f64 = 4096.0;
const SAMPLES: usize = 4096;

static MASS: LazyLock<Vec<f64>> = LazyLock::new(|| {
    let cdf = |x| 0.5 * (1.0 + libm::erf(x / (std::f64::consts::SQRT_2 * SIGMA)));
    let min = cdf(-RADIUS);
    let span = cdf(RADIUS) - min;
    (0..=SAMPLES)
        .map(|i| (cdf(-RADIUS + i as f64 * (2.0 * RADIUS / SAMPLES as f64)) - min) / span)
        .collect()
});

#[inline]
fn integral(x: f64) -> f64 {
    if x <= -RADIUS {
        return 0.0;
    }
    if x >= RADIUS {
        return 1.0;
    }
    let i = (x + RADIUS) * (SAMPLES as f64 / (2.0 * RADIUS));
    let lower = i as usize;
    if lower == SAMPLES {
        return 1.0;
    }
    MASS[lower] + (MASS[lower + 1] - MASS[lower]) * (i - lower as f64)
}

#[derive(Clone, Copy)]
struct Tap {
    index: usize,
    weight: u32,
}

struct Axis {
    taps: Vec<Tap>,
    offsets: Vec<usize>,
}

impl Axis {
    fn new(
        start: isize,
        count: usize,
        pitch: f64,
        source_start: usize,
        source_count: usize,
    ) -> Self {
        let mut taps = Vec::new();
        let mut offsets = Vec::with_capacity(count + 1);
        for pixel in start..start + count as isize {
            offsets.push(taps.len());
            let left = pixel as f64 / pitch - 0.5;
            let right = left + 1.0 / pitch;
            let first = ((left - RADIUS).floor() as isize + 1).max(source_start as isize);
            let end =
                ((right + RADIUS).ceil() as isize).min((source_start + source_count) as isize);
            for site in first..end {
                let weight =
                    (integral(right - site as f64) - integral(left - site as f64)) * pitch * UNIT;
                let weight = weight.round_ties_even() as u32;
                if weight != 0 {
                    taps.push(Tap {
                        index: site as usize - source_start,
                        weight,
                    });
                }
            }
        }
        offsets.push(taps.len());
        Self { taps, offsets }
    }

    fn at(&self, index: usize) -> &[Tap] {
        &self.taps[self.offsets[index]..self.offsets[index + 1]]
    }
}

pub(crate) struct Press {
    pub columns: usize,
    pub pitch: f64,
    width: usize,
    rows: usize,
    horizontal: Axis,
}

impl Press {
    pub fn new(size: PageSize, width: usize, dpi: u32) -> Result<Self> {
        let columns = printer_width(size, dpi)?;
        let pitch = width as f64 / columns as f64;
        let rows = (size.height_pt * columns as f64 / size.width_pt).ceil() as usize;
        let horizontal = Axis::new(0, width, pitch, 0, columns);
        Ok(Self {
            columns,
            pitch,
            width,
            rows,
            horizontal,
        })
    }

    pub fn deposit(&self, source: &dyn InkSource, y: isize, height: usize) -> Result<Vec<Rgb>> {
        let first = (y as f64 / self.pitch - RADIUS).floor().max(0.0) as usize;
        let end =
            (((y + height as isize) as f64 / self.pitch + RADIUS).ceil() as usize).min(self.rows);
        let mut out = vec![[0; 3]; self.width * height];
        if end <= first {
            return Ok(out);
        }
        let doses = source.doses(self.columns, first, end - first)?;
        ensure!(
            doses.len() == self.columns * (end - first),
            "incomplete printer band"
        );
        if !doses.iter().any(|&p| p != [0; 3]) {
            return Ok(out);
        }
        let vertical = Axis::new(y, height, self.pitch, first, end - first);
        let mut across = vec![[0u16; 3]; self.width * (end - first)];
        for (row, dest) in doses
            .chunks_exact(self.columns)
            .zip(across.chunks_exact_mut(self.width))
        {
            if row.iter().all(|&p| p == [0; 3]) {
                continue;
            }
            for (x, pixel) in dest.iter_mut().enumerate() {
                let mut sum = [128u32; 3];
                for tap in self.horizontal.at(x) {
                    let p = row[tap.index];
                    for ch in 0..3 {
                        sum[ch] += u32::from(p[ch]) * tap.weight;
                    }
                }
                *pixel = sum.map(|value| (value >> 8) as u16);
            }
        }
        // Sums are contiguous so LLVM can vectorize the vertical pass.
        let mut sums = vec![[0u32; 3]; self.width];
        for (row_index, row) in out.chunks_exact_mut(self.width).enumerate() {
            sums.fill([32768; 3]);
            for tap in vertical.at(row_index) {
                let first = tap.index * self.width;
                for (sum, p) in sums.iter_mut().zip(&across[first..first + self.width]) {
                    for ch in 0..3 {
                        sum[ch] += u32::from(p[ch]) * tap.weight;
                    }
                }
            }
            for (pixel, sum) in row.iter_mut().zip(&sums) {
                *pixel = sum.map(|v| (v >> 16).min(255) as u8);
            }
        }
        Ok(out)
    }
}
