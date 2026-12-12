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
| 37, 38 | the same | texcache, texcache2 | `param=0x200000 lists=0x300000`: what a tile costs by the texels it reads; not in the fit |
| 39-46 | pvr_timing tex_vq, tex_pal8, tex_pal4, tex_565_lin (r1 468, 446, 457, 424) | texcache, texcache2 each | the same sheets on a VQ, an 8-bit, a 4-bit and a non-twiddled texture |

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

**The TSP's texture cache** (frames 37 to 46; `examples/texcache` runs a model of it
against them). What the sheets show:
- VRAM's four SDRAM chips each hold 16 bits of a 64-bit word, and the TSP keeps the last
  64 words read, from tile to tile (the same tile repeated costs nothing for texels it
  read the time before). A tile whose samples stay within 64 words costs what it does
  untextured, however many primitives read them. The cache is fully associative (no
  layout of 64 words conflicts); the sheets cannot tell first-in-first-out from
  least-recently-used.
- A word is 4 texels of a 16-bit texture (a 2x2 block when twiddled, four in a row
  when not), 8 of an 8-bit one, 16 of a 4-bit one. With point sampling the model has
  every tile of the twiddled 16-bit, 8-bit, 4-bit and non-twiddled sheets right as free
  or not (but 4 of the last), and its misses give the tile times to 55-90 cycles RMS
  at 2.2 cycles a sample that misses and 15-19 more when the SDRAM row changes (256
  words: 2 KB of texture). A miss alone, in a run or every other pixel costs the same
  2 (frame 38's tiles 46-48, all in one row); a miss in another row each time 19.5
  (tile 50).
- Runs of misses apart from each other cost 15-30 cycles less a run than that (one
  with 32 pixels of hits before it ~15, with more ~28): not in the tool's fit but as
  a cheaper row change after a gap.
- The sample point is the pixel's centre (the tiles at exactly 64 words say so, with
  `HALF_OFFSET` 1).
- Bilinear, twiddled 16-bit: the four texels of a sample are always on four chips,
  and a sample costs the same whether they are in one word, two or four (frame 38's
  tiles 0-15: 6,047 each way). The chips cache separately: sixteen quads that each
  read two rows of words (texel rows 9 and 10) fit with 90 words where 72 in one row
  of words do not (tiles 33-37), and a quad whose rows of pixels alternate between
  one row of words and two misses on every row of pixels, twice the point-sampled
  cost (tile 76). Along u a chip whose texel is cached reads along with its
  neighbour that misses (one texel a pixel costs what point sampling does). With
  that the model has every bilinear tile right as free or not; the times to 160
  cycles RMS only (a chip idle for a row of pixels changes row for less; quads of
  8x8 pixels that all miss cost 3.1 a sample, not 2).
- Not worked out: bilinear on 8-bit, 4-bit and non-twiddled textures (which chips a
  sample's texels are on differs), VQ (a sample reads an index word, then a codebook
  word: the model has 13 of 190 point-sampled tiles wrong), mipmaps and trilinear.
The model does not have the cache yet: it prices a textured pixel by its texels a pixel
(`Costs::price`) and a textured primitive that shows 59 (`Costs::tex_entry`), which
tiles of quads that read the same texels (frame 34's first rows) do not cost.
