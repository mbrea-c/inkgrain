//! Lossless PNG output and an image-backed PDF with incrementally written pages.

use anyhow::{Result, ensure};
use flate2::{Compression, write::ZlibEncoder};
use inkgrain::{PageSize, Rgb};
use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;
use tempfile::NamedTempFile;

pub fn create_output(path: &Path) -> Result<NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(NamedTempFile::new_in(parent)?)
}

pub fn png(
    path: &Path,
    width: usize,
    height: usize,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let output = create_output(path)?;
    {
        let mut encoder =
            png::Encoder::new(output.reopen()?, width.try_into()?, height.try_into()?);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let writer = encoder.write_header()?;
        let mut stream = writer.into_stream_writer()?;
        write(&mut stream)?;
        stream.finish()?;
    }
    output.persist(path)?;
    Ok(())
}

pub struct PdfPage {
    width: usize,
    height: usize,
    rows: usize,
    encoded: ZlibEncoder<File>,
    row: Vec<u8>,
}

impl PdfPage {
    pub fn new(width: usize, height: usize) -> Result<Self> {
        Ok(Self {
            width,
            height,
            rows: 0,
            encoded: ZlibEncoder::new(tempfile::tempfile()?, Compression::fast()),
            row: vec![0; width * 3 + 1],
        })
    }

    pub fn write(&mut self, rgb: &[Rgb]) -> Result<()> {
        ensure!(
            rgb.len().is_multiple_of(self.width),
            "incomplete PDF scanline"
        );
        for pixels in rgb.chunks_exact(self.width) {
            // PNG Sub prediction is also available on FlateDecode PDF streams.
            self.row[0] = 1;
            let mut left = [0u8; 3];
            for (pixel, dst) in pixels.iter().zip(self.row[1..].chunks_exact_mut(3)) {
                for ch in 0..3 {
                    dst[ch] = pixel[ch].wrapping_sub(left[ch]);
                }
                left = *pixel;
            }
            self.encoded.write_all(&self.row)?;
            self.rows += 1;
        }
        Ok(())
    }
}

pub struct Pdf {
    output: NamedTempFile,
    stream: BufWriter<File>,
    offsets: Vec<u64>,
    pages: Vec<usize>,
}

impl Pdf {
    pub fn new(path: &Path) -> Result<Self> {
        let output = create_output(path)?;
        let mut stream = BufWriter::new(output.reopen()?);
        stream.write_all(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")?;
        Ok(Self {
            output,
            stream,
            offsets: vec![0; 3],
            pages: Vec::new(),
        })
    }

    fn start(&mut self, id: usize) -> Result<()> {
        self.offsets[id] = self.stream.stream_position()?;
        writeln!(self.stream, "{id} 0 obj")?;
        Ok(())
    }

    pub fn page(&mut self, size: PageSize, page: PdfPage) -> Result<()> {
        ensure!(page.rows == page.height, "wrong number of PDF scanlines");
        let (width, height) = (page.width, page.height);
        let mut data = page.encoded.finish()?;
        let length = data.stream_position()?;
        data.rewind()?;
        let image = self.offsets.len();
        let contents = image + 1;
        let page_id = image + 2;
        self.offsets.extend([0; 3]);

        self.start(image)?;
        writeln!(
            self.stream,
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height}"
        )?;
        writeln!(
            self.stream,
            "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode"
        )?;
        writeln!(
            self.stream,
            "/DecodeParms << /Predictor 15 /Colors 3 /Columns {width} /BitsPerComponent 8 >> /Length {length} >>\nstream"
        )?;
        std::io::copy(&mut data, &mut self.stream)?;
        writeln!(self.stream, "\nendstream\nendobj")?;

        let (w, h) = (size.width_pt, size.height_pt);
        self.start(contents)?;
        let ops = format!("q {w:.8} 0 0 {h:.8} 0 0 cm /Sheet Do Q\n");
        writeln!(
            self.stream,
            "<< /Length {} >>\nstream\n{ops}endstream\nendobj",
            ops.len()
        )?;
        self.start(page_id)?;
        writeln!(
            self.stream,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.8} {h:.8}]"
        )?;
        writeln!(
            self.stream,
            "/Resources << /XObject << /Sheet {image} 0 R >> >> /Contents {contents} 0 R >>\nendobj"
        )?;
        self.pages.push(page_id);
        Ok(())
    }

    pub fn finish(mut self, path: &Path) -> Result<()> {
        self.start(1)?;
        writeln!(self.stream, "<< /Type /Catalog /Pages 2 0 R >>\nendobj")?;
        self.start(2)?;
        write!(
            self.stream,
            "<< /Type /Pages /Count {} /Kids [",
            self.pages.len()
        )?;
        for page in self.pages {
            write!(self.stream, "{page} 0 R ")?;
        }
        writeln!(self.stream, "] >>\nendobj")?;
        let xref = self.stream.stream_position()?;
        let size = self.offsets.len();
        writeln!(self.stream, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets.into_iter().skip(1) {
            ensure!(
                offset < 10_000_000_000,
                "PDF exceeds the cross-reference offset limit"
            );
            writeln!(self.stream, "{offset:010} 00000 n ")?;
        }
        writeln!(
            self.stream,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
        )?;
        self.stream.flush()?;
        drop(self.stream);
        self.output.persist(path)?;
        Ok(())
    }
}
