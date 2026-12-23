# Development and hardware testing

How the repository is laid out, the tools the hardware-in-the-loop (HIL) work needs, and
how fixtures are captured from a real Dreamcast and scored. Building and running the
emulator itself is in the [README](../README.md).

## Layout

| Path | What |
| :--- | :--- |
| `crates/accucast-core` | Shared hardware definitions (VRAM interleave, PVR registers); SH-4 decoder, interpreter and cache model (`sh4`, untimed; `docs/sh4-core.md`), physical memory map (`memmap`), Holly interrupt registers (`holly`), Store Queues and a recording TA FIFO; later Holly, GD-ROM, Maple, AICA |
| `crates/accucast-pvr` | The PowerVR2: the Tile Accelerator model (`ta`; `docs/ta-model.md`), the PVR/TA glue that lets a CPU bus render (`system`), the per-polygon ISP/TSP model (`isp`, `tsp`), and the Vulkan 1.2 compute renderer that does every frame's per-pixel work (`render`, `shaders/`). A Vulkan device is required |
| `crates/accucast-hil` | Hardware-in-the-loop harness: `dc-tool-ip` driver, fixtures, framebuffer/VRAM diffing |
| `crates/accucast` | The `accucast` program: `accucast run <elf>`, `accucast boot` (`docs/running-programs.md`) |
| `crates/accucast/locales/en-US.toml` | The wording of the windows and menus: the one file to edit to change what a label says (`src/text.rs`, the `tr!` macro; `rust-i18n`). Errors, the terminal's lines and the settings file's names are not in it |
| `hil/tests/<name>` | KallistiOS test programs that run on the Dreamcast and dump state to `/pc` |
| `fixtures/<name>` | Captured hardware ground truth (zstd-compressed) used by `cargo test` |
| `docs/` | Design notes |

## Dependencies for hardware testing (beside the repository, no root needed)

The toolchain, KallistiOS and the boot ROM are not part of the repository. The
scripts and programs look for them in `$ACCUCAST_DEPS`, by default the folder
that holds this repository:

- `toolchains/dc/sh-elf`: KOS GCC 15 cross-compiler (`kos/utils/kos-chain`)
- `toolchains/dc/bin/dc-tool-ip`: dcload-ip host tool
- `kos`: KallistiOS, with `kos/environ.sh` pointing at the above
- `bios/dc_boot.bin`, `bios/dc_flash.bin`: your own console's boot ROM image and
  flash (the flash dumped by `hil/tests/flash_dump`), and `bios/dcload-ip-cd`, the
  dcload-ip disc; never committed. The `accucast` binary itself looks for these in
  `bios/` in the directory it runs from, then in `$DC_BIOS_DIR`, so set
  `DC_BIOS_DIR=$ACCUCAST_DEPS/bios` (the `fast_boot` test reads it too)

## Capturing a fixture

The Dreamcast must be sitting at the dcload-ip prompt. Give its IP address with
`--ip` or `$DC_IP`; there is no default.

```sh
cargo run -p accucast-hil -- capture tri_textured --description "Gouraud textured triangle"
```

This builds `hil/tests/tri_textured`, uploads it, and writes raw dumps to
`hil/out/tri_textured/`. It then imports them into
`fixtures/tri_textured/` along with an `expected.png` preview.

### PVR fixture suite

`hil/tests/pvr_suite` holds 154 scenes, each captured as its own fixture (all but `region_noflush_last`, whose render never ends).
They cover:

- **Geometry:** shading, sub-pixel/fill rules, tile edges, strips,
  depth-compare modes, culling, extreme z, guard band, OPB sizes.
- **ISP depth:** `z_probe` (constant and ramped z against an exact background
  depth) and the probes built on a depth "ruler", a plane anchored at the
  screen origin with power-of-two edges whose setup is exact: `z_cmp`,
  `z_cmp_low` and `z_cmp_one` (the compare against the ruler at three depth
  scales), `z_slope` (per-pixel x and y steps), `z_ruler` and `z_ruler_gt`
  (192 triangle cells under GEQUAL and GREATER), and `z_flat` and `z_flat_b`
  (stacked flat triangles whose surviving copy gives the setup's loss on the
  plane constant).
- **Textures:** every format (twiddled, non-twiddled, strided, VQ,
  paletted, YUV422 with the `yuv_stage` converter probe, bump), filtering, UV clamp/flip, mipmaps/bias, mip LOD probes
  (`mip_affine`, `mip_persp`, and the stage probe `mip_stage`, which reads the level and both trilinear weights; checker in `hil/tools/mipfit`), bump intensity probes (`bump_probe`, `bump_tables`, and `bump_trig`, which reads the trig tables and multipliers at 8 bits; solver in `hil/tools/bumpfit`), a UV precision
  probe (`uv_probe`, designed `uv_grid`, the `uv_ladder` setup ladder, the `uv_ruler` error ruler, the `uv_persp` perspective ruler, `uv_wrap` over twelve texture sizes and large repeats, `uv_big` with strips, off-screen triangles and sprites, and the stage probes `uv_recip` (reads the per-pixel reciprocal's mantissa) and `uv_eval` (reads the plane sum's mantissa); fitting tools in `hil/tools/uvfit`), trilinear placement (`tri_order`),
  texture environments (and `env_stage`, which reads every texel alpha x level x base through each texture/shading instruction), offset colour, colour clamp, sprites, float and
  intensity colour.
- **Blending and translucency:** all 64 blend-factor pairs, autosort vs
  presort, intersecting and stacked translucency, secondary accumulation
  buffer, punch-through.
- **Modifier volumes:** inclusion, exclusion, translucent, textured,
  cheap shadow.
- **Fog:** table, linear, vertex.
- **Output:** RGB555/565/888/0888 framebuffers, 320x240, FSAA, user
  clip, render-to-texture.
- **Culling:** `cull_sweep` (thin triangles across FPU_CULL_VAL in every mode and
  winding; the small test is the cross product, culled when it is not above the
  value: equal culls, a NaN value culls everything, the sign is ignored),
  `cull_val_*`, culled modifier-volume triangles (`cull_modvol_*`: no parity, but a
  volume's last triangle still ends the volume), sprites and a strip of both
  windings (`cull_sprites`), and `cull_many*` (culled triangles cost no render time).
- **Render-time sweeps:** `thin_h*` (opaque quads 1-16 rows tall), `trstripe_w*`
  (translucent stripes 1-32 px wide) and `hidden_n*` (1-64 copies hidden behind a
  triangle), one cost each (`thin_h6` has times but no fixture). They are what the
  per-tile experiments below were made to explain.
- **Write-back and render settings KOS leaves fixed:** the Y scaler and flicker
  filter (`yscale_*`: SCALER_CTL scale factors 0x300-0x800, Y_COEFF weights,
  flicker-free type B fields), FB_W_CTRL packing (`fbw_*`: 4444, 1555 alpha
  thresholds, K bits, 8888, dither on and off), HALF_OFFSET (`ho_*`), Dcalc
  Ctrl and super-sample texture (`dcalc_*`, `ss_*`), and the region array's
  Z Clear, Flush Accumulate, Pre Sort and multipass (`region_*`, which edit the
  array through the scene's `post` hook before the capture's re-render). With
  Flush Accumulate set on the last region entry the render never ends on the
  console (`region_noflush_last` reports a render-done timeout).
  What they showed: FB_W_CTRL's alpha threshold is bits 23:16 and K 15:8 (the
  renderer had them swapped); 4444 dithers alpha too; HALF_OFFSET bit 1 is the
  TSP's pixel position apart from the ISP's bit 0, and bit 2 moves only filtered
  samples; super-sampling takes four samples (the pixel's point, half a pixel
  right, down and both) from the next finer mip level and averages them rounding
  down; Dcalc Ctrl takes the mip level's derivatives at the polygon's first
  vertex instead of at the screen origin. Not modelled: a tile with Z Clear off
  and no earlier pass (`region_nozclear`, black on the console).
  `region_presort`'s 25 differing pixels are not the region array's: every one
  differs in `tr_autosort` or `tr_presort` too (the same triangles), a 565
  level in one channel, as do `blend_modes`' and `tr_intersect`'s: the
  translucent colour interpolation's last bit. The super-sample scenes' misses
  are likewise one of the four samples a texel off (the texture coordinates'
  last bits), not the average.

The program writes its scene list to `scene_names.txt` in the output directory
(`@list`): printed, a list this long stalls the dcload console.

```sh
cargo run -p accucast-hil -- capture pvr_suite --each            # all scenes
cargo run -p accucast-hil -- capture pvr_suite --only tex_vq,fsaa
```

`--each` runs every scene as a separate upload, with a timeout and retries.
A scene is only imported if it reported a result in that run and KOS
printed no PVR list warnings.

## Scoring the renderer

```sh
cargo run --release -p accucast-hil -- render                     # every fixture
cargo run --release -p accucast-hil -- render fixtures/shading    # just one
```

This renders each fixture with the Vulkan renderer (`accucast-pvr`), prints how
many pixels differ from hardware, and writes
`hil/out/render/<name>.{vk,hw,diff,de}.png`. Each line also gives the
perceptual difference (CIEDE2000 on the decoded sRGB): its largest value, its mean
over the image, and how many pixels exceed 1.0 (just noticeable) and 2.3; `de.png`
is a heat map of it (blue below 1, green at 1, yellow at 2.3, red from 5). The goal
stays bit-exact: the perceptual figures rank what is left. Pass `--no-png` to score only, `--stats`
for each render's work and times, and `--repeat N` to report the fastest of N
renders. A full run takes about 5 s. `ACCUCAST_VK_DEVICE=llvmpipe` renders on the
CPU's Vulkan instead of the GPU, and `ACCUCAST_VK_SOFT=1` sends everything through
the software-double build of the shader (to check that path). Fixtures that are
already bit-exact are listed in `EXACT` in `crates/accucast-hil/tests/fixtures.rs`,
and `cargo test` fails if any of them regress.

The scoreboard also scores against the console's own repeatability:

- **Pixels.** `capture pvr_suite --each --repeat` runs the scenes again (another
  boot) and keeps each run's framebuffer as `repeat_<k>.rgba.zst` in the fixture
  instead of replacing it (after checking the run sent the TA the same stream). A
  fixture with repeats prints how many pixels the console's runs disagree on
  (`unstable`) and how many of the render's match none of them (`outside`, and of
  those where every run agreed); the summary counts the fixtures bit-exact against
  the capture and those within the console's own variation (every pixel one the
  console produced in some run). `exact_fixtures_stay_exact` accepts the latter.
- **Render time.** `hil/tools/render_times.sh hil/hw/pvr_render_times_<n>.txt` times
  every scene on the console in one upload (`hil_time_render`: 8 renders with the
  display on, then 4 with its reads off, each with its start line); run it several
  times. The scoreboard prices each fixture with the render-time model
  (`accucast_pvr::timing`, display off) and prints it beside the console's range over
  every display-off run, with how far outside it is; the summary gives how many are
  inside the range, within 1% of it, and the RMS. Display off the console repeats
  itself to 0.03% (median; 0.36% the widest, the Y scaler's scenes).
  `hil/tools/texfit_data.py` adds these scenes to the time model's fit (`suite:`
  tags; `examples/texfit --suite-weight`); `examples/fixturetime` prints a fixture's
  priced work beside the console's.

### Render time, tile by tile

A whole frame's time says little about why: `hil/tests/frame_replay` replays a
render on the console and times each region-array entry alone and eight times
over (its steady time, exact to about ten cycles), and `examples/framegen` makes
renders in which every tile is its own experiment (`hil/gen`: the recipes, the
frames measured and how to run them; the console's records are in `hil/hw/gen`).
What the console does, and `accucast_pvr::timing` models:

- **The TSP sets up, then shades, and keeps what it set up.** A primitive that
  shows (a triangle; a quad array's quad is one) is set up in 78 cycles, whatever
  its size, shading or depth mode, and then its pixels are shaded. The TSP keeps
  the parameters of the last 16 primitives it set up; a primitive met again (in
  another row, or in the next tile) needs no setup. The TA marks a polygon that
  lies inside one tile to bypass that cache (ISP word bit 21): it is set up every
  time. Setups run ahead of the pixels: 16 primitives for cached ones, 8 for
  bypassed. A tile of few primitives costs its pixels (2082 for 1024), one of
  many small ones 78 each, and small ones after long work (the background, an
  opaque pass before translucent polygons) 78 each less what the queue held
  (`timing::tsp_pipe`, `ParamCache`).
- **A span sorter sits between the ISP and the TSP** (`SPAN_SORT_CFG`, 0x101 in
  KOS and the games seen). It regroups a tile's spans by primitive, over the whole
  tile: a quad that shows in rows 0 and 30 only is one group, set up once. The ISP
  hands over one span a clock (2 cycles) once it has done the tile, into a buffer
  of about 480 spans; with more, the ISP waits for the TSP. With the sorter off,
  spans arrive in raster order: up to 15 stripes and the background in a row cost
  20 a span, and one more makes every span a 78-cycle setup (the cache is 16
  entries).
- **What a span costs depends on how many primitives share its row.** A span
  costs about 8 cycles at the least (a lone stripe a pixel wide: 256 for its 32
  rows). Quads a pixel wide and 16 or 32 rows tall cost 8.0 cycles a span among 9
  in a row, 9.5 among 17, 10.7 among 25 and 13.4 among 32, and about 20 more a
  quad; where they are in the row, their order in the list, and whether they are
  cached make no difference, and it is primitives that count, not runs
  (`timing::crowding`; why is not known). A primitive of up to 4 rows costs
  exactly its setup, 78.0 cycles, however crowded its rows: its spans are shaded
  while the next primitive is set up (`hil/gen/sorter.recipe`).
- **The ISP's opaque work** is the longer of its fetches (33 a primitive, 5 an
  entry) and its rows (2 for each row of the tile a primitive's box reaches),
  hidden or not.
- **Where the parameters are in VRAM matters.** VRAM is two SDRAM chips; when a
  render's parameters are on the chip its framebuffer is written to, their reads
  add to the opaque pass (the same tile of 8x8 quads: 2500 cycles on different
  chips, 2990 in the other half of the framebuffer's chip, 3270 in its half).
  KOS and Jet Grind Radio keep them apart; Dead or Alive 2 mostly does not
  (`timing::mem_class`). The polygons' shading and depth mode change nothing.
- **Translucent primitives cost the TSP what opaque ones do**: the same 78 a
  primitive and the same span costs (a grid of translucent strips over a backdrop
  takes the backdrop's time more than the same grid opaque).
- **The ISP sorts translucent polygons in passes, two layers a pass.** The first
  pass costs what an opaque list does (fetches or rows, hidden or not, and 155
  for having the list). Each two layers that show over some pixel take one more
  pass: 220 cycles and the rows again of every primitive that shows anywhere.
  Polygons hidden behind opaque surfaces add no pass and are skipped in later
  ones, but the ISP remembers only the first ~176 primitives of a tile: the rest
  are fetched again every pass. The TSP shades a pass while the ISP makes the
  next, but has only about 3,500 cycles of work to go on with; what a later pass
  takes beyond that is added to the tile. So sixteen full-tile layers cost the
  TSP's time alone (2,085 each), and layers of small cells or stripes cost nearly
  the ISP's passes and the TSP's work added (`hil/gen/trsort.recipe`).
- **A textured primitive's setup is 96 cycles** (48 pixel clocks; 78 untextured),
  whatever its filter, shading mode, offset colour, fog or UV size, cached or not
  (`hil/gen/texsetup.recipe`: whole-tile grids of 32 to 256 quads cost exactly
  that each).
- **The TSP caches the last 64 words of texture it read, from tile to tile**
  (`texcache.recipe`, `texcache2.recipe`, `texcache_tr.recipe`; `examples/texcache`
  runs a model of the cache against them). A word is 64 bits, 16 from each of
  VRAM's four SDRAM chips: a 2x2 block of a twiddled 16-bit texture, 8 texels of
  an 8-bit one. A tile that reads no more than 64 different words costs what it
  would untextured, however many primitives read them. Past that a round of
  reads costs 2-3 cycles, and 17 more when the SDRAM row changes (256 words),
  less when the pixels before read nothing (the row opens ahead). A bilinear
  sample's four texels are on four chips and are read at once: it costs the
  same whether they are in one word or four, and the chips cache separately. A
  VQ texel's index and codebook entry have a cache each. A translucent pixel
  takes two clocks, and its reads stall it only past the second: a translucent
  1:1 bilinear layer pays a fifth of an opaque one's texture reads. The
  render-time count has this cache (`accucast_pvr::timing::TexCache`): every
  visible textured pixel's texels go through it in the order the TSP shades the
  tile. Not worked out: bilinear on 8-bit and 4-bit textures, how many row
  changes a bilinear tile makes, mipmaps and trilinear in the lab.
- **The SDRAM's banks show tile by tile** (`texpos.recipe`). Each chip pair has
  two banks (2 MB each on the 32-bit path) with one row open each. Parameters in
  the object lists' bank slow the ISP (~17 cycles a quad when a tile repeats);
  parameters in the bank of a texture's words cost a textured tile 130-230
  cycles; the model has neither, only `PARAM_BASE` against the framebuffer.
- **Lab tiles need the bypass bit.** A generated polygon without it stays in the
  TSP's cache over the eight repeats that give a tile's steady time, and a tile
  of up to 16 primitives then looks cheaper than it is in a frame.
- **Not understood:** why crowded rows cost more. Where a band of more than 16
  quads sits in the tile matters (`hil/gen/sorter2.recipe`): with the bypass bit
  it costs more at the top of the tile, about 50 cycles for each quad past the
  16th (to ~480), less 65 for each row of background above it; without the bit
  it costs more at the bottom, about 78 for each quad past the 16th, less 65 for
  each row of background below. The band's height changes neither. So the rows
  of background above a band are shaded before it and those below after it,
  though a primitive's own rows stay together. A strip's triangles of 4 rows
  cost more than quads of 4 rows. The other `SPAN_SORT_CFG` modes are measured
  (`hil/hw/gen` frames 22-24) and not modelled.

### Render time and the video mode

A render is slowed while the display reads the framebuffer. `hil/tests/pvr_timing`
round 13 times the same renders with the display's registers set for NTSC and
PAL, interlaced and 240 lines, and VGA's 320x240 (the console is on a VGA cable,
so the probe writes the television modes' registers itself; the picture is lost
for the run), each at every 20th start line (`hil/hw/pvr_timing13.txt`, three
runs; `tests/render_time.rs`'s `video_modes_slow_renders_as_on_the_console`):

- The reads come on the picture's lines as the display counts them: from
  `VO_STARTY`, `FB_R_SIZE`'s line count, twice each with line doubling. Not
  `SPG_VBLANK`'s range (KOS's PAL modes: slowed from line 45 to 285 of a field).
- Each line read stalls the render a fixed time, whatever the mode: the same
  render loses 12.2% on VGA and 5.3% on NTSC or PAL (36.9% and 15.6% at 32 bits a
  pixel, 4.5% and 2.1% at 320x240), its lines coming half as often.
- Interlaced, `SPG_STATUS` counts half lines (0-524 a field on NTSC) and the
  field bit alternates; at 240 lines it counts 263 (313 on PAL) lines of twice
  VGA's length. The emulator's raster agreed in every mode.

Fitting: `hil/tools/texfit_data.py` gathers every measurement, `examples/texfit`
fits the costs (`--only`, `--fix`, `--free` by term or group, `--lab-weight` for
the generated tiles), `hil/tools/texfit_apply.py` copies a fit into
`timing::COSTS`. The geometry terms are fitted first, on the untextured
measurements alone, then the texture tables with those held.

`tr_accum` is not deterministic on hardware: two captures of it differ in
about 9,300 pixels, in the last rows of tiles that read the secondary
accumulation buffer. The renderer models the repeatable part (the chip
alternates two tile buffers, so a tile's secondary buffer starts as the
previous tile's finished image) and differs from a capture by about as
much as two captures differ from each other. See its `meta.json` notes. It
is skipped by the bit-exact tests.

Tests waiting for the console are listed in [console-tests-to-do.md](console-tests-to-do.md).

### When the Dreamcast stops responding

dcload-ip keeps accepting uploads after a program hangs, but it silently
ignores further execute commands until it is restarted. Use
`cargo run -p accucast-hil -- reset`; `accucast-hil` also does this automatically
whenever a run times out. **Do not use `dc-tool-ip -r`**: it sends on a
socket that only the upload/download handshake opens, so the reboot
packet never leaves the host ("Socket operation on non-socket").

dcload over UDP occasionally drops a console or file packet. When that
happens, the KOS program waits forever, which is why `--each` retries.

`hil/tools/hwreset` builds two bare-metal (no KOS) programs:

- `hwprobe` dumps the hardware state to RAM at `0x8CF00000`. Read it back
  with `dc-tool-ip -n -d out.bin -a 0x8cf00000 -s 0x400`.
- `hwreset` stops all DMA, clears interrupts, and soft-resets the PVR.

Neither uses the dcload console, so both work even when that path is
broken.

## Measuring the emulator's speed

`accucast boot --cli --seconds N` prints a line on where the host's time went every five console
seconds, and one for the whole run: the render thread (waits for it, and its own stages),
waits on the AICA's thread, the rest (the machine's thread: CPU, devices) in ns per guest
cycle, the fast core's quiet runs, the GD-ROM drive's commands, sectors and busy share, and
the blocks the fast core decoded and compiled. `ACCUCAST_REPORT_EVERY=0.1` makes it every
0.1 console seconds instead, to see a hitch inside a second. Quote speeds on the
x86-64-v3 build with the fast core, and give `--clock` so that runs repeat exactly.

A frame goes through two render threads: the first counts and prepares it, the second has
the GPU draw it, and a frame may start while the GPU is still on the one before (the line's
"begun beside the frame before"; "redone" are those whose count or preparation read the
frame before's bytes and had to be made again). Where the GPU is what a program waits for,
the second thread hands it a frame's work while it still draws the one before ("drawn
behind it"), so that it goes from one to the next with no wait for the CPU: a frame's
work is one submission (its pages of VRAM, the passes, the copy back), from a second set
of buffers. Frames that run in sequence or through the Y scaler are not handed over that
way, nor is one that brings pages where the frame before draws. What the console sees
must not turn on any of that: `ACCUCAST_RENDER_OVERLAP=0` has each frame wait for the one
before, `ACCUCAST_RENDER_AHEAD=0` has the GPU given one frame at a time, step by step, and
`ACCUCAST_RENDER_INLINE=1` draws each inside its `STARTRENDER`; a run with any of them set
ends in the same state (`--save-state`, `accucast state-diff`). `ACCUCAST_RENDER_CHECK=1`
compares the device's copy of VRAM with the emulator's after every frame that has none
behind it (the device is sent only the pages written since the frame before). `renderbench` and `countbench`
(`accucast-hil` examples) time the renderer's and the count's parts on a captured frame
(`ACCUCAST_FRAME_DUMP`).

The sound chip runs on the machine's thread or on a thread of its own, and moves between
them as the program goes: to its thread while the machine has to wait for it only every
few thousand cycles (a game with sound playing: its work, a tenth to a quarter of the
machine's thread, is then beside it), back while the waits are a few hundred cycles apart
(a program that keeps the chip's interrupt enabled while the sound CPU runs: each wait
would be a hand-over). The line's "AICA waits" are the machine's waits for the thread, with
how often the chip moved. `ACCUCAST_AICA=inline` and `ACCUCAST_AICA=thread` keep it in one
place; all three end in the same state.

## Tests

```sh
cargo test                       # unit tests, fixture validity, the EXACT fixtures stay
                                 # bit-exact, tr_accum stays within hardware noise
cargo test -- --ignored          # every fixture bit-exact (fails until all of them are)
```
