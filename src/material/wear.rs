//! Seeded creases, coffee rings and movement of wet ink on the rim.

use super::{
    Band,
    noise::{Field, smooth},
};
use crate::{Effects, Rgb};
use sha2::{Digest, Sha256};

pub fn sample(seed: &str, kind: &str, slot: usize, field: &str) -> f64 {
    let key = serde_json::to_vec(&("docshow-paper-v2", seed, kind, slot, field))
        .expect("paper seed is serializable");
    let hash = Sha256::digest(key);
    f64::from(u32::from_be_bytes(hash[..4].try_into().unwrap())) / 4294967296.0
}

#[derive(Clone, Copy)]
enum MarkShape {
    Coffee { radius: f64 },
    Crease { half: f64, phase: f32, light: f32 },
}

pub struct Mark {
    shape: MarkShape,
    x: f64,
    y: f64,
    rx: f64,
    ry: f64,
    angle: f32,
    cos: f32,
    sin: f32,
    strength: f32,
}

pub fn marks(
    seed: &str,
    effects: Effects,
    width: f64,
    span: f64,
    slots: std::ops::Range<usize>,
    continuous: bool,
) -> Vec<Mark> {
    let mut marks = Vec::new();
    for (kind, effect) in [("coffee", effects.coffee), ("crease", effects.crease)] {
        let strength = effect.strength();
        if strength == 0.0 {
            continue;
        }
        let mut last_group = None;
        let mut ranked = [false; 24];
        for slot in slots.clone() {
            let group = slot / 24;
            if effect.count != 24 {
                if last_group != Some(group) {
                    let mut order: [_; 24] =
                        std::array::from_fn(|i| (sample(seed, kind, group * 24 + i, "rank"), i));
                    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    ranked.fill(false);
                    for &(_, index) in &order[..effect.count as usize] {
                        ranked[index] = true;
                    }
                    last_group = Some(group);
                }
                if !ranked[slot % 24] {
                    continue;
                }
            }
            let x = sample(seed, kind, slot, "x") * width;
            let y =
                (sample(seed, kind, slot, "y") + if continuous { slot as f64 } else { 0.0 }) * span;
            let size = sample(seed, kind, slot, "size");
            let angle = sample(seed, kind, slot, "angle")
                * std::f64::consts::PI
                * if kind == "coffee" { 2.0 } else { 1.0 };
            let (sin, cos) = angle.sin_cos();
            let (shape, rx, ry) = if kind == "coffee" {
                let radius = width * (0.18 + 0.08 * size);
                let extent = 1.06 * radius + 46.0;
                (MarkShape::Coffee { radius }, extent, extent)
            } else {
                let half = (0.35 + 0.43 * size) * width.min(span) / 2.0;
                let phase = (sample(seed, kind, slot, "pressure") * std::f64::consts::TAU) as f32;
                let light = ((sin - cos) / std::f64::consts::SQRT_2) as f32;
                (
                    MarkShape::Crease { half, phase, light },
                    cos.abs() * half + sin.abs() * 50.0,
                    sin.abs() * half + cos.abs() * 50.0,
                )
            };
            marks.push(Mark {
                shape,
                x,
                y,
                rx,
                ry,
                angle: angle as f32,
                cos: cos as f32,
                sin: sin as f32,
                strength,
            });
        }
    }
    marks
}

#[inline]
fn gaussian(x: f32) -> f32 {
    (-(x * x)).exp()
}

fn stain(u: f32, v: f32, radius: f32, phase: f32, pulp: f32, grain: f32) -> f32 {
    let distance = (u * u + v * v).sqrt();
    // Outside the largest possible rim, the Gaussian tails round to zero.
    if (distance - radius).abs() > radius * 0.058 + 17.0 {
        return 0.0;
    }
    let theta = v.atan2(u);
    let r = radius
        * (1.0
            + 0.029 * (theta * 3.0 + phase).sin()
            + 0.017 * (theta * 7.0).sin()
            + 0.012 * (theta * 11.0 - phase).cos());
    let d = distance - r - 1.1 * pulp - 0.23 * grain;
    let broken =
        (0.5 + 0.68 * (theta * 2.0 + phase).sin() + 0.40 * (theta * 5.0 + 0.5).cos() + 0.23 * pulp)
            .clamp(0.035, 1.0);
    let band = 2.1 + 0.8 * (theta * 4.0 + phase).sin();
    let tide = gaussian(d / band) * (0.72 + 0.25 * grain)
        + 0.45 * gaussian((d + band * 0.9) / (0.75 + 0.34 * pulp));
    let density = broken * (tide + 0.14 * gaussian((d + band * 2.5) / 1.2));
    (132.0 * density).clamp(0.0, 135.0)
}

fn fold(d: f32, pressure: f32, pulp: f32, grain: f32) -> f32 {
    let depth = pressure * (0.88 + 0.09 * pulp + 0.07 * grain).clamp(0.65, 1.1);
    let width = 0.65 + 0.55 * pressure;
    let lit = 0.80 * gaussian((d - width) / width);
    let shadow = 0.60 * gaussian((d + 2.0 * width) / (2.15 * width))
        + 0.18 * gaussian((d + 4.8 * width) / (4.1 * width));
    depth * (lit - shadow)
}

fn blend(pixel: &mut [f32; 3], color: Rgb, alpha: f32) {
    for ch in 0..3 {
        pixel[ch] += (f32::from(color[ch]) - pixel[ch]) * alpha;
    }
}

pub struct Rim<'a> {
    mark: &'a Mark,
    left: usize,
    top: usize,
    width: usize,
    contact: Vec<f32>,
}

pub(super) fn wear<'a>(
    stock: &mut [[f32; 3]],
    marks: &'a [Mark],
    band: &Band<'_>,
    wet_ink: bool,
) -> Vec<Rim<'a>> {
    let mut rims = Vec::new();
    let cols = band.x.len();
    let core_end = band.halo + stock.len() / cols;
    for mark in marks {
        let index = |axis: &[f32], at: f64| axis.partition_point(|&p| f64::from(p) < at);
        let top = index(band.y, mark.y - mark.ry);
        let end = index(band.y, mark.y + mark.ry);
        let start = top.max(band.halo);
        let stop = end.min(core_end);
        if start >= stop {
            continue;
        }
        let left = index(band.x, mark.x - mark.rx);
        let right = index(band.x, mark.x + mark.rx);
        if left >= right {
            continue;
        }
        let is_wet = wet_ink && matches!(mark.shape, MarkShape::Coffee { .. });
        let (top, end) = if is_wet { (top, end) } else { (start, stop) };
        let xs = &band.x[left..right];
        let ys = &band.y[top..end];
        let width = xs.len();
        let pulp = Field::new(xs, ys, 6.6, 6.2, band.width, band.material + 68);
        let grain = Field::new(xs, ys, 0.9, 1.2, band.width, band.material + 70);
        let mut contact = if is_wet {
            vec![0.0; width * ys.len()]
        } else {
            Vec::new()
        };
        for (row, &y) in ys.iter().enumerate() {
            let py = y - mark.y as f32;
            let actual_row = row + top;
            let visible = (start..stop).contains(&actual_row);
            let pulp = pulp.row(row);
            let grain = grain.row(row);
            for (col, &x) in xs.iter().enumerate() {
                let px = x - mark.x as f32;
                let u = px * mark.cos + py * mark.sin;
                let v = py * mark.cos - px * mark.sin;
                let alpha = match mark.shape {
                    MarkShape::Coffee { radius } => {
                        let density = stain(
                            u,
                            1.2 * v,
                            radius as f32,
                            mark.angle,
                            pulp.at(col),
                            grain.at(col),
                        );
                        if is_wet {
                            contact[row * width + col] =
                                (mark.strength * density / 135.0 - 0.025).max(0.0);
                        }
                        if visible {
                            blend(
                                &mut stock[(actual_row - band.halo) * cols + left + col],
                                [145, 94, 48],
                                mark.strength * density / 255.0,
                            );
                        }
                        continue;
                    }
                    MarkShape::Crease { half, phase, light } => {
                        let half = half as f32;
                        if u.abs() >= half || v.abs() >= 32.0 {
                            continue;
                        }
                        let taper =
                            smooth(((half - u.abs()) / (half * 0.32).max(1.0)).clamp(0.0, 1.0));
                        let pressure = taper
                            * (0.70
                                + 0.19 * (u * 0.042 + phase).sin()
                                + 0.11 * (u * 0.095 - phase).sin());
                        let d = v - 1.35 * (u * 0.05 + mark.angle).sin() - 0.62 * pulp.at(col);
                        fold(
                            if light > 0.0 { d } else { -d },
                            pressure,
                            pulp.at(col),
                            grain.at(col),
                        ) * ((0.48 + 0.52 * light.abs()) * mark.strength)
                    }
                };
                let pixel = &mut stock[(actual_row - band.halo) * cols + left + col];
                blend(
                    pixel,
                    [255, 253, 238],
                    (alpha * 236.0 / 255.0).clamp(0.0, 1.0),
                );
                blend(
                    pixel,
                    [87, 73, 54],
                    (-alpha * 115.0 / 255.0).clamp(0.0, 1.0),
                );
            }
        }
        if is_wet
            && contact[(start - top) * width..(stop - top) * width]
                .iter()
                .any(|&p| p > 0.0)
        {
            rims.push(Rim {
                mark,
                left,
                top,
                width,
                contact,
            });
        }
    }
    rims
}

pub(super) fn smear(
    out: &mut [Rgb],
    stock: &[[f32; 3]],
    rims: &[Rim<'_>],
    ink: impl Fn(usize, usize) -> f32,
    band: &Band<'_>,
    bleed: f32,
) {
    let (cols, halo, origin, scale) = (band.x.len(), band.halo, band.origin, band.scale);
    for rim in rims {
        let mark = rim.mark;
        let MarkShape::Coffee { radius } = mark.shape else {
            unreachable!()
        };
        let rows = rim.contact.len() / rim.width;
        let travel = (mark.strength * bleed).sqrt();
        let radial = (2.3 * travel / radius as f32).min(0.5);
        let drift = 1.2 * travel * scale as f32;
        let first = halo.saturating_sub(rim.top);
        let stop = (halo + out.len() / cols - rim.top).min(rows);
        for row in first..stop {
            for col in 0..rim.width {
                let wet = rim.contact[row * rim.width + col];
                if wet == 0.0 {
                    continue;
                }
                let y = row + rim.top;
                let x = col + rim.left;
                let sx = col as f64
                    - f64::from(radial) * (x as f64 - mark.x * scale)
                    - f64::from(drift * mark.cos);
                let sy = row as f64
                    - f64::from(radial) * (y as f64 + origin as f64 - mark.y * scale)
                    - f64::from(drift * mark.sin);
                let ix = sx.floor() as isize;
                let iy = sy.floor() as isize;
                let (fx, fy) = ((sx - ix as f64) as f32, (sy - iy as f64) as f32);
                let i = y * cols + x;
                let dst = (y - halo) * cols + x;
                for ch in 0..3 {
                    let original = ink(i, ch);
                    let mut change = 0.0;
                    for (dx, wx) in [(0, 1.0 - fx), (1, fx)] {
                        for (dy, wy) in [(0, 1.0 - fy), (1, fy)] {
                            let xx = (ix + dx).clamp(0, rim.width as isize - 1) as usize;
                            let yy = (iy + dy).clamp(0, rows as isize - 1) as usize;
                            let mobility =
                                0.52 * (bleed * wet.min(rim.contact[yy * rim.width + xx])).sqrt();
                            let neighbour = (yy + rim.top) * cols + xx + rim.left;
                            change += (ink(neighbour, ch) - original) * (wx * wy * mobility);
                        }
                    }
                    let pixel = stock[dst][ch] * (1.0 - (original + change) / 255.0);
                    out[dst][ch] = pixel.round_ties_even() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_reference_mark_schedule() {
        assert!((sample("sample", "coffee", 0, "x") - 0.005206).abs() < 0.000001);
        assert!((sample("sample", "crease", 0, "y") - 0.616308).abs() < 0.000001);
        let marks_for = |count| {
            let mut effects = Effects::default();
            effects.crease.on = false;
            effects.coffee.count = count;
            marks("sample", effects, 400.0, 1024.0, 0..24, true)
        };
        let rare = marks_for(2);
        let frequent = marks_for(6);
        assert_eq!(rare.len(), 2);
        assert_eq!(frequent.len(), 6);
        assert!(
            rare.iter()
                .all(|a| frequent.iter().any(|b| a.x == b.x && a.y == b.y))
        );
    }
}
