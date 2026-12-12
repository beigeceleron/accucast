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
| 21 | the same | narrow | different chips; the span sorter as games set it (`SPAN_SORT_CFG` 0x101) |
| 22, 23, 24 | the same | narrow | frame 21 with `SPAN_SORT_CFG` (the `.regs` file's word 0x30) 0, 0x001, 0x10101: not in the fit |
| 26 | the same | narrow_bypass | narrow with the cache-bypass bit on every polygon, as the TA sets it |
| 25, 27, 28 | none | none | pvr_timing round 9's cells_16x2, tris_16x4 and cells_16x6 as they are (`hil/out/synth/r9/frame_30`, `118`, `74`), tile by tile |
| 29 | pvr_timing tr_layers_1 (r1 336) | trsort | different chips |
| 30, 31 | the same | sorter, sorter_cached | different chips; the bypass bit set, and clear |
| 32, 33 | the same | sorter2, sorter2_cached | the same: where a band of quads sits in the tile |

What they showed is in `accucast_pvr::timing`'s notes: where the parameters are against
the framebuffer changes a tile's time (`timing::mem_class`); the TSP sets a primitive
up in 78 cycles unless its parameters are among the last 16 it set up, and polygons
with the bypass bit every time (`timing::ParamCache`, `tsp_pipe`); a span costs more
the more primitives share its row (`timing::crowding`); the ISP's opaque work is the longer of
33 a primitive and 2 a row of each, and its translucent auto-sort a pass over the
polygons that show for every two layers of them (`price_tile_after`).

**Set `bypass=1` on a lab polygon that stays inside its tile.** The TA sets that bit
(ISP word bit 21) on such polygons, and without it the TSP's cache carries a tile's
primitives over the eight repeats: sixteen 2x2 cells then cost 1,167 cycles over the
background where the same tile costs 1,757 with the bit, and 1,807 in pvr_timing's own
render.
