# Inkgrain

Render a PDF or SVG as ink on paper. Inkgrain simulates a physical print head,
ink bleed along fibres, uneven ink pickup, creases and coffee rings. All visible
marks on the source page, including images and rules, go through the same process.

| Original page | Printed with Inkgrain |
| :---: | :---: |
| ![Original survey page with a chart and ruled table](docs/images/original.webp) | ![The same page with paper grain, a crease, and a coffee ring](docs/images/inkgrain-print.webp) |

Both renders use the same A5 page at 216 output DPI. Inkgrain uses its
default 240 DPI print head. In the detail below, the coffee ring crosses
the table rules and text.

![Close-up of the same table before and after Inkgrain](docs/images/print-detail.webp)

```sh
nix run github:mbrea-c/inkgrain -- manuscript.pdf -o printed.pdf
nix run github:mbrea-c/inkgrain -- manuscript.pdf --png-dir pages --output-dpi 300 --printer-dpi 120
cargo install --locked --path .
```

The PDF output uses the visible page dimensions of the source, including crop
and rotation. It consists of page images. Text search, links, and form controls
require the original PDF. PDF rendering uses Hayro. Some PDF features, such as
knockout groups and CMYK blending, have limited support in Hayro.

`--printer-dpi` sets the spacing of the simulated ink drops. `--output-dpi` sets
the pixels in the exported images. Both default to 240 and 300, respectively.
`--grain`, `--bleed`, `--crease`, and `--coffee` accept strengths from 0 to 100.
`--crease-count` and `--coffee-count` choose 1, 2, 6, or 24 marked sheets per
group of 24. `--seed` keeps paper and wear consistent across changes of filename.
Use `--help` for all options.

## Fibrous integration

`inkgrain paint DIRECTORY` reads the Fibrous painter JSON from standard input,
paints the numbered `sheet-*.svg` files in that directory, and writes its JSON
manifest to standard output. It retains the terminal grid, Dynamic page
slicing, link hitboxes, and stable material origin. Previous unchanged fixed
pages are reused when supplied through `previous`. The Rust API paints bands
from any source that implements `InkSource`.

For an interactive PDF reader, run `inkgrain view INPUT.pdf DIRECTORY` with
an existing private output directory. The process keeps the PDF open and
first writes `{"pages":[[width,height],...]}` with page sizes in points.
Send one JSON request per line on standard input, for example
`{"page":2,"width":1200,"top":300,"height":600}`. Pages start at one.
`width` sets the raster width in pixels. Omit both `top` and `height` to
request the entire page. The response contains a PNG filename relative to
the directory in `file`, or a diagnostic in `error`. The caller removes each
PNG after use. Close standard input to stop the worker.

The default is the original page. Add an `effects` object for Paper or
`"editor":{"fg":[235,219,178],"bg":[40,40,40],"preserve_images":true}` for
editor colors. Image preservation uses the area of embedded raster images,
so overlapping content can also retain its original colors.

`cargo test --locked` exercises PDF export, alternate printer DPI, terminal tile
joins, and fixed-page reuse. Use Fibrous's packaged Python interpreter to compare
a release build against the existing renderer with its native kernels enabled.

```sh
cargo build --release --locked
reference=github:mbrea-c/fibrous.nvim/6a8123a98bd999b3a43790158ada1211c5403a12
fibrous_tools=$(nix build --no-link --print-out-paths "$reference#typeset-tools")
fibrous_source=$(nix flake metadata --json "$reference" |
  "$fibrous_tools/bin/fibrous-typeset-python3" -c 'import json, sys; print(json.load(sys.stdin)["path"])')
"$fibrous_tools/bin/fibrous-typeset-python3" tests/reference.py --fibrous "$fibrous_source"
```
