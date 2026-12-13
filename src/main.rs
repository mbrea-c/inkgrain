mod input;
mod output;
mod preview;
mod viewer;

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use inkgrain::{Effect, Effects, InkSource, PageSize, Renderer, Sheet, vector::Svg};
use output::{Pdf, PdfPage};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(flatten)]
    export: Export,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open a PDF and serve requested page images over newline-delimited JSON.
    View { input: PathBuf, directory: PathBuf },
    /// Paint a directory of Typst sheets using the Fibrous painter protocol.
    Paint {
        directory: PathBuf,
        #[arg(long)]
        workers: Option<usize>,
    },
}

#[derive(Args)]
struct Export {
    /// Input PDF or SVG.
    input: Option<PathBuf>,
    /// Output image-backed PDF.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Write page-1.png, page-2.png, etc. to this directory.
    #[arg(long)]
    png_dir: Option<PathBuf>,
    /// Output raster resolution, independent of ink drop spacing.
    #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u32).range(1..=1200))]
    output_dpi: u32,
    /// Simulated physical printer resolution.
    #[arg(long, default_value_t = inkgrain::DEFAULT_PRINTER_DPI, value_parser = clap::value_parser!(u32).range(1..=1200))]
    printer_dpi: u32,
    /// Stable seed for the texture and mark positions. Defaults to the input filename.
    #[arg(long)]
    seed: Option<String>,
    /// Fibre texture and local variation in ink transfer.
    #[arg(long, default_value_t = 67, value_parser = clap::value_parser!(u8).range(0..=100))]
    grain: u8,
    /// Ink spread along edges, fibres and wet coffee rims.
    #[arg(long, default_value_t = 55, value_parser = clap::value_parser!(u8).range(0..=100))]
    bleed: u8,
    /// Strength of the creases.
    #[arg(long, default_value_t = 42, value_parser = clap::value_parser!(u8).range(0..=100))]
    crease: u8,
    /// Strength of the coffee marks.
    #[arg(long, default_value_t = 46, value_parser = clap::value_parser!(u8).range(0..=100))]
    coffee: u8,
    /// Number of creased sheets in each group of 24.
    #[arg(long, default_value_t = 24)]
    crease_count: u8,
    /// Number of coffee-marked sheets in each group of 24.
    #[arg(long, default_value_t = 24)]
    coffee_count: u8,
    /// Maximum number of worker threads.
    #[arg(long)]
    workers: Option<usize>,
}

fn protect_input(input: &Path, output: &Path) -> Result<()> {
    if let Ok(existing) = output.canonicalize() {
        ensure!(existing != input, "output would replace the input file");
    }
    Ok(())
}

fn export(opts: Export) -> Result<()> {
    let input = opts
        .input
        .context("supply an input PDF or SVG (see --help)")?;
    ensure!(
        opts.output.is_some() || opts.png_dir.is_some(),
        "supply --output or --png-dir"
    );
    let canonical = input
        .canonicalize()
        .with_context(|| format!("open {}", input.display()))?;
    let effects = Effects {
        printer_dpi: opts.printer_dpi,
        grain: Effect::new(opts.grain),
        bleed: Effect::new(opts.bleed),
        crease: Effect {
            count: opts.crease_count,
            ..Effect::new(opts.crease)
        },
        coffee: Effect {
            count: opts.coffee_count,
            ..Effect::new(opts.coffee)
        },
    };
    effects.validate()?;
    if let Some(path) = &opts.output {
        protect_input(&canonical, path)?;
    }
    if let Some(path) = &opts.png_dir {
        std::fs::create_dir_all(path)?;
    }
    let bytes = std::fs::read(&input).with_context(|| format!("read {}", input.display()))?;
    let mut pdf = opts.output.as_deref().map(Pdf::new).transpose()?;
    let renderer = Renderer::new(opts.workers)?;
    let seed = opts.seed.unwrap_or_else(|| {
        input
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into()
    });
    let mut page = |index, size: PageSize, source: &dyn InkSource| -> Result<()> {
        let width = (size.width_pt * f64::from(opts.output_dpi) / 72.0)
            .round_ties_even()
            .max(1.0) as usize;
        let height = size.at_width(width)?;
        let sheet = Sheet {
            size,
            width,
            height: None,
            index,
            continuous: false,
            seed: &seed,
            effects,
        };
        let mut pdf_page = pdf
            .as_ref()
            .map(|_| PdfPage::new(width, height))
            .transpose()?;
        if let Some(dir) = &opts.png_dir {
            let path = dir.join(format!("page-{}.png", index + 1));
            protect_input(&canonical, &path)?;
            output::png(&path, width, height, |png| {
                renderer.render(source, sheet, |pixels| {
                    png.write_all(pixels.as_flattened())?;
                    if let Some(page) = &mut pdf_page {
                        page.write(pixels)?;
                    }
                    Ok(())
                })
            })?;
        } else if let Some(page) = &mut pdf_page {
            renderer.render(source, sheet, |pixels| page.write(pixels))?;
        }
        if let (Some(writer), Some(page)) = (&mut pdf, pdf_page) {
            writer.page(size, page)?;
        }
        Ok(())
    };
    if bytes
        .get(..bytes.len().min(1024))
        .is_some_and(|h| h.windows(5).any(|w| w == b"%PDF-"))
    {
        input::pdf(bytes, effects.printer_dpi, |i, size, source| {
            page(i, size, source)
        })?;
    } else {
        let svg = Svg::new(std::str::from_utf8(&bytes).context("expected a PDF or UTF-8 SVG")?)?;
        page(0, svg.size(), &svg)?;
    }
    if let (Some(writer), Some(path)) = (pdf, opts.output) {
        writer.finish(&path)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::View { input, directory }) => viewer::run(&input, &directory),
        Some(Command::Paint { directory, workers }) => preview::run(&directory, workers),
        None => export(cli.export),
    }
}
