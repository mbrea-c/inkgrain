//! A view holds one parsed PDF. Each input line requests one page or horizontal band.
use crate::{input, output};
use anyhow::{Context, Result, ensure};
use hayro::hayro_interpret::{
    self as pdf, BlendMode, ClipPath, DrawMode, DrawProps, Image, ImageDrawProps, SoftMask,
    font::GlyphRun,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{BezPath, Rect};
use inkgrain::{Effects, Renderer, Rgb, Sheet};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, Read, Write};
use std::path::Path;

#[derive(Deserialize)]
pub struct Editor {
    fg: Rgb,
    bg: Rgb,
    #[serde(default)]
    preserve_images: bool,
}

impl Editor {
    // Blend neutral ink into the editor palette. Leave saturated accents intact.
    pub fn recolor(&self, pixels: &mut [Rgb], mask: &[u8]) {
        for (i, p) in pixels.iter_mut().enumerate() {
            if mask.get(i).is_some_and(|v| *v != 0) {
                continue;
            }
            let [r, g, b] = p.map(u32::from);
            let chroma = r.max(g).max(b) - r.min(g).min(b);
            if chroma >= 96 {
                continue;
            }
            let light = (77 * r + 150 * g + 29 * b + 128) >> 8;
            for (channel, value) in p.iter_mut().enumerate() {
                let mapped = ((255 - light) * u32::from(self.fg[channel])
                    + light * u32::from(self.bg[channel])
                    + 127)
                    / 255;
                *value = ((mapped * (96 - chroma) + u32::from(*value) * chroma + 48) / 96) as u8;
            }
        }
    }
}

// Collect placed raster footprints in device coordinates. Stencils (often glyphs)
// and vector artwork still follow the ink color. No image decoding is needed here.
struct ImageMask {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl<'a> pdf::Device<'a> for ImageMask {
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        if !matches!(image, Image::Raster(_)) {
            return;
        }
        let bounds = Rect::new(0., 0., image.width().into(), image.height().into());
        let rect = props.transform.transform_rect_bbox(bounds);
        let inverse = props.transform.inverse();
        if self.pixels.is_empty() {
            self.pixels.resize(self.width * self.height, 0);
        }
        for y in rect.y0.floor() as usize..self.height.min(rect.y1.ceil() as usize) {
            for x in rect.x0.floor() as usize..self.width.min(rect.x1.ceil() as usize) {
                let p = inverse * hayro::kurbo::Point::new(x as f64 + 0.5, y as f64 + 0.5);
                if bounds.contains(p) {
                    self.pixels[y * self.width + x] = 1;
                }
            }
        }
    }
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[derive(Deserialize)]
struct Request {
    page: usize,
    width: usize,
    #[serde(default)]
    top: usize,
    height: Option<usize>,
    editor: Option<Editor>,
    effects: Option<Effects>,
}

impl Request {
    fn render<'a>(
        &self,
        page: &'a Page<'a>,
        raster: &mut input::Raster<'a>,
        renderer: &Renderer,
        seed: &str,
        path: &Path,
    ) -> Result<()> {
        let width = self.width;
        let size = input::size(page);
        let full_height = size.at_width(width)?;
        let height = self.height.unwrap_or(full_height);
        ensure!(
            height > 0
                && height <= full_height
                && self.top <= full_height - height
                && width * height <= 32_000_000,
            "invalid PDF band"
        );
        if let Some(effects) = self.effects {
            effects.validate()?;
            let source = raster.ink(page, effects.printer_dpi)?;
            let sheet = Sheet {
                size,
                width,
                height: None,
                index: self.page - 1,
                continuous: false,
                seed,
                effects,
            };
            output::png(path, width, height, |stream| {
                renderer.render_rows(&source, sheet, self.top..self.top + height, |pixels| {
                    Ok(stream.write_all(pixels.as_flattened())?)
                })
            })
        } else {
            let mut pixels = raster.rgb(page, width, self.top, height)?;
            if let Some(editor) = &self.editor {
                let mut mask = ImageMask {
                    width,
                    height,
                    pixels: Vec::new(),
                };
                if editor.preserve_images {
                    let cache = pdf::InterpreterCache::new();
                    let mut ctx = pdf::Context::new(
                        input::transform(page, width, self.top),
                        Rect::new(0., 0., width as f64, height as f64),
                        &cache,
                        page.xref(),
                        Default::default(),
                    );
                    pdf::interpret_page(page, &mut ctx, &mut mask);
                }
                editor.recolor(&mut pixels, &mask.pixels);
            }
            output::png(path, width, height, |stream| {
                Ok(stream.write_all(pixels.as_flattened())?)
            })
        }
    }
}

pub fn run(input: &Path, directory: &Path) -> Result<()> {
    let mut file = std::fs::File::open(input)?;
    ensure!(file.metadata()?.is_file(), "expected a PDF file");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let document = input::open(bytes)?;
    let pages = document.pages();
    let sizes: Vec<_> = pages.iter().map(|page| page.render_dimensions()).collect();
    let seed = input.to_string_lossy();
    let renderer = Renderer::new(None)?;
    let mut raster = input::Raster::new();
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", json!({"pages": sizes}))?;
    out.flush()?;
    for (sequence, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line?;
        // Hayro retains fonts and decoded objects. Periodically drop these caches
        // so a long session does not keep every previously visited scan resident.
        if sequence % 8 == 7 {
            raster = input::Raster::new();
        }
        let result = (|| -> Result<_> {
            let request: Request = serde_json::from_str(&line)?;
            let page = pages
                .get(request.page.wrapping_sub(1))
                .context("page out of range")?;
            let slot = tempfile::Builder::new()
                .prefix("page-")
                .suffix(".png")
                .tempfile_in(directory)?;
            let target = slot.into_temp_path();
            request.render(page, &mut raster, &renderer, &seed, &target)?;
            let name = target.keep()?;
            Ok(json!({"file": name.file_name().unwrap().to_string_lossy()}))
        })();
        let reply = result.unwrap_or_else(|e| json!({"error":format!("{e:#}")}));
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}
