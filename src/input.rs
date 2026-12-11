use anyhow::{Result, anyhow, ensure};
use hayro::hayro_interpret::{InterpreterSettings, util::TransformExt};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};
use inkgrain::{Bitmap, PageSize, printer_width};

pub fn pdf(
    bytes: Vec<u8>,
    printer_dpi: u32,
    mut consume: impl FnMut(usize, PageSize, &Bitmap) -> Result<()>,
) -> Result<()> {
    let pdf = Pdf::new(bytes).map_err(|err| anyhow!("could not open PDF: {err:?}"))?;
    ensure!(!pdf.pages().is_empty(), "PDF has no pages");
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let renderer = RenderSettings::default();
    let mut context = RenderContext::new(0, 0);
    let mut pixmap = Pixmap::new(0, 0);
    let mut resources = Resources::default();
    for (index, page) in pdf.pages().iter().enumerate() {
        let (width_pt, height_pt) = page.render_dimensions();
        let size = PageSize {
            width_pt: width_pt.into(),
            height_pt: height_pt.into(),
        };
        let width = printer_width(size, printer_dpi)?;
        let scale = width as f64 / size.width_pt;
        let height = (scale * size.height_pt).ceil();
        ensure!(
            height <= f64::from(u16::MAX) && height * width as f64 <= 32_000_000.0,
            "page {} is too large at {printer_dpi} printer DPI",
            index + 1
        );
        context.reset_and_resize(width as u16, height as u16);
        pixmap.resize(context.width(), context.height());
        let transform = Affine::scale(scale) * page.initial_transform(true).to_kurbo();
        hayro::render_into(
            page,
            &cache,
            &interpreter,
            &renderer,
            &mut context,
            transform,
        );
        context.flush();
        context.render_with(
            &mut pixmap,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..Default::default()
            },
        );
        let pixels = pixmap
            .data_as_u8_slice()
            .chunks_exact(4)
            .map(|p| {
                [
                    p[3].saturating_sub(p[0]),
                    p[3].saturating_sub(p[1]),
                    p[3].saturating_sub(p[2]),
                ]
            })
            .collect();
        let bitmap = Bitmap::new(width, pixels)?;
        consume(index, size, &bitmap)?;
    }
    Ok(())
}
