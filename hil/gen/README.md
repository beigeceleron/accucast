Recipes for `examples/framegen`: synthetic renders, each tile its own experiment, timed
on the console tile by tile (`hil/tests/frame_replay` with TILES: a tile alone, and
eight times over for its steady time). The template gives the registers, the textures
and the polygons' headers: a game's captured frame (`examples/anatomy` measures its
makeup; from the disc, so it and what is generated from it stay in `hil/out`), or one of
pvr_timing's (the emulator's dump, `hil/out/synth`).

    framegen <template>/frame_N hil/gen/<name>.recipe hil/out/gen/frame_K [param=ADDR] [lists=ADDR]
    DC_IP=... hil/tools/gen_replay.sh K ...
    hil/tools/texfit_data.py        # the tile records into examples/texfit's data

`examples/tilecmp` compares a frame's tiles with the model, `examples/tilefeat` prints
what the model counts in each (`ACCUCAST_TAG_DUMP=file`: which primitive shows at each
pixel).

The frames measured (the console's records and each tile's parameters: `hil/hw/gen`):

| K | template | recipe | placement |
|---|----------|--------|-----------|
| 1, 3, 4 | Dead or Alive 2 1100 | small_tex, translucent, strips_tpp | parameters and framebuffer in the same half of a chip |
| 2 | Jet Grind Radio 2400 | modvol | different chips |
| 5, 6, 7, 8 | Dead or Alive 2 1100 | warm, cache_same, cache_place, cache_other | same half |
| 9, 10, 11 | Dead or Alive 2 1100 | thin, hidden, trgrid | same half |
| 12 | pvr_timing op_grid_8 (r1 292) | probe8 | different chips |
| 13, 14 | the same | probe8 | `param=0x700000` (the framebuffer's chip, its other half); 14 with `lists=0x7e0000` too |
| 15, 16 | the same | probe8 | `param=0x400000` (the framebuffer's half); `param=0x200000` (the other chip) |
| 17, 18, 19 | pvr_timing tr_layers_1 (r1 336) | thin, hidden, trgrid | different chips |
| 20 | the same | thin | `param=0x600000` (the framebuffer's chip, its other half) |

What they showed is in `accucast_pvr::timing`'s notes: where the parameters are against
the framebuffer changes a tile's time (`timing::mem_class`); the TSP sets a primitive
up in 78 cycles, up to 32 vertices' worth ahead of its pixels (`timing::tsp_pipe`); the
ISP's opaque work is the longer of 33 a primitive and 2 a row of each (`price_tile`).
