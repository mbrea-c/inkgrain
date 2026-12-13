use hayro::hayro_syntax::Pdf;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const FIXTURE: &str = include_str!("fixtures/marks.svg");
const BIN: &str = env!("CARGO_BIN_EXE_inkgrain");

fn run(args: &[&str]) {
    let child = Command::new(BIN).args(args).output().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn png(path: &Path) -> Vec<u8> {
    let file = std::io::BufReader::new(fs::File::open(path).unwrap());
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    pixels.truncate(info.buffer_size());
    pixels
}

#[test]
fn exports_pdf_and_png_at_independent_dpis() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("ink.svg");
    fs::write(&source, FIXTURE).unwrap();
    let pdf = temp.path().join("first.pdf");
    let pngs = temp.path().join("export");
    let coarse = temp.path().join("coarse");
    let second = temp.path().join("roundtrip.pdf");

    run(&[
        path(&source),
        "-o",
        path(&pdf),
        "--png-dir",
        path(&pngs),
        "--output-dpi",
        "192",
    ]);
    run(&[
        path(&source),
        "--png-dir",
        path(&coarse),
        "--output-dpi",
        "192",
        "--printer-dpi",
        "96",
    ]);
    let a = png(&pngs.join("page-1.png"));
    let b = png(&coarse.join("page-1.png"));
    assert_eq!(a.len(), 320 * 384 * 3);
    assert_eq!(b.len(), a.len());
    assert_ne!(
        a, b,
        "printer DPI must affect the ink at a fixed output resolution"
    );

    run(&[path(&pdf), "-o", path(&second), "--output-dpi", "96"]);
    for path in [pdf, second] {
        let parsed = Pdf::new(fs::read(path).unwrap()).unwrap();
        assert_eq!(parsed.pages().len(), 1);
        let (width, height) = parsed.pages()[0].render_dimensions();
        assert!((width - 120.0).abs() < 0.01 && (height - 144.0).abs() < 0.01);
    }
}

fn paint(directory: &Path, config: &Value, workers: &str) -> Value {
    let mut command = Command::new(BIN)
        .args(["paint", path(directory), "--workers", workers])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    command
        .stdin
        .take()
        .unwrap()
        .write_all(config.to_string().as_bytes())
        .unwrap();
    let result = command.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn sheets(dir: &Path, names: &[&str], svg: &str) {
    fs::create_dir(dir).unwrap();
    for name in names {
        fs::write(dir.join(name), svg).unwrap();
    }
}

#[test]
fn dynamic_tiles_stitch_at_every_slice_and_worker_count() {
    let temp = tempfile::tempdir().unwrap();
    let small = temp.path().join("small");
    let large = temp.path().join("large");
    let svg = FIXTURE.replace("</svg>",
        r#"<g transform="translate(12 3)"><a href="fibrous-link:2" transform="translate(4 7)"><rect width="18" height="9" fill="none"/></a></g></svg>"#);
    sheets(&small, &["sheet-1.svg"], &svg);
    sheets(&large, &["sheet-1.svg"], &svg);
    let mut config = json!({
        "width": 320, "row_px": 16, "dynamic": true, "cols": 60,
        "has_links": true, "slice_rows": 5, "seed": "sample", "effects": {}
    });
    let first = paint(&small, &config, "1");
    config["slice_rows"] = json!(296);
    let second = paint(&large, &config, "4");
    assert_eq!(first["total_rows"], second["total_rows"]);
    assert_eq!(first["links"], second["links"]);
    assert_eq!(first["links"][0]["target"], 2);
    let height = first["heights"].as_array().unwrap().len();
    let pixels: Vec<_> = (1..=height)
        .flat_map(|i| png(&small.join(format!("page-{i}.png"))))
        .collect();
    assert_eq!(pixels, png(&large.join("page-1.png")));
}

#[test]
fn reuses_fixed_pages_and_invalidates_changed_geometry() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original");
    let changed = temp.path().join("changed");
    let different = temp.path().join("different");
    let names = ["sheet-1.svg", "sheet-2.svg"];
    sheets(&original, &names, FIXTURE);
    sheets(&changed, &names, FIXTURE);
    sheets(&different, &names, FIXTURE);
    fs::write(
        changed.join(names[1]),
        FIXTURE.replace("#1373af", "#aa3377"),
    )
    .unwrap();
    let mut config =
        json!({"width": 320, "row_px": 16, "dynamic": false, "seed": "sample", "effects": {}});
    paint(&original, &config, "2");
    config["previous"] = json!(original);
    paint(&changed, &config, "2");
    assert_eq!(
        png(&original.join("page-1.png")),
        png(&changed.join("page-1.png"))
    );
    assert_ne!(
        png(&original.join("page-2.png")),
        png(&changed.join("page-2.png"))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode = |dir: &Path| fs::metadata(dir.join("page-1.png")).unwrap().ino();
        assert_eq!(inode(&original), inode(&changed));
    }
    config["width"] = json!(300);
    paint(&different, &config, "2");
    assert_eq!(png(&different.join("page-1.png")).len(), 300 * 360 * 3);
}

#[test]
fn exports_cropped_rotated_and_fractional_pdf_pages() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("mixed.pdf");
    let output = temp.path().join("paper.pdf");
    let images = temp.path().join("images");
    let mut fixture = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /CropBox [5 10 125 154] /Rotate 90 /Contents 5 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 101.13 72.25] /Contents 5 0 R >>".into(),
        {
            let shapes = "0.2 0.4 0.7 rg 20 30 45 50 re f\n";
            format!("<< /Length {} >>\nstream\n{shapes}endstream", shapes.len())
        },
    ];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(fixture.len());
        writeln!(&mut fixture, "{} 0 obj\n{object}\nendobj", i + 1).unwrap();
    }
    let xref = fixture.len();
    writeln!(&mut fixture, "xref\n0 6\n0000000000 65535 f ").unwrap();
    for offset in offsets {
        writeln!(&mut fixture, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        &mut fixture,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    fs::write(&input, fixture).unwrap();

    run(&[
        path(&input),
        "-o",
        path(&output),
        "--png-dir",
        path(&images),
        "--output-dpi",
        "144",
    ]);
    let pdf = Pdf::new(fs::read(output).unwrap()).unwrap();
    assert_eq!(pdf.pages().len(), 2);
    for (page, (width, height)) in pdf.pages().iter().zip([(144.0, 120.0), (101.13, 72.25)]) {
        let (x, y) = page.render_dimensions();
        assert!((x - width).abs() < 0.001 && (y - height).abs() < 0.001);
    }
    let pixels = png(&images.join("page-1.png"));
    assert_eq!(pixels.len(), 288 * 240 * 3);
    assert!(
        pixels
            .chunks_exact(3)
            .any(|rgb| rgb[2] > rgb[0] + 40 && rgb[2] > rgb[1] + 25)
    );
    assert!(!png(&images.join("page-2.png")).is_empty());
}

#[test]
fn serves_only_requested_pdf_bands_and_survives_bad_requests() {
    use std::io::{BufRead, BufReader};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("ink.svg");
    fs::write(&source, FIXTURE).unwrap();
    let pdf = temp.path().join("sample.pdf");
    run(&[path(&source), "-o", path(&pdf), "--output-dpi", "96"]);
    let mut child = Command::new(BIN)
        .args(["view", path(&pdf), path(temp.path())])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut read = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
    let meta = read();
    assert_eq!(meta["pages"][0], json!([120.0, 144.0]));
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    fs::remove_file(&pdf).unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", json!({"page": 2, "width": 100})).unwrap();
    assert!(read()["error"].is_string());
    let mut request = |mut opts: Value| {
        opts["page"] = json!(1);
        opts["width"] = json!(100);
        writeln!(input, "{opts}").unwrap();
        let reply = read();
        png(&temp.path().join(reply["file"].as_str().unwrap()))
    };
    let original = request(json!({}));
    assert_eq!(original.len(), 100 * 120 * 3);
    let palette = json!({"fg":[220,220,220],"bg":[25,25,25]});
    let mut editor = json!({"editor":palette});
    assert_ne!(request(editor.clone()), original);
    editor["editor"]["preserve_images"] = json!(true);
    assert_eq!(request(editor), original);
    for style in [json!({}), json!({"effects":{}})] {
        let all = request(style.clone());
        let mut a = style.clone();
        a["height"] = json!(50);
        let mut b = style;
        b["top"] = json!(50);
        b["height"] = json!(70);
        assert_eq!([request(a), request(b)].concat(), all);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}
