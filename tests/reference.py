#!/usr/bin/env python3
"""Compare matched CLI runs with the current Fibrous paper engine.

Run with Fibrous's packaged Python wrapper, which loads its Rust kernels.
"""

import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

import numpy as np
from PIL import Image


def settings(dynamic=False, width=840, seed="test sheet", dpi=240):
    return dict(
        width=width,
        cols=width // 20,
        row_px=32,
        dynamic=dynamic,
        slice_rows=13,
        background="ffffff",
        seed=seed,
        has_links=True,
        effects=dict(printer_dpi=dpi, **{
            key: dict(on=True, amount=value, count=24)
            for key, value in dict(grain=67, bleed=55, crease=42, coffee=46).items()
        }),
    )


def load(dir, manifest):
    return np.concatenate([
        np.asarray(Image.open(dir / f"page-{i}.png").convert("RGB"))
        for i in range(1, len(manifest["heights"]) + 1)
    ])


def invoke(cmd, dir, config):
    start = time.perf_counter()
    output = subprocess.check_output(cmd + [dir], input=json.dumps(config).encode())
    return json.loads(output), time.perf_counter() - start


def compare(name, config, source, root, commands, repeats=3):
    runs = []
    for tag, command in commands.items():
        elapsed = []
        for i in range(repeats):
            directory = root / f"{name}-{tag}-{i}"
            directory.mkdir()
            shutil.copyfile(source, directory / "sheet-1.svg")
            manifest, duration = invoke(command, directory, config)
            elapsed.append(duration)
        runs.append((directory, manifest, statistics.median(elapsed), load(directory, manifest)))
    (old_dir, old, old_time, before), (new_dir, new, new_time, after) = runs
    for key in ("heights", "offsets", "origins", "links", "total_rows", "vectors", "pixel_height"):
        assert old[key] == new[key], (key, old[key], new[key])
    distance = np.abs(before.astype(np.int16) - after.astype(np.int16))
    counts = [float(np.mean(distance)), float(np.quantile(distance, .99)), int(distance.max())]
    print(f"{name:>20}: {old_time*1000:7.1f} ms -> {new_time*1000:7.1f} ms"
          f"  {old_time/new_time:4.2f}x  delta MAE/p99/max {counts}", flush=True)
    assert counts[0] < 2 and counts[1] <= 18, "paper or content differs visibly"

    # Exercise identical settings again without a new layout. Both renderers
    # have warm ink caches. Change the grain to exclude final-PNG reuse.
    config["effects"]["grain"]["amount"] = 20
    before, old_time = invoke(commands["reference"], old_dir, config)
    after, new_time = invoke(commands["inkgrain"], new_dir, config)
    print(f"{name + ' (warm)':>20}: {old_time*1000:7.1f} ms -> {new_time*1000:7.1f} ms"
          f"  {old_time/new_time:4.2f}x", flush=True)
    a = load(old_dir, before).astype(np.int16)
    b = load(new_dir, after).astype(np.int16)
    assert np.abs(a - b).mean() < 2


def check_ink_behaviour(fibrous, inkgrain, root):
    spec = importlib.util.spec_from_file_location("fibrous_paper", fibrous / "tests/typeset_paper.py")
    reference = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(reference)

    def paint(directory, config, workers=None):
        cmd = [inkgrain, "paint"]
        if workers is not None:
            cmd += ["--workers", str(workers)]
        return invoke(cmd, directory, config)[0]

    reference.paint = paint
    reference.printed_marks(root)
    print("Fibrous ink transfer, printer DPI and wet-rim assertions passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fibrous", type=Path, required=True)
    parser.add_argument("--inkgrain", type=Path, default=Path("target/release/inkgrain"))
    parser.add_argument("--repeat", type=int, default=3)
    args = parser.parse_args()
    commands = {
        "reference": [sys.executable, args.fibrous.resolve() / "typeset/paint.py"],
        "inkgrain": [args.inkgrain.resolve(), "paint"],
    }
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        Image.new("RGB", (64, 36), "#1373af").save(root / "art.png")
        lines = "\n\n".join([
            "A serif paragraph with several words and *a few* styles. "
            "Typography, illustrations, rules, and formulae share the same sheet."
        ] * 12)
        body = ('= Inks and stock\n#table(columns: 2, [Relief], [Fibre], [Grain], [Ink])\n'
                '#link("fibrous-link:1")[A link]\n$ integral_0^1 x^2 dif x $\n'
                '#image("art.png", width: 22mm)\n\n')
        for name, layout, config in [
            ("a5-preview", "#set page(\"a5\", fill: none, margin: 22pt)", settings(width=840)),
            ("a5-export", "#set page(\"a5\", fill: none, margin: 22pt)", settings(width=1748)),
            ("dynamic", "#set page(width: 330pt, height: auto, fill: none, margin: 0pt)", settings(True, 880)),
        ]:
            fixture = root / f"{name}.svg"
            subprocess.run(["typst", "compile", "--root", root, "-", root / f"{name}-{{p}}.svg"],
                           input=(layout + "\n" + body + lines + ("\n\n" + lines if config["dynamic"] else "")).encode(),
                           cwd=root, check=True)
            (root / f"{name}-1.svg").rename(fixture)
            compare(name, config, fixture, root, commands, args.repeat)
        compare("marks", settings(width=320), Path(__file__).parent / "fixtures/marks.svg", root, commands, args.repeat)
        check_ink_behaviour(args.fibrous.resolve(), args.inkgrain.resolve(), root)


if __name__ == "__main__":
    main()
