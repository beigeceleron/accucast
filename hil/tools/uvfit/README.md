# uvfit: fitting the TSP texture-coordinate arithmetic

Offline tools for the UV probes in `hil/tests/pvr_suite` (`uv_probe`,
`uv_grid`, `uv_ladder`, `uv_ruler`, `uv_persp`, `uv_wrap`, `uv_big`, and
`uv_bilinear`, which gives each pixel's 5-bit texel fraction through a parity
texture). Each point-sampled probe uses a texture whose
texels encode their own coordinates, so every pixel of a capture names the
texel the hardware chose.

```sh
cargo run --release -p accucast-hil -- render fixtures/uv_*
for f in uv_probe uv_grid uv_ladder uv_ruler uv_persp uv_wrap uv_big uv_bilinear; do
  python3 hil/tools/uvfit/extract.py fixtures/$f hil/out/render /tmp/uvfit/$f.pkl
done
python3 hil/tools/uvfit/fit.py /tmp/uvfit
```

`extract.py` reads the triangles back from the parameter buffer and stores,
per pixel, the exact texel coordinate (as a Fraction) next to the hardware's
choice. `fit.py` scores candidate models (a model maps a triangle to
`ev(X, Y) -> (u, v)`) and, on `uv_ruler`, measures each triangle's error
magnitude from where the chosen texel flips (it handles only the original
four 256x256 point-sampled fixtures). Needs Python 3 with Pillow and the
`zstd` command.

## Automated search

`tobin.py` packs the samples for `uvsearch`, a Rust tool that describes the
setup and per-pixel arithmetic as 39 slots (rounding mode and precision of
each step, the reciprocal's exact-case bias, summation order, the -0
term rule, the plane anchor, a fixed-point output grid) and runs coordinate
descent from the committed model and random starts on every core. The
search minimises the sum of per-fixture miss rates (`UVRAW=1`: the raw
count, which uv_big dominates). `pareto` instead takes only changes that
make no fixture worse, listing every such change each round; models that
trade one fixture against another have so far always failed to generalise,
so this is the mode to trust:

```sh
for f in uv_probe uv_grid uv_ladder uv_ruler uv_persp uv_wrap uv_big uv_bilinear; do
  python3 hil/tools/uvfit/tobin.py /tmp/uvfit/$f.pkl /tmp/uvfit/$f.bin
done
cargo run --release -p accucast-hil --example uvsearch -- /tmp/uvfit 96      # search
cargo run --release -p accucast-hil --example uvsearch -- /tmp/uvfit pareto  # no regressions
cargo run --release -p accucast-hil --example uvsearch -- /tmp/uvfit eval 'rec=D24 rbias=1'
```

`UVSTART='k=v ...'` starts either search from a variant of the committed
model. `grid` scores every combination of the per-pixel slots (denominator
cut, reciprocal width, numerator cut, product cut) over the start model's
setup: the committed per-pixel datapath needed three of them changed
together, which one-slot-at-a-time descent never finds.

The slot set follows VideoLogic's own simulator of the Series 1 texturing
chip (`Source/simulat3/texas.c`, `Source/dtex.c` in Imagination's
MIT-licensed PowerVR-Series1 release). Of its structures, the Dreamcast
chip keeps the per-pixel one (mantissas cut before a truncating reciprocal
and multiply, at 16 bits where Series 1 has 14) and drops the block
floating point (`share`) and the undivided adjoint (`nodiv`).

`uvsearch` loads every `.bin` in the directory; set `UVFIX=uv_grid,uv_ruler`
to choose some (for example to hold others out for validation) and
`UVDEBUG=1` to list each miss. One evaluation of the original four fixtures
takes about 22 ms (all eight, with uv_big's 250k pixels, several times that).

## Stage probes

Whole-pipeline fits stall once several stages are each slightly off. Two
scenes read one stage directly through the 1024-texel axis of a 1024x64
coordinate-coded texture, where a coordinate in [64, 128) puts one texel
at 2^-17 of the value:

- `uv_recip` holds u/w at exactly 128 and sweeps 1/w over a whole octave,
  so the texel is the reciprocal's mantissa. `recip.py` turns the capture
  into the table accucast-pvr embeds (`tsp::tsp_recip`): 512 segments, linear
  interpolation, reproducing all 30,719 mantissas the scene visits.
- `uv_eval` holds 1/w at 1 and gives u/w a plane with 16-bit coefficients,
  so the texel is the mantissa of a*x + b*y + c.

Both also load into `uvsearch` like any other fixture.

`uv_eval` is what showed the plane sum to be incremental: in its three
strips with b = 0 the hardware falls behind the exact sum by a fixed amount
per pixel, starting again every 32 pixels, and that amount is the gradient's
bits below a 22-bit mantissa at the constant's exponent. `uvsearch` then
placed the restart at the polygon's first pixel in each tile row (a span,
`incspan`), which is what the Series 1 simulator iterates over; with it the
model committed at that point (38c28fa) missed 6,916 of 2.8 million coordinates
over the ten uv_* fixtures (48,820 before). Later commits touched other
stages, not this one; the current per-fixture pixel counts are in
`accucast-hil render`'s scoreboard.

## Reading the hardware's plane coefficients

`uvsearch planefit` takes each triangle's committed planes (1/w, u/w, v/w)
and moves each coefficient by up to two (c) or one (a, b) steps of the
16-bit mantissa lattice, keeping the 1/w plane fixed unless `ZFREE=1`, to
find the offsets that reproduce the hardware's texel choices. Run it per
fixture (`UVFIX=uv_ladder uvsearch <dir> planefit > <dir>/pf_uv_ladder.txt`);
a line with residual misses 0 says the hardware's plane differs from the
model's by exactly those lattice steps. `uvsearch fit` reads the
`pf_<fixture>.txt` files from `<dir>` and searches the setup slots against
those integer targets instead of against texel hits (and prints the
coefficients it misses with `LISTMISS=1`). Findings so far (2026-11-24):
the committed setup reproduces 2,344 of 2,370 trusted coefficients; no
single slot or pair of related slots (products, sums, reciprocal, vertex
product) improves on it; the remaining 26 are one or two ulps of the
24-bit chain away, in no pattern of vertex product rounding or sum order
found yet (the u/v gradient and constant sums keep (p+q)+s: other orders
lose thousands of coordinates), and the 1/w plane's constant takes the
ISP's (term 1 + term 3) + term 2 order.
