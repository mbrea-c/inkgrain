//! Paper stock, local ink coverage, and fibre transport.

mod fibres;
mod noise;
mod wear;

use crate::{Rgb, Sheet};
use noise::{Field, random, smooth};
use sha2::{Digest, Sha256};

const STOCK: Rgb = [242, 235, 220];

struct Band<'a> {
    x: &'a [f32],
    y: &'a [f32],
    width: f64,
    scale: f64,
    origin: isize,
    halo: usize,
    material: u32,
}

pub(crate) struct Surface {
    pub scale: f64,
    width: f64,
    columns: usize,
    x: Vec<f32>,
    material: u32,
    grain: f32,
    bleed: f32,
    marks: Vec<wear::Mark>,
}

impl Surface {
    pub fn new(sheet: &Sheet<'_>, rows: usize) -> anyhow::Result<Self> {
        let width = sheet.size.width_pt * 96.0 / 72.0;
        let scale = sheet.width as f64 / width;
        // Limit the work of a single band before allocating its halo or
        // traversing the material's physical coordinate grid.
        anyhow::ensure!(
            (0.005..=32.0).contains(&scale),
            "output raster scale is out of range"
        );
        anyhow::ensure!(sheet.index < usize::MAX / 1993, "invalid sheet index");
        let span = if sheet.continuous {
            1024.0
        } else {
            sheet.size.height_pt * 96.0 / 72.0
        };
        // Marks in the neighbouring slot can reach over an internal slice.
        let slots = if sheet.continuous {
            0..((rows as f64 / scale + width * 0.4 + 16.0) / span).floor() as usize + 1
        } else {
            sheet.index..sheet.index + 1
        };
        let marks = wear::marks(
            sheet.seed,
            sheet.effects,
            width,
            span,
            slots,
            sheet.continuous,
        );
        let digest = Sha256::digest(sheet.seed);
        let seed = u32::from_be_bytes(digest[..4].try_into().unwrap());
        let page = if sheet.continuous {
            0
        } else {
            1993 * sheet.index as u64
        };
        let material = ((u64::from(seed) + page) % (u64::from(u32::MAX) - 99)) as u32;

        Ok(Self {
            scale,
            width,
            columns: sheet.width,
            x: (0..sheet.width).map(|x| x as f32 / scale as f32).collect(),
            material,
            grain: sheet.effects.grain.strength(),
            bleed: sheet.effects.bleed.strength(),
            marks,
        })
    }

    pub fn paint(&self, pigment: &[Rgb], origin: isize, halo: usize) -> Vec<Rgb> {
        let cols = self.columns;
        let height = pigment.len() / cols;
        let core = halo * cols..(height - halo) * cols;
        let y: Vec<_> = (0..height)
            .map(|i| (i as f32 + origin as f32) / self.scale as f32)
            .collect();
        let band = Band {
            x: &self.x,
            y: &y,
            width: self.width,
            scale: self.scale,
            origin,
            halo,
            material: self.material,
        };
        let printed = pigment.iter().any(|&p| p != [0; 3]);
        let wet = printed && self.bleed > 0.0;
        let mut stock = (self.grain > 0.0).then(|| self.stock(&y, origin));
        let paths = if stock.is_some() || wet {
            fibres::draw(&mut stock, wet, &band)
        } else {
            Vec::new()
        };
        let pickup = if printed {
            stock
                .as_ref()
                .map(|stock| transfer(stock, cols, height, self.grain, self.scale))
        } else {
            None
        };
        let mut rgb: Vec<_> = match stock {
            Some(stock) => stock[core.clone()]
                .iter()
                .map(|pixel| {
                    std::array::from_fn(|ch| {
                        let base = f32::from(STOCK[ch]);
                        (f32::from(pixel[ch]) - base) * self.grain + base
                    })
                })
                .collect(),
            None => vec![STOCK.map(f32::from); core.len()],
        };
        let rims = wear::wear(&mut rgb, &self.marks, &band, wet);
        if !printed {
            return rgb
                .into_iter()
                .map(|p| p.map(|v| v.round_ties_even() as u8))
                .collect();
        }
        let spread = wet.then(|| self.spread(pigment, &y, &paths));
        let ink = |i: usize, ch: usize| {
            let dry = f32::from(pigment[i][ch]);
            let amount = spread
                .as_ref()
                .map_or(dry, |s| dry + (f32::from(s[i][ch]) - dry) * self.bleed);
            amount * pickup.as_ref().map_or(1.0, |t| t[i])
        };
        let mut out: Vec<_> = rgb
            .iter()
            .zip(core)
            .map(|(p, i)| {
                std::array::from_fn(|ch| (p[ch] * (1.0 - ink(i, ch) / 255.0) + 0.5) as u8)
            })
            .collect();
        wear::smear(&mut out, &rgb, &rims, ink, &band, self.bleed);
        out
    }

    fn stock(&self, y: &[f32], origin: isize) -> Vec<Rgb> {
        let field = |x, ys, sx, sy, add| Field::new(x, ys, sx, sy, self.width, self.material + add);
        let mottle = field(&self.x, y, 35.0, 45.0, 1);
        let pulp = field(&self.x, y, 5.8, 4.5, 3);
        let relief = field(&self.x, y, 0.85, 1.24, 5);
        let x_shifted: Vec<_> = self.x.iter().map(|v| v + 0.58).collect();
        let y_shifted: Vec<_> = y.iter().map(|v| v + 0.58).collect();
        let shifted = field(&x_shifted, &y_shifted, 0.85, 1.24, 5);
        let mut stock = Vec::with_capacity(self.columns * y.len());
        for i in 0..y.len() {
            let (mottle, pulp, relief, shifted) =
                (mottle.row(i), pulp.row(i), relief.row(i), shifted.row(i));
            let start = ((origin + i as isize) as u32).wrapping_mul(self.columns as u32);
            for j in 0..self.columns {
                let jitter = random(self.material + 7, start.wrapping_add(j as u32)) as f32
                    * (1.0 / 4294967296.0);
                let pulp = pulp.at(j);
                let value = 11.0 * mottle.at(j)
                    + 9.0 * pulp
                    + 15.0 * (relief.at(j) - shifted.at(j))
                    + 4.0 * (jitter - 0.5);
                stock.push([
                    (239.0 + value) as u8,
                    (230.0 + value + 1.3 * pulp) as u8,
                    (207.0 + value + 2.8 * pulp) as u8,
                ]);
            }
        }
        stock
    }

    fn spread(&self, dry: &[Rgb], y: &[f32], paths: &[u8]) -> Vec<Rgb> {
        let width = self.columns;
        let height = y.len();
        let edge = Field::new(&self.x, y, 0.7, 0.87, self.width, self.material + 21);
        let steps = (2.4 * self.scale).round_ties_even().max(1.0) as usize;
        let decay = (255.0 * (-0.57 / self.scale).exp()).round_ties_even() as u8;
        let mut wet = dry.to_vec();
        let mut next = wet.clone();
        // Only fibre pixels carry pigment beyond the first fringe.
        let fibres: Vec<_> = paths
            .iter()
            .enumerate()
            .filter(|(_, p)| **p != 0)
            .map(|(i, &p)| (i, i % width, i / width, p))
            .collect();
        for _ in 0..steps {
            for &(i, x, y, capacity) in &fibres {
                let left = x.saturating_sub(1);
                let right = (x + 1).min(width - 1);
                let mut near = wet[i];
                for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                    let base = row * width;
                    let row_max = max3(wet[base + left], wet[base + x], wet[base + right]);
                    near = std::array::from_fn(|ch| near[ch].max(row_max[ch]));
                }
                next[i] =
                    std::array::from_fn(|ch| wet[i][ch].max(scaled(near[ch].min(capacity), decay)));
            }
            std::mem::swap(&mut wet, &mut next);
        }

        // Reuse the spare propagation buffer for a separable 3×3 maximum.
        for (row, dst) in dry.chunks_exact(width).zip(next.chunks_exact_mut(width)) {
            for x in 0..width {
                dst[x] = max3(
                    row[x.saturating_sub(1)],
                    row[x],
                    row[(x + 1).min(width - 1)],
                );
            }
        }
        for row in 0..height {
            let up = row.saturating_sub(1) * width;
            let down = (row + 1).min(height - 1) * width;
            let start = row * width;
            let edge = edge.row(row);
            for x in 0..width {
                let i = start + x;
                let fringe = max3(next[up + x], next[i], next[down + x]);
                let strength = (194.0 + 36.0 * edge.at(x)).round_ties_even() as u8;
                wet[i] = std::array::from_fn(|ch| wet[i][ch].max(scaled(fringe[ch], strength)));
            }
        }
        wet
    }
}

#[inline]
fn scaled(value: u8, factor: u8) -> u8 {
    ((u16::from(value) * u16::from(factor) + 127) / 255) as u8
}

#[inline]
fn max3(a: Rgb, b: Rgb, c: Rgb) -> Rgb {
    std::array::from_fn(|ch| a[ch].max(b[ch]).max(c[ch]))
}

fn transfer(stock: &[Rgb], width: usize, height: usize, grain: f32, scale: f64) -> Vec<f32> {
    let radius = 2.0 * scale as f32;
    let half = radius as usize;
    let whole = ((1 << 24) as f32 / (2.0 * radius + 1.0)) as u32;
    let fringe = ((1 << 24) - (2 * half as u32 + 1) * whole) / 2;
    let filter = |sum, outside| ((sum * whole + outside * fringe + (1 << 23)) >> 24) as u8;
    let mut horizontal = vec![0u8; stock.len()];
    for (source, dest) in stock
        .chunks_exact(width)
        .zip(horizontal.chunks_exact_mut(width))
    {
        let get = |x: usize| u32::from(source[x.min(width - 1)][1]);
        let mut sum = u32::from(source[0][1]) * half as u32 + (0..=half).map(get).sum::<u32>();
        for (x, v) in dest.iter_mut().enumerate() {
            let left = x.saturating_sub(half + 1);
            let right = x + half + 1;
            *v = filter(sum, get(left) + get(right));
            sum = sum + get(right) - get(x.saturating_sub(half));
        }
    }
    let mut sums = vec![0u32; width];
    for i in 0..=2 * half {
        let y = i.saturating_sub(half).min(height - 1);
        for (sum, &pixel) in sums.iter_mut().zip(&horizontal[y * width..][..width]) {
            *sum += u32::from(pixel);
        }
    }
    let mut result = Vec::with_capacity(stock.len());
    for y in 0..height {
        let top = y.saturating_sub(half + 1) * width;
        let end = (y + half + 1).min(height - 1) * width;
        let leaving = y.saturating_sub(half) * width;
        for x in 0..width {
            let far = u32::from(horizontal[end + x]);
            let broad = filter(sums[x], u32::from(horizontal[top + x]) + far);
            let green = f32::from(stock[y * width + x][1]);
            let relief =
                ((green - 232.0) / 22.0 + (f32::from(broad) - 229.0) / 19.0).clamp(0.0, 1.0);
            result.push(1.0 - (0.38 * grain) * smooth(relief));
            sums[x] = sums[x] + far - u32::from(horizontal[leaving + x]);
        }
    }
    result
}
