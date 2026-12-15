//! How long a render takes: the cycles from `STARTRENDER` to the ISP, TSP and video
//! render-done interrupts, as the HIL console's `hil/tests/pvr_timing` measured them
//! (`hil/hw/pvr_timing.txt`, `pvr_timing2.txt`; CPU cycles, 200 MHz).
//!
//! The model, per region-array entry (a tile's pass; KOS's empty first one costs nothing
//! of its own), in CPU cycles, from each tile rasterised per pixel (`timing_px.rs`: the
//! opaque and punch-through polygons depth-tested into a 1/w buffer by their own compare
//! modes, the translucent ones tested against it), the costs [`COSTS`]:
//! - **ISP:** 186 a tile and the longer of its opaque and punch-through fetches (33 a
//!   primitive: a triangle, a quad array's quad; 5 an entry) and rows (2 each row of
//!   the tile a primitive's box reaches), hidden or not, whatever the size
//!   (`hil/gen/hidden.recipe`: 68.0 a two-triangle strip of up to 8 rows, 128.0 a
//!   full-tile one, on both memory placements); punch-through in a tile 4600; modifier
//!   volumes by entry and a row their triangles reach. Translucent polygons
//!   (`hil/gen/trsort.recipe`): 155 for the list and a first pass as the opaque one
//!   (fetches or rows, hidden or not); then the auto-sort, a pass for every two layers
//!   that show (the most VISIBLE translucent layers over a pixel: sixteen full-tile
//!   layers are eight passes, polygons behind opaque surfaces add none: Jet Grind
//!   Radio). A later pass costs 220 and the rows again of the primitives that show
//!   anywhere; those wholly hidden are skipped, but only among the first
//!   [`ISP_CACHE`] of the tile: the rest are fetched again every pass. The spans that
//!   show leave the ISP one a clock (2 cycles), into a buffer of about 480: a tile of
//!   more keeps the ISP until the TSP has taken the rest.
//! - **TSP:** behind the ISP the span sorter regroups a tile's spans by primitive (a
//!   quad that shows in rows 0 and 30 only is still set up once:
//!   `hil/gen/sorter.recipe`), and the TSP sets a primitive up, 78.0 cycles whatever
//!   its size (`hil/gen/thin.recipe`; a quad array's quad one primitive) and 96.0 a
//!   textured one, whatever its filter, shading mode, offset colour, fog or UV size
//!   (`hil/gen/texsetup.recipe`: 39 and 48 pixel clocks), only when its
//!   parameters are not in its cache of the last 16 ([`ParamCache`];
//!   `hil/gen/narrow.recipe` with the sorter off: 15 stripes and the background in a
//!   row cost 20 a span, 16 cost a setup each). The TA marks a polygon inside one tile
//!   to bypass the cache (ISP word bit 21): those are set up every time, at most 8
//!   ahead of the pixels; cached ones 16 ahead, and stay cached from tile to tile
//!   ([`tsp_pipe`], [`price`]). A primitive's spans are shaded while the next is set
//!   up, so each carries its own work: its share of the pixels' (2082 for the opaque
//!   pass over the tile's 1024, background included), and its spans': one costs about
//!   8 at the least, so a short one more than its pixels ([`RUN_COST`]: ~6.6 a 1-pixel
//!   run, ~3.9 a 2-pixel one, past a tile's first ~76), and more the more primitives
//!   share its row ([`crowding`]: 8.0 cycles a span among 9, 9.5 among 17, 10.7 among
//!   25, 13.4 among 32, and ~20 a primitive there); the textures; a translucent
//!   primitive's visible pixels 2.0 each and its spans as opaque runs'
//!   (`hil/gen/trgrid.recipe`; translucent pixels behind opaque surfaces cost
//!   nothing); punch-through layers 2980, 5067, then 5245 for 1, 2, 3 or more, by the
//!   most of the tile one covers. The TSP shades a translucent pass while the ISP
//!   makes the next, but only ~3500 cycles of it: what a later pass takes beyond that
//!   is added (full-tile layers cost the TSP's 2085 each, whatever the passes; layers
//!   of stripes or small cells nearly the sum of both). So a tile of few primitives
//!   costs its pixels, one of many small ones 78 each (quads of up to 4 rows, however
//!   many in a row), and small ones after long work less what the queue held.
//! - **Where the parameters are** ([`mem_class`]): VRAM is two SDRAM chips, and a
//!   render's parameter reads meet its framebuffer writes when both are on one (Dead or
//!   Alive 2 keeps them in the same half of a chip; KOS and Jet Grind Radio on different
//!   chips). Then each vertex the ISP fetches and each vertex of an entry that shows
//!   adds to the opaque pass's pixel work (`Costs::bus_isp`, `bus_vis`; ~0.7 of it in
//!   the chip's other half): the same tile of 8x8 quads 2500, 2990 and 3270
//!   (`hil/gen/probe8.recipe`). The polygons' shading and depth mode change nothing.
//! - **Texturing:** the TSP's texture cache ([`TexCache`], `timing_tex.rs`). VRAM is four
//!   SDRAM chips, 16 bits of a 64-bit word each, and the TSP keeps the last 64 words
//!   read from each, from tile to tile. Every visible textured pixel's texels (the TSP's
//!   own mip level, [`Sampler`]: D = K w^2, `mip_from`'s rounding) go through it in the
//!   order the tile is shaded: the opaque spans by primitive, then each translucent
//!   entry's. A sample whose texels are held costs nothing; one that misses reads in
//!   rounds, 2.1 to 3.4 cycles each by format and filter ([`Costs::tex_round`]), and
//!   17.4 more when a chip's SDRAM row changes (256 words), less what the pixels since
//!   the last read let open ahead; a VQ texel's codebook entry after its index, through
//!   a cache and an open row of its own; a chip's second word of a sample (a
//!   non-twiddled texture's bilinear rows) a clock; a primitive the TSP sets up that
//!   reads any 29. A translucent pixel takes two clocks and its reads stall it only
//!   past the second (a translucent 1:1 bilinear layer pays a fifth of an opaque one's
//!   reads). Measured tile by tile on the console (`hil/gen/texcache.recipe`,
//!   `texcache2.recipe`, `texcache_tr.recipe`; `hil/gen/README.md` has what the sheets
//!   show). Beside it a paletted texel through an ARGB8888 palette and a supersampled
//!   one cost a pixel ([`Costs::pal32_px`], `ss_px`).
//! - **Memory:** the write-out, 1705 at 16 bits a pixel and 2711 at 24 or 32; the texture
//!   reads (a share of their TSP cost by format class, [`Costs::mem`], a filtered
//!   texture's [`Costs::mem_bil`]); punch-through's.
//! - A tile takes the longest of the three (they overlap from tile to tile; the tile
//!   records show no more than that); the memory part longer while the display reads the
//!   framebuffer (`FB_R_CTRL` bit 0, on the picture's lines: `FB_R_SIZE`'s lines from
//!   `VO_STARTY`, twice each with line doubling): 1.371 times for 1280-byte lines, 1.279
//!   for 640, on VGA. Each line read stalls the render a fixed time, so a mode whose
//!   lines come half as often (NTSC, PAL: interlaced or 240 lines) loses half the share
//!   of its time ([`tile_time_rate`]; pvr_timing round 13: 12.2% on VGA, 5.3% on a
//!   television).
//! - TSP done: 5137 plus the tiles. Video done with it (within the probe's poll). ISP
//!   done when the TSP has about 14.7 tiles left (fewer with translucent passes queued);
//!   4480 before TSP done when the ISP is the bottleneck, 6450 with punch-through.
//!
//! Fitted by `examples/texfit` to the pvr_timing rounds, games' renders replayed on the
//! console (`hil/tests/frame_replay`; frames from the discs stay out of git) as whole
//! frames, their tiles' steady times and the ISP's time for each tile alone (TILES),
//! generated renders (`examples/framegen`, `hil/gen`: a regular grid a tile, one
//! effect each, on both memory placements) and pvr_suite's scenes: ~65,000
//! measurements; the geometry terms first on the untextured ones, then all together
//! with the texture cache's costs. Rounds 1-2 within 0.5% but what
//! `tests/render_time.rs` lists; the generated grids' tiles 0.3-8%; games' whole
//! frames: Dead or Alive 2 5.4% RMS, Jet Grind Radio 3.6%; a game tile's steady time
//! 9-12%, which the frame's sum evens out; pvr_suite's scenes 3.7%. Rounds 3-4 and 9-12
//! (small polygons, opaque and translucent) 2-5%, round 6 (magnified textures) 3.8%,
//! rounds 7-8 (minified and small textures, grids of textured quads) 8-11%. NOT MEASURED OR NOT
//! UNDERSTOOD: why a span costs more in a crowded row (the law is measured, not
//! explained); a band of more than 16 primitives in a row costs more at the top of the
//! tile with the bypass bit (~50 a primitive past the 16th, less 65 a row of
//! background above it) and at the bottom without it (~78 each, less 65 a row of
//! background below: `hil/gen/sorter2.recipe`); a strip's triangles of 4 rows cost
//! more than quads of 4 rows; a setup the background's pixels do not hide costs ~73 in a
//! tile with a background and 78.0 in one without (single-row quads; pvr_timing's
//! op_dots_4 and op_dots_16 are 0.4% under and 0.3% over for it);
//! where each tile's parameters are against its object lists and its textures (the
//! SDRAM's banks, `hil/gen/README.md`: 130-230 cycles a textured tile, the ISP's time a
//! quad; [`mem_class`] has `PARAM_BASE` against the framebuffer only);
//! `SPAN_SORT_CFG` other than games' 0x101 is not modelled (with the sorter off spans
//! reach the TSP in raster order and the cache thrashes); why a later translucent
//! pass holds the TSP up by 1,500 to 4,500 cycles less than it takes (one figure here);
//! trilinear (taken as both levels read in turn); bilinear samples of 8-bit and 4-bit
//! textures (which chips their texels are on); how many row changes a bilinear tile
//! makes; FSAA; 24 and 32 bits a pixel with the display on
//! past the first half of the picture (the sweep falls off sooner than the model's);
//! Dead or Alive 2's frames come out 13% under to 9% over, wider than before the cache
//! (4.5% RMS with a fitted cost a pixel), while its tiles' steady times are closer; a
//! tile with only a polygon
//! of its own pays ~170 more in a frame than repeated (its parameters' first reads).
//!
//! The count runs on the render thread (`worker::Counted`), its tiles in runs of
//! [`COUNT_RUN`] that the host's threads take in turn; the console's thread takes it
//! at [`earliest`] (`System::resolve`), waiting only if the thread is behind.
//! `ACCUCAST_RENDER_LOG=1` prints each render's start (cycle, raster line), its tiles, the
//! times the model gives and how long the take waited.

use crate::objlist::{self, LIST_OP, LIST_PT, LIST_TR};
use crate::isp::Plane;
use crate::tsp::{Shade, Texture, expo};
use crate::{Config, param::Poly};
use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::Vram;

const FIXED: f64 = 5137.0;
const ISP_TILE: f64 = 170.0;
/// An entry for a polygon that covers none of the tile (listed because its box touches the
/// tile's edge): op_grid_8, 16 entries a tile and 9 such.
const TSP_OPAQUE: f64 = 2082.0;
/// What a run of `L` pixels of one surface in an opaque tile's row costs, by L: 1, 2, 3,
/// 4-5, 6-8, 9-16, 17-31 (a row that is one run costs nothing more); the first 12 of a
/// tile are absorbed (rounds 3-4: partial and small opaque quads; 18 cycles a tile RMS).
const RUN_COST: [f64; 7] = [6.6364, 3.9859, 1.3667, 0.8396, 0.0, 1.0451, 1.954];
/// [`Costs::ss_px`] (fitted, `ss_*`).
const SS_PX: [f64; 2] = [5.1262, 13.2123];
/// [`Costs::presort_tr`] (fitted).
const PRESORT_TR: f64 = 0.6844;
/// [`Costs::pal32_px`] (fitted).
const PAL32_PX: f64 = 1.9463;
const RUN_SLACK: f64 = 116.205;
const PT_LAYERS: [f64; 4] = [0.0, 2980.0, 5067.0, 5245.0];
/// The memory's part of them (from the display-on times, where the memory is the bottleneck).
const PT_MEM: [f64; 4] = [0.0, 2249.0, 3933.0, 4048.0];
/// ISP done before TSP done with punch-through in the last tile (pt_layers 1-4: 6449, 7980, 3568).
const ISP_BEFORE_PT: u64 = 6450;
const WRITE_16: f64 = 1705.0;
const WRITE_32: f64 = 2711.0;
const DISPLAY_SLOW: f64 = 0.371;
const ISP_BEFORE_BOUND: u64 = 4480;

/// A pass's work: the cycles each unit takes on its own.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Tile {
    pub isp: f64,
    pub tsp: f64,
    pub mem: f64,
    /// Translucent polygons in it (each a pass; the ISP runs fewer tiles ahead).
    pub tr: u32,
    /// Punch-through layers in it.
    pub pt: u32,
}

/// The work of a render, a tile at a time in the order the region array gives.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Work {
    pub tiles: Vec<Tile>,
    /// The display's line in bytes (`FB_R_SIZE`): how much its reads slow the memory.
    pub display_line: u32,
    /// [`Costs::overlap`].
    pub overlap: f64,
    /// [`Costs::isp_ahead`], [`Costs::mem_stage`], [`Costs::fixed`], [`Costs::isp_hide`].
    pub isp_hide: f64,
    pub isp_ahead: f64,
    pub mem_stage: bool,
    pub fixed: f64,
}


/// What the count needs of a polygon, decoded once a render.
#[derive(Clone)]
struct Shape {
    xy: [(f64, f64); 4],
    nverts: usize,
    /// Its texture's reads, if it has a texture bigger than 16x16 (smaller ones cost
    /// nothing measurable: tex_size_16, tex_8x8).
    samp: Option<Sampler>,
    /// The depth compare mode.
    depth: u32,
    /// Each vertex's 1/w, and whether the polygon leaves the depth buffer alone.
    zs: [f64; 4],
    no_z_write: bool,
    /// Culled by the ISP (`isp::Setup::new`'s test): in the lists, drawing nothing.
    culled: bool,
    /// The ISP word's cache-bypass bit (21): the TA sets it on polygons in one tile only.
    bypass: bool,
}

impl Shape {
    fn of(p: &Poly, vram: &Vram, scatter: &mut std::collections::HashMap<u32, f32, FastHash>, cfg: &Config) -> Shape {
        let mut xy = [(0.0, 0.0); 4];
        for (i, v) in p.verts.iter().enumerate() {
            xy[i] = (v.x as f64, v.y as f64);
        }
        let zs = p.verts.map(|v| v.z as f64);
        let culled = crate::isp::Setup::new(p, cfg).is_none();
        Shape { xy, nverts: p.nverts, samp: Sampler::new(p, vram, scatter), depth: p.isp.depth_mode(), zs, no_z_write: p.isp.z_write_disable(), culled, bypass: p.isp.0 & (1 << 21) != 0 }
    }

    /// The middle of its bounding box's part of tile (`tx`, `ty`).
    fn middle_in(&self, tx: u32, ty: u32) -> (f64, f64) {
        let n = self.nverts.clamp(3, 4);
        let (bx, by) = (tx as f64 * 32.0, ty as f64 * 32.0);
        let xs = self.xy[..n].iter().map(|p| p.0);
        let ys = self.xy[..n].iter().map(|p| p.1);
        let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min).max(bx), xs.fold(f64::MIN, f64::max).min(bx + 32.0));
        let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min).max(by), ys.fold(f64::MIN, f64::max).min(by + 32.0));
        ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
    }
}

/// The texture formats' classes the cost table has: 16-bit twiddled (565, 1555, 4444), 16-bit
/// non-twiddled (and stride), 8-bit palette, 4-bit palette, VQ.
pub const CLASSES: usize = 5;
pub const CLASS_NAMES: [&str; CLASSES] = ["tw16", "lin16", "pal8", "pal4", "vq"];
/// Texels a pixel's log2 at which [`Costs::cost`] is given (linear between, held
/// beyond).
/// Log2 bytes of a texture level at which [`Costs::size`] is given (512 B to 64 KB).
/// The pixels a visible primitive of an entry bounds for [`Costs::entry_cost`]'s classes:
/// under 2, 4, ... 128, and the rest.
pub const PPP_EDGES: [u32; 11] = [2, 4, 8, 12, 16, 24, 32, 48, 64, 96, 128];
pub const PPP_BINS: usize = PPP_EDGES.len() + 1;

/// [`Costs::entry_cost`]'s class for an entry showing `px` pixels in `prims` primitives.
pub fn ppp_bin(px: u32, prims: u32) -> usize {
    let ppp = px / prims.max(1);
    PPP_EDGES.iter().filter(|&&e| ppp >= e).count()
}

pub const SIZE_KNOTS: [f64; 8] = [9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];
pub const KNOTS: [f64; 12] = [-5.0, -4.0, -3.0, -2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5, 2.0, 3.0];

/// The costs fitted to the console (`examples/texfit`). Texturing: TSP cycles a pixel by
/// class, filter (point, bilinear; trilinear's passes twice bilinear), whether a lower mip
/// level is read (the top level, or no mipmaps: 0), at [`KNOTS`] of texels a pixel (at the
/// level read); the memory's part as a share of it by class; and what a translucent pass
/// hides of it, a pixel; VQ's more as its indices scatter (round 8: random indices cost ten
/// times coherent ones); each textured entry in a tile (the TSP). The ISP: each triangle of
/// a translucent polygon's entry in a tile past the first; the opaque and the translucent
/// modifier volumes' entries and triangles; and the TSP for each translucent modifier
/// entry.
#[derive(Clone, Debug)]
pub struct Costs {
    pub cost: [[[[f64; KNOTS.len()]; 2]; 2]; CLASSES],
    /// VQ's more where its codebook reads scatter: at [`TexUse::scatter`] 1, by filter and
    /// level as `cost`.
    pub vq_scatter: [[[f64; KNOTS.len()]; 2]; 2],
    pub mem: [f64; CLASSES],
    /// The memory's work a textured entry in a tile.
    pub mem_entry: f64,
    pub tr_hide: f64,
    pub tex_entry: f64,
    /// [opaque, translucent] modifier volumes: the ISP an entry and a triangle; the TSP a
    /// translucent one's entry.
    pub isp_mod_entry: [f64; 2],
    pub isp_mod_tri: [f64; 2],
    pub tsp_trmod: f64,
    /// The geometry's (fitted first to rounds 1-5). The ISP an opaque or punch-through
    /// primitive of an entry that only touches the tile's edge; a translucent polygon's
    /// pass, a row it reaches and a pixel it covers; the partial surfaces' runs
    /// ([`RUN_COST`]) scaled.
    pub isp_edge: f64,
    pub tr_poly: f64,
    pub tr_row: f64,
    pub tr_pixel: f64,
    pub run_scale: f64,
    /// How much of the shorter of a tile's ISP and TSP work its tile still pays (0: they
    /// overlap wholly, the longest is the tile's time).
    pub overlap: f64,
    /// The ISP's translucent passes (`hil/gen/trsort.recipe`). The first is as the opaque
    /// one: the longer of the primitives' fetches and their rows, hidden or not, and
    /// `tr_base` for having the list. The auto-sort takes a pass for every two layers
    /// that show (the most translucent layers over a pixel the opaque surfaces leave:
    /// 16 full-tile layers cost eight passes over them all; polygons behind opaque
    /// ones add no pass). A later pass costs `tr_pass` and the rows again of the
    /// primitives that show; those hidden everywhere are skipped, but only among the
    /// first [`ISP_CACHE`] the ISP holds: the rest are fetched again each pass. The TSP
    /// has `tr_slack` cycles of a pass's work to go on with while the ISP makes the next;
    /// what a later pass takes beyond that it waits for (layers of full-tile polygons
    /// cost the TSP's time alone, of stripes or small cells nearly the sum of both).
    pub tr_base: f64,
    pub tr_pass: f64,
    pub tr_slack: f64,
    /// The ISP's more in a tile with punch-through polygons.
    pub isp_pt: f64,
    /// The ISP a row of the tile a modifier volume's triangle reaches.
    pub mod_row: f64,
    /// The auto-sort's more a translucent modifier volume's entry, a pass.
    pub isp_sort_mod: f64,
    /// The ISP a tile, whatever is in it.
    pub isp_tile: f64,
    /// How much of its cost a texture pays by the size of the level read (log2 bytes at
    /// [`SIZE_KNOTS`]; linear between, held beyond): a level that fits the texture cache
    /// is read once, however many texels a pixel steps over.
    pub size: [f64; SIZE_KNOTS.len()],
    /// A partial run's TSP cost by its length (1, 2, 3, 4-5, 6-8, 9-16, 17-31 pixels) and
    /// the part of a tile's that is free ([`run_cost`]).
    pub run_cost: [f64; 7],
    pub run_slack: f64,
    /// A pixel pair (aligned, across) showing two primitives: the TSP's more.
    pub mix2: f64,
    /// The ISP's opaque and punch-through work in a tile (`hil/gen/hidden.recipe`): the
    /// longer of its fetches (`isp_fetch` a primitive: a triangle, a quad array's quad;
    /// `isp_op_entry` an entry; less `isp_fetch_free`) and its rows (`isp_prim_row` each
    /// row of the tile a primitive has a pixel in), hidden or not; on top of `isp_tile`.
    pub isp_fetch: f64,
    pub isp_fetch_free: f64,
    pub isp_op_entry: f64,
    pub isp_prim_row: f64,
    /// The TSP's setup of a primitive that shows, opaque or translucent ([`tsp_pipe`];
    /// `hil/gen/thin.recipe`, `trgrid.recipe`).
    pub tri_floor: f64,
    /// The same of a textured primitive (`hil/gen/texsetup.recipe`: 96.0 whatever the
    /// filter, the shading, the offset colour, the fog or the UV's size).
    pub tex_setup: f64,
    /// The texel reads the TSP's cache does not have ([`TexCache`]): a round of reads by
    /// the texture's class and whether it is filtered (class << 1 | filtered), a change
    /// of SDRAM row, a primitive the TSP sets up that reads any ([`tsp_pipe`]).
    pub tex_round: [f64; 2 * CLASSES],
    pub tex_row: f64,
    pub tex_prim: f64,
    /// A word a sample needs of a chip past its first ([`TexCache::fetch`]).
    pub tex_port: f64,
    /// How much of the older cost a pixel ([`Costs::price`]: by texels a pixel, fitted
    /// before the cache was known) is charged beside them: none.
    pub tex_old: f64,
    /// The memory's share of a filtered texture's reads ([`Costs::mem`] is the point-sampled classes').
    pub mem_bil: f64,
    /// With the parameters on the framebuffer's chip ([`mem_class`] 2: its same half),
    /// what their reads add to the opaque pass's pixel work: `bus_isp` each vertex of
    /// an entry the ISP fetches, `bus_vis` each vertex of an entry that shows, by its
    /// pixels a primitive ([`PPP_EDGES`]: big ones hide theirs); `bus_free` of a
    /// tile's free; `half_frac` of it all in the chip's other half (class 1).
    pub bus_isp: f64,
    pub bus_vis: [f64; PPP_BINS],
    pub bus_free: f64,
    pub half_frac: f64,
    /// A span's more in a row of 32 primitives ([`crowding`] of it in a row of fewer).
    pub crowd: f64,
    /// The TSP a primitive that shows, before its spans (the background's none): two
    /// bands of quads 16 rows tall cost 18 to 32 cycles a quad more than one band of
    /// quads 32 tall, the same spans (`hil/gen/sorter.recipe`).
    pub group: f64,
    /// And more in rows of 32 primitives (its spans' mean [`crowding`] of it).
    pub group_crowd: f64,
    /// The ISP a span that shows, past a tile's 32 (`isp_tile` has those): the
    /// run-length encoder hands the sorter one a clock (`hil/gen/sorter.recipe`: ISP
    /// done for a tile alone, 2 cycles a span past its rows; with more than ~480 in a
    /// tile it waits for the TSP to take them).
    pub isp_span: f64,
    /// A translucent primitive's visible spans, of [`RUN_COST`] (the same stage shades
    /// them: translucent grids cost what opaque ones do).
    pub tr_run: f64,
    /// How many tiles the ISP may be ahead of the TSP ([`tsp_ends`]; 0: no pipeline).
    pub isp_ahead: f64,
    /// The most of a tile's ISP and TSP work that overlaps ([`tile_time`]).
    pub isp_hide: f64,
    /// Whether the memory's work is a pipeline stage after the TSP (1) or overlaps the
    /// TSP's in the tile (0).
    pub mem_stage: f64,
    /// From `STARTRENDER` to the first tile, and the end's (cycles).
    pub fixed: f64,
    /// The TSP a super-sampled textured pixel, on top of its texture's cost (`ss_*`):
    /// point sampled, filtered.
    pub ss_px: [f64; 2],
    /// The translucent TSP terms' factor when presorted (`tr_presort`, `region_presort`).
    pub presort_tr: f64,
    /// The TSP a paletted textured pixel from an ARGB8888 palette (`pal_argb8888`).
    pub pal32_px: f64,
    /// The TSP a textured entry whose texture the tile before did not use (its first reads
    /// cold: ~450 a tile alone against repeated, `hil/gen/warm.recipe`).
    pub tex_cold: f64,
}

impl Costs {
    /// TSP cycles a pixel for a use's key and texels a pixel's log2 (without trilinear's
    /// doubling or VQ's scatter).
    pub fn at(&self, key: u8, lf: f64) -> f64 {
        interp(&self.cost[(key >> 2) as usize][(key >> 1 & 1) as usize][(key & 1) as usize], lf)
    }

    /// TSP and memory cycles for a use.
    pub fn price(&self, u: &TexUse) -> (f64, f64) {
        let mut c = self.at(u.key, u.lf as f64);
        if u.key >> 2 == 4 && u.scatter > 0.0 {
            c += u.scatter as f64 * interp(&self.vq_scatter[(u.key >> 1 & 1) as usize][(u.key & 1) as usize], u.lf as f64);
        }
        let c = c * if u.tri { 2.0 } else { 1.0 } * interp_at(&SIZE_KNOTS, &self.size, u.lsize as f64);
        let c = if u.tr { (c - self.tr_hide).max(0.0) } else { c };
        let t = c * u.px as f64;
        (t, t * self.mem[(u.key >> 2) as usize])
    }
}

/// A curve given at `knots`, at `x` (linear between, held beyond).
fn interp_at(knots: &[f64], k: &[f64], x: f64) -> f64 {
    if x <= knots[0] {
        return k[0];
    }
    for i in 1..knots.len() {
        if x <= knots[i] {
            let t = (x - knots[i - 1]) / (knots[i] - knots[i - 1]);
            return k[i - 1] + (k[i] - k[i - 1]) * t;
        }
    }
    k[knots.len() - 1]
}

/// A curve given at [`KNOTS`], at `lf`.
fn interp(k: &[f64; KNOTS.len()], lf: f64) -> f64 {
    if lf <= KNOTS[0] {
        return k[0];
    }
    for i in 1..KNOTS.len() {
        if lf <= KNOTS[i] {
            let t = (lf - KNOTS[i - 1]) / (KNOTS[i] - KNOTS[i - 1]);
            return k[i - 1] + (k[i] - k[i - 1]) * t;
        }
    }
    k[KNOTS.len() - 1]
}

/// Pixels textured alike in a tile: [`Costs`]'s key (class << 2 | bilinear << 1 | lower
/// level), trilinear or not, texels a pixel's log2 at the level read, in a translucent pass
/// or the opaque one.
#[derive(Clone, Copy, Debug)]
pub struct TexUse {
    pub key: u8,
    pub tri: bool,
    pub tr: bool,
    pub lf: f32,
    pub px: f32,
    /// A VQ texture's indices: how scattered (distinct indices in a 4x4 block less one,
    /// over 15: random about 0.97, coherent 0; [`vq_scatter`]).
    pub scatter: f32,
    /// The level read's size, log2 of its bytes ([`Costs::size`]).
    pub lsize: f32,
    /// Super-sampled ([`Costs::ss_px`] a pixel on top).
    pub ss: bool,
    /// Paletted, the palette ARGB8888 ([`Costs::pal32_px`] a pixel on top).
    pub pal32: bool,
}

/// A polygon's texture reads, as the TSP works out its mip level (`Shade::mip_k`, the
/// shader's `mip_from`): the planes of 1/w, u/w and v/w and K (set up the first time a
/// pixel of it is costed: most polygons' never are, hidden), the texture's size.
#[derive(Clone)]
struct Sampler {
    verts: [crate::param::Vertex; 4],
    tsp: u32,
    mips: bool,
    /// Dcalc Ctrl: K at the first vertex (`tsp::mip_k`).
    dcalc: bool,
    /// Super-sample texture (TSP bit 12): four samples a pixel, half a pixel apart, from
    /// the next finer level (the shader's).
    ss: bool,
    planes: std::cell::OnceCell<Planes>,
    su: f64,
    sv: f64,
    maxl: u32,
    /// Trilinear's second pass reads one level coarser.
    coarser: u32,
    class: u8,
    filter: u32,
    scatter: f32,
    /// Its texture (TCW address and format bits): which textures a tile shares with the
    /// one before it.
    tcw: u32,
    tex: Texture,
}

/// How scattered a VQ texture's indices are, as its codebook reads see them: runs of 256 of
/// its top level's indices (a 16x16 block, twiddled) spread through it, the distinct
/// indices in each past what the codebook's cache holds ([`VQ_CACHE`]) over what random
/// indices' 162 would be past it, averaged (0: every block fits; 1: random). A VQ
/// texture's cost turns on it (round 8: random indices ten times coherent ones' cost,
/// where a game's textures cost little more than coherent ones).
fn vq_scatter(vram: &Vram, t: &Texture) -> f32 {
    let cache = std::env::var("ACCUCAST_VQ_CACHE").ok().and_then(|v| v.parse().ok()).unwrap_or(VQ_CACHE);
    let top = if t.has_mips() { 1 + ((1usize << (2 * (t.w.trailing_zeros() - 1))) - 1) / 3 } else { 0 };
    let n = (t.w as usize / 2) * (t.h as usize / 2);
    let run = n.min(256);
    let blocks = (n / run).max(1);
    let samples = blocks.min(16);
    let mut sum = 0.0;
    for i in 0..samples {
        let at = t.addr as usize + 2048 + top + (i * blocks / samples) * run;
        let mut seen = [false; 256];
        let mut d = 0.0f32;
        for k in 0..run {
            let b = vram.read8_64((at + k) as u32) as usize;
            d += !seen[b] as u32 as f32;
            seen[b] = true;
        }
        sum += ((d - cache) / (162.0 - cache)).clamp(0.0, 1.0);
    }
    sum / samples as f32
}

/// The codebook entries the TSP's VQ cache holds, as the fit finds best (96-128 fit
/// alike, 144 worse; 128 is half the codebook, 1 KB).
const VQ_CACHE: f32 = 128.0;

/// A sampler's planes (1/w, u/w, v/w) and K, with the D adjust (0: no mipmaps).
struct Planes {
    hz: Plane,
    hu: Plane,
    hv: Plane,
    k: f64,
}

impl Clone for Planes {
    fn clone(&self) -> Self {
        Planes { hz: self.hz, hu: self.hu, hv: self.hv, k: self.k }
    }
}

impl Sampler {
    fn planes(&self) -> &Planes {
        self.planes.get_or_init(|| {
            // At the TSP's precision (a texture's level turns on its rounding where D is a
            // power of two: round 7's 2 and 4 texels a pixel).
            let [hz, hu, hv] = Shade::tex_planes(&self.verts);
            let at = self.dcalc.then(|| (self.verts[0].x as f64, self.verts[0].y as f64));
            let k = if self.mips { crate::tsp::mip_k(&hz, &hu, &hv, self.su, self.sv, self.tsp, at) } else { 0.0 };
            Planes { hz, hu, hv, k: if k > 0.0 && k.is_finite() { k } else { 0.0 } }
        })
    }

    fn new(p: &Poly, vram: &Vram, scatter: &mut std::collections::HashMap<u32, f32, FastHash>) -> Option<Sampler> {
        if !p.isp.texture() {
            return None;
        }
        let t = Texture::new(p.tcw, p.tsp);
        // (Small textures cost nothing measurable, but super-sampled every pixel does.)
        if t.w * t.h <= 256 && p.tsp.0 & (1 << 12) == 0 {
            return None;
        }
        let class = if t.vq {
            4
        } else {
            match t.fmt {
                5 => 3,
                6 => 2,
                _ if !t.twiddled => 1,
                _ => 0,
            }
        };
        let filter = (p.tsp.0 >> 13) & 3;
        let sc = if class == 4 { *scatter.entry(p.tcw & 0x3FFF_FFFF).or_insert_with(|| vq_scatter(vram, &t)) } else { 0.0 };
        Some(Sampler { verts: p.verts, tsp: p.tsp.0, mips: t.has_mips(), dcalc: p.isp.0 & (1 << 20) != 0, ss: p.tsp.0 & (1 << 12) != 0, planes: std::cell::OnceCell::new(), su: t.w as f64, sv: t.h as f64, maxl: t.w.trailing_zeros(), coarser: (filter == 3) as u32, class, filter, scatter: sc, tcw: p.tcw & 0xFFFF_FFFF, tex: t })
    }

    /// At (x, y): whether a lower mip level than the top is read, and texels a pixel's
    /// log2 at the level read (along the screen axis that steps furthest, the TSP's length:
    /// the longer plus 0.414 of the shorter).
    fn at(&self, x: f64, y: f64) -> (bool, f64, u32) {
        let Planes { hz, hu, hv, k } = self.planes();
        let (hz, hu, hv, k) = (hz, hu, hv, *k);
        let z = hz.eval(x, y);
        if !(z.abs() > 1e-30) || !z.is_finite() {
            return (false, 0.0, 0);
        }
        let (u, v) = (hu.eval(x, y), hv.eval(x, y));
        let z2 = z * z;
        let ux = (hu.a * z - hz.a * u) / z2 * self.su;
        let uy = (hu.b * z - hz.b * u) / z2 * self.su;
        let vx = (hv.a * z - hz.a * v) / z2 * self.sv;
        let vy = (hv.b * z - hz.b * v) / z2 * self.sv;
        let len = |p: f64, q: f64| {
            let (p, q) = (p.abs(), q.abs());
            p.max(q) + 1697.0 / 4096.0 * p.min(q)
        };
        let f = len(ux, vx).max(len(uy, vy));
        let drop = if k > 0.0 { (mip_drop(k, 1.0 / z.abs(), self.maxl) + self.coarser).min(self.maxl) } else { 0 };
        // Super-sampling reads a level finer, its samples half a pixel apart.
        let (drop, f) = if self.ss { (drop.saturating_sub(1), f / 2.0) } else { (drop, f) };
        let f = f / (1u64 << drop) as f64;
        (drop > 0, if f > 0.0 && f.is_finite() { f.log2() } else { -10.0 }, drop)
    }

    fn uses(&self, lf: (bool, f64, u32), px: f64, tr: bool) -> TexUse {
        // The level read's bytes: its texels at the class's size (VQ: a byte an index of
        // 2x2 texels and the 2 KB codebook).
        let texels = (self.su / (1u64 << lf.2) as f64).max(1.0) * (self.sv / (1u64 << lf.2) as f64).max(1.0);
        let bytes = match self.class {
            0 | 1 => texels * 2.0,
            2 => texels,
            3 => texels / 2.0,
            _ => 2048.0 + texels / 4.0,
        };
        TexUse {
            key: self.class << 2 | ((self.filter != 0) as u8) << 1 | lf.0 as u8,
            tri: self.filter >= 2,
            tr,
            lf: lf.1 as f32,
            px: px as f32,
            ss: self.ss,
            pal32: false,
            scatter: self.scatter,
            lsize: bytes.log2() as f32,
        }
    }
}

/// Levels below the top the TSP reads at a pixel whose w is `w`, the polygon's K being `k`
/// (the shader's `mip_from`: w's and K's 8-bit mantissas, D = K w^2, floor(log2 D); at most
/// `maxl`, the 1x1 level).
fn mip_drop(k: f64, w: f64, maxl: u32) -> u32 {
    if !(w > 0.0 && w.is_finite()) {
        return 0;
    }
    let m8 = |x: f64| ((x / crate::fx::pow2(expo(x) - 7)) as u32, expo(x) + 1);
    let (mw, ew) = m8(w);
    let (mk, ek) = m8(k);
    let norm = |p: u32, e: &mut i32| {
        if p & 0x8000 != 0 {
            p >> 8
        } else {
            *e -= 1;
            p >> 7
        }
    };
    let mut e = 2 * ew;
    let m = norm(mw * mw, &mut e);
    e += ek;
    norm(m * mk, &mut e);
    let lod = e - 1;
    if lod < 0 { 0 } else { (lod as u32).min(maxl) }
}

/// [`VisEntry::tex_work`]'s costs: a round by class and filter, a row change, a
/// primitive, a port.
pub type TexCosts = ([f64; 2 * CLASSES], f64, f64, f64);

/// An entry that shows in a tile: its primitives that show a pixel, its pixels there, its
/// vertices; its parameters' address (the background's [`BG_KEY`]), which of its
/// primitives show (bit k its kth; the 16th on share the last), its cache-bypass bit and
/// whether it is textured;
/// its spans by length ([`run_class`]: those in rows of more than one primitive), and
/// their rows' crowding summed ([`crowding`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VisEntry {
    pub prims: u16,
    pub px: u16,
    pub verts: u8,
    pub key: u32,
    pub mask: u16,
    pub bypass: bool,
    pub tex: bool,
    pub runs: [u16; 7],
    pub crowd: f32,
    /// Its texel reads the TSP's cache does not have ([`TexCache`]): rounds of reads,
    /// SDRAM row changes, and a chip's words in a sample past its first; in the render
    /// and with the tile repeated; its texture's class and whether it is filtered
    /// (class << 1 | filtered).
    pub tex_n: [f32; 3],
    pub tex_s: [f32; 3],
    pub class: u8,
}

impl VisEntry {
    /// Its texel reads' work: `round` a round by class, `row` a row change, `port` a
    /// chip's word past its first.
    fn tex_work(&self, steady: bool, c: &TexCosts) -> f64 {
        let n = if steady { self.tex_s } else { self.tex_n };
        c.0[self.class as usize % (2 * CLASSES)] * n[0] as f64 + c.1 * n[1] as f64 + c.3 * n[2] as f64
    }

    /// Whether any of its texels are read from VRAM ([`Costs::tex_prim`]).
    fn tex_reads(&self, steady: bool) -> bool {
        (if steady { self.tex_s } else { self.tex_n })[0] >= 0.5
    }

    /// The spans' work beyond their pixels': each by its length, and `crowd` by its row.
    fn span_work(&self, run_cost: &[f64; 7], crowd: f64) -> f64 {
        self.runs.iter().zip(run_cost).map(|(&k, c)| k as f64 * c).sum::<f64>() + crowd * self.crowd as f64
    }
}

/// How much more a span costs in a row of `m` primitives (the background one of them),
/// 1 at 32: `hil/gen/sorter.recipe`'s quads a pixel wide and 16 or 32 rows tall cost 8.5
/// cycles a span among up to 9 in a row, 9.6 among 17, 11.4 among 25 and 14.1 among 32,
/// whether the primitives are cached or not; `(m / 32)^2.5` is within 0.4 of each. (Why
/// is not known: the spans reach the TSP a primitive at a time, [`tsp_pipe`].)
pub(crate) fn crowding(m: u32) -> f32 {
    (m.min(32) as f32 / 32.0).powf(2.5)
}

/// The translucent primitives of a tile the ISP holds from pass to pass (and so can skip
/// when a pass found them hidden): `hil/gen/trsort.recipe`'s hidden cells cost a pass
/// each up to about five layers of 32 triangles behind 4 or 8 strips that show, and
/// every later pass past that.
pub(crate) const ISP_CACHE: u32 = 176;

/// The background plane's [`VisEntry::key`].
pub const BG_KEY: u32 = 0x0FFF_FFFF;

/// The TSP's parameter cache: the 16 primitives set up last (`hil/gen/narrow.recipe` with
/// the span sorter off, `SPAN_SORT_CFG` 0: fifteen stripes and the background in a row
/// cost 20 a span, a sixteenth makes every span a 78-cycle setup). A key is a primitive:
/// an entry's parameters and which of its triangles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParamCache {
    keys: [u32; 16],
    len: u8,
}

impl ParamCache {
    /// Whether `key` is cached; it is the newest now either way (the oldest dropped).
    fn touch(&mut self, key: u32) -> bool {
        let n = self.len as usize;
        match self.keys[..n].iter().position(|&k| k == key) {
            Some(i) => {
                self.keys[..=i].rotate_right(1);
                true
            }
            None => {
                let m = (n + 1).min(16);
                self.keys[..m].rotate_right(1);
                self.keys[0] = key;
                self.len = m as u8;
                false
            }
        }
    }
}

/// A tile's work before texturing and [`Costs`]' terms, its textured pixels, and what
/// those terms count: triangles of polygon entries past each entry's first, modifier
/// volumes' entries and their triangles; and its textured entries.
#[derive(Clone, Debug, Default)]
pub struct TileFeatures {
    pub tile: Tile,
    pub tex: Vec<TexUse>,
    pub tex_entries: u32,
    pub extra_tris: u32,
    /// [opaque, translucent] modifier volumes' entries and triangles.
    pub mod_entries: [u32; 2],
    pub mod_tris: [u32; 2],
    /// Polygon entries that cover some of the tile and that only touch its edge;
    /// translucent polygons' rows and pixels (their number is `tile.tr`); the partial
    /// surfaces' runs ([`RUN_COST`]); opaque entries that show a pixel.
    pub isp_entries: u32,
    pub isp_edges: u32,
    pub tr_rows: u32,
    pub tr_px: f64,
    pub runs: [u32; 7],
    pub vis_entries: u32,
    /// The opaque and punch-through primitives (a triangle, a quad array's quad) of the
    /// entries that reach inside the tile, those entries, the primitives of entries only
    /// at its edge, and the rows of the tile each primitive has a pixel in (hidden or
    /// not): the ISP's ([`Costs::isp_fetch`]).
    pub op_prims: u32,
    pub op_entries: u32,
    pub op_edge_prims: u32,
    pub op_prim_rows: u32,
    /// The translucent primitives of entries that reach inside the tile and the rows
    /// their boxes reach (the ISP's first pass); the rows of those that show anywhere,
    /// among the first [`ISP_CACHE`] (each later pass's); and those past it, with
    /// their rows (fetched again each later pass).
    pub tr_prims: u32,
    pub tr_prim_rows: u32,
    pub tr_later_rows: u32,
    pub tr_uncached: u32,
    pub tr_uncached_rows: u32,
    /// The render's [`mem_class`], and the vertices of the opaque and punch-through
    /// entries the ISP fetches ([`Costs::bus_isp`]).
    pub mem_class: u8,
    pub op_verts: u32,
    /// The spans that show (a row of the tile one primitive covers is one).
    pub spans: u32,
    /// The translucent primitives' visible spans by length ([`run_class`]).
    pub tr_runs: [u32; 7],
    /// The entries that show: the opaque and punch-through ones in the order the
    /// tile's rows meet them (the background one), then the translucent ones in their
    /// list's order ([`tsp_pipe`]).
    pub vis_op: Vec<VisEntry>,
    pub vis_tr: Vec<VisEntry>,
    /// Aligned pixel pairs across whose two pixels show different triangles
    /// ([`Costs::mix2`]).
    pub mix2: u32,
    /// Translucent entries (all, the depth test not applied) and the most translucent
    /// layers over a pixel, before and after the opaque surfaces' depth test.
    pub tr_entries: u32,
    pub tr_layers: u32,
    pub tr_layers_vis: u32,
    /// Translucent polygons presorted (`ISP_FEED_CFG` bit 0 or the region's Pre Sort): the
    /// ISP takes each once, in order, instead of once a layer (`tr_presort`).
    pub presort: bool,
    /// The rows with a pixel of each triangle (the ISP works a row of a triangle at a time).
    pub isp_rows: u32,
    /// The rows modifier volumes' triangles' boxes reach.
    pub mod_rows: u32,
    /// The rows with a pixel of each translucent triangle.
    pub tr_tri_rows: u32,
    /// Entries of polygons with two volumes (the shadow bit, outside cheap-shadow mode).
    pub two_vol_entries: u32,
    /// Textured entries (that show) whose texture the tile before did not use: their
    /// first reads find the texture cache cold.
    pub tex_new: u32,
}

/// A render's tiles' work before texturing and their textured pixels ([`features`]), and
/// the display's line in bytes.
#[derive(Clone, Debug, Default)]
pub struct Features {
    pub tiles: Vec<TileFeatures>,
    pub display_line: u32,
}

/// The pixels a render textures and what [`COSTS`] charges for them, by kind:
/// (description, pixels, TSP cycles), dearest first.
pub fn texture_histogram(vram: &Vram, regs: RegDump<'_>) -> Vec<(String, f64, f64)> {
    let mut m: std::collections::BTreeMap<(u8, bool, bool, i32), (f64, f64)> = Default::default();
    for t in features(vram, regs).tiles {
        for u in &t.tex {
            let e = m.entry((u.key, u.tri, u.tr, (u.lf * 2.0).round() as i32)).or_default();
            e.0 += u.px as f64;
            e.1 += COSTS.price(u).0;
        }
    }
    let mut v: Vec<_> = m
        .into_iter()
        .map(|((key, tri, tr, l), (px, c))| {
            let d = format!(
                "{} {} {} {} f={:.2}",
                if tr { "TR" } else { "OP" },
                CLASS_NAMES[(key >> 2) as usize],
                if tri { "tri" } else if key & 2 != 0 { "bil" } else { "point" },
                if key & 1 != 0 { "lower" } else { "top" },
                2f64.powf(l as f64 / 2.0)
            );
            (d, px, c)
        })
        .collect();
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v
}




/// An opaque entry's shape index when it has no texture to count.
const NO_TEX: u32 = u32::MAX;

/// A fast hash for the count's maps (FxHash's multiply-rotate: the keys are VRAM
/// addresses, not attacker-chosen).
#[derive(Default, Clone, Copy)]
struct FastHash;

impl std::hash::BuildHasher for FastHash {
    type Hasher = FastHasher;
    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}

struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64);
    }
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64);
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}


/// A run's class by its pixels ([`RUN_COST`]'s).
pub(crate) fn run_class(len: u32) -> usize {
    match len {
        0..=1 => 0,
        2 => 1,
        3 => 2,
        4..=5 => 3,
        6..=8 => 4,
        9..=16 => 5,
        _ => 6,
    }
}

/// A tile's partial runs by length ([`RUN_COST`]'s classes): each row's runs of one
/// primitive, rows of one primitive left out.
pub(crate) fn run_counts<T: PartialEq + Copy>(owner: &[[T; 32]; 32]) -> [u32; 7] {
    let mut all = [0u32; 7];
    for row in owner {
        let mut start = 0;
        let mut runs = [0u32; 7];
        let mut n = 0;
        for c in 1..=32 {
            if c == 32 || row[c] != row[start] {
                let len = c - start;
                if len < 32 {
                    runs[run_class(len as u32)] += 1;
                }
                n += 1;
                start = c;
            }
        }
        if n > 1 {
            for (a, k) in all.iter_mut().zip(runs) {
                *a += k;
            }
        }
    }
    all
}

pub fn run_cost(runs: &[u32; 7], table: &Costs) -> f64 {
    (runs.iter().zip(table.run_cost).map(|(&k, c)| k as f64 * c).sum::<f64>() - table.run_slack).max(0.0)
}


/// The tiles (region-array entries) a render has, cheaply: [`work`] counts the same ones.
/// (On the console's own VRAM: a frame on its way to where the region array is lands.)
pub fn tiles(vram: &mut Vram, regs: RegDump<'_>) -> usize {
    let cfg = Config::from_regs(regs);
    objlist::regions_with(|a| vram.load32_32(a), cfg.region_base, cfg.region_type2).iter().filter(|r| r.flush || r.lists.iter().any(|l| l.is_some())).count()
}

/// Cycles from `STARTRENDER` before which a render of `tiles` tiles cannot raise a done
/// bit: each tile takes at least the opaque pass, and ISP done comes at most ~32k cycles
/// before TSP done (14.7 tiles of one pass; fewer, of more passes, with translucency).
pub fn earliest(tiles: usize) -> u64 {
    ((FIXED + TSP_OPAQUE * tiles as f64) as u64).saturating_sub(40_000)
}

/// The fitted texture costs ([`Costs::cost`]).
#[rustfmt::skip]
const TEX_COST: [[[[f64; KNOTS.len()]; 2]; 2]; CLASSES] = [
    // tw16
    [
        [[0.0000, 0.0924, 0.3126, 0.5586, 0.8363, 1.1481, 1.4932, 1.8680, 2.2670, 2.6831, 3.1093, 3.5393], [0.0662, 0.1051, 0.1431, 0.1787, 0.2102, 0.2364, 0.2564, 0.2701, 0.2782, 0.2820, 0.2831, 0.2831]], // point: top, lower
        [[0.0000, 0.1154, 0.4016, 0.7225, 1.0861, 1.4957, 1.9506, 2.4460, 2.9744, 3.5265, 4.0924, 4.6636], [0.0000, 0.0407, 0.1840, 0.3485, 0.5400, 0.7613, 1.0127, 1.2920, 1.5948, 1.9147, 2.2449, 2.5790]], // bilinear: top, lower
    ],
    // lin16
    [
        [[0.0000, 0.0559, 0.1980, 0.3578, 0.5393, 0.7443, 0.9726, 1.2219, 1.4883, 1.7672, 2.0533, 2.3423], [0.2588, 0.8819, 1.5052, 2.1291, 2.7540, 3.3802, 4.0079, 4.6370, 5.2675, 5.8989, 6.5309, 7.1632]], // point: top, lower
        [[0.0000, 0.2548, 1.2342, 2.3635, 3.6816, 5.2080, 6.9439, 8.8725, 10.9615, 13.1675, 15.4430, 17.7454], [5.8346, 5.9040, 5.9735, 6.0435, 6.1142, 6.1859, 6.2586, 6.3324, 6.4071, 6.4826, 6.5585, 6.6346]], // bilinear: top, lower
    ],
    // pal8
    [
        [[0.0000, 0.0375, 0.1267, 0.2263, 0.3390, 0.4658, 0.6064, 0.7595, 0.9229, 1.0936, 1.2687, 1.4454], [0.0000, 0.3389, 0.7175, 1.1042, 1.5007, 1.9077, 2.3249, 2.7514, 3.1852, 3.6244, 4.0667, 4.5102]], // point: top, lower
        [[0.0000, 0.0441, 0.1651, 0.3017, 0.4578, 0.6350, 0.8329, 1.0498, 1.2820, 1.5254, 1.7753, 2.0278], [0.0000, 0.3529, 0.7422, 1.1390, 1.5448, 1.9603, 2.3852, 2.8186, 3.2588, 3.7039, 4.1519, 4.6010]], // bilinear: top, lower
    ],
    // pal4
    [
        [[0.3756, 0.3299, 0.2847, 0.2405, 0.1982, 0.1585, 0.1219, 0.0889, 0.0594, 0.0334, 0.0100, 0.0000], [0.0000, 0.0778, 0.1646, 0.2533, 0.3441, 0.4374, 0.5330, 0.6307, 0.7300, 0.8306, 0.9319, 1.0334]], // point: top, lower
        [[0.0000, 0.0196, 0.0640, 0.1134, 0.1691, 0.2314, 0.3002, 0.3749, 0.4545, 0.5375, 0.6225, 0.7083], [0.0000, 0.0949, 0.1949, 0.2959, 0.3982, 0.5019, 0.6070, 0.7132, 0.8203, 0.9282, 1.0365, 1.1449]], // bilinear: top, lower
    ],
    // vq
    [
        [[0.0000, 0.2309, 0.6151, 1.0461, 1.5457, 2.1304, 2.8084, 3.5781, 4.4279, 5.3381, 6.2851, 7.2467], [0.0857, 0.0792, 0.0727, 0.0664, 0.0604, 0.0547, 0.0494, 0.0445, 0.0400, 0.0357, 0.0317, 0.0277]], // point: top, lower
        [[0.0250, 0.2083, 0.4014, 0.6193, 0.8776, 1.1893, 1.5616, 1.9945, 2.4809, 3.0079, 3.5597, 4.1214], [0.0000, 0.0674, 0.1483, 0.2320, 0.3190, 0.4094, 0.5032, 0.6000, 0.6991, 0.7999, 0.9017, 1.0038]], // bilinear: top, lower
    ],
];

/// VQ's more at scattered indices ([`Costs::vq_scatter`]).
#[rustfmt::skip]
const VQ_SCATTER: [[[f64; KNOTS.len()]; 2]; 2] = [
    [[0.4379, 0.4344, 0.4302, 0.4240, 0.4146, 0.4008, 0.3821, 0.3583, 0.3300, 0.2982, 0.2644, 0.2297], [1.1857, 1.4880, 1.7880, 2.0824, 2.3674, 2.6401, 2.8990, 3.1438, 3.3764, 3.5996, 3.8171, 4.0323]], // point: top, lower
    [[0.0846, 0.2758, 0.4652, 0.6497, 0.8259, 0.9909, 1.1426, 1.2807, 1.4064, 1.5224, 1.6324, 1.7399], [7.6252, 6.8113, 6.0051, 5.2177, 4.4610, 3.7440, 3.0715, 2.4428, 1.8521, 1.2898, 0.7446, 0.2060]], // bilinear: top, lower
];

/// The texture costs the count uses (`examples/texfit` fits them: see its notes).
pub static COSTS: Costs = Costs {
    cost: TEX_COST,
    vq_scatter: VQ_SCATTER,
    mem: [0.787, 0.858, 0.604, 0.994, 0.840],
    mem_entry: 73.1,
    tr_hide: 2.2874,
    tex_entry: 0.0,
    isp_mod_entry: [13.1115, 0.0],
    isp_mod_tri: [10.1431, 0.0],
    tsp_trmod: 19.3656,
    isp_edge: 19.0953,
    tr_poly: 7.4673,
    tr_row: 0.4167,
    tr_pixel: 1.9397,
    run_scale: 1.0,
    overlap: 0.000,
    isp_pt: 4579.1778,
    mod_row: 1.2029,
    isp_sort_mod: 34.1638,
    tr_base: 19.7555,
    tr_pass: 277.5634,
    tr_slack: 3514.2055,
    isp_tile: 185.9428,
    isp_ahead: 0.0,
    mix2: 0.6174,
    isp_fetch: 33.3959,
    isp_fetch_free: 201.5825,
    isp_op_entry: 1.122,
    isp_prim_row: 1.9638,
    tri_floor: 78.0,
    tex_setup: 96.0,
    tex_round: [3.0167, 3.1283, 2.3795, 0.3672, 3.2304, 1.8422, 1.2282, 2.4787, 3.4419, 2.0554],
    tex_row: 17.3987,
    tex_prim: 29.1368,
    tex_port: 1.8987,
    tex_old: 0.0,
    mem_bil: 0.827,
    bus_isp: 8.5605,
    bus_vis: [8.0073, 0.0, 0.0, 2.365, 5.8687, 6.8977, 9.253, 6.2389, 7.4877, 0.0, 0.0, 0.0],
    bus_free: 228.7189,
    half_frac: 0.6729,
    crowd: 3.7533,
    group: 0.3255,
    group_crowd: 34.7522,
    isp_span: 3.1857,
    tr_run: 1.0185,
    run_cost: RUN_COST,
    run_slack: RUN_SLACK,
    isp_hide: 1e9,
    mem_stage: 0.0,
    fixed: FIXED,
    ss_px: SS_PX,
    presort_tr: PRESORT_TR,
    pal32_px: PAL32_PX,
    size: [0.0, 1.0, 1.0277, 0.6885, 1.0276, 1.3492, 1.0289, 1.0297],
    tex_cold: 0.0,
};

/// Count the work of the render the registers and VRAM describe: [`price`] of its
/// [`features`], priced in the count's threads. A run of tiles is priced from an empty
/// parameter cache; its first tiles are kept, with the cache after each, and priced
/// again from what the run before left until the cache is the same (after sixteen
/// cached primitives at the latest: from there the run's prices are the render's).
pub fn work(vram: &Vram, regs: RegDump<'_>) -> Work {
    struct Run {
        tiles: Vec<Tile>,
        head: Vec<(TileFeatures, ParamCache)>,
        end: ParamCache,
    }
    let (runs, display_line) = counted(vram, regs, false, |fs| {
        let mut run = Run { tiles: Vec::with_capacity(fs.len()), head: Vec::new(), end: ParamCache::default() };
        let mut full = false;
        for f in fs {
            run.tiles.push(price_tile_after(&f, &COSTS, Some(&mut run.end)));
            if !full {
                full = run.end.len as usize == run.end.keys.len();
                run.head.push((f, run.end));
            }
        }
        run
    });
    let mut tiles = Vec::with_capacity(runs.iter().map(|r| r.tiles.len()).sum());
    let mut cache = ParamCache::default();
    for (k, mut run) in runs.into_iter().enumerate() {
        let mut same = k == 0;
        if !same {
            for (i, (f, after)) in run.head.iter().enumerate() {
                run.tiles[i] = price_tile_after(f, &COSTS, Some(&mut cache));
                if cache == *after {
                    same = true;
                    break;
                }
            }
        }
        // (Not the same by its end: the whole run was priced again, `cache` is its end.)
        if same {
            cache = run.end;
        }
        tiles.append(&mut run.tiles);
    }
    work_of(tiles, display_line, &COSTS)
}

fn work_of(tiles: Vec<Tile>, display_line: u32, table: &Costs) -> Work {
    Work { tiles, display_line, overlap: table.overlap, isp_hide: table.isp_hide, isp_ahead: table.isp_ahead, mem_stage: table.mem_stage > 0.5, fixed: table.fixed }
}

/// [`Features`] priced with `table`.
pub fn price(f: &Features, table: &Costs) -> Work {
    // (The parameter cache from tile to tile, as the region array has them.)
    let mut cache = ParamCache::default();
    work_of(f.tiles.iter().map(|t| price_tile_after(t, table, Some(&mut cache))).collect(), f.display_line, table)
}

/// A tile's work at `table`'s costs.
pub fn price_tile(t: &TileFeatures, table: &Costs) -> Tile {
    price_tile_after(t, table, None)
}

/// A tile's work in a render, `cache` what the tiles before left in the TSP's parameter
/// cache (and this one leaves); with none, the tile repeated (its own primitives cached
/// from the time before, as far as sixteen go).
pub fn price_tile_after(t: &TileFeatures, table: &Costs, cache: Option<&mut ParamCache>) -> Tile {
    let mut tile = t.tile;
    // A textured entry's memory work: a fixed part, the rest a share of the texels'
    // (round 1's display-on times: point and bilinear 565 agree only so).
    tile.tsp += table.tex_entry * t.tex_entries as f64 + table.tex_cold * t.tex_new as f64;
    tile.mem += table.mem_entry * t.tex_entries as f64;
    // The ISP's opaque and punch-through work: the longer of its fetches and its rows.
    let fetch = table.isp_fetch * t.op_prims as f64 + table.isp_op_entry * t.op_entries as f64 + table.isp_edge * t.op_edge_prims as f64 - table.isp_fetch_free;
    tile.isp += fetch.max(table.isp_prim_row * t.op_prim_rows as f64) + table.isp_tile - ISP_TILE + table.isp_span * t.spans.saturating_sub(32) as f64;
    // Its translucent passes: the first as the opaque one, then one more for every two
    // layers that show past the first two.
    let passes = if t.presort { 1.0 } else { (t.tr_layers_vis as f64 / 2.0).ceil().max(1.0) };
    let mut waits = 0.0;
    if t.tr_prims > 0 {
        let first = (table.isp_fetch * t.tr_prims as f64).max(table.isp_prim_row * t.tr_prim_rows as f64);
        let later = table.tr_pass + table.isp_prim_row * t.tr_later_rows as f64 + (table.isp_fetch * t.tr_uncached as f64).max(table.isp_prim_row * t.tr_uncached_rows as f64);
        tile.isp += table.tr_base + first + (passes - 1.0) * later;
        waits = (passes - 1.0) * (later - table.tr_slack).max(0.0);
    }
    for k in 0..2 {
        tile.isp += table.isp_mod_entry[k] * t.mod_entries[k] as f64 + table.isp_mod_tri[k] * t.mod_tris[k] as f64;
    }
    if t.tile.pt > 0 {
        tile.isp += table.isp_pt;
    }
    tile.isp += table.mod_row * t.mod_rows as f64;
    tile.isp += table.isp_sort_mod * t.mod_entries[1] as f64 * passes;
    // The TSP: each pass's pixel work (the textures', the short runs'; with the
    // parameters on the framebuffer's chip, their reads'), shared among the primitives
    // that show by their pixels, behind their setups ([`tsp_pipe`]).
    let same = [0.0, table.half_frac, 1.0][t.mem_class.min(2) as usize];
    let bus = if same > 0.0 {
        let vis: f64 = t.vis_op.iter().map(|e| e.verts as f64 * table.bus_vis[ppp_bin(e.px as u32, e.prims as u32)]).sum();
        same * (table.bus_isp * t.op_verts as f64 + vis - table.bus_free).max(0.0)
    } else {
        0.0
    };
    let mut op = tile.tsp + table.mix2 * t.mix2 as f64 + bus;
    let tr_tsp = table.tr_poly * t.tile.tr as f64 + table.tr_row * t.tr_rows as f64 + table.tr_pixel * t.tr_px;
    let mut tr = if t.presort { table.presort_tr * tr_tsp } else { tr_tsp } + table.tsp_trmod * t.mod_entries[1] as f64;
    // The spans' own work, each primitive's with it (a narrow primitive's spans are
    // shaded while the next is set up: `hil/gen/sorter.recipe`'s quads of up to 4 rows
    // cost a setup each however many share their rows): the opaque runs' less the
    // tile's first ([`RUN_SLACK`]).
    let op_runs: f64 = t.runs.iter().zip(table.run_cost).map(|(&k, c)| k as f64 * c).sum();
    let op_scale = if op_runs > 0.0 { table.run_scale * (op_runs - table.run_slack).max(0.0) / op_runs } else { 0.0 };
    let op_cost = table.run_cost.map(|c| c * op_scale);
    let tr_cost = table.run_cost.map(|c| c * table.tr_run * if t.presort { table.presort_tr } else { 1.0 });
    for u in &t.tex {
        let (ts, m) = table.price(u);
        let (ts, m) = (ts * table.tex_old, m * table.tex_old);
        let ts = ts + if u.ss { table.ss_px[(u.key >> 1 & 1) as usize] * u.px as f64 } else { 0.0 } + if u.pal32 { table.pal32_px * u.px as f64 } else { 0.0 };
        if u.tr {
            tr += ts;
        } else {
            op += ts;
        }
        tile.mem += m;
    }
    let tex = (table.tex_round, table.tex_row, table.tex_prim, table.tex_port);
    let passes = [
        Pass { vis: &t.vis_op, work: op, run_cost: op_cost, crowd: table.crowd, group: [table.group, table.group_crowd], tex },
        Pass { vis: &t.vis_tr, work: tr, run_cost: tr_cost, crowd: table.crowd, group: [table.group, table.group_crowd], tex },
    ];
    // (The memory's share of the reads the cache does not have.)
    let steady = cache.is_none();
    for (e, c) in t.vis_op.iter().chain(&t.vis_tr).map(|e| (e, &tex)) {
        // (A filtered texture's by round 1's tex_565_bil with the display on.)
        let share = if e.class & 1 == 1 { table.mem_bil } else { table.mem[(e.class as usize >> 1) % CLASSES] };
        tile.mem += share * e.tex_work(steady, c);
    }
    tile.tsp = match cache {
        Some(c) => tsp_pipe(&passes, [table.tri_floor, table.tex_setup], c, false),
        None => tsp_pipe(&passes, [table.tri_floor, table.tex_setup], &mut ParamCache::default(), true),
    } + waits;
    tile
}

/// The primitives the TSP's setup may be ahead of its pixel stage: sixteen through the
/// parameter cache, eight for those that bypass it (`hil/gen/narrow.recipe`'s cells
/// with the bypass bit: of 16, 24 and 32 small triangles over the background all but
/// eight cost their setups; without it, all but sixteen).
const TSP_AHEAD: [usize; 2] = [16, 8];

/// A pass of a tile for the TSP: the entries that show, the pixel work they share by
/// their pixels, and what their spans cost each ([`VisEntry::span_work`]).
pub struct Pass<'a> {
    pub vis: &'a [VisEntry],
    pub work: f64,
    pub run_cost: [f64; 7],
    pub crowd: f64,
    pub group: [f64; 2],
    /// [`VisEntry::tex_work`]'s costs.
    pub tex: TexCosts,
}

/// A tile's TSP time, its opaque and translucent passes'. The span sorter hands
/// the TSP a primitive's spans together, the primitives in the order the rows meet them
/// (a strip's triangles together). The TSP sets a primitive up (`setup` cycles: 78,
/// `hil/gen/thin.recipe`, whatever its size; 96 a textured one,
/// `hil/gen/texsetup.recipe`) unless it is in the parameter cache
/// ([`ParamCache`]; a primitive with the bypass bit never is), and then shades its
/// pixels, the setups ahead of the pixels by up to [`TSP_AHEAD`] primitives. So a tile
/// of many small primitives takes `setup` each, one of few its pixel work, and small
/// ones after long work the setups less what the work before hid.
///
/// `steady`: the tile repeated (as `hil/tests/frame_replay` times one), its time once
/// the cache holds what the time before left. Otherwise in a render, after the tiles
/// that left `cache`: the tile once from that cache, the pipeline as full as the same
/// tile before it would leave it.
pub fn tsp_pipe(passes: &[Pass; 2], setup: [f64; 2], cache: &mut ParamCache, steady: bool) -> f64 {
    let prims = |v: &[VisEntry]| v.iter().map(|e| e.prims as usize).sum::<usize>();
    let span_work = |p: &Pass| p.vis.iter().map(|e| e.span_work(&p.run_cost, p.crowd) + e.tex_work(steady, &p.tex)).sum::<f64>();
    // (Nothing to set up ahead of: the work alone.)
    if passes.iter().all(|p| prims(p.vis) == 0) || setup[0] <= 0.0 {
        return passes.iter().map(|p| p.work + span_work(p)).sum();
    }
    let px = |v: &[VisEntry]| v.iter().map(|e| e.px as f64).sum::<f64>().max(1.0);
    let rates = [passes[0].work / px(passes[0].vis), passes[1].work / px(passes[1].vis)];
    // (Work with no primitive to carry it: after the rest.)
    let loose: f64 = passes.iter().filter(|p| prims(p.vis) == 0).map(|p| p.work).sum();
    // When the pixels of the last primitives set up started: a setup waits for the one
    // TSP_AHEAD before it to start its pixels.
    let mut started = [0.0f64; 16];
    let mut setups = 0usize;
    let (mut ready, mut end) = (0.0f64, 0.0f64);
    let mut ends = [0.0f64; 3];
    let before = *cache;
    let rounds = if steady { 3 } else { 2 };
    for (pass, e) in ends.iter_mut().enumerate().take(rounds) {
        if !steady && pass == 1 {
            *cache = before;
        }
        for (p, rate) in passes.iter().zip(rates) {
            for entry in p.vis {
                // (Before a primitive's spans: more in crowded rows.)
                let group = if entry.key == BG_KEY || entry.crowd == 0.0 {
                    if entry.key == BG_KEY { 0.0 } else { p.group[0] }
                } else {
                    let spans = entry.runs.iter().map(|&k| k as u32).sum::<u32>().max(1);
                    p.group[0] + p.group[1] * entry.crowd as f64 / spans as f64
                };
                let w = (rate * entry.px as f64 + entry.span_work(&p.run_cost, p.crowd) + entry.tex_work(steady, &p.tex)) / entry.prims.max(1) as f64 + group;
                // (A primitive set up whose texels are read: [`Costs::tex_prim`].)
                let reads = if entry.tex_reads(steady) { p.tex.2 } else { 0.0 };
                // (Each primitive that shows: the mask's bits, or as many as there are.)
                let exact = entry.mask.count_ones() == entry.prims as u32;
                let mut mask = entry.mask;
                for k in 0..entry.prims as u32 {
                    let index = if exact { mask.trailing_zeros() } else { k.min(15) };
                    mask &= mask.wrapping_sub(1);
                    let cached = !entry.bypass && cache.touch(entry.key.wrapping_mul(16).wrapping_add(index));
                    let start = if cached {
                        end
                    } else {
                        // Set up once the setup before is done and the one TSP_AHEAD
                        // before has started its pixels; shaded once set up and the
                        // pixels before are done.
                        let ahead = TSP_AHEAD[entry.bypass as usize];
                        let gate = if setups >= ahead { started[(setups - ahead) % 16] } else { 0.0 };
                        ready = ready.max(gate) + setup[entry.tex as usize];
                        let start = ready.max(end);
                        started[setups % 16] = start;
                        setups += 1;
                        start + reads
                    };
                    end = start + w;
                }
            }
        }
        end += loose;
        *e = end;
    }
    ends[rounds - 1] - ends[rounds - 2]
}

/// The work of each tile of the render the registers and VRAM describe, before texturing,
/// and the pixels it textures.
pub fn features(vram: &Vram, regs: RegDump<'_>) -> Features {
    let (runs, display_line) = counted(vram, regs, true, |fs| fs);
    Features { tiles: runs.into_iter().flatten().collect(), display_line }
}

/// The tiles' features in runs (a thread's each, in the region array's order) through
/// `each`, and the display's line length in bytes.
fn counted<T: Send>(vram: &Vram, regs: RegDump<'_>, steady: bool, each: impl Fn(Vec<TileFeatures>) -> T + Sync) -> (Vec<T>, u32) {
    let cfg = Config::from_regs(regs);
    let write = match regs.get(r::FB_W_CTRL) & 7 {
        0..=3 => WRITE_16,
        _ => WRITE_32,
    };
    let h = if cfg.pixel_center { 0.5 } else { 0.0 };
    let two_vol = cfg.cheap_shadow.is_none();
    // KOS's first region: nothing in it and nothing written (its cost is in FIXED).
    let regions: Vec<objlist::Region> =
        objlist::regions(vram, cfg.region_base, cfg.region_type2).into_iter().filter(|r| r.flush || r.lists.iter().any(|l| l.is_some())).collect();
    // A paletted texel's colour from an ARGB8888 palette ([`Costs::pal32_px`]).
    let pal32 = regs.get(r::PAL_RAM_CTRL) & 3 == 3;
    // Where the parameters are against the framebuffer written ([`mem_class`]).
    let class = mem_class(regs.get(r::PARAM_BASE), regs.get(r::FB_W_SOF1));
    let scene = Scene { vram, cfg: &cfg, write, h, two_vol, steady };
    let done = |mut fs: Vec<TileFeatures>| -> T {
        for t in fs.iter_mut() {
            if pal32 {
                for u in t.tex.iter_mut() {
                    u.pal32 = matches!(u.key >> 2, 2 | 3);
                }
            }
            t.mem_class = class;
        }
        each(fs)
    };
    // The tiles in runs of [`COUNT_RUN`], each run its own polygons' shapes (those across
    // a run's edge twice). The runs are the same on every host, however many cores it
    // has: a run starts with the texture cache empty ([`TexCache`]; the words the tile
    // before left would save its first tile a few reads), so where they start is part of
    // the count.
    let runs: Vec<&[objlist::Region]> = regions.chunks(COUNT_RUN).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(COUNT_THREADS).min(runs.len());
    let tiles = if threads <= 1 {
        runs.iter().map(|c| done(tiles_of(scene, c))).collect()
    } else {
        // (The console's thread may be waiting for the count.)
        in_two_passes(
            &runs,
            threads,
            |regions| regions.len(),
            |regions, shaded| {
                let mut pixels = Pixels::new(scene);
                for reg in *regions {
                    shaded(pixels.tile(reg));
                }
            },
            || Texels::new(scene),
            |texels, tile| texels.tile(tile),
            done,
        )
    };
    (tiles, ((regs.get(r::FB_R_SIZE) & 0x3FF) + 1) * 4)
}

/// Runs of work in two passes, on `threads` threads: each run's `first` pass hands out
/// its `len` items in order, its second pass (`second`, with a state `second_new` makes,
/// the run's own) takes them in that order, and `done` has the run's results. What each
/// run gives is what one thread doing its passes one after the other would: its place
/// in the answer is its place in `runs`.
///
/// A run's first pass is one thread's from end to end. Its second is any thread's that
/// has no first pass to take, beside the run's first pass if that is still going. So no
/// thread is a whole run behind the others: with a run's two passes one after the other
/// on one thread, and more runs than threads, the count took as long as two runs.
/// (Measured no better: a thread doing its own run's second pass before another run's
/// first; the second pass with the most waiting first; each thread starting two more,
/// which was worse.)
fn in_two_passes<R: Sync, M: Send, S: Send, O: Send, T: Send>(
    runs: &[R],
    threads: usize,
    len: impl Fn(&R) -> usize + Sync,
    first: impl Fn(&R, &mut dyn FnMut(M)) + Sync,
    second_new: impl Fn() -> S + Sync,
    second: impl Fn(&mut S, M) -> O + Sync,
    done: impl Fn(Vec<O>) -> T + Sync,
) -> Vec<T> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    use std::sync::{Condvar, Mutex};
    struct Run<'a, R, M, S, O, T> {
        run: &'a R,
        /// The first pass: taken once, by the thread that does it.
        taken: AtomicBool,
        /// Its items not yet through the second pass, in order.
        waiting: Mutex<std::collections::VecDeque<M>>,
        /// The second pass's state (made by the first thread to do some of it) and what
        /// it has made.
        second: Mutex<(Option<S>, Vec<O>)>,
        out: Mutex<Option<T>>,
        done: AtomicBool,
    }
    let runs: Vec<Run<R, M, S, O, T>> =
        runs.iter().map(|run| Run { run, taken: AtomicBool::new(false), waiting: Mutex::default(), second: Mutex::new((None, Vec::with_capacity(len(run)))), out: Mutex::new(None), done: AtomicBool::new(false) }).collect();
    // The runs not done yet, and where a thread with nothing to do waits for an item or
    // for the end (not looking again and again: the console's thread shares the host's
    // cores with these).
    let left = AtomicUsize::new(runs.len());
    let idle = (Mutex::new(()), Condvar::new());
    // Run `i`'s second pass, as far as its items have come, unless another thread is on
    // it; whether it did any.
    let second_of = |i: usize| -> bool {
        let run = &runs[i];
        let Ok(mut pass) = run.second.try_lock() else { return false };
        let (state, made) = &mut *pass;
        let before = made.len();
        // (The lock on the waiting items is let go before each is worked on.)
        while let Some(item) = { let mut waiting = run.waiting.lock().unwrap(); waiting.pop_front() } {
            made.push(second(state.get_or_insert_with(&second_new), item));
        }
        if made.len() == len(run.run) && !run.done.load(Relaxed) {
            *state = None;
            *run.out.lock().unwrap() = Some(done(std::mem::take(made)));
            run.done.store(true, Relaxed);
            if left.fetch_sub(1, Relaxed) == 1 {
                // (With the lock, so that no thread is between its look and its wait.)
                let _held = idle.0.lock().unwrap();
                idle.1.notify_all();
            }
            return true;
        }
        made.len() > before
    };
    let work = |mine: usize| {
        let from_mine = || (0..runs.len()).map(|k| (mine + k) % runs.len());
        loop {
            // A run nobody has taken, this thread's own first: its first pass.
            if let Some(run) = from_mine().map(|i| &runs[i]).find(|run| !run.taken.swap(true, Relaxed)) {
                first(run.run, &mut |item| {
                    run.waiting.lock().unwrap().push_back(item);
                    idle.1.notify_one();
                });
                continue;
            }
            // Else the second passes that have items waiting and no thread on them.
            if from_mine().filter(|&i| !runs[i].done.load(Relaxed)).fold(false, |some, i| second_of(i) | some) {
                continue;
            }
            // Every pass has a thread on it and nothing waits. (An item handed out between
            // the look above and the wait is its own thread's to take up, or the thread's
            // on its run's second pass, which looks again: the time is for this thread
            // to help with it all the same.)
            let held = idle.0.lock().unwrap();
            if left.load(Relaxed) == 0 {
                break;
            }
            drop(idle.1.wait_timeout(held, std::time::Duration::from_millis(1)).unwrap());
        }
    };
    std::thread::scope(|sc| {
        for mine in 1..threads {
            let work = &work;
            sc.spawn(move || work(mine));
        }
        work(0);
    });
    runs.into_iter().map(|run| run.out.into_inner().unwrap().expect("every run is done")).collect()
}

/// How a render's parameter reads and its framebuffer writes meet in VRAM, two 4 MB
/// SDRAM chips on the 32-bit path (`hil/gen/probe8.recipe`: the same tiles of 8x8 quads
/// cost 2500 with the parameters on the other chip, either half; ~2990 on the
/// framebuffer's chip in its other half; ~3270 in the same half): 0 on different chips,
/// 1 the same chip's other half, 2 the same half.
pub fn mem_class(param_base: u32, fb_w_sof: u32) -> u8 {
    let (p, f) = (param_base & 0x7F_FFFF, fb_w_sof & 0x7F_FFFF);
    if p >> 22 != f >> 22 {
        0
    } else if p >> 21 != f >> 21 {
        1
    } else {
        2
    }
}

/// Threads the count splits its runs over (at most), and the tiles of a run.
const COUNT_THREADS: usize = 16;
const COUNT_RUN: usize = 16;



/// A tile's time: the longest of its ISP, TSP and memory work (the memory's slowed by
/// `slow` while the display reads), `overlap` of the shorter of the ISP's and TSP's, and
/// what of the shorter of the ISP's and the rest is more than `hide` (they overlap at most
/// that much: [`Costs::isp_hide`]).
pub fn tile_time(t: &Tile, slow: f64, overlap: f64, hide: f64) -> f64 {
    let rest = t.tsp.max(t.mem * slow);
    let d = t.isp.max(rest);
    let d = if overlap == 0.0 { d } else { d + overlap * t.isp.min(t.tsp) };
    d + (t.isp.min(rest) - hide).max(0.0)
}

/// When the TSP finishes each tile of `w` (started at `start`; `slow(t)`: the memory's
/// slowing at `t`): the ISP and the TSP are a pipeline. The ISP works the tiles in order,
/// at most [`Costs::isp_ahead`] tiles ahead of the TSP (it waits for the TSP to finish the
/// tile that many back); the TSP takes a tile when the ISP has finished it and the tile
/// before is done, and spends the longer of its own work and the memory's on it. With
/// `isp_ahead` 0 (the default) each tile is the longer of its parts, one after another.
/// (`hil/tests/frame_replay` PREFIX measures each tile's cost inside its frame: the ISP
/// ends 9000-16000 cycles before the TSP, and cost moves between neighbouring tiles, a
/// tile adding as little as 100 cycles and the next twice its steady time, with the
/// frame's sum as the model has it; no look-ahead depth or separate memory stage here
/// fits those costs better than none, so the model keeps none.)
pub fn tsp_ends(w: &Work, start: u64, slow: impl Fn(u64) -> f64) -> Vec<f64> {
    tsp_ends_rate(w, start, slow, 1.0)
}

/// CPU cycles a line of the VGA modes (858 clocks of 27 MHz), whose renders the
/// display's slowing was measured on ([`DISPLAY_SLOW`]).
pub const VGA_LINE: f64 = 858.0 * 133.0 / 18.0;

/// A tile's time while the display reads the framebuffer `rate` lines a VGA line's
/// time, `slow` the memory's slowing at VGA's rate: each line read stalls the render a
/// fixed time, whatever the mode (pvr_timing round 13: the same renders are slowed 12.2%
/// on VGA and 5.3% on NTSC and PAL, interlaced; 36.9% and 15.6% at 32 bits a pixel; 4.5%
/// and 2.1% at 320x240), so the share of its time a tile loses on VGA it loses `rate`
/// times of here (a half on a television's 15.7 kHz).
fn tile_time_rate(tile: &Tile, slow: f64, rate: f64, overlap: f64, isp_hide: f64) -> f64 {
    let on = tile_time(tile, slow, overlap, isp_hide);
    if slow == 1.0 || rate == 1.0 {
        return on;
    }
    let off = tile_time(tile, 1.0, overlap, isp_hide);
    off / (1.0 - (1.0 - off / on) * rate).max(0.05)
}

/// [`tsp_ends`] with the display's lines `rate` times as often as VGA's.
pub fn tsp_ends_rate(w: &Work, start: u64, slow: impl Fn(u64) -> f64, rate: f64) -> Vec<f64> {
    let t0 = start as f64 + w.fixed;
    let ahead = w.isp_ahead.round().max(0.0) as usize;
    let mut ends: Vec<f64> = Vec::with_capacity(w.tiles.len());
    let (mut isp_t, mut tsp_t, mut mem_t) = (t0, t0, t0);
    for (k, tile) in w.tiles.iter().enumerate() {
        if ahead == 0 {
            // (No pipeline: each tile the longer of its parts, one after another.)
            mem_t += tile_time_rate(tile, slow(mem_t as u64), rate, w.overlap, w.isp_hide);
        } else {
            let gate = if k >= ahead { ends[k - ahead] } else { t0 };
            isp_t = isp_t.max(gate) + tile.isp;
            if w.mem_stage {
                // The memory a stage of its own: a tile's write-out (and its texture
                // reads' share) while the TSP shades the next.
                tsp_t = tsp_t.max(isp_t) + tile.tsp;
                mem_t = mem_t.max(tsp_t) + tile.mem * slow(mem_t as u64);
            } else {
                tsp_t = tsp_t.max(isp_t) + tile.tsp.max(tile.mem * slow(tsp_t as u64));
                mem_t = tsp_t;
            }
        }
        ends.push(mem_t);
    }
    ends
}

/// When the render of `w` started at `start` raises its interrupts: [video, ISP, TSP]
/// (`ISTNRM` bits 0-2). `reading(t)`: whether the display reads the framebuffer at
/// cycle `t`.
pub fn done_at(w: &Work, start: u64, reading: impl Fn(u64) -> bool) -> [u64; 3] {
    done_at_rate(w, start, reading, 1.0)
}

/// [`done_at`] in a video mode whose lines come `rate` times as often as VGA's
/// ([`VGA_LINE`] over the mode's line in cycles: [`tile_time_rate`]).
pub fn done_at_rate(w: &Work, start: u64, reading: impl Fn(u64) -> bool, rate: f64) -> [u64; 3] {
    // The display's reads slow the memory by this much: 1.371 times for a 1280-byte
    // line (640 wide, 16 bits; 24 bits the same), 1.279 for 640 bytes (320x240): three
    // points, not understood.
    let slow = 1.0 + DISPLAY_SLOW * (0.5 + 0.5 * (w.display_line as f64 / 1280.0).min(1.0));
    let s_at = |t: u64| if reading(t) { slow } else { 1.0 };
    let ends = tsp_ends_rate(w, start, s_at, rate);
    let t0 = start as f64 + w.fixed;
    let t = ends.last().copied().unwrap_or(t0);
    // (Whether the ISP was the bottleneck at the end: the last tile at its start's slowing.)
    let last_start = if ends.len() >= 2 { ends[ends.len() - 2] } else { t0 };
    let isp_bound = w.tiles.last().is_some_and(|tile| tile.isp >= tile_time(tile, s_at(last_start as u64), w.overlap, w.isp_hide));
    let tsp = t.round() as u64;
    // The ISP finishes when the TSP has about 14.7 tiles of an opaque pass each left, fewer
    // with translucent passes queued (15.4 / passes - 0.7: tr_layers 1-8).
    let isp = if isp_bound {
        tsp.saturating_sub(ISP_BEFORE_BOUND)
    } else if w.tiles.last().is_some_and(|t| t.pt > 0) {
        tsp.saturating_sub(ISP_BEFORE_PT)
    } else {
        let passes = 1.0 + w.tiles.last().map_or(0, |t| t.tr) as f64;
        let ahead = (15.4 / passes - 0.7).max(0.0);
        let n = ends.len() as f64;
        let k = (n - ahead).max(0.0);
        let at = |i: f64| if i < 1.0 { t0 } else { ends[(i as usize - 1).min(ends.len() - 1)] };
        let (lo, hi) = (at(k.floor()), at(k.floor() + 1.0));
        (lo + (hi - lo) * k.fract()).round() as u64
    };
    [tsp, isp.min(tsp), tsp]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runs' passes on several threads give what one thread gives: each run's items
    /// through its second pass in order, with the run's own state, the runs in order.
    #[test]
    fn two_passes_on_threads_are_the_passes_in_order() {
        for (seed, threads) in (0..300u64).zip([2, 3, 5, 8, 16].into_iter().cycle()) {
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = move || {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x
            };
            // (Runs of 0 to 20 items; most seeds more runs than threads, some fewer.)
            let runs: Vec<Vec<u64>> = (0..1 + next() % 40).map(|_| (0..next() % 21).map(|_| next()).collect()).collect();
            let item = |run: &Vec<u64>, k: usize| run[k].rotate_left(k as u32) ^ run.len() as u64;
            let step = |state: &mut u64, item: u64| {
                *state = state.wrapping_mul(0x100_0000_01B3) ^ item;
                *state
            };
            let want: Vec<(usize, Vec<u64>)> = runs
                .iter()
                .map(|run| {
                    let mut state = 7;
                    (run.len(), (0..run.len()).map(|k| step(&mut state, item(run, k))).collect())
                })
                .collect();
            let got = in_two_passes(
                &runs,
                threads,
                |run| run.len(),
                |run, out| {
                    for k in 0..run.len() {
                        // (Some first passes slower than their second, some faster.)
                        if (run[k] ^ seed) % 7 == 0 {
                            std::thread::yield_now();
                        }
                        out(item(run, k));
                    }
                },
                || 7u64,
                |state, item| {
                    if item % 5 == 0 {
                        std::thread::yield_now();
                    }
                    step(state, item)
                },
                |made| (made.len(), made),
            );
            assert_eq!(got, want, "seed {seed}, {threads} threads");
        }
    }

    #[test]
    fn mip_level_is_the_exponent_of_k_w_squared() {
        // w = 1: D = K. Below 2 the top level; 2 one down; 8 three; past the 1x1 level
        // held there.
        assert_eq!(mip_drop(0.9, 1.0, 8), 0);
        assert_eq!(mip_drop(1.0, 1.0, 8), 0);
        assert_eq!(mip_drop(1.9, 1.0, 8), 0);
        assert_eq!(mip_drop(2.0, 1.0, 8), 1);
        assert_eq!(mip_drop(8.0, 1.0, 8), 3);
        assert_eq!(mip_drop(1e6, 1.0, 8), 8);
        // w = 2 is K four times.
        assert_eq!(mip_drop(0.5, 2.0, 8), 1);
    }

}

include!("timing_px.rs");
include!("timing_tex.rs");
