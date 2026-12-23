# Tests waiting for the Dreamcast

What cannot be settled without running something on the console, from the dcsplat work
(2026-12-22). Each says what is ready, what it decides, and what is known so far. Files
under `hil/out` are not in git. The console must be restarted by hand first: it was left
stopped in dcsplat's crash screen, off the network.

## Ready to run

### 1. The author's 15 pictures, framebuffer against framebuffer

`DC_IP=<console> hil/out/dcsplat/console-views/run_console.sh` (17 programs, about 15
minutes; accucast's side is done). Each program draws the author's exact views, keeps the
framebuffer and the PVR's registers in RAM, and returns to dcload; the script fetches them
and prints the comparison. Rehearsed through dcload-ip in accucast.

Decides:
- **Brightness.** accucast is about 2 levels of 255 darker than the author's Flycast
  pictures where the demo's version is the same (aurora, fireworks, jellyfish).
- **The speckled walls** in Flycast's living room and playroom, which accucast does not draw.

The programs also print the render time of each view (`gpu`): keep the logs, they are
17 more timings for test 3.

## To prepare

### 2. dcsplat's fill-rate and sorting self-tests, on this console

The timing gap is measured against the author's published figures: whole milliseconds,
another console, and a scene baked by us. The same programs (`c983794.elf`, `a3d6978.elf`
in `hil/out/dcsplat/timing-gap`) here give exact figures. **They cannot be run as they
are:** they end in an endless loop, which needs another restart by hand. Build them to print
cycles and return, without `crash_install` and `music_load` (`console-views/src/patch.py`
does that for the pictures).

### 3. Presorted translucency, tile by tile

Lab frames (`examples/framegen`, `hil/tests/frame_replay` with TILES) with `ISP_FEED_CFG`
bit 0 set: no lab frame has been presorted yet. Polygons with depth writes off, `bypass=1`,
parameters and lists as `hil/gen/README.md` says. Sheets:
- **Setup against shading:** 4 to 128 overlapping quads a tile, 4 to 1,024 pixels each,
  untextured, and textured with every texel cached. Is a setup (78, textured 96) hidden
  behind the shading before it? dcsplat's cached cases fit `96 + 2 x pixels` a splat (6%)
  and `max(160, 2 x pixels + runs)` (7%) alike; the model has `max(96, ...)` and
  takes 62 to 96% of the console's time there.
- **Overlap:** the same quads side by side, over the one before, and over the one 2, 4 and
  8 before: does a blended pixel wait for the one under it?
- **Autosort beside it:** the same sheets with the bit clear, so that only the sort differs.

### 4. Texture reads under many translucent layers

The same frames with a 64x64 16-bit twiddled texture (8 KB: it does not fit the cache),
point and bilinear, 1 to 32 layers. The model hides 2 cycles of reads a translucent pixel
(`TR_SLACK`), measured under one layer (`texcache_tr.recipe`). In dcsplat the reads left
over fit 22 to 25 cycles a round, as if every one opened an SDRAM row. Repeat with the
parameters in the texture's bank and out of it: do parameter reads close the row?

### 5. Autosort under many layers

1,000 to 15,500 splats sorted by the chip take 64 to 1,049 ms on the author's console, 33 to
356 in accucast: the largest error known. Frames of 8, 32, 64 and 128 layers a tile, with
fewer and more than `ISP_CACHE` (176) polygons, ISP and TSP times apart: how many passes
there are, and what each costs. (Some of this can be worked on from data already here,
`trsort.recipe` and `tr_layers`; the deep cases cannot.)

## Afterwards

Fit, rerun the self-tests (2) and `render_time`, then record the dcsplat clips again:
those made on 2026-12-22 run faster than the console would.
