//! Draw stock relief and the absorbent paths from the same fibres.

use super::{
    Band,
    noise::{point, random},
};
use crate::Rgb;

type Point = (i32, i32);
const TILE: f64 = 32.0;

pub(super) fn draw(stock: &mut Option<Vec<Rgb>>, paths: bool, band: &Band<'_>) -> Vec<u8> {
    let (columns, rows) = (band.x.len(), band.y.len());
    let (origin, scale, width, seed) = (band.origin, band.scale, band.width, band.material + 7);
    let mut paths = if paths {
        vec![0; columns * rows]
    } else {
        Vec::new()
    };
    let first = ((origin as f64 / scale - 13.0) / TILE).floor() as i32;
    let end = (((origin + rows as isize) as f64 / scale + 13.0) / TILE).ceil() as i32;
    let right = (width / TILE).ceil() as i32;
    let path_width = (0.72 * scale).round_ties_even().max(1.0) as i32;
    for ty in first..end {
        for tx in -1..=right {
            let density = point(
                (f64::from(tx) + 0.5) * TILE,
                (f64::from(ty) + 0.5) * TILE,
                94.0,
                128.0,
                width,
                seed + 11,
            );
            let count = (56.0 + 40.0 * density).round_ties_even() as u32;
            let start = ((i64::from(ty) * 131071 + i64::from(tx)) * 96 * 8) as u32;
            for i in 0..count {
                let [x, y, angle, length, rare, bend, radius, alpha] = std::array::from_fn(|j| {
                    f64::from(random(seed, start.wrapping_add(i * 8 + j as u32))) / 4294967296.0
                });
                let (x, y) = (
                    (f64::from(tx) + x) * TILE * scale,
                    (f64::from(ty) + y) * TILE * scale - origin as f64,
                );
                let length = if rare < 0.075 {
                    2.5 + 9.0 * length
                } else {
                    0.65 + 3.2 * length
                } * scale;
                let reach = length + 2.0 * scale + 2.0;
                if x < -reach
                    || x >= columns as f64 + reach
                    || y < -reach
                    || y >= rows as f64 + reach
                {
                    continue;
                }
                let (sin, cos) = (angle * std::f64::consts::PI).sin_cos();
                let (dx, dy) = (length * cos, length * sin);
                let curve = [
                    (x, y),
                    (
                        x + 0.49 * dx - 0.22 * (bend - 0.5) * dy,
                        y + 0.49 * dy + 0.22 * (bend - 0.5) * dx,
                    ),
                    (x + dx, y + dy),
                ];
                let points = curve.map(|(x, y)| (x as i32, y as i32));
                if !paths.is_empty() && (rare < 0.075 || (length > 2.8 * scale && alpha > 0.52)) {
                    let capacity = (180.0 + 75.0 * alpha).round_ties_even() as u8;
                    stroke(points, path_width, columns, rows, |i| paths[i] = capacity);
                }
                if let Some(stock) = stock {
                    let opacity = (255.0 * (0.09 + 0.16 * alpha)) as u16;
                    let pen = (scale * (0.16 + 0.47 * radius)).round_ties_even().max(1.0) as i32;
                    let shadow =
                        curve.map(|(x, y)| ((x + 0.35 * scale) as i32, (y + 0.42 * scale) as i32));
                    stroke(shadow, pen, columns, rows, |i| {
                        blend(&mut stock[i], [99, 80, 51], opacity)
                    });
                    stroke(points, pen, columns, rows, |i| {
                        blend(
                            &mut stock[i],
                            [255, 254, 234],
                            (1.25 * f64::from(opacity)).round_ties_even() as u16,
                        );
                    });
                }
            }
        }
    }
    paths
}

#[inline]
fn blend(pixel: &mut Rgb, color: Rgb, opacity: u16) {
    for ch in 0..3 {
        let mixed = u16::from(pixel[ch]) * (255 - opacity) + u16::from(color[ch]) * opacity;
        pixel[ch] = ((mixed + 127) / 255) as u8;
    }
}

fn stroke(points: [Point; 3], pen: i32, cols: usize, rows: usize, mut plot: impl FnMut(usize)) {
    let mut set = |x, y| {
        if (0..cols as i32).contains(&x) && (0..rows as i32).contains(&y) {
            plot(y as usize * cols + x as usize);
        }
    };
    if pen == 1 {
        line(points[0], points[1], &mut set);
        line(points[1], points[2], &mut set);
        set(points[2].0, points[2].1);
    } else {
        wide(points[0], points[1], pen, &mut set);
        wide(points[1], points[2], pen, &mut set);
    }
}

/// Draw each segment through the pixel before the shared endpoint.
fn line((x, y): Point, (end_x, end_y): Point, plot: &mut impl FnMut(i32, i32)) {
    let (dx, dy) = (end_x - x, end_y - y);
    let (a, b) = (dx.abs(), dy.abs());
    let major = a.max(b);
    let minor = a.min(b);
    let mut offset = 0;
    let mut error = 2 * minor - major;
    for step in 0..major {
        let (sx, sy) = if a > b {
            (step, offset)
        } else {
            (offset, step)
        };
        plot(x + sx * dx.signum(), y + sy * dy.signum());
        if error >= 0 {
            offset += 1;
            error -= 2 * major;
        }
        error += 2 * minor;
    }
}

fn wide((x, y): Point, (end_x, end_y): Point, pen: i32, plot: &mut impl FnMut(i32, i32)) {
    if x == end_x && y == end_y {
        plot(x, y);
        return;
    }
    let (dx, dy) = (f64::from(end_x - x), f64::from(end_y - y));
    let length = dx.hypot(dy);
    let near = f64::from((pen - 1) / 2) / length;
    let far = f64::from(pen / 2) / length;
    let round = |n: f64| n.signum() as i32 * (n.abs() + 0.5).ceil() as i32 - n.signum() as i32;
    let (nx, ny) = (round(dy * near), round(dx * near));
    let (fx, fy) = (round(dy * far), round(dx * far));
    let vertices = [
        (x - nx, y + fy),
        (end_x - nx, end_y + fy),
        (end_x + fx, end_y - ny),
        (x + fx, y - ny),
    ];
    let first = vertices.iter().map(|p| p.1).min().unwrap();
    let last = vertices.iter().map(|p| p.1).max().unwrap();
    for row in first..=last {
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        for i in 0..4 {
            let (a, b) = vertices[i];
            let (c, d) = vertices[(i + 1) % 4];
            if !(b.min(d)..=b.max(d)).contains(&row) {
                continue;
            }
            if b == d {
                left = left.min(a.min(c) as f32);
                right = right.max(a.max(c) as f32);
            } else {
                let at = a as f32 + (row - b) as f32 * ((c - a) as f32 / (d - b) as f32);
                left = left.min(at);
                right = right.max(at);
            }
        }
        for col in left.round() as i32..=right.round() as i32 {
            plot(col, row);
        }
    }
}
