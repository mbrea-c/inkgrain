//! Render the pigments of a printed page and apply material effects in sheet coordinates.

mod material;
mod press;
pub mod vector;

use anyhow::{Result, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub type Rgb = [u8; 3];
pub const DEFAULT_PRINTER_DPI: u32 = 240;
pub const BAND_ROWS: usize = 256;
const WORKING_MEMORY: usize = 192 << 20;
pub const MAX_RASTER_WIDTH: usize = 16_384;
pub const MAX_RASTER_HEIGHT: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub on: bool,
    pub amount: u8,
    #[serde(default = "every_sheet")]
    pub count: u8,
}

const fn every_sheet() -> u8 {
    24
}

impl Effect {
    pub const fn new(amount: u8) -> Self {
        Self {
            on: true,
            amount,
            count: 24,
        }
    }

    fn strength(self) -> f32 {
        if self.on {
            f32::from(self.amount) / 100.0
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub printer_dpi: u32,
    pub grain: Effect,
    pub bleed: Effect,
    pub crease: Effect,
    pub coffee: Effect,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            printer_dpi: DEFAULT_PRINTER_DPI,
            grain: Effect::new(67),
            bleed: Effect::new(55),
            crease: Effect::new(42),
            coffee: Effect::new(46),
        }
    }
}

impl Effects {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=1200).contains(&self.printer_dpi),
            "printer DPI must be 1–1200"
        );
        for effect in [self.grain, self.bleed, self.crease, self.coffee] {
            ensure!(effect.amount <= 100, "effect strength must be 0–100");
        }
        for effect in [self.crease, self.coffee] {
            ensure!(
                [1, 2, 6, 24].contains(&effect.count),
                "mark frequency must be 1, 2, 6 or 24"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PageSize {
    pub width_pt: f64,
    pub height_pt: f64,
}

impl PageSize {
    pub fn at_width(self, width: usize) -> Result<usize> {
        ensure!(
            self.width_pt.is_finite() && self.width_pt > 0.0,
            "invalid sheet width"
        );
        ensure!(
            self.height_pt.is_finite() && self.height_pt > 0.0,
            "invalid sheet height"
        );
        ensure!(
            (1..=MAX_RASTER_WIDTH).contains(&width),
            "raster width exceeds {MAX_RASTER_WIDTH} pixels"
        );
        let height = self.height_pt * width as f64 / self.width_pt;
        ensure!(
            height <= MAX_RASTER_HEIGHT as f64,
            "raster height exceeds {MAX_RASTER_HEIGHT} pixels"
        );
        Ok(height.round_ties_even().max(1.0) as usize)
    }
}

/// Samples from the physical print-head grid, encoded as subtractive RGB in
/// row-major order. Blank paper is [0; 3]. A region starts at the given row of
/// the complete sheet. Implementations can keep a full input page or rasterize a band.
pub trait InkSource: Sync {
    fn doses(&self, width: usize, first_row: usize, rows: usize) -> Result<Vec<Rgb>>;
}

/// A source with an entire page already rasterized at the printer resolution.
pub struct Bitmap {
    width: usize,
    pixels: Vec<Rgb>,
}

impl Bitmap {
    pub fn new(width: usize, pixels: Vec<Rgb>) -> Result<Self> {
        ensure!(
            width > 0 && pixels.len().is_multiple_of(width),
            "invalid bitmap geometry"
        );
        Ok(Self { width, pixels })
    }
}

impl InkSource for Bitmap {
    fn doses(&self, width: usize, first_row: usize, rows: usize) -> Result<Vec<Rgb>> {
        ensure!(
            width == self.width,
            "bitmap width differs from printer grid"
        );
        let first = first_row * width;
        let end = (first + rows * width).min(self.pixels.len());
        let mut pixels = self.pixels.get(first..end).unwrap_or_default().to_vec();
        pixels.resize(rows * width, [0; 3]);
        Ok(pixels)
    }
}

pub fn printer_width(size: PageSize, dpi: u32) -> Result<usize> {
    let width = (size.width_pt * f64::from(dpi) / 72.0)
        .round_ties_even()
        .max(1.0) as usize;
    size.at_width(width)?;
    Ok(width)
}

/// Render a paginated sheet or a continuous document. An optional terminal
/// row grid can pad the output height. Physical geometry still controls ink
/// density and mark placement. Reuse a Renderer between pages.
pub struct Renderer {
    pool: rayon::ThreadPool,
}

impl Renderer {
    pub fn new(workers: Option<usize>) -> Result<Self> {
        let available = std::thread::available_parallelism().map_or(1, usize::from);
        let workers = workers.unwrap_or(available.min(8));
        ensure!((1..=256).contains(&workers), "worker count must be 1–256");
        Ok(Self {
            pool: rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()?,
        })
    }

    /// Emit full-width band pixels in order, with at most one batch resident.
    pub fn render(
        &self,
        source: &dyn InkSource,
        sheet: Sheet<'_>,
        mut output: impl FnMut(&[Rgb]) -> Result<()>,
    ) -> Result<()> {
        let height = sheet.height.unwrap_or(sheet.size.at_width(sheet.width)?);
        self.render_rows(source, sheet, 0..height, &mut output)
    }

    /// Paint a slice in absolute sheet coordinates, retaining the physical edges and ink halo.
    pub fn render_rows(
        &self,
        source: &dyn InkSource,
        sheet: Sheet<'_>,
        range: std::ops::Range<usize>,
        mut output: impl FnMut(&[Rgb]) -> Result<()>,
    ) -> Result<()> {
        let height = sheet.height.unwrap_or(sheet.size.at_width(sheet.width)?);
        ensure!(
            range.start < range.end && range.end <= height,
            "invalid sheet range"
        );
        ensure!(
            (1..=MAX_RASTER_HEIGHT).contains(&height),
            "invalid output height"
        );
        sheet.effects.validate()?;
        let press = press::Press::new(sheet.size, sheet.width, sheet.effects.printer_dpi)?;
        let surface = material::Surface::new(&sheet, height)?;
        let halo = (14.0 * surface.scale).ceil().max(4.0) as usize;
        let estimate = (sheet.width * (BAND_ROWS + 2 * halo) * 42)
            + (press.columns * ((BAND_ROWS + 2 * halo) as f64 / press.pitch + 5.0) as usize * 3);
        let workers = self
            .pool
            .current_num_threads()
            .min((WORKING_MEMORY / estimate).max(1));
        let mut first = range.start;
        while first < range.end {
            let end = (first + BAND_ROWS * workers).min(range.end);
            let origins: Vec<_> = (first..end).step_by(BAND_ROWS).collect();
            let paint = |origin: usize| {
                let y = origin as isize - halo as isize;
                let rows = (end - origin).min(BAND_ROWS) + 2 * halo;
                let pigment = press.deposit(source, y, rows)?;
                Ok(surface.paint(&pigment, y, halo))
            };
            if origins.len() == 1 {
                output(&paint(first)?)?;
            } else {
                let batch: Result<Vec<Vec<Rgb>>> = self
                    .pool
                    .install(|| origins.into_par_iter().map(paint).collect());
                for band in batch? {
                    output(&band)?;
                }
            }
            first = end;
        }
        Ok(())
    }
}

pub struct Sheet<'a> {
    pub size: PageSize,
    pub width: usize,
    pub height: Option<usize>,
    pub index: usize,
    pub continuous: bool,
    pub seed: &'a str,
    pub effects: Effects,
}
