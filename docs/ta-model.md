# Tile Accelerator model (`accucast-pvr::ta`)

The TA turns the parameter stream the CPU writes to the TA
FIFO (`0x10000000`, see `accucast-core::memmap`) into two things in VRAM: ISP/TSP
parameter records (from `TA_ISP_BASE`) and object pointer blocks (from
`TA_OL_BASE`, extra blocks from `TA_NEXT_OPB`). The region array is written by
the CPU (KOS) from the OPB layout formulas, not by the TA.

## What is modelled

- Control parameters: end of list, user tile clip. Global parameters: polygon
  (packed colour; single and two-volume; textured or not; 16-bit UV), sprite,
  modifier volume. Vertex parameters including the 64-byte forms.
- Strip partitioning by `Strip_Len` (1, 2, 4, 6 triangles). One-triangle
  partitions are stored independently, odd ones with their first two vertices
  swapped, and registered as triangle *array* entries; longer partitions are
  strip entries with a per-triangle tile mask.
- Tile division by the truncated bounding box of each triangle (quad: of the
  four corners), the global tile clip, and the user tile clip (inside/outside).
- OPB layout: initial blocks per list and tile (row-major, lists in the order
  opaque, opaque modvol, translucent, translucent modvol, punch-through), an
  end-of-list word in each, additional blocks from `TA_NEXT_OPB` linked
  through the last slot, `n` contiguous arrays merged into one entry (up to
  16).
- Running out of object list memory at `TA_OL_LIMIT` (below, "Object list
  overflow").
- Modifier volumes: each triangle is stored at once and registered in its own
  tiles; the volume's last triangle (ISP volume instruction non-zero) is
  registered in every tile of the union of all the volume's boxes.

Floating-point and intensity colour are converted to packed ARGB (below), with two
volumes too (see "Two volumes with intensity colour" at the end). Not yet: what a vertex with
no header (after `SOFTRESET` or `TA_LIST_CONT`) is stored as, and the race that decides
whether a set or a user clip in the middle of a strip is an illegal parameter (see "The
TA's input, step by step" at the end). Object List Set, the lists after their End Of List, the
tile entries held back and Sort-DMA are modelled as "The less used inputs on the console"
has them (`crates/accucast-hil/tests/ta_features.rs` holds the model to the console's
records case by case); HOLLY1 does not apply to the console's HOLLY2. Modelled
but not measured on the console: a `TA_OL_LIMIT` off a block boundary (taken as a block
that would end past it) and the `TA_ALLOC_CTRL` down mode (taken as the mirror of the
ascending one). Running out of parameter memory at `TA_ISP_LIMIT` is modelled as
`hil/tests/isp_overflow` showed it (`ta.rs`'s module comment), the list ends' times
from "How long the TA takes" on, and the YUV converter beside the TA
(`accucast-pvr::system::Yuv`).

## How it is checked

The fixtures hold what the hardware TA left in VRAM, not what the CPU sent it.
`accucast_hil::tareplay` therefore rebuilds a stream from the hardware's own
records (headers, vertices, list types, strip lengths, a user clip rectangle
chosen to explain the tiles each record appears in), runs `Ta` on a VRAM with
those areas cleared, and compares the parameter buffer and every object
pointer block word for word. `cargo run -p accucast-hil --example tareplay [-v]
[fixture..]` prints the table; `crates/accucast-hil/tests/ta_replay.rs` fails on any
difference. All 79 fixtures match except `user_clip` (below), including
`op_many` (OPB linking), `tile_stress` (array merging), `z_flat` (12,288
records) and the modifier volume scenes.

This proves the binning and the output encoding. It does not prove the
input parsing, because the stream is derived from the output: that needs the
CPU's own stream. The capture programs now log it: `hil/tests/common/hil_ta_log.h`
redirects `pvr_prim`, `pvr_list_begin/finish` and `pvr_scene_begin/finish` to
wrappers that record every payload, plus what KallistiOS adds itself (read from
its `pvr_scene.c`): for each list it closes, a blank polygon header
(`list << 24 | 0x80840012`, no vertices) and the End Of List marker, and the
same pair for every enabled list the scene never opened. A re-capture stores
this as `ta_stream.bin` in the fixture (the old fixtures have none), and
`tareplay::replay_real` / `tests/ta_replay.rs` then require the TA fed with
that stream to reproduce the hardware's parameter buffer and object lists.
Not logged: the YUV converter FIFO. Every `pvr_suite` fixture has carried its
console stream since the 2026-11-29 recapture: the TA fed with it reproduces the
parameter buffer and object lists word for word in every scene but the
timing-dependent ones, so KOS's blank headers and group-control words behave as
modelled. 64 of the 80 streams equal what KOS sends on the emulator; the other 16
differ only in polygon header words 4-7, padding KOS leaves uninitialised, which the
TA ignores.

## Hardware behaviour the fixtures showed

- Single-triangle strips use array entries; the odd triangle of a
  one-triangle partition is stored (v1, v0, v2).
- Every initial block starts with an end-of-list word, also for lists never
  fed; an exactly full block keeps its end marker in the last slot.
- A modifier volume's non-last triangles are registered only in their own
  boxes; the last one covers the union (the ISP resolves the volume there).
- `user_clip` is timing dependent: the TA keeps binning a large polygon tile
  by tile (row-major) while the CPU's next parameters are already in, and a
  user clip parameter takes effect part-way through. In the fixture the full-
  screen strip is registered in 101 tiles before the inside clip applies, and
  the triangle after it in about 90 tiles before the outside clip applies.
  The replay tests feed the TA without times and cannot reproduce it; the timed TA
  comes close (`hil/tests/ta_clip_time`, "The binner" below; the `zr_pause` workaround in
  the z probes has the same cause).

Learned from `tri_textured` run on the emulator (2026-11-27). That gives KOS's
real TA stream, and the console's VRAM dump is the fixture. Now byte for byte
equal, before and after the re-render (`crates/accucast-hil/tests/elf_capture.rs`):

- **`TA_LIST_INIT` writes nothing to VRAM.** KOS starts a render and then
  inits the TA, and the console's dump after the final init still holds the
  previous frame's lists. The end-of-list words come from each list's End Of
  List; KOS sends one, after a blank header, for every enabled list it did not
  open.
- **A one-triangle partition is a triangle-array entry whatever Strip_Len
  says.** KOS's header asks for Strip_Len 2, and a lone triangle (a strip that
  ended after one triangle) is stored as `0x8...`, not as a strip with mask T0.
- **Entry addresses are relative to `TA_ISP_BASE` rounded down to 1 MB, not to
  `PARAM_BASE`.** KOS double-buffers (TA buffer B at `0x400000` binned while
  `PARAM_BASE` was 0 for rendering A), and the console wrote offset 0 for a
  record at `0x400000`. The manual's example (`TA_ISP_BASE = 0x280000`, with
  `PARAM_BASE` in 1 MB units) rules out "relative to `TA_ISP_BASE` itself".
- `TA_LIST_INIT` and `STARTRENDER` read back 0.
- `TA_NEXT_OPB` reads as a word address (the byte address / 4): `0x00122580`
  right after an init with `TA_NEXT_OPB_INIT = 0x489600`, and mid-list in
  `opb_overflow` (below). `TA_ISP_CURRENT` reads as a byte address. Modelled.
- The rest of that register dump differs in what software never set:
  - the fog table, left from an earlier program;
  - words from `0x600` up that look like TA or ISP internal state;
  - uninitialised palette RAM.

The rebuilt fixture streams (`tareplay::rebuild`) now also close every enabled
list they did not open, as KOS does.

Learned from all of `pvr_suite` run on the emulator (2026-11-27). Each scene's
real KOS stream is now in `crates/accucast-hil/tests/kos_streams`, and
`tests/ta_kos_streams.rs` requires the TA fed with it to reproduce the
console's parameters and object lists. 77 of 78 scenes do; `user_clip` is the
timing case above.

- **Cache bypass (ISP/TSP word bit 21) is set by the TA** on a record whose
  bounding box covers exactly one tile, counted before the user clip. The
  manual says the TA sets it for polygons in one tile. In `z_cmp`, full-screen
  quads that the user clip cuts down to one tile do not get it.
- **Offset is dropped without Texture**: the control word's Offset bit reaches
  ISP bit 24 only when Texture is set (`fog_vertex`).
- **Floating colour is stored packed**: each channel is clamped to 0-1, times
  256, rounded down, minus 1. That equals `floor(x * 255)` for every value
  seen (1, 0.5, 0.25, 0.125, and values outside 0-1); see intensity for why it
  is written this way.
- **Intensity colour is stored packed**:
  `(channel(face) * floor(i * 256)) >> 8` per colour channel, with an
  intensity of 1.0 as 256; alpha is the face colour's. All 18 channel values in
  `color_formats` fit only if the face colour 0.2 becomes 50, which
  `floor(x * 255)` does not give. A probe with float vertex colours such as 0.2
  or 0.6 would show whether vertex colours follow the same rule.
- **Modifier volume records** keep the instruction word and store zeros in the
  next two words (KOS leaves a 1 in the first). A triangle wholly outside the
  tile clip is not stored at all, unless it ends the volume (`modvol_*`,
  `cheap_shadow`: triangles at y = 500 on a 480-line screen).
- **Tile coordinates round down**: a triangle with x in [-11, -0.5] is off the
  screen and not stored (`op_many`). The model used to truncate toward zero.

## Wired into the system (`accucast-pvr::system`)

`System` wraps `memmap::Dreamcast` and gives the PVR register block and the TA
FIFO behaviour, so `CacheBus<System>` is a CPU bus that renders:

- 32-bit writes to the TA polygon FIFO (`0x10000000`, from a Store Queue flush
  or direct) are assembled into parameters (8 or 16 words, as the current
  header says) and fed to `Ta`, which writes VRAM at once.
- Writing bit 31 of `TA_LIST_INIT` builds the `TaConfig` from `TA_ISP_BASE`,
  `TA_OL_BASE`, the limits, `TA_NEXT_OPB_INIT`, `TA_GLOB_TILE_CLIP`,
  `TA_ALLOC_CTRL` and `PARAM_BASE`; `TA_ISP_CURRENT` and `TA_NEXT_OPB` read
  back the TA's progress. `SOFTRESET` bit 0 drops the TA.
- An End Of List parameter raises the list's `ISTNRM` bit: opaque 7, opaque modvol 8,
  translucent 9, translucent modvol 10, punch-through 21 (`hil/tests/ta_list_time` on
  the console).
- Writing `STARTRENDER` renders the frame through the Vulkan renderer
  (`render::Renderer`) and raises render-done bits 0-2 when the console would
  (`accucast_pvr::timing`: a per-tile model of the ISP, TSP and memory fitted to
  `hil/tests/pvr_timing` on the console, held to it by `tests/render_time.rs`).
- The TA takes time (`system::TaClock` and `ta::Job`, measured with
  `hil/tests/ta_dma_time` and `hil/tests/ta_clip_time`, below). Parameters are stored
  as the front end takes them; an object's tile entries are written as the binner
  reaches each tile. `TA_OL_BASE`, `TA_GLOB_TILE_CLIP` and `TA_ALLOC_CTRL` count as
  written (`Ta::set_layout`), not only at the list init; `TA_LIST_CONT` reads 0 and does
  nothing more here.
- The YUV converter (`system::Yuv`, `TA_YUV_TEX_*`) takes YUV420 or YUV422 macroblocks
  from its FIFO (`0x10800000` or `0x12800000`), writes them to texture memory as YUV422
  texels and raises `ISTNRM` bit 6 after the last (`hil/tests/yuv_suite` on the console).

## How long the TA takes (`hil/tests/ta_dma_time`, 2026-12-09)

Opaque lists of one header and k strips (quads) of one of three sizes, sent by CH2-DMA
and by store queues, three console runs (`hil/hw/ta_dma_time*.txt`); the TA's time is
read from when `ISTNRM` bit 7 comes up and from how long the DMA or the stores are held.

- A vertex costs about 16 cycles, and each tile its strip is registered in about 4: a
  strip inside one tile 66 a quad, one tile high and the screen wide (20 tiles) 143, the
  whole screen (300 tiles) 1,250. A store queue flush or a DMA line waits for room in
  the FIFO, about 12 lines the TA has not taken: a list of full-screen quads holds the
  CPU (or CH2-DMA) to the TA's pace.
- An End Of List costs about 3.2 cycles a tile of the tile area (`TA_GLOB_TILE_CLIP`)
  and about 100 more: 150-184 cycles for 1x1 tiles, 1,140-1,500 for 20x15, 1,690-2,170
  for 32x15; it varies by steps of about 165 by where in the frame it runs: the
  display's fetches (below, `ta_strip_phase`). The TA writes the end word into every
  tile's list.
- An End Of List with no list opened since the list init still raises the opaque
  list's bit 7.
- One one-tile-high quad's list ends when a one-tile quad's does (by store queue 1,289
  and 1,287 cycles; `ta_list_time` alike, with 32- or 64-byte vertices), but a sprite's
  or a modifier volume triangle's in a row 96 cycles later than in one tile. The model:
  the End Of List's first 100 cycles (`TaClock::END`) go on while the binner finishes a
  strip, not an array object (since 2026-12-13; one-strip lists were up to 13% late,
  full-screen ones 4-8%).

The model (`TaClock` with the binner below) holds the probe's times inside the
console's range or within 5% of its median except where listed in
`crates/accucast-hil/tests/ta_dma_time.rs`. Since 2026-12-13 the probe starts every TA
case as `SPG_STATUS` turns to line 100 (the captures before started wherever the frame
was, and the display's fetches fell where they fell); listed: four and sixteen
one-tile-high quads by CH2-DMA (list end 6-9% late), 64 by store queue (stores 5%
quick), End Of Lists alone (1x1 tiles 184 cycles, the model 149, where
`ta_eol_phase` finds the same End Of List 166 at every line and the model 164; others a
burst more or less than the model). Sprites, modifier volumes, 64-byte vertices, headers alone and the other
lists: `hil/tests/ta_list_time`, below. Not measured: `TA_LIST_INIT` while the TA is
busy.

## Sprites, modifier volumes and the other lists (`hil/tests/ta_list_time`, 2026-12-12)

Each case sends one list by store queue after a list init (all five lists with 16-word
blocks), three times, and times the stores and the list's end bit; three console runs in
`hil/hw/ta_list_time*.txt`. The objects: quads (four-vertex strips) of 32-byte vertices,
of 64-byte vertices (textured two-volume, `v64`; textured float colour, `f64`), of
32-byte two-volume vertices (`v32m`), single triangles, sprites, modifier volume
triangles (each its own volume, or one volume of k), headers alone; one tile, a tile row,
the whole screen, and fixed places (a tile row, half a row, a tile column, 2 x 2 tiles,
every object in the same tiles); the display on and off.

- Each list's End Of List raises its own bit (above); several lists in one stream each
  raise theirs when the TA is past their end, an End Of List costing the same in every
  list. Translucent and punch-through polygons take the opaque ones' time; headers alone
  keep up with the CPU's stores (36 cycles a line) in every list.
- A sprite or a modifier volume triangle registers at 4 cycles a tile as a new entry and
  3.8 merged into the tile's last, with the display on or off: the full screen
  1,250-1,265 cycles. An array entry holds 16 triangles: the object that fills it costs
  2 cycles a tile more and the one that then starts a new entry 3 (`ta::ENTRY_FULL`,
  `ENTRY_NEXT`). 16 full-screen sprites or modifier volume triangles take the console's
  time to their list's end, but its CPU's stores of them end ~420 cycles sooner than
  they did in the model (the 16th's 300 filled entries come after them), and sprites 17-64
  take 40 cycles more each than the first 16; the same costs give full-screen single
  triangles their 4.2 a tile over 64, and fit `ta_small_phase`'s triangles in one tile
  row and sprites and modifier volume triangles in one column. A
  volume's last triangle goes into the whole volume's box at that rate (one volume of 16
  triangles in different rows: 1,500 cycles more than 16 volumes of one).
- A single triangle registers at 2 a tile in a tile that holds no entry yet or whose
  last entry is the object before's (`ta_clip_time`, pvr_suite's `user_clip`), and at 4
  in a tile whose entries are all older. An array object (triangle, sprite, modifier
  volume triangle) whose first tile is such a tile costs 44 cycles more: triangles by
  turns in tile rows 7 and 9 take 147 cycles each, in row 7 alone 105 (the CPU's pace).
- With the display reading the framebuffer, array objects are held by their parameters'
  writes (`ta_small_phase`, `ta_array_hold`, below), and full-screen strips throughout, by
  where in the frame they run (`ta_strip_phase`, below: what looked like some formats
  waiting and others not was where each case fell in the frame). A strip in tiles that
  hold entries, the display off, takes 3.25 a tile past its first 44 (1,060 cycles a
  full-screen quad, with the block links below).
- Linking a tile's next object list block costs the binner 3.5 cycles (`ta::BLOCK_LINK`):
  with 16-word blocks a tile's first block holds 15 entries, so the 16th full-screen quad
  links a block in all 300 tiles. Over 64 quads (4 links a tile, spread evenly) the time
  from the CPU's last store to the list's end was the model's already, but over 16 it was
  about 1,000 cycles more on the console: the links of the last quad come after the
  stores. Without them the model had the stores of 16 full-screen quads 3-5% long (as
  if the front end ran further ahead; a larger lookahead or FIFO moves those times by a
  whole quad's 1,250 cycles at a time, never to the console's).
- The front end takes up to 32 words (four lines) past the object being registered,
  however many objects that is: the CPU's stores of sprites (two lines each) run two
  sprites further ahead of the binner than those of quads, and a full-screen quad of
  64-byte vertices costs about 60 cycles more than one of 32-byte vertices, the part the
  front end could not take ahead.
- The binner also takes about 2 cycles at an object's start for each stored word beyond
  the plain format's (a 3-word header, 4-word vertices: `ta::STORE_WORD`). Over
  full-screen quads of 32-byte vertices (19 words stored), k = 64 with the display on,
  untextured two-volume quads (32-byte vertices, 25 words) take 17 cycles more each,
  textured float-colour quads (64-byte, 27 words) 52, textured two-volume quads (64-byte,
  41 words) 93: the size of the CPU's vertices alone does not order them (untextured
  two-volume quads send what plain quads do). The lookahead's ~60 and 2 a word fit
  the 64-byte ones to 1.5%; 3 a word would fit k = 64 exactly but makes the stores of
  k = 16 longer than the console's (those are already long, below). Until 2026-12-13 the
  model had the lookahead only, and 64-byte two-volume quads were 5-7% quick.

The model (`ta::Ta::fe_room`, the job rates, `ARRAY_MOVE`, the display's bursts) holds
the probe's 335 times to the console's range (one End Of List step, 192 cycles, either
side for list ends) or 5% of its median, except 13 listed in
`crates/accucast-hil/tests/ta_list_time.rs`. Since 2026-12-13 every case starts as
`SPG_STATUS` turns to line 100; the earlier captures started wherever the frame was, so
a display-on case could fall in the blanking (single triangles in tile row 7: the same
time display on and off then, 9% more on line 100 now). Listed: the list ends of sprites
and modifier volume triangles each in a new tile row (9), and 64 sprites so, their
stores (5% slow, the list end right); one volume of 64 triangles each in a new row, its
stores (2).

## The display's fetches (`hil/tests/ta_strip_phase`, 2026-12-13)

`ta_list_time`'s full-screen strips with the display on took 17% longer in some
repeats than in others, the same ones in every run: its program starts after a vertical
blank, so each case falls at the same place in the frame every run. `ta_strip_phase`
starts full-screen quads (32- and 64-byte vertices, k = 1, 16, 64), one-tile-high quads,
single triangles, sprites and modifier volume triangles at every 6th line of the frame,
twice a run, three console runs (`hil/hw/ta_strip_phase*.txt`):

- Started in VGA's vertical blanking (lines 0-36 and 522-524) a strip takes its
  display-off time; started on the picture's lines (`VO_STARTY` 40 on, `FB_R_SIZE`'s
  480) 16% longer, every vertex format alike (about 880 cycles a line). Every ~58 lines
  a few lines are slowed less (one quad: 1 hold instead of 2).
- Single triangles, sprites and modifier volume triangles over the whole screen are
  hardly slowed (k = 16: not at all; their End Of List by about 150 cycles).
- An empty list's End Of List (20 x 15 tiles) sent every 40 cycles across two lines
  from line 100 takes 1,142, about 1,300 or about 1,480 cycles: held by none, one or two
  bursts, each about 165 cycles (ending gradually where it starts inside one). With 1x1
  tiles 180 cycles everywhere on the picture's lines.
- Uncached CPU reads of texture memory, one after another for 64 lines from line 100,
  are held 70-120 cycles now and then: on a grid of 843.36 cycles (7.52 a VGA line, not
  locked to the line but the same from field to field), only between about 1,150 and
  5,900 cycles into a line, none in the blanking; about half the grid's places hold a
  CPU read (by bank?).

The model (`ta::BURST_*`, `system::update_reads`): the display fetches the framebuffer
in bursts on that grid, from a place fixed in each field (`BURST_PHASE` at line 0),
kept between `BURST_FROM` (1,150) and `BURST_TO` (5,800) cycles of each picture line;
each holds the TA's writes to video memory 165 cycles (the rest of it for work that
starts inside one): the strips' write queue (below) and an End Of List's write-out
of its tiles (`TaClock::END_TILE_20`, 3.2 a tile; its first 100 cycles not). Single
triangles, sprites and modifier volume triangles are held by the writes of their
parameters (`ta_array_hold`, below), not their tiles. Other modes scale
the grid by their line's length (measured on VGA only). The phase and the window's
ends are fitted over the four TA probes; CPU reads of texture memory are not held
(texture DMA is slowed too: a 4 KB CH2-DMA, 1,452-1,620 cycles unpinned, 1,414 every
time from line 100's start). `crates/accucast-hil/tests/ta_strip_phase.rs` holds the
line sweep to the console's range or 5% at each start line (or the range two steps
either side: the ~58-line pattern is the grid's, but not to the line), with one listed
case (one full-screen quad, one burst more at a few lines).

Open: what the grid is (843 cycles is 114 pixel clocks; 1,280 bytes a line over 7.52
bursts is 170 bytes).

## The End Of List across the frame (`hil/tests/ta_eol_phase`, 2026-12-13)

`ta_dma_time` found an empty list's End Of List with 1x1 tiles by CH2-DMA 184 cycles from
line 100, against about 150 where its earlier captures fell, and took it for a cost of
the picture's lines. `ta_eol_phase` starts an empty list (the End Of List alone, or after
an opaque header; by CH2-DMA or store queue; 1x1 or 20x15 tiles) at every 3rd line of the
frame, twice a run, three console runs (`hil/hw/ta_eol_phase*.txt`, which agree to the
cycle), and with the display off for two:

- With 1x1 tiles the End Of List takes the same time at every line, in the blanking or
  not, the display on or off: by CH2-DMA 166 cycles from the DMA's start (its end 84),
  174 after a header (92); by store queue 131 from the first store (the stores 41), 165
  after a header (75). There is no cost of the picture's lines: `ta_dma_time`'s 184 is
  something of that probe's before it (the model has 149 there, 164 here).
- After a store queue's line the End Of List ends ~35 cycles sooner than after a DMA's
  (the DMA's line reaches the TA near the DMA's end?); in the model ~8 later. With the
  probe's polls ~33 cycles apart, the model's store-queue cases are one poll late; a
  shorter `TaClock::END` (60-80) with CH2-DMA lines reaching the TA 20-45 cycles later
  puts them right but moves `ta_dma_time`'s short DMAs and strips the wrong way, so the
  model is as it was.
- With 20x15 tiles the End Of List is 1,091-1,162 cycles by path, with two values ~33
  apart from line to line and run to run, and a burst of the display holds it (+150)
  only where it runs past ~1,150 cycles into a line (from a line's start: by DMA at 14%
  of the picture's lines, by store queue 3-20%).

`crates/accucast-hil/tests/ta_eol_phase.rs` holds the sweep to the console's range or 5%
at each line (or two steps either side), a case allowed 8 lines of 175; listed: the
store queue's End Of Lists (1x1 one poll late; 20x15 at the upper of the two values),
and a two-line DMA's end (92 on the console, 84 here).

## The strips' write queue (2026-12-13)

A model in which the display's bursts held the binner's strip work (its start, each
tile, its end) had 64 one-tile-high quads in one tile row 8% slow with the display on
(`ta_list_time`, row 7: the console's 1% slower than with it off, 9,030 cycles of
stores against 8,928) and the same quads by CH2-DMA 6%; and in `ta_clip_time` it held
13 cases (one full-screen quad, a burst near its end) that the console does not: there
a quad's tiles are registered by `d` as with the display off (598 of 600 at `d` = 860
either way). Yet runs of full-screen quads lose the bursts' whole time (16 quads: 13
bursts, 2,140 cycles of stores, `ta_strip_phase`), and one-tile-high quads each in a new
row are held by them.

The model (`ta::WRITE_QUEUE`): the binner registers a strip's tiles at its display-off
rates (2 cycles for the first 44, then 3.15, or 3.25 in a tile that holds entries) and
hands each entry to a queue of 56 that writes it to video memory at 3.15 or 3.25; the
strip's parameters go to the queue too (56 cycles at its end, 2 a stored word beyond
the plain format's at its start). The bursts hold the queue's writes, not the binner,
which waits only when the queue is full; an End Of List writes its tiles once the queue is
done.
A burst in one quad fills the queue's slack and is paid at the list's end; full-screen
quads keep the queue busy, so a run of them fills it and pays every burst; one-row quads
leave it idle half the time and it catches up. The queue's 56 entries fit best of 48,
56, 64, 96 and 128 (48 at first; with the End Of List change below it left one burst
near a quad's end in `ta_clip_time` a little held); the parameters' 56 cycles of 50-65. Over the five TA probes: `ta_list_time` (row 7 now right), `ta_dma_time` (the
k = 64 row pair now right; four-quad rows by store queue, at the console range's edge
before, now 13% long), `ta_strip_phase` (one-row quads now right), `ta_clip_time` (all
13 now right), `ta_small_phase` (unchanged). The squared error over the strip cases fell
from 1,033 to 873 (`ta_list_time`) and from 1,116 to 945 (`ta_dma_time`).

A list of one to sixteen one-tile-high quads then still ended 5-16% late: on the console
one such quad's list ends when a one-tile quad's does, ~100 cycles before the model's.
With the End Of List's start going on while the binner finishes a strip (above, `ta_dma_time`)
those by store queue are right, and the strip cases' squared error fell again, to 265
(`ta_list_time`) and 556 (`ta_dma_time`); four and sixteen by CH2-DMA are still 6-9%
late.

## Small objects and the display's fetches (`hil/tests/ta_small_phase`, 2026-12-13)

`ta_list_time`, from line 100, found 64 small single triangles, sprites and modifier
volume triangles in tiles that hold entries 5-15% slower than with the display off, but
full-screen ones not. `ta_small_phase` starts them at every 6th line of the frame
(`ta_list_time`'s shapes; 64 objects each, twice a run, three console runs,
`hil/hw/ta_small_phase*.txt`), and 16 of two of them within two lines from line 100 by
40 cycles:

- In the blanking each takes its display-off time. On the picture's lines: triangles by
  turns in tile rows 7 and 9 14% longer, sprites each in a new row 12%, sprites in one
  tile column 13%, modifier volume triangles in a column 11%, each in a new row 10%;
  sprites in tile row 7 8%, triangles there 6%, modifier volumes 5%; sprites in half a
  row 8%; triangles in a column or half a row, and anything in 2 x 2 tiles, not at all
  (the CPU's pace); full-screen ones under 1% (k = 16 not at all).
- Per object that is 5-10 cycles where each is in the same tiles as the one before, and
  13-19 where each moves to another row (`ARRAY_MOVE`): a burst running when the
  binner's turn comes to an object (every 843 cycles, 165 long, 73% of a line: about 12
  cycles on average), and bursts that come during the move, but not those that come
  while it registers the tiles (a full-screen object's 1,200 cycles of tiles take one or
  two bursts, and are not held by them).
- Within the line the times follow where the bursts fall, as the model's do (16
  triangles by turns in two rows: 1,900 cycles at the end of a line, up to 2,250 in it).

The model until 2026-12-13 had an array object wait out a burst running at its start,
which left the objects that leave the binner a little time over each wrong by about
half (sprites in half a row 8% against the model's 0.4%; modifier volumes in one row 5%
against 11%): what holds them is the writing of their parameters (`ta_array_hold`,
below). `crates/accucast-hil/tests/ta_small_phase.rs` holds the sweep to the console's
range or 5% at each line (or two steps either side), a case allowed 4 lines of 88;
listed: the list ends of volumes each in a new row (`ta_list_time`'s). The
`SLOW_DISPLAY` compromise (4 cycles a sprite or modifier volume triangle while the
display reads) is gone, and the display's read window with it.

## Array objects' parameters (`hil/tests/ta_array_hold`, 2026-12-13)

To find what held small objects, `ta_array_hold` sends 64 single triangles, sprites,
textured sprites or modifier volume triangles (one volume) each in the same n tiles: n =
1, 2, 4, 6, 8, 11, 14, 17, 20 along tile row 7, or 4, 8, 15 down tile column 3; started
at every 12th line of the frame (twice) with the display on, and at four lines with it
off (three console runs, `hil/hw/ta_array_hold*.txt`). On the picture's lines, against
the display off:

- While the binner keeps up with the CPU (n up to 8; single triangles to 14), how much
  longer a list takes goes by what each object stores, not by n: to the list's end
  single triangles (15 words stored) about 90 cycles, modifier volume triangles (12)
  240, sprites (19) 410, textured sprites (23) 710, and the CPU's stores of the
  textured ones 300 (the rest's not at all). The same 64-byte sprite takes 300 cycles
  more of the CPU's time with texture coordinates in it: the display holds the TA's
  writes of each object's parameters, which back up into the FIFO.
- Where the binner does not keep up, the bigger the objects the less they are held:
  sprites of 14, 17 and 20 tiles 695, 658 and 514 cycles, modifier volume triangles 512,
  456 and 339 (the model that waited out a burst at each start: 537, 698, 762 and 533,
  687, 765). The binner has its own tiles to go on with while the display holds the
  writes; it waits only where an object's turn comes before the parameters before it
  are written.
- The display off, objects one tile wide down 15 rows take about a cycle more each than
  the rate a tile gives (`ta::ARRAY_ROW`), and their lists end 100-150 cycles later than
  those of objects in a row (8 rows; 4 rows not), the display on or off: unmodelled.

The model (`ta::PARAM_WRITE`, `PARAM_WORD`): an array object's parameters go into the
write queue (the strips', `WRITE_QUEUE`, which the display's bursts hold) at 20 cycles
and 2 a stored word, and the binner starts an object once the queue has written what came
before; nothing holds its tiles. A strip's parameters cost the queue about as much (a
quad's 19 words: 58 cycles by this, `STRIP_WRITE` 56 as fitted). Before it, the probe's
deltas were 154 cycles RMS from the console's; now 66. It fixed `ta_small_phase`'s sprites
in half a row and modifier volumes in one row, and `ta_list_time`'s modifier volumes in
one row. Full-screen objects are now held not at all where the console holds them
about 7 cycles each (0.6%). `crates/accucast-hil/tests/ta_array_hold.rs` holds the line
sweep as `ta_small_phase.rs` does (4 lines of 44 allowed); listed: textured sprites down
15 rows, their list end (the column cost above).

Also found by it: `Spg::field_starts` left out the field the display's bursts were
being worked out from when a register write (here `FB_R_CTRL`, turning the display back
on) had put the SPG's epoch inside that field, so for some 20 lists after the display
came back on the TA saw no bursts at all.

## A game's input replayed (`hil/tests/ta_game_replay`, 2026-12-13)

The probes send made-up objects. To see how near the model is on a game's, the emulator
records the TA's input of a list init and what follows it (`ACCUCAST_TA_RECORD=DIR:N,...`,
`system::TaRecord`: each line with the cycle it was sent and the cycle the TA took it, by
the CPU or by CH2-DMA, the TA's register writes, the registers at the list init and its
SPG line), `hil/tools/ta_game_replay_pack.py` packs it and `hil/tests/ta_game_replay`
sends it on the console and on the emulator alike (`hil/tools/ta_game_replay.sh` builds
and runs it, three runs a recording), from the game's line and cycle into it:

- At the game's pace (`TR`): each run of lines the game's CPU sent less than 64 cycles
  apart goes by CH2-DMA when the game sent it, later by as much as the TA here took the
  last line later than the game's TA did; the game's own CH2-DMAs so too. The CPU cannot
  replay the lines with stores: reading them from RAM costs it about 88 cycles a line,
  where the game makes them in its registers 8-80 cycles apart.
- As fast as the TA takes it (`TB`): all the lines by CH2-DMAs of 512 lines one after
  another: the TA's own pace on the game's objects.

Dead or Alive 2 (USA), seven frames of its title and attract demo (`--clock 1795737600`
with `hil/inputs/doa2_start.input`: list inits 1585, 2765, 3245, 3485, 3965, 4445, 5177).
88% of its lines come by the CPU's store queues, the rest in three CH2-DMAs late in the
frame; it writes the next frame's TA registers just before the next list init. A frame
sends 9,000-36,000 lines over 3.3M cycles (6.6M at 30 frames a second), the TA mostly
waiting for them:

- At the game's pace the emulator is within 0.1-1.7% of the console to each list's end
  and to the last DMA's end, display on or off; the small DMAs' own times summed 2.2-2.5%
  quick in three frames (listed). The console raises `ISTERR` bit 3 there as the model
  does (the game's `TA_OL_LIMIT` write for the next frame, near `TA_NEXT_OPB`).
- As fast as the TA takes it the model is far off: whole frames -10% (the title) to +29%,
  the display on or off alike. The fights' characters, strips of about 7 textured
  float-colour 64-byte vertices, take the model about 40% longer than the console (15
  cycles a line on the console, 21.5 here); the arenas' and the title's short strips (4-5
  vertices) of textured packed-colour 32-byte vertices about 10-20% less. Listed in
  `crates/accucast-hil/tests/ta_game_replay.rs`.

What each part costs (`TC`, 2026-12-14): the lines by CH2-DMAs of 64, the display off,
each DMA's end timed, twice a run; `hil/tools/ta_game_replay_chunks.py` counts what each 64
lines hold (by a parameter's last line) and fits each side's cycles a chunk to the counts by
least squares (2,846 chunks; the console's fit leaves 161 cycles a chunk RMS, its own
repeats differing by a median 154). Cycles each, the TA the bottleneck:

| | console | model | |
|---|---|---|---|
| a textured packed-colour 32-byte vertex | 23.8 | 14.4 | 9 too few |
| a textured float-colour 64-byte vertex | 31.2 | 32.4 | |
| a polygon header | 9.3 | 28.1 | 19 too many |
| a strip | -20.4 | 9.8 | 30 too many |
| a six-triangle part past a strip's first | 3.6 | 71.3 | 68 too many |
| a tile of a part's box | 5.7 | 3.0 | 3 too few |
| a strip of one triangle | 9.1 | -5.4 | 14 too few |

So the model's front end is fast on textured 32-byte vertices (its 16 a line was measured
on untextured ones only: `ta_dma_time`, `ta_clip_time`), its costs at a header, a strip and
each part of a long strip are ones the console does not pay, and the binner's tiles cost
the console more. These are a pipeline's marginal costs, not each stage's own: a probe that
sweeps them one at a time (vertex format, strip length, tiles a triangle) is to tell them
apart before the model changes.

Frame 2765 at the game's pace (two video frames long, 10,900 small DMAs) showed the
emulator's own timing moving with the probe's layout in memory: 9.36M, 9.81M and 9.95M
cycles to the end over three builds of the same probe, the console 9.44M each time. That
is the CPU's or the bus's timing (the CPU reading the event table from RAM while the DMAs
read the lines), not the TA's; listed for that frame, not looked into yet.

(2026-12-14: strips' records through the write queue and the front end's vertex costs by
format, `ta_strip_cost` below, bring the fights as fast as the TA takes them to within 3%,
the title to -13%; then the tile entries' SDRAM rows, `ta_box_cost` and `ta_ol_addr`
below, all seven to within 2.2%.)

So in the game itself the TA's model costs about 1-2% of the list ends' times, because
the game feeds the TA slower than either TA takes it; where a game feeds it faster, the
model's pace on real strips is what matters, and it is 10-40% off by vertex format and
strip length. The recordings come from the disc: they, the ELFs and the console's
records stay in `hil/out/ta_game_replay` and the test is skipped without them.

## What a strip costs (`hil/tests/ta_strip_cost`, 2026-12-14)

The game replay's chunk fit pointed at strips' costs; `ta_strip_cost` takes them apart.
Strips of 3-16 vertices (untextured and textured 32-byte, textured float-colour 64-byte),
each over a box of 1, 2 or 4 tiles (and 8-64 with Strip_Len 6), a header before each or one
for all, the headers' Strip_Len 2 (KOS's), 6, 4 and 1, as many as make 1,500 lines, sent by
one CH2-DMA with the display off and timed to the list's end; three console runs
(`hil/hw/ta_strip_cost*.txt`):

- A strip costs the console the writes of its parts' stored records, about 20 cycles and 2
  a stored word each: with Strip_Len 2 an untextured 32-byte part of two triangles 58
  cycles (3 + 4 x 4 words), a textured one 74, a 64-byte one 81; a strip of 16 untextured
  vertices, seven parts, 412. The tiles of a part's box (1, 2 or 4) cost it about 3 each.
  So where a strip's part ends shows: an odd vertex count (a part of one triangle) costs
  about 8 less than the next even one.
- With Strip_Len 4 and 6 the console pays at each part's end more than its record: a strip
  of 8 untextured vertices (one part of six triangles) 112 cycles, of 10 (two parts) 194,
  of 12 197 (the front end runs only a few vertices past the part being written).
- The front end takes a polygon's untextured 32-byte vertex in 16 cycles (as before), a
  textured one in about 20 and a 64-byte one in about 24, not 32: a strip of four 64-byte
  vertices takes 98 cycles in all.
- Boxes of 16 tiles cost the console about 5.6 a tile; of 36 and 64 (where the probe's
  boxes overlap so much that the middle tiles' blocks overflow) much more: not used.

The model (`ta::PARAM_WRITE`, `system::TaClock::VERTEX_TEX`, `VERTEX_64`): a strip's part
gives its record to the write queue as an array object does (20 and 2 a word, held by the
display's bursts), the binner going on at once (22 cycles in, as before); the 65 cycles
at a part's end only for parts over 4 tiles (`ta::STRIP_END_TILES`: runs of one-tile-high
and full-screen quads still pay them); the strip's own write (56) and the 2 a stored word
past the plain format are gone. Over the probe the model was 46% off (RMS, cases' list
ends), now 11%; on average over each vertex format and Strip_Len within 4.4% but for
Strip_Len 1 (single triangles, 15-17% slow), which
`crates/accucast-hil/tests/ta_strip_cost.rs` holds; single cases still miss by up to 20%
(the front end's lead over the part being written, above, unmodelled). Over Dead or Alive
2's frames as fast as the TA takes them the fights went from -10..+29% to -3.1..+0.3%, the
title to -12.7%; the other TA probes hold, `ta_dma_time` and `ta_strip_phase` each with
a known miss now right (three), `ta_clip_time` with two display-on cases newly listed
(their start lines moved with the model's pace).

## Where the tile entries go (`hil/tests/ta_box_cost`, `ta_ol_addr`, 2026-12-14)

Crazy Taxi's and Jet Grind Radio's frames, replayed as Dead or Alive 2's were (four and
three recordings, `hil/out/ta_game_replay_ct`, `_jgr`), were 5-12% quick in the model as
fast as the TA takes them, the display off, and 4-7% slower in the model with the display
on where the console's time does not change. Two probes found why.

**The display's bursts hold the TA only in its own chip pair.** The games' lists are at
0x400000 while the framebuffer shown is at 0x200000; Dead or Alive 2's lists are at 0, and
its frames lose 6-8% to the display showing the framebuffer at 0x17A000 and nothing
showing 0x57A000's. Video memory is two pairs of SDRAM chips (4 MB each on the 32-bit
path); the display's fetches hold writes to the pair the framebuffer is in.
`system::update_reads` takes the display as off for the TA otherwise.

**A tile entry's write costs by its SDRAM row** (`ta::OL_ROW`). `ta_box_cost`: strips of
four untextured vertices over boxes of 1 to 300 tiles, every strip in the same tiles or
each a tile on from the last (along the row and down, along the row, down), each case at
two counts so that the difference is the strips between; three console runs, 456 records
each. Strips in the same tiles cost 57 + about 3 a tile (60, 62, 68, 83, 107 for 1, 2, 4,
8, 16 tiles; 289 for 64; 1,103 for 300); each a tile on from the last, up to twice that
(8 x 8: 507; 4 x 8: 322 against 182), and less so along the row than down a tile row for
small boxes. A quad filling the box and a zigzag (each triangle's box two thirds of it)
cost the same. `ta_ol_addr` sets the registers itself: the parameters and the object
lists in nine places, blocks of 8, 16 and 32 words, strips of 1, 2 or 4 tiles in the same
tiles, along a row or by turns in 2-15 tile rows, never linking a block; 1,350 records a
run:

- With the object lists in another 2 MB of video memory than the parameters (lists at
  2 MB or 4 MB, or the parameters at 2 MB), every case costs 57 cycles a strip: the
  entries' writes cost nothing, whatever the tiles.
- In the same 2 MB (a pair's bank; KallistiOS with a 512 KB vertex buffer, and Sega's
  library: the three games have parameters and lists within 1.4 MB) a strip in the same
  tiles costs 57 + 2.8 a tile, and strips by turns in n tile rows 0.6 an entry more for
  each row beyond the first (n = 15: 11.4 an entry), the same for rows next to each other
  and 14 apart, up to 18 a strip more. With 8-word blocks, where two tile rows share
  1 KB, as many tile rows cost what half of them do with 16-word blocks.

So, in the parameters' bank, the entries are written in batches of about 30 between the
parameters' records: 2 cycles an entry and 18 for each SDRAM row (1 KB) the batch has
entries in. Blocks linked later lie in the order their tiles filled, which is why strips
that move cost more: a box moving along the row links a column at a time, and then each
tile of a tile row is in a SDRAM row of its own. A Python model of just this (57 a strip,
2 an entry, 18 a row a batch, with the blocks' real addresses) is within 1.5% RMS of both
probes' 477 strip cases, the worst 8%.

**The model.** A strip's tile entries (and a block's link) cost `OL_ENTRY` and `OL_ROW` by
their addresses; in another bank than the parameters they are written beside them. A
strip's parts are stored and registered as they fill, not at the strip's end, and the
front end waits with a part that waits for the write queue (`Ta::fe_room`), so a strip
costs its records' and entries' writes one after the other wherever those take longer
than its vertices: that is what made `ta_strip_cost`'s strips with Strip_Len 2 cost 58
cycles a further part and those with Strip_Len 6 stall at each part's end. With it the
flat 3.15 a tile, the 65 cycles at a part's end and the front end's 16 a vertex (which
had the entries' writes in it) are gone: the front end takes an untextured polygon vertex
in 14, a textured one in 20 (18 on the probe; 20 fits the games), a 64-byte one in 25; a
part's record costs 18 + 2 a word.

| | before | now |
|---|---|---|
| `ta_box_cost`, strips (152 cases, RMS; worst) | 19.9%; -50% | 4.1%; +11% |
| `ta_ol_addr` (401 cases of 100 strips or more) | 11.7%; +26% | 1.8%; -5% |
| `ta_strip_cost` (312 cases) | 10.7%; +33% | 6.4%; +20% |
| Dead or Alive 2, 7 frames as fast as the TA takes them | -13% to +0.3% | -2.2% to -0.3% |
| Crazy Taxi, 3 frames in the game; the title | -6% to -12%; -10% | -4.2% to -5.1%; -11% |
| Jet Grind Radio, 3 frames | -4.5% to -8% | -2.8% to -6.3% |

(Games: display off; display on is now the same wherever the console's is.) At the games'
own pace, where the CPU sets it, Crazy Taxi's and Jet Grind Radio's frames are within
0.2% and Dead or Alive 2's within 1.4%, but for frame 2765's known 5%.

Open: single triangles, sprites and modifier volume triangles are array objects and keep
their flat costs (`ta_box_cost`'s triangles each elsewhere: 13% RMS, +40% in one tile;
Jet Grind Radio's 7,000 modifier volume triangles a frame are most of its miss); Crazy
Taxi's long strips of intensity-colour vertices are still 4-5% quick; 64 one-tile-high
quads with the display on take the CPU 5% longer than on the console (the model's writes
leave the bursts less room); what the batches of 30 are.

## The binner (`hil/tests/ta_clip_time`, 2026-12-09)

The TA registers an object in its tiles one after another, row-major, while its front
end goes on with the parameters after it: a user clip parameter or a header that
changes the clip mode, taken meanwhile, applies to the tiles not yet registered. That
is pvr_suite's `user_clip`. The probe sends by store queue a user clip, a header and one
full-screen polygon, waits `d` cycles (0-1,600, every 20) and sends the change (a header
with clip outside a full-screen rectangle, a user clip that makes it so, or the scene's
own inside rectangle); then it reads which tiles the polygon is in. Three console runs
(`hil/hw/ta_clip_time*.txt`):

- A triangle (a triangle-array entry) is registered in one tile every 2 cycles, the same
  in every run; the tile the change reaches is `14 + (g - 3) / 2`, `g` the cycles from
  the polygon's last `PREF` to the change's first store. A narrow triangle (box 10 tiles
  wide) the same: no cost per row. A triangle merged into the tile's previous array
  entry takes 4 a tile.
- A strip of two or six triangles takes 2 a tile for its first ~44 tiles, then 3.15 on
  average: it pauses now and then (about every 50 cycles, in time, not by tile).
- With the display reading the framebuffer, strips also wait for its fetches, by 0-150
  tiles' worth from run to run in the first captures (by where in the frame each
  started; `ta_strip_phase`); triangles do not. With `FB_R_CTRL` bit 0 clear the strip
  times repeat to a tile.
- The front end waits for the binner only to hand it the next object: the quad's two
  triangles sent as two strips, with the change after the second, leave the first
  triangle whole and the second clipped from its first tile until the change comes
  after the first is done.

The model (`ta::Job`): the front end hands an object to the binner when its last vertex
is in; the binner starts it 22 cycles later (or 22 after the one before), registers a
tile at the rates above, and a clip change taken by the front end applies from the next
tile. The front end goes on while the binner works within the limits `ta_list_time`
found (below): 32 words past the object being registered, and a control parameter (a
header, a user clip) only once no finished object waits for the binner, which is what
`two` shows. A strip's tiles go to video memory through a write queue that the
display's fetch bursts hold (below), and a strip of more than one tile costs 65 more at
its end (runs of one-tile-high quads); the FIFO that the front end's taking of the next
object's vertices leaves is 8 lines. Held by `crates/accucast-hil/tests/ta_clip_time.rs`:
all triangle cases to the console's range or 5%, strips with the display off within 20
registrations or 8%, with it on within the console's range widened by 20. Since
2026-12-13 every case starts as `SPG_STATUS` turns to a new line from 101 to 400. The
13 cases where a model that held the binner itself by the bursts registered 5-15% fewer
tiles than the console by `d` (a burst near the quad's end) are right with the write
queue; none is listed. Without times (`Ta::feed`, the replay
tests) every object is registered at once, as before.

`user_clip` itself: the console's three runs of the scene (its records' tiles, `DK`
lines) vary by 44 tiles for the full-screen quad (146-190) and 7 for the triangle after
it (179-186); the fixture's are 183 and 185. The probe's scene on the emulator gives 174
and 177. pvr_suite's own run (where the scene's code is cold) gives 163 and 205, and
its frame differs from the fixture's in 34,589 pixels (11%, all at the tiles around
the two clip changes) against 148,490 with the binning at once: in that run the
quad's binning, at the display-on average, still runs when the triangle is complete, so
the triangle waits for it and the next clip change reaches it at its 15th tile instead
of its 111th, and the CPU sends the first change about 60 cycles sooner than the
console did.

`crates/accucast-hil/tests/system_e2e.rs` checks it on 16 fixtures the renderer
reproduces exactly: the registers are written one by one, the stream goes out
through Store Queue 0 with `PREF`, the TA's parameter buffer and object lists
equal the hardware's, the render-done interrupt arrives at the right Holly
level, and the frame equals the hardware's. A second test runs SH-4 machine
code (`hil/player/player.S`, 108 bytes, built by `hil/player/build.sh`) on the
interpreter: it loops over a register table in RAM, copies the stream into
Store Queue 0 and flushes it with `PREF`, writes `STARTRENDER` and polls
`ISTNRM`. `tri_textured` takes 7,325 SH-4 instructions, `tile_stress` 97,100.
That stream is rebuilt from the hardware's output; the real streams in the
fixtures (above) are what check the input parsing.

## Object list overflow

`pvr_suite`'s `opb_overflow` and `opb_overflow_slow` (2026-12-02) give the TA 8-word
blocks and one spare block per tile (KallistiOS's `opb_overflow_count` 1:
`TA_OL_LIMIT = TA_NEXT_OPB_INIT + 300 * 32`), then send 20 opaque quads, each
nearer than the last: 7 over the screen, 7 over the left half, 6 over the screen.
On the console:

- The left-half quads end at x = 320 and still take tile column 10 (the bounding
  box's edge counts), so they use 165 spare blocks and leave 135.
- Quad 14 needs a block in all 300 tiles. Blocks go in row-major tile order
  until none is left; the next tile still gets its link, to `TA_NEXT_OPB`,
  which stays at the limit (read mid-list: `0x212C0` = `0x84B00` / 4, the
  limit; `0x20E88` before quad 14). Its entries from then on are dropped, in
  every later quad. Tiles with room keep theirs.
- The list's end word for such a tile goes to its cursor, the limit address:
  `0x84B00` holds `F0000000`, and the words after it nothing.
- `TA_ISP_CURRENT` goes on counting: the parameters are stored whether or not
  any tile takes them (20 strips × 76 bytes).
- `ISTERR` bit 3 (KallistiOS's `ASIC_EVT_PVR_OPB_OUTOFMEM`) is raised once per
  frame, also when the failing quads are sent half a millisecond apart
  (`opb_overflow_slow`), so it is not one event per failure.

The manual (section 3.7.3.4.3) says the same of the lists: the End of List at
the limit address, and every tile that could not get a block linked to it.

The model does the same (`Ta::push_entry`); the replay tests reproduce both
fixtures word for word. Not measured: a limit off a block boundary (the model
takes "no block left" as "the block would end past the limit").

### `ISTERR` bit 3 is a comparison, not the failure

`bruces_balls` from sh4zam (74,400 triangles, 32-word blocks, 6 spare blocks
per tile) raised bit 3 on the console in 300 of 600 frames, every other one,
yet read before each End Of List `TA_NEXT_OPB` never came near the limit (164
to 168 KB of the 230 KB spare used). The events came 0.8 ms into a frame, with
the TA just set up on KallistiOS's buffer A. `hil/tests/ta_limits` (interrupts
off, `ISTERR` read after each step) settles it:

- With no list being sent, writing `TA_OL_LIMIT` close to `TA_NEXT_OPB` raises
  bit 3: when the limit is below `TA_NEXT_OPB` + the block + 32 bytes. At a
  list init the same with `TA_NEXT_OPB_INIT`: with 8-word opaque blocks it
  fires for the limit at init + 0 to 60 and not at + 64; 16 words, + 68 and
  not + 96; 32 words, + 132 and not + 160. The opaque list's block size counts
  (`TA_ALLOC_CTRL` 0x300, 0x30001 behave as 8 words; 0x10003 as 32).
- Once per list init: cleared and with the limit raised and lowered again, it
  does not fire again until the next `TA_LIST_INIT`.
- A limit write shows in `ISTERR` only some time after: not on the next read,
  but within 100 µs, and by the read after the following write.
- `TA_ISP_LIMIT` below `TA_ISP_CURRENT` raises nothing (bit 2 is not a
  standing comparison).

So in `bruces_balls`, KallistiOS switching from buffer B (`0x700000`) to A
(`0x300000`) writes A's limit while B's pointer is still the TA's: below it,
bit 3. From A to B the limit rises: nothing. In `opb_overflow` the comparison
fires one block before the failure, and only once. The model compares at the
list init, at limit writes and as `TA_NEXT_OPB` moves, at once.

## Object List Set (looked into 2026-12-15, modelled since)

Control parameter type 2 (manual §3.7.4.1, §3.7.5.1): word 1 an object pointer, words
4-7 a tile box (X 0-39 in bits 5-0, Y 0-14 in bits 3-0). The TA stores the pointer in
the object list of every tile in the box and stores no parameters: the CPU has written
them itself (polygons unchanged since the last frame, or ones the TA cannot make, such
as a Gouraud-shaded quad). It may come only after `TA_LIST_INIT` or an End Of List, and
its list type opens a list as a global parameter's does (the manual's cases (c) and (d)).

`Ta::param` drops it (counted in `Ta::ignored`) and does not open its list either. Left
at the bottom of the TA's missing features: no program we run sends one. Crazy Taxi,
Dead or Alive 2, Jet Grind Radio and Sonic Adventure for 90 console seconds each (2,781
to 5,070 frames) sent no type 2, 3 or 6 parameter; KallistiOS only names it
(`PVR_HDR_OBJECT_LIST_SET`), SH4DER-PVR does not use it, and Flycast ignores it with a
note naming one NAOMI game (Virtual On Oratorio Tangram).

The renderer (`objlist.rs`) already reads every entry form from VRAM, so only the TA's
side is missing: a binner job that writes the word into each tile of the box. A console
probe (as `ta_ol_addr`, `ta_limits`) would need to settle:

- whether the word is stored as it is, or merged into the tile's last triangle-array
  entry as the TA's own arrays are; and a link or end word (`0xE…`, `0xF…`) given as
  the pointer;
- whether it opens its list, and that list's End Of List raises its `ISTNRM` bit;
- clipping by `TA_GLOB_TILE_CLIP` and the user clip, X past 39, a box with its
  minimum past its maximum;
- a strip left open before it; running out of object list memory; the binner's time
  per tile;
- for the renderer: how the console shades a CPU-made Gouraud quad array, which the
  TA (flat sprites only) never makes.

The console's answers to the TA questions are in "The less used inputs on the console"
below.

## Two volumes with intensity colour (looked into 2026-12-15, modelled since)

Modelled as "The less used inputs on the console" below has it; what follows is what
was known before.

Packed colour with two volumes (vertex types 9, 11, 12) is modelled and matches the
console's parameter buffers word for word (the `modvol_*` fixtures). With intensity
colour (types 10, 13, 14) `store_vertex` stores each intensity's float as it is: the
header's two face colours are read (`Header::face`) but not applied. Floating colour
with two volumes has no vertex format in the manual (MAME takes it as invalid).

Left at the bottom with Object List Set: no game we run sends a two-volume polygon of
any colour type (Crazy Taxi, Dead or Alive 2, Jet Grind Radio, Sonic Adventure, 90
console seconds each with a throwaway counter, which did fire on the fixtures' packed
two-volume headers), and no `pvr_suite` scene or SH4DER-PVR program uses it.

A `pvr_suite` scene would settle it: two-volume intensity polygons (types 10, 13, 14,
mode 1 and mode 2) under a modifier volume, and one with floating colour. Open: how the
offset colour is made (the manual: "the Face Color is used in both the Base Color and
the Offset Color"), and what floating colour with two volumes stores. Both answered in "The less used
inputs on the console" below.

## The less used inputs on the console (`hil/tests/ta_features`, 2026-12-15)

`ta_features` sets the TA's registers itself (4 x 2 tiles), sends each case's parameters
by CH2-DMA and prints the registers, the end-of-list bits, `ISTERR` and every word of
the object lists and parameters that differs from a fill pattern (`hil/hw/ta_features.txt`,
a second run in `ta_features_run4.txt`). The console's chip reads `ID` 0x17FD11DB and
`REVISION` 0x0011: the HOLLY2 family (manual §1.4; HOLLY1 reads 0x0001), so the manual's
HOLLY1 OPB mode does not apply to it. What the console showed, not yet in the model:

Object List Set (modelled: `Ta::object_list_set`; but `ols_list_off` and `ols_mid_strip`'s
aftermath)
- The word is stored as it is in every tile of the box, a link or end word too; one
  after another, or after a TA-made array they continue, are not merged.
- Its list type opens the list (`ols_opens_tr`: translucent, `ISTNRM` bit 9 at the End
  Of List). The user clip does not apply, whatever the group control bits.
- The box is not clipped to `TA_GLOB_TILE_CLIP`: each tile (x, y) of it goes to the
  block of tile index y * (Tile_X_Num + 1) + x of the list, beyond the list's tiles too
  (into the next list's blocks and on). A minimum past its maximum wraps: x counts up
  modulo 64, y modulo 16 (`olsb_1_0_0_0` writes x = 1 .. 63, 0).
- A full block links another from `TA_NEXT_OPB`, as for polygons.
- In the middle of a strip it is an illegal parameter (`ISTERR` bit 4, below).
- A list whose block size is 0 (`TA_ALLOC_CTRL`) still takes it, at the start of the next
  list's blocks (`ols_list_off`).

Two volumes (modelled: `ta.rs`, `Ta::face`; the `tv_*` and `sd_words` cases match)
- Intensity colour (types 10, 13, 14): each volume's base and offset colours are its own
  face colour times the vertex's intensities, as `intensity()` does for one volume.
- Floating colour with two volumes is taken as intensity mode 2: a 32-byte header,
  intensity vertices, and the face colours kept from before.
- The face colours outlive `TA_LIST_INIT` and even `SOFTRESET` (`tv_float_v8` used the
  previous case's). The model forgets them at each list init.
- The texture control word is stored as 0 in a polygon without texture, both volumes'
  (KallistiOS sends 0 there, so no fixture showed it).

The Sort-DMA words (6 and 7 of a global parameter) are not stored.

Lists after their End Of List, and `TA_LIST_CONT` (modelled but `lc_strip_open`)
- A list opened again after its End Of List starts at the first entry of its tiles'
  blocks, at the `TA_OL_BASE`, `TA_GLOB_TILE_CLIP` and `TA_ALLOC_CTRL` of then; with the
  base not moved it writes over its first pass (`lc_reopen`). `TA_ISP_CURRENT` and
  `TA_NEXT_OPB` go on. The model appends to the first pass instead.
- A tile's block is fixed by its first entry in the pass: `TA_OL_BASE` moved within a
  list (`lc_move_mid`) leaves the tiles already started where they were, and those not
  yet started, and the End Of List's end words for untouched tiles, at the new base.
- All of that is the same with `TA_LIST_CONT` written or not, bit 31 set or not
  (`lc_basic`, `lc_bit0`, `lc_none`, `lc_open`, `lc_open_nocont`); it reads 0. What it
  does do: with a strip open, the strip's last vertex is then stored as a wider vertex and
  the End Of List taken as its second half (`lc_strip_open`): it resets the parameter
  decoding. It does not set `ISTERR` bit 3's comparison going again (`lc_warn`).
- An End Of List with no list open ends the opaque list (bit 7 and its end words) at any
  time, not only first after `TA_LIST_INIT` (`eol_eol`).

The tile entries are held back (modelled: `ta::HOLD`, held to 30 and the 31st writing the
oldest 15; past that the console's runs differ)
- Object list entries (not parameters) reach video memory late: with no End Of List,
  one to 30 entries in distinct tiles, or nine in one tile, or 20 triangles' entries,
  are none of them in video memory 300 us after the last parameter. With more, the
  oldest are written, about 16 kept back (31 entries: 15 written, 64: 48; it varies by a
  few from run to run past 32). The End Of List writes them all.

Illegal parameters (`ISTERR` bit 4)
- An Object List Set or a User Tile Clip in the middle of a strip raises bit 4, drops
  the strip and ends the open list at once (its `ISTNRM` bit before the End Of List is
  sent); what follows is then stored oddly (`err_mid_strip`).
- Vertices of the wrong size for the header (64-byte where 32-byte are due, or the
  reverse) raise bit 4 or swallow the End Of List (`tv_float_v16`, `tv_float_tex_v8`).
- A vertex with no header since the init raises nothing but swallows the End Of List;
  reserved parameter types 3 and 6 raise nothing and everything after them is dropped.

Sort-DMA (`sd_*` cases; modelled: `accucast-pvr::system`'s `SortDma`, its times fitted to
these and two more runs, `hil/hw/ta_features_run7.txt`, `_run8.txt`, within 32 cycles of
each other; how far it goes once stopped is not)
- The chain runs as the manual's §2.6.5.3 has it: start links from the table at
  `SB_SDSTAW` (16-bit or 32-bit by `SB_SDWLT`, links times 32 with `SB_SDLAS`), each
  polygon's global parameter found within its first 128 bytes (a User Tile Clip before it
  goes to the TA too), its words 6 and 7 the size in 32-byte units and the next link; 1
  the End Of List code, 2 the End Of DMA. The TA receives every polygon.
- At the end `SB_SDST` reads 0, `SB_SDDIV` holds the table entries read (3 for A, the End
  Of List code, C) and `ISTNRM` bit 20 is set. `SB_SDSTAW` had moved on 32 bytes after one
  entry and after three: by the table's 32-byte line (one case each so far).
- No global parameter in the first 128 bytes: `ISTERR` bit 28 (the manual's §2.6.5.3
  says `ISTNRM`, wrongly), `SB_SDST` 0; the TA has had some of the bytes (two records
  stored).
- `SB_SDST` = 0 stops it: about four polygons had gone, no bit 20.
- Times (CPU cycles from `SB_SDST` = 1 to bit 20): one 128-byte polygon 459, 8 linked
  1,369, 64 linked 8,679: about 130 a polygon and 330 to start, with the TA's own time
  in it.

## The TA's input, step by step (`hil/tests/ta_features`, 2026-12-16)

The `st_*`, `cont_*`, `off_*` and `sd_stop_*` cases send each parameter by itself and
read the end-of-list bits and `ISTERR` after each (cleared as read), with markers in every
vertex word (`hil/hw/ta_features.txt`, run 9; run 6 kept as `ta_features_run6.txt`).

Modelled (`ta.rs`'s `Input`, `Ta::illegal`, `Ta::vertex_half`, `Ta::block_words`):
- A reserved parameter type (3, 6) stops the TA: nothing after it is taken, End Of Lists
  neither, until the next list init.
- After an illegal parameter (a set or a user clip in the middle of a strip) the TA takes
  only End Of Lists, each ending the opaque list, until the next list init; a set's error
  ends the open list at once, a clip's does not (`st_set_eol`, `st_set_hdr`,
  `st_v64_for_32`: a 64-byte vertex where 32-byte ones are due has its second half read as
  a parameter of its own, here a User Tile Clip).
- A strip that ends with fewer than three vertices is an illegal parameter, and only that
  (`st_v32_for_64`: 32-byte vertices where 64-byte ones are due pair up into strips of two);
  with 64-byte vertices it is raised when the first 32 bytes of the strip's last are in.
- A list whose blocks are off (`TA_ALLOC_CTRL` 0) takes parameters as any other, in blocks
  of 8 words where its blocks would start, over the next list's (`off_*`, `ols_list_off`).
- Sort-DMA's reads from RAM run ahead of the lines' arrival at the TA (100 cycles a
  polygon of four lines against 132); `SB_SDST` = 0 stops what has not begun to be read,
  so after 0 or 2 reads of `SB_SDST` no table entry is read, after 5 to 80 reads 1, 2, 4, 8
  and 16 polygons go (`sd_stop_*`; `system::SD_START` and on).

Not modelled, and left so on purpose (decided 2026-12-16): no program we run does either,
and modelling them would mean mapping the TA's internal timing and buffers, not a rule
(sweeps of the gap between a strip's vertex and the control parameter for the race, many
marker cases for the buffers). The 13 cases stay in `tests/ta_features.rs`'s
`NOT_MODELLED`, which fails if one of them ever starts to match.
- The race. Sent right behind its strip's vertices (in one DMA), a set or a user clip in
  the middle of the strip is an illegal parameter; sent by itself 300 us later it is none:
  a clip changes nothing, a set is lost and the vertex before it is stored twice (`st_set`,
  `st_clip`). The model always takes it as illegal.
- A vertex with no header: after `SOFTRESET`, and after `TA_LIST_CONT` (which resets the
  header state as `SOFTRESET` does, its only effect seen), the console stores vertices in
  a form that looks like its internal buffers: control words as data, one word repeated
  four to thirteen times, bit 21 (the cache bypass bit of a record's first word) set in
  another, and two End Of Lists needed to end the list (`st_vfirst`, `cont_*`). The model
  drops such vertices.
- What the TA stores once it takes input again after an illegal parameter and an End Of
  List sent with it in one DMA (`err_mid_strip`: one old vertex eight times), and an End
  Of List there that ended the opaque modifier volume list (`ols_mid_strip`).
