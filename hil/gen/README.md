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
| 34 | pvr_timing tex_565_tw (r1 413) | texsetup | the TSP's setup by shading mode; parameters 0x12C000 on, object lists after them |
| 35, 36 | the same | texpos, texpos2 | one textured tile everywhere, its parameters across the SDRAM banks and chips: not in the fit |
| 37 | the same | texcache | `param=0x200000 lists=0x300000`: what a tile costs by the texels it reads; not in the fit yet |

What they showed is in `accucast_pvr::timing`'s notes: where the parameters are against
the framebuffer changes a tile's time (`timing::mem_class`); the TSP sets a primitive
up in 78 cycles unless its parameters are among the last 16 it set up, and polygons
with the bypass bit every time (`timing::ParamCache`, `tsp_pipe`); a span costs more
the more primitives share its row (`timing::crowding`); a textured primitive's setup is
96 whatever its filter, shading, offset colour or fog (`texsetup.recipe`); the ISP's opaque work is the longer of
33 a primitive and 2 a row of each, and its translucent auto-sort a pass over the
polygons that show for every two layers of them (`price_tile_after`).

**Set `bypass=1` on a lab polygon that stays inside its tile.** The TA sets that bit
(ISP word bit 21) on such polygons, and without it the TSP's cache carries a tile's
primitives over the eight repeats: sixteen 2x2 cells then cost 1,167 cycles over the
background where the same tile costs 1,757 with the bit, and 1,807 in pvr_timing's own
render.

**Where the parameters are matters tile by tile** (frames 34 to 36). VRAM's SDRAM chips
keep one row open in each of two banks (the halves of a chip pair: 2 MB on the 32-bit
path), and the ISP and the TSP read the object lists, the parameters and the textures
through them at once:
- parameters in the bank of the object lists: the ISP of a tile repeated takes ~17 cycles
  a quad longer (frame 34: 2,402 against 1,850 for 32 quads), the tile no longer;
- parameters in the bank of the texture's words (a texture is on both chip pairs, at half
  its address in each): a textured tile of many quads ~130-230 cycles longer, whatever
  the number of quads (frame 35's tiles 0-73; one quad over the tile: nothing);
- parameters on the framebuffer's chip pair: as `timing::mem_class` has it for
  `PARAM_BASE` (frame 35's tiles from 262: 20-60 cycles a quad).
The model prices the last by `PARAM_BASE` alone and the first two not at all: keep a
lab frame's parameters and lists where frame 34's are, or say where they are.

**The TSP's texture cache** (frame 37): a tile whose pixels read no more than 64
different 64-bit words of texture (a twiddled 16-bit texture's 2x2 blocks) costs what the
same tile untextured does, tile after tile: 64 words stay cached, across tiles. Past 64
each word read again costs 2 to 6 cycles (about 2 a word and 18 a change of SDRAM row,
256 words, on the one-quad tiles; `texcache.recipe`'s header has the layout). The model
does not have this yet: it prices a textured pixel by its texels a pixel
(`Costs::price`) and a textured primitive that shows 59 (`Costs::tex_entry`), which
tiles of quads that read the same texels (frame 34's first rows) do not cost.
