use anyhow::{Result, anyhow, ensure};
use hayro::hayro_interpret::{InterpreterSettings, util::TransformExt};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};
use inkgrain::{Bitmap, PageSize, printer_width};

use hayro::hayro_syntax::page::Page;

pub fn open(bytes: Vec<u8>) -> Result<Pdf> {
    let pdf = Pdf::new(bytes).map_err(|err| anyhow!("could not open PDF: {err:?}"))?;
    ensure!(!pdf.pages().is_empty(), "PDF has no pages");
    Ok(pdf)
}

pub fn size(page: &Page<'_>) -> PageSize {
    let (width, height) = page.render_dimensions();
    PageSize {
        width_pt: width.into(),
        height_pt: height.into(),
    }
}

pub fn transform(page: &Page<'_>, width: usize, top: usize) -> Affine {
    Affine::translate((0., -(top as f64)))
        * Affine::scale(width as f64 / size(page).width_pt)
        * page.initial_transform(true).to_kurbo()
}

pub struct Raster<'a> {
    cache: RenderCache<'a>,
    context: RenderContext,
    pixmap: Pixmap,
    resources: Resources,
}

impl<'a> Raster<'a> {
    pub fn new() -> Self {
        Self {
            cache: RenderCache::new(),
            context: RenderContext::new(0, 0),
            pixmap: Pixmap::new(0, 0),
            resources: Resources::default(),
        }
    }

    pub fn rgb(
        &mut self,
        page: &'a Page<'a>,
        width: usize,
        top: usize,
        height: usize,
    ) -> Result<Vec<inkgrain::Rgb>> {
        ensure!(
            width > 0
                && height > 0
                && width <= u16::MAX as usize
                && height <= u16::MAX as usize
                && width * height <= 32_000_000,
            "PDF raster exceeds the pixel limit"
        );
        self.context.reset_and_resize(width as u16, height as u16);
        self.pixmap
            .resize(self.context.width(), self.context.height());
        let transform = transform(page, width, top);
        hayro::render_into(
            page,
            &self.cache,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &mut self.context,
            transform,
        );
        self.context.flush();
        self.context.render_with(
            &mut self.pixmap,
            &mut self.resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..Default::default()
            },
        );

        Ok(self
            .pixmap
            .data_as_u8_slice()
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2]])
            .collect())
    }

    pub fn ink(&mut self, page: &'a Page<'a>, dpi: u32) -> Result<Bitmap> {
        let size = size(page);
        let width = printer_width(size, dpi)?;
        let rows = (size.height_pt * width as f64 / size.width_pt).ceil() as usize;
        let mut pixels = self.rgb(page, width, 0, rows)?;
        for pixel in &mut pixels {
            *pixel = pixel.map(|v| 255 - v);
        }
        Bitmap::new(width, pixels)
    }
}

pub fn pdf(
    bytes: Vec<u8>,
    printer_dpi: u32,
    mut consume: impl FnMut(usize, PageSize, &Bitmap) -> Result<()>,
) -> Result<()> {
    let pdf = open(bytes)?;
    let mut raster = Raster::new();
    for (index, page) in pdf.pages().iter().enumerate() {
        consume(index, size(page), &raster.ink(page, printer_dpi)?)?;
    }
    Ok(())
}
