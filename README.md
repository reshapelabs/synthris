# Synthris

Synthetic bacterial colony image generation. Produces images that match Reshape Biotech's camera stack.

## Features

- Synthetic plate image generation with growth over time
- Rust CLI for local generation, perf baselines, and profiling

## Toolchain (mise)

```bash
mise trust
mise install
```

## Quickstart (CLI)

```bash
# Generate images locally
cargo run -p synthris-cli -- generate \
  --out /tmp/synthris-out \
  --organism morrow \
  --cfu 50-80 \
  --plate-profile petridish-1 \
  --illumination backlit \
  --duration 2d \
  --step 6h

# Discover all CLI args
cargo run -p synthris-cli -- generate -h
```

Common flags:

- `--out`, `--output-format`, `--fps`
- `--organism`, `--cfu`, `--illumination`, `--plate-profile`, `--background-mode`
- `--duration`, `--step`, `--start-after`, `--temperature-c`
- `--seed`, `--width`, `--height`, `--profile-dir`


## Synthetic WASP images

For a radial layout, add `--plating wasp-standard-log --volume-ul 50` to
`generate` or `trace`. Supported volumes are 50, 100 and 200 µL. Select
`--plate-profile petridish-1` or `--background-mode blankfield`. Uniform
placement remains the default and takes no volume.

Synthris samples radii from the cumulative PCHIP profile in `spiral_plate`
and angles uniformly. This approximates the radial distribution for image
tests. It does not draw the physical spiral path. Centers can overlap.
The fitted growth circle represents a synthetic 90 mm diameter. Blankfields
use the largest centered circle that fits the canvas.

In the manifest, `cfu_count` is the requested count after resolving a range.
`seeded_colonies` is the actual number placed and `centers_px` lists their
pixel coordinates before rendering. Some objects may be hidden or merged in
a frame. Use `spiral_geometry.center_px` and `spiral_geometry.pixels_per_mm`
to map centers into grid coordinates. The manifest records the random seed,
placement mode, volume, source document and calibration revision.

## Workspace Commands

```bash
# Tests
cargo test

# Perf baseline
cargo run -p synthris-cli -- perf baseline \
  --out /tmp/synthris-perf \
  --organism morrow \
  --illumination backlit \
  --plate-profile petridish-1 \
  --cfu 50 \
  --runs 3

# Perf flamegraph/profile output
cargo run -p synthris-cli -- perf profile \
  --out /tmp/synthris-perf-profile \
  --organism morrow \
  --illumination backlit \
  --plate-profile petridish-1 \
  --cfu 150 \
  --profile-out target/perf
```
