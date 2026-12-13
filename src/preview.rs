//! Fibrous painter protocol: terminal row geometry and link hitboxes over SVG sheets.

use anyhow::{Context, Result, anyhow, ensure};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use inkgrain::{
    Effects, InkSource, MAX_RASTER_HEIGHT, PageSize, Renderer, Rgb, Sheet, vector::Svg,
};
use roxmltree::Node;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_CELLS: usize = 296;

#[derive(Deserialize)]
struct Config {
    width: usize,
    row_px: usize,
    dynamic: bool,
    #[serde(default)]
    cols: usize,
    #[serde(default)]
    has_links: bool,
    #[serde(default = "default_slice_rows")]
    slice_rows: usize,
    #[serde(default = "default_background")]
    background: String,
    #[serde(default)]
    effects: Option<Effects>,
    editor: Option<crate::viewer::Editor>,
    #[serde(default)]
    seed: String,
    previous: Option<PathBuf>,
}

fn default_slice_rows() -> usize {
    32
}
fn default_background() -> String {
    "ffffff".into()
}

#[derive(Serialize)]
struct Origin {
    top: usize,
    rows_per_pt: f64,
}

#[derive(Serialize)]
struct Link {
    target: usize,
    page: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

#[derive(Default, Serialize)]
struct Manifest {
    heights: Vec<usize>,
    offsets: Vec<usize>,
    origins: Vec<Origin>,
    links: Vec<Link>,
    total_rows: usize,
    vectors: usize,
    bytes: u64,
    pixel_height: usize,
}

struct Page {
    size: PageSize,
    rows: usize,
    pixels: usize,
}

impl Page {
    fn from_svg(root: Node<'_, '_>, config: &Config) -> Result<Self> {
        let bounds: Vec<_> = root
            .attribute("viewBox")
            .context("missing Typst SVG viewBox")?
            .split_ascii_whitespace()
            .map(str::parse::<f64>)
            .collect::<std::result::Result<_, _>>()?;
        let [_, _, width_pt, height_pt] = bounds.as_slice() else {
            return Err(anyhow!("invalid SVG viewBox"));
        };
        let size = PageSize {
            width_pt: *width_pt,
            height_pt: *height_pt,
        };
        let rounded = size.at_width(config.width)?;
        let physical = height_pt * config.width as f64 / width_pt;
        let rows = if config.dynamic {
            ((physical / config.row_px as f64 - 1e-7).ceil() as usize).max(1)
        } else {
            ((physical / config.row_px as f64 + 0.5) as usize).clamp(1, MAX_CELLS)
        };
        let pixels = if config.dynamic {
            rows.checked_mul(config.row_px)
                .context("sheet is too tall")?
        } else {
            rounded
        };
        ensure!(pixels <= MAX_RASTER_HEIGHT, "sheet is too tall");
        Ok(Self { size, rows, pixels })
    }
}

struct Raster<'a> {
    directory: &'a Path,
    prior: Option<&'a Path>,
    data: &'a str,
    digest: [u8; 32],
    page: usize,
    svg: OnceLock<std::result::Result<Svg, String>>,
}

impl Raster<'_> {
    fn svg(&self) -> Result<&Svg> {
        self.svg
            .get_or_init(|| Svg::new(self.data).map_err(|e| format!("{e:#}")))
            .as_ref()
            .map_err(|e| anyhow!("{e}"))
    }
}

fn read_doses(path: &Path, digest: &[u8; 32], count: usize) -> Option<Vec<Rgb>> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut key = [0; 32];
    file.read_exact(&mut key).ok()?;
    if &key != digest {
        return None;
    }
    let mut doses = vec![[0; 3]; count];
    let mut input = ZlibDecoder::new(file);
    input.read_exact(doses.as_flattened_mut()).ok()?;
    if input.read(&mut [0]).ok()? != 0 {
        return None;
    }
    Some(doses)
}

impl InkSource for Raster<'_> {
    fn doses(&self, width: usize, first_row: usize, rows: usize) -> Result<Vec<Rgb>> {
        let name = format!(
            "inkgrain-doses-{}-{width}-{first_row}-{rows}.band",
            self.page
        );
        let path = self.directory.join(&name);
        if let Some(doses) = read_doses(&path, &self.digest, width * rows) {
            return Ok(doses);
        }
        if let Some(prior) = self.prior {
            let old = prior.join(&name);
            if let Some(doses) = read_doses(&old, &self.digest, width * rows) {
                link_or_copy(&old, &path)?;
                return Ok(doses);
            }
        }
        let doses = self.svg()?.doses(width, first_row, rows)?;
        let mut file = crate::output::create_output(&path)?;
        file.write_all(&self.digest)?;
        let mut compressed = ZlibEncoder::new(&mut file, Compression::fast());
        compressed.write_all(doses.as_flattened())?;
        compressed.finish()?;
        file.persist(path)?;
        Ok(doses)
    }
}

fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        let file = crate::output::create_output(to)?;
        std::fs::copy(from, file.path())?;
        file.persist(to)?;
    } else if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn pages(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut sorted = Vec::new();
    for entry in directory.read_dir()? {
        let path = entry?.path();
        let number = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("sheet-"))
            .and_then(|n| n.strip_suffix(".svg"))
            .and_then(|n| n.parse::<usize>().ok());
        if let Some(number) = number {
            sorted.push((number, path));
        }
    }
    sorted.sort();
    ensure!(
        !sorted.is_empty(),
        "no sheet-*.svg files in {}",
        directory.display()
    );
    Ok(sorted.into_iter().map(|(_, path)| path).collect())
}

pub fn run(directory: &Path, workers: Option<usize>) -> Result<()> {
    let config: Config =
        serde_json::from_reader(std::io::stdin().lock()).context("parse painter settings")?;
    ensure!(
        config.row_px > 0 && config.slice_rows > 0,
        "invalid terminal row geometry"
    );
    if config.has_links {
        ensure!(
            config.cols > 0,
            "link hitboxes require the terminal column count"
        );
    }
    let background = u32::from_str_radix(config.background.trim_start_matches('#'), 16)
        .context("invalid background color")?;
    ensure!(background <= 0xffffff, "invalid background color");
    let background = [
        (background >> 16) as u8,
        (background >> 8) as u8,
        background as u8,
    ];
    if let Some(effects) = config.effects {
        effects.validate()?;
    }
    let renderer = Renderer::new(workers)?;
    let files = pages(directory)?;
    let mut manifest = Manifest {
        vectors: files.len(),
        ..Manifest::default()
    };
    for (index, path) in files.iter().enumerate() {
        let svg = std::fs::read_to_string(path)?;
        let document = roxmltree::Document::parse(&svg).context("read Typst SVG metadata")?;
        let root = document.root_element();
        let page = Page::from_svg(root, &config)?;
        let stride = if config.dynamic {
            config.slice_rows.min(MAX_CELLS)
        } else {
            page.rows
        };
        let rows_per_pt = if config.dynamic {
            config.width as f64 / page.size.width_pt / config.row_px as f64
        } else {
            page.rows as f64 / page.size.height_pt
        };
        manifest.origins.push(Origin {
            top: manifest.total_rows,
            rows_per_pt,
        });
        let first = manifest.heights.len() + 1;
        for row in (0..page.rows).step_by(stride) {
            let step = stride.min(page.rows - row);
            manifest.heights.push(step);
            manifest.offsets.push(manifest.total_rows);
            manifest.total_rows += step;
        }
        if !config.dynamic && index + 1 < files.len() {
            manifest.total_rows += 1;
        }
        if config.has_links {
            let scale = config.cols as f64 / page.size.width_pt;
            // The painter manifest uses librsvg's legacy 90-DPI geometry for
            // Typst roots with explicit point dimensions.
            let viewport = if root.attribute("width").is_some_and(|w| w.ends_with("pt"))
                && root.attribute("height").is_some_and(|h| h.ends_with("pt"))
            {
                90.0 / 72.0
            } else {
                1.0
            };
            for (target, bounds) in link_boxes(root) {
                let [x, y, w, h] = bounds.map(|v| v * viewport);
                let round = |n: f64| (n + 0.5).floor() as usize;
                let left = round(x * scale);
                let right = config.cols.min((left + 1).max(round((x + w) * scale)));
                let mut top = round(y * rows_per_pt);
                let bottom = page.rows.min((top + 1).max(round((y + h) * rows_per_pt)));
                while right > left && top < bottom {
                    let row = top % stride;
                    let height = (stride - row).min(bottom - top);
                    manifest.links.push(Link {
                        target,
                        page: first + top / stride,
                        x: left,
                        y: row,
                        w: right - left,
                        h: height,
                    });
                    top += height;
                }
            }
        }

        let available = &manifest.heights[first - 1..];
        let digest = Sha256::digest(svg.as_bytes()).into();
        let raster = Raster {
            directory,
            prior: config.previous.as_deref(),
            data: &svg,
            digest,
            page: index,
            svg: OnceLock::new(),
        };
        if let Some(effects) = config.effects {
            let image = directory.join(format!("page-{first}.png"));
            let key = format!("inkgrain-page-{index}.key");
            let mut hasher = Sha256::new();
            hasher.update(digest);
            hasher.update(serde_json::to_vec(&(
                env!("CARGO_PKG_VERSION"),
                config.width,
                config.row_px,
                page.pixels,
                &config.seed,
                effects,
            ))?);
            let fingerprint: [u8; 32] = hasher.finalize().into();
            let cached = !config.dynamic
                && config.previous.as_ref().is_some_and(|prior| {
                    std::fs::read(prior.join(&key)).is_ok_and(|data| data == fingerprint)
                        && prior.join(format!("page-{first}.png")).is_file()
                });
            if cached {
                let prior = config.previous.as_ref().unwrap();
                link_or_copy(&prior.join(format!("page-{first}.png")), &image)?;
            } else if config.dynamic {
                let mut tiles =
                    Tiles::new(directory, config.width, config.row_px, first, available);
                renderer.render(
                    &raster,
                    Sheet {
                        size: page.size,
                        width: config.width,
                        height: Some(page.pixels),
                        index,
                        continuous: true,
                        seed: &config.seed,
                        effects,
                    },
                    |pixels| tiles.write(pixels),
                )?;
            } else {
                crate::output::png(&image, config.width, page.pixels, |stream| {
                    renderer.render(
                        &raster,
                        Sheet {
                            size: page.size,
                            width: config.width,
                            height: None,
                            index,
                            continuous: false,
                            seed: &config.seed,
                            effects,
                        },
                        |pixels| Ok(stream.write_all(pixels.as_flattened())?),
                    )
                })?;
            }
            if !config.dynamic {
                let path = directory.join(key);
                let mut file = crate::output::create_output(&path)?;
                file.write_all(&fingerprint)?;
                file.persist(path)?;
            }
        } else {
            let svg = raster.svg()?;
            let mut top = 0;
            for (tile, &rows) in available.iter().enumerate() {
                let height = if config.dynamic {
                    rows * config.row_px
                } else {
                    page.pixels
                };
                let path = directory.join(format!("page-{}.png", first + tile));
                let mut pixels = svg.rgb(config.width, top, height, background)?;
                if let Some(editor) = &config.editor {
                    editor.recolor(&mut pixels, &[]);
                }
                crate::output::png(&path, config.width, height, |stream| {
                    Ok(stream.write_all(pixels.as_flattened())?)
                })?;
                top += height;
            }
        }
        manifest.pixel_height = page.pixels;
    }
    if config.dynamic {
        manifest.pixel_height = manifest.heights[0] * config.row_px;
    }
    manifest.bytes = directory
        .read_dir()?
        .map(|entry| entry.and_then(|e| e.metadata()).map(|m| m.len()))
        .sum::<std::io::Result<u64>>()?;
    serde_json::to_writer(std::io::stdout().lock(), &manifest)?;
    println!();
    Ok(())
}

struct Tiles<'a> {
    directory: &'a Path,
    width: usize,
    row_px: usize,
    index: usize,
    rows: &'a [usize],
    pending: Vec<Rgb>,
}

impl<'a> Tiles<'a> {
    fn new(
        directory: &'a Path,
        width: usize,
        row_px: usize,
        index: usize,
        rows: &'a [usize],
    ) -> Self {
        Self {
            directory,
            width,
            row_px,
            index,
            rows,
            pending: Vec::new(),
        }
    }

    fn write(&mut self, mut pixels: &[Rgb]) -> Result<()> {
        while !pixels.is_empty() {
            let height = self.rows[0] * self.row_px;
            let count = (self.width * height - self.pending.len()).min(pixels.len());
            self.pending.extend_from_slice(&pixels[..count]);
            pixels = &pixels[count..];
            if self.pending.len() == self.width * height {
                let path = self.directory.join(format!("page-{}.png", self.index));
                crate::output::png(&path, self.width, height, |stream| {
                    Ok(stream.write_all(self.pending.as_flattened())?)
                })?;
                self.index += 1;
                self.rows = &self.rows[1..];
                self.pending.clear();
            }
        }
        Ok(())
    }
}

fn link_boxes(root: Node<'_, '_>) -> impl Iterator<Item = (usize, [f64; 4])> {
    root.descendants().filter_map(move |node| {
        if !node.has_tag_name("rect") {
            return None;
        }
        let link = node.parent_element()?;
        if !link.has_tag_name("a") {
            return None;
        }
        let href = link
            .attribute("href")
            .or_else(|| link.attribute(("http://www.w3.org/1999/xlink", "href")))?;
        let id = href.strip_prefix("fibrous-link:")?.parse().ok()?;
        let number = |attr| node.attribute(attr).unwrap_or("0").parse::<f64>().ok();
        let (x, y, w, h) = (
            number("x")?,
            number("y")?,
            number("width")?,
            number("height")?,
        );
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let mut corners = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
        for element in node.ancestors().take_while(|ancestor| *ancestor != root) {
            if let Some(t) = element.attribute("transform") {
                let transform: svgtypes::Transform = t.parse().ok()?;
                for (px, py) in &mut corners {
                    (*px, *py) = (
                        transform.a * *px + transform.c * *py + transform.e,
                        transform.b * *px + transform.d * *py + transform.f,
                    );
                }
            }
        }
        let bound = |axis: fn((f64, f64)) -> f64, reduce: fn(f64, f64) -> f64| {
            corners.into_iter().map(axis).reduce(reduce).unwrap()
        };
        let x = bound(|p| p.0, f64::min);
        let y = bound(|p| p.1, f64::min);
        Some((
            id,
            [
                x,
                y,
                bound(|p| p.0, f64::max) - x,
                bound(|p| p.1, f64::max) - y,
            ],
        ))
    })
}
