//! Pure Rust SVG rasterization at physical printer addresses.

use anyhow::{Context, Result};
use resvg::{
    tiny_skia::{Color, Pixmap, Transform},
    usvg,
};

use crate::{InkSource, PageSize, Rgb};

pub struct Svg {
    tree: usvg::Tree,
}

impl Svg {
    pub fn new(data: &str) -> Result<Self> {
        let font = usvg::FontdbResolver::new(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            db
        });
        let resolvers = usvg::Resolvers {
            font: &font,
            ..Default::default()
        };
        let tree = usvg::Tree::from_str(data, &usvg::Options::default(), &resolvers)
            .context("invalid SVG")?;
        Ok(Self { tree })
    }

    /// SVG pixels are CSS pixels at 96 per inch.
    pub fn size(&self) -> PageSize {
        PageSize {
            width_pt: f64::from(self.tree.size().width()) * 72.0 / 96.0,
            height_pt: f64::from(self.tree.size().height()) * 72.0 / 96.0,
        }
    }

    fn raster(
        &self,
        width: usize,
        y: usize,
        rows: usize,
        background: Option<Color>,
    ) -> Result<Pixmap> {
        let mut pixmap =
            Pixmap::new(width.try_into()?, rows.try_into()?).context("invalid SVG raster size")?;
        if let Some(background) = background {
            pixmap.fill(background);
        }
        let scale = width as f32 / self.tree.size().width();
        let transform = Transform::from_scale(scale, scale).post_translate(0.0, -(y as f32));
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        Ok(pixmap)
    }

    pub fn rgb(&self, width: usize, y: usize, rows: usize, background: Rgb) -> Result<Vec<Rgb>> {
        let [r, g, b] = background;
        let pixmap = self.raster(width, y, rows, Some(Color::from_rgba8(r, g, b, 255)))?;
        Ok(pixmap
            .data()
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2]])
            .collect())
    }
}

impl InkSource for Svg {
    fn doses(&self, width: usize, first_row: usize, rows: usize) -> Result<Vec<Rgb>> {
        let pixmap = self.raster(width, first_row, rows, None)?;
        Ok(pixmap
            .data()
            .chunks_exact(4)
            .map(|p| [p[3] - p[0], p[3] - p[1], p[3] - p[2]])
            .collect())
    }
}
