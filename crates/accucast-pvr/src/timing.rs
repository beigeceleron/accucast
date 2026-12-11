//! How long a render takes: the cycles from `STARTRENDER` to the ISP, TSP and video
//! render-done interrupts, as the HIL console's `hil/tests/pvr_timing` measured them
//! (`hil/hw/pvr_timing.txt`, `pvr_timing2.txt`; CPU cycles, 200 MHz).
//!
//! The model, per region-array entry (a tile's pass; KOS's empty first one costs nothing
//! of its own), in CPU cycles, from each tile rasterised per pixel (`timing_px.rs`: the
//! opaque and punch-through polygons depth-tested into a 1/w buffer by their own compare
//! modes, the translucent ones tested against it), the costs [`COSTS`]:
//! - **ISP:** 170 a tile; an entry (a strip's or polygon's instance in the tile) 36, a
//!   further triangle of it 28, a row of the tile it reaches 2 (a full-tile layer
//!   ~126.6, round 1; a game's small polygons ~60-100); punch-through in a tile 4600;
//!   modifier volumes by entry and a row their triangles reach; the auto-sort of
//!   translucent polygons by entries, rows and translucent modifier volumes, each times the
//!   most VISIBLE translucent layers over a pixel (layers hidden behind opaque surfaces
//!   cost no sorting: Jet Grind Radio).
//! - **TSP:** 2082 for the opaque pass over the tile's 1024 pixels (background
//!   included); each opaque triangle that shows a setup, 66, less a tenth for each row
//!   it shows in, past the first ~410 of a tile, and 1.3 for each aligned pixel pair
//!   split between two ([`tri_setup`]: pvr_timing rounds 9-12, small triangles cost by
//!   their number in a tile, not their size, order or adjacency, and tiling a tile on
//!   aligned pairs costs little); partial opaque surfaces' runs in each row a little
//!   ([`RUN_COST`] times 0.28); each translucent polygon with a visible pixel a pass, a row and a
//!   visible pixel (translucent pixels behind opaque surfaces cost nothing); punch-through
//!   layers 2980, 5067, then 5245 for 1, 2, 3 or more, by the most of the tile one covers.
//! - **Texturing:** an opaque surface pays for the pixels it shows, each 8x8 block of them
//!   sampled at its middle; a translucent polygon for its visible pixels. Each sample is
//!   the TSP's own mip level ([`Sampler`]: D = K w^2, `mip_from`'s rounding) and the texels
//!   a pixel there; the cost a pixel a curve by format class, filter, top or lower level;
//!   VQ more as its indices scatter past a 128-entry codebook cache ([`vq_scatter`]); a
//!   textured entry 49, and 71 more when the tile before did not use its texture (its
//!   first reads cold: a tile alone costs ~450 more than repeated, `hil/gen/warm.recipe`).
//! - **Memory:** the write-out, 1705 at 16 bits a pixel and 2711 at 24 or 32; the texture
//!   reads (a share of their TSP cost by format class, [`Costs::mem`], and 58 an entry);
//!   punch-through's.
//! - A tile takes the longest of the three (they overlap from tile to tile; the tile
//!   records show no more than that); the memory part longer while the display reads the
//!   framebuffer (`FB_R_CTRL` bit 0, the raster in the picture lines `SPG_VBLANK` gives):
//!   1.371 times for 1280-byte lines, 1.279 for 640.
//! - TSP done: 5137 plus the tiles. Video done with it (within the probe's poll). ISP
//!   done when the TSP has about 14.7 tiles left (fewer with translucent passes queued);
//!   4480 before TSP done when the ISP is the bottleneck, 6450 with punch-through.
//!
//! Fitted by `examples/texfit` to the pvr_timing rounds, games' renders replayed on the
//! console (`hil/tests/frame_replay`; frames from the discs stay out of git) as whole
//! frames, their tiles' steady times and the ISP's time for each tile alone (TILES), and
//! generated renders (`examples/framegen`, `hil/gen`): ~18,000 measurements. Rounds 1-2
//! within 0.3% but what `tests/render_time.rs` lists; games' whole frames: Dead or Alive 2
//! 5.1% RMS (held out of the fit 3.2%), Jet Grind Radio 3.2% (4.3%); a tile's steady time
//! ~17-21%, which the frame's sum evens out. Rounds 3-4 (partial opaque runs) 8%,
//! round 8 (small textured quads) 9%. NOT MEASURED OR NOT UNDERSTOOD: trilinear (taken as
//! twice bilinear); presort; FSAA; interlaced and TV modes' display reads; how the
//! texture cache carries from tile to tile beyond the tile before (a frame costs 0.92-1.13
//! times its tiles' steady times); a tile with only a polygon of its own pays ~170 more in
//! a frame than repeated (its parameters' first reads).
//!
//! The count runs on the render thread (`worker::Counted`); the console's thread takes it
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
const RUN_COST: [f64; 7] = [5.88, 7.46, 7.42, 6.43, 3.44, 0.59, 0.62];
/// [`Costs::ss_px`] (fitted, `ss_*`).
const SS_PX: [f64; 2] = [4.08, 13.72];
/// [`Costs::presort_tr`] (fitted).
const PRESORT_TR: f64 = 0.6302;
/// [`Costs::pal32_px`] (fitted).
const PAL32_PX: f64 = 1.816;
/// [`Costs::tri_px`] (fitted).
const TRI_PX: f64 = 0.0;
/// [`Costs::isp_overlap`] (fitted).
const ISP_OVERLAP: f64 = 0.0;
const RUN_SLACK: f64 = 12.0;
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
}

impl Shape {
    fn of(p: &Poly, vram: &Vram, scatter: &mut std::collections::HashMap<u32, f32, FastHash>, cfg: &Config) -> Shape {
        let mut xy = [(0.0, 0.0); 4];
        for (i, v) in p.verts.iter().enumerate() {
            xy[i] = (v.x as f64, v.y as f64);
        }
        let zs = p.verts.map(|v| v.z as f64);
        let culled = crate::isp::Setup::new(p, cfg).is_none();
        Shape { xy, nverts: p.nverts, samp: Sampler::new(p, vram, scatter), depth: p.isp.depth_mode(), zs, no_z_write: p.isp.z_write_disable(), culled }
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
pub const SIZE_KNOTS: [f64; 8] = [9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];
pub const KNOTS: [f64; 12] = [-5.0, -4.0, -3.0, -2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5, 2.0, 3.0];

/// The costs fitted to games' renders (`examples/texfit`). Texturing: TSP cycles a pixel by
/// class, filter (point, bilinear; trilinear's passes twice bilinear), whether a lower mip
/// level is read (the top level, or no mipmaps: 0), at [`KNOTS`] of texels a pixel (at the
/// level read); the memory's part as a share of it by class; and what a translucent pass
/// hides of it, a pixel; VQ's more as its indices scatter (round 8: random indices cost ten
/// times coherent ones); each textured entry in a tile (the TSP). The ISP: each triangle of
/// a polygon's entry in a tile past the first; the opaque and the translucent modifier
/// volumes' entries and triangles; and the TSP for each translucent modifier entry.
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
    pub isp_tri: f64,
    /// [opaque, translucent] modifier volumes: the ISP an entry and a triangle; the TSP a
    /// translucent one's entry.
    pub isp_mod_entry: [f64; 2],
    pub isp_mod_tri: [f64; 2],
    pub tsp_trmod: f64,
    /// The geometry's (fitted first to rounds 1-5): the ISP an entry that covers some of
    /// the tile and one that only touches its edge; a translucent polygon's pass, a row it
    /// reaches and a pixel it covers; the partial surfaces' runs ([`RUN_COST`]) scaled;
    /// the TSP a visible surface past a tile's first (an opaque entry or the background
    /// that shows a pixel: its setup; the first is in the opaque pass's cost).
    pub isp_entry: f64,
    pub isp_edge: f64,
    pub tr_poly: f64,
    pub tr_row: f64,
    pub tr_pixel: f64,
    pub run_scale: f64,
    pub tsp_vis_entry: f64,
    /// How much of the shorter of a tile's ISP and TSP work its tile still pays (0: they
    /// overlap wholly, the longest is the tile's time).
    pub overlap: f64,
    /// The ISP's auto-sort of a tile's translucent polygons: cycles each entry and visible
    /// layer (the most translucent layers over a pixel the opaque surfaces leave: hidden
    /// ones cost no sorting, Jet Grind Radio's tiles).
    pub isp_sort: f64,
    /// The ISP's more in a tile with punch-through polygons.
    pub isp_pt: f64,
    /// The ISP a row of a triangle with a pixel in it.
    pub isp_row: f64,
    /// The ISP a row of the tile a modifier volume's triangle reaches.
    pub mod_row: f64,
    /// The auto-sort's more: each translucent triangle's rows, and each translucent
    /// modifier volume's entry, a visible layer.
    pub isp_sort_row: f64,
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
    /// The TSP's setup for a triangle that shows ([`tri_setup`]): `tri_setup` cycles, less
    /// a `tri_rows`th of that for each row it shows in; `tri_free` of a tile's free;
    /// `mix2` a pixel pair showing two triangles.
    pub tri_setup: f64,
    pub tri_rows: f64,
    pub tri_free: f64,
    pub mix2: f64,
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
    /// The share of a triangle's setup each of its visible pixels hides.
    pub tri_px: f64,
    /// How far an ISP entry's own cost and its rows' overlap (0 added, 1 the larger).
    pub isp_overlap: f64,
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
}

/// How scattered a VQ texture's indices are, as its codebook reads see them: runs of 256 of
/// its top level's indices (a 16x16 block, twiddled) spread through it, the distinct
/// indices in each past what the codebook's cache holds ([`VQ_CACHE`]) over what random
/// indices' 162 would be past it, averaged (0: every block fits; 1: random). A VQ
/// texture's cost turns on it (round 8: random indices ten times coherent ones' cost,
/// where a game's textures cost little more than coherent ones).
fn vq_scatter(vram: &Vram, t: &Texture) -> f32 {
    let cache = std::env::var("ACCUCAST_VQ_CACHE").ok().and_then(|v| v.parse().ok()).unwrap_or(VQ_CACHE);
    let bytes = vram.as_bytes();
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
            let b = bytes[(at + k) & (bytes.len() - 1)] as usize;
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
        Some(Sampler { verts: p.verts, tsp: p.tsp.0, mips: t.has_mips(), dcalc: p.isp.0 & (1 << 20) != 0, ss: p.tsp.0 & (1 << 12) != 0, planes: std::cell::OnceCell::new(), su: t.w as f64, sv: t.h as f64, maxl: t.w.trailing_zeros(), coarser: (filter == 3) as u32, class, filter, scatter: sc, tcw: p.tcw & 0xFFFF_FFFF })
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
    /// The opaque and punch-through triangles that show a pixel (and the background where
    /// it shows) by how many rows they show in: [r] those in r+1 ([`Costs::tri_setup`]).
    pub vis_tri_rows: [u16; 32],
    /// Their pixels, by the same rows ([`Costs::tri_px`]).
    pub vis_tri_px: [u32; 32],
    /// The ISP's entries by the rows of the tile each reaches, [r] those in r+1
    /// ([`Costs::isp_overlap`]).
    pub entry_rows: [u32; 32],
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


/// The extra an opaque tile's partial surfaces cost: each row's runs of one surface
/// ([`RUN_COST`]).
/// A tile's partial runs by length ([`RUN_COST`]'s classes), rows of one surface left out.
pub(crate) fn run_counts(owner: &[[u16; 32]; 32]) -> [u32; 7] {
    let mut all = [0u32; 7];
    for row in owner {
        let mut start = 0;
        let mut runs = [0u32; 7];
        let mut n = 0;
        for c in 1..=32 {
            if c == 32 || row[c] != row[start] {
                let len = c - start;
                if len < 32 {
                    let b = match len {
                        1 => 0,
                        2 => 1,
                        3 => 2,
                        4..=5 => 3,
                        6..=8 => 4,
                        9..=16 => 5,
                        _ => 6,
                    };
                    runs[b] += 1;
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

/// The TSP's setup of the triangles that show in a tile (pvr_timing rounds 9-12: small
/// opaque triangles cost by their number in a tile, not their size or order; tiling the
/// tile on aligned pixel pairs they cost little): each `Costs::tri_setup`, hidden by the
/// rows it shows in (a `tri_rows`th each), past the `tri_free` the tile's own work hides;
/// and `mix2` for each pixel pair split between two.
pub fn tri_setup(t: &TileFeatures, table: &Costs) -> f64 {
    // (Hidden by the rows it shows in and, `tri_px` of it each, its pixels: thin_h*.)
    let s: f64 = t
        .vis_tri_rows
        .iter()
        .zip(&t.vis_tri_px)
        .enumerate()
        .filter(|(_, (n, _))| **n > 0)
        .map(|(r, (&n, &px))| n as f64 * table.tri_setup * (1.0 - (r + 1) as f64 / table.tri_rows - table.tri_px * px as f64 / n as f64).max(0.0))
        .sum();
    (s - table.tri_free).max(0.0) + table.mix2 * t.mix2 as f64
}

/// The TSP's cost of a tile's runs ([`run_counts`]) by `table`'s run costs.
pub fn run_cost(runs: &[u32; 7], table: &Costs) -> f64 {
    (runs.iter().zip(table.run_cost).map(|(&k, c)| k as f64 * c).sum::<f64>() - table.run_slack).max(0.0)
}


/// The tiles (region-array entries) a render has, cheaply: [`work`] counts the same ones.
pub fn tiles(vram: &Vram, regs: RegDump<'_>) -> usize {
    let cfg = Config::from_regs(regs);
    objlist::regions(vram, cfg.region_base, cfg.region_type2).iter().filter(|r| r.flush || r.lists.iter().any(|l| l.is_some())).count()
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
        [[0.0000, 0.0000, 0.0000, 0.0000, 0.0384, 0.2188, 0.8231, 2.1457, 3.5979, 4.5831, 5.3079, 5.9760], [0.0122, 0.0000, 0.0000, 0.0000, 0.0000, 0.0000, 0.0956, 0.2116, 1.1222, 2.9905, 5.3549, 7.8358]], // point: top, lower
        [[0.0000, 0.0000, 0.0000, 0.0122, 0.6529, 0.3938, 2.3482, 1.3452, 3.3649, 4.8958, 7.1007, 7.0498], [0.3791, 0.0000, 0.0000, 0.0000, 0.0000, 0.0000, 2.7138, 0.0000, 0.0000, 0.0000, 0.0000, 0.6527]], // bilinear: top, lower
    ],
    // lin16
    [
        [[0.0269, 0.0087, 0.0000, 0.0109, 0.0901, 0.2833, 0.6360, 1.1929, 1.8984, 2.7004, 3.5541, 4.4262], [0.9981, 1.2851, 1.5885, 1.9344, 2.3516, 2.8649, 3.4893, 4.2263, 5.0633, 5.9763, 6.9354, 7.9126]], // point: top, lower
        [[2.5299, 2.3669, 2.1774, 1.9154, 1.5242, 1.4493, 2.1535, 4.1219, 7.2376, 11.3208, 16.0576, 20.9493], [6.3583, 6.1960, 6.0432, 5.9158, 5.8334, 5.8153, 5.8758, 6.0207, 6.2441, 6.5299, 6.8549, 7.1955]], // bilinear: top, lower
    ],
    // pal8
    [
        [[0.0011, 0.0000, 0.0000, 0.0011, 0.0440, 0.1630, 0.3919, 0.7638, 1.2389, 1.7802, 2.3564, 2.9447], [0.0000, 0.0876, 0.2390, 0.4757, 0.8106, 1.2459, 1.7780, 2.3980, 3.0906, 3.8358, 4.6119, 5.3996]], // point: top, lower
        [[0.0048, 0.0004, 0.0000, 0.0000, 0.0814, 0.2612, 0.5282, 0.8744, 1.2804, 1.7274, 2.1981, 2.6776], [0.0000, 0.1185, 0.2979, 0.5581, 0.9102, 1.3547, 1.8873, 2.4990, 3.1758, 3.8995, 4.6508, 5.4126]], // bilinear: top, lower
    ],
    // pal4
    [
        [[0.0021, 0.0012, 0.0004, 0.0000, 0.0000, 0.0053, 0.0385, 0.1198, 0.2345, 0.3696, 0.5150, 0.6639], [0.0000, 0.0207, 0.0559, 0.1105, 0.1875, 0.2873, 0.4090, 0.5506, 0.7086, 0.8786, 1.0556, 1.2352]], // point: top, lower
        [[0.0091, 0.0037, 0.0000, 0.0000, 0.0298, 0.1157, 0.2421, 0.3958, 0.5708, 0.7625, 0.9637, 1.1683], [0.0000, 0.0610, 0.1312, 0.2132, 0.3086, 0.4171, 0.5379, 0.6694, 0.8097, 0.9561, 1.1062, 1.2577]], // bilinear: top, lower
    ],
    // vq
    [
        [[0.2788, 0.2209, 0.1550, 0.0765, 0.0000, 0.0000, 0.0259, 1.3617, 3.5997, 6.3798, 9.2439, 12.0703], [0.0028, 0.0000, 0.0000, 0.0030, 0.1155, 0.4270, 1.0302, 2.0272, 3.5450, 5.7405, 8.2963, 10.9774]], // point: top, lower
        [[2.2953, 1.0060, 0.1219, 0.0992, 0.0000, 0.0000, 0.1769, 0.7790, 0.3833, 2.1931, 3.5929, 3.9649], [0.0220, 0.0000, 0.0000, 0.1551, 0.9379, 1.2493, 0.3474, 0.7204, 1.0314, 3.4091, 5.9646, 8.2477]], // bilinear: top, lower
    ],
];

/// VQ's more at scattered indices ([`Costs::vq_scatter`]).
#[rustfmt::skip]
const VQ_SCATTER: [[[f64; KNOTS.len()]; 2]; 2] = [
    [[0.0045, 0.0000, 0.0000, 0.0036, 0.1845, 0.6920, 1.1147, 1.0416, 0.7611, 0.5629, 0.3975, 0.2488], [0.0000, 0.0958, 0.2146, 0.3648, 0.5459, 0.7417, 0.9132, 0.9891, 0.8589, 0.6473, 0.4079, 0.1627]], // point: top, lower
    [[0.0323, 0.0000, 0.0000, 0.0000, 0.8959, 0.6300, 2.4536, 4.2916, 4.6908, 4.6560, 5.3701, 4.5755], [0.6351, 0.6227, 0.5865, 0.4878, 0.2829, 0.0000, 0.0000, 4.2857, 4.9377, 2.7204, 1.0918, 0.0000]], // bilinear: top, lower
];

/// The texture costs the count uses (`examples/texfit` fits them: see its notes).
pub static COSTS: Costs = Costs {
    cost: TEX_COST,
    vq_scatter: VQ_SCATTER,
    mem: [0.849, 0.946, 0.701, 2.645, 0.886],
    mem_entry: 73.1,
    tr_hide: 2.2872,
    tex_entry: 65.53,
    isp_tri: 28.48,
    isp_mod_entry: [6.71, 14.01],
    isp_mod_tri: [0.71, 2.49],
    tsp_trmod: 19.92,
    isp_entry: 35.77,
    isp_edge: 0.00,
    tr_poly: 30.79,
    tr_row: 5.366,
    tr_pixel: 1.828,
    run_scale: 0.278,
    tsp_vis_entry: 8.92,
    overlap: 0.000,
    isp_sort: 17.40,
    isp_pt: 4604.0,
    isp_row: 1.95,
    mod_row: 1.73,
    isp_sort_row: 0.558,
    isp_sort_mod: 5.46,
    isp_tile: 170.0,
    isp_ahead: 0.0,
    tri_setup: 65.69,
    tri_rows: 9.84,
    tri_free: 412.5,
    mix2: 1.280,
    run_cost: RUN_COST,
    run_slack: RUN_SLACK,
    isp_hide: 1e9,
    mem_stage: 0.0,
    fixed: FIXED,
    ss_px: SS_PX,
    presort_tr: PRESORT_TR,
    pal32_px: PAL32_PX,
    tri_px: TRI_PX,
    isp_overlap: ISP_OVERLAP,
    size: [1.0; SIZE_KNOTS.len()],
    tex_cold: 55.6,
};

/// Count the work of the render the registers and VRAM describe.
pub fn work(vram: &Vram, regs: RegDump<'_>) -> Work {
    price(&features(vram, regs), &COSTS)
}

/// [`Features`] priced with `table`.
pub fn price(f: &Features, table: &Costs) -> Work {
    Work { tiles: f.tiles.iter().map(|t| price_tile(t, table)).collect(), display_line: f.display_line, overlap: table.overlap, isp_hide: table.isp_hide, isp_ahead: table.isp_ahead, mem_stage: table.mem_stage > 0.5, fixed: table.fixed }
}

/// A tile's work at `table`'s costs.
pub fn price_tile(t: &TileFeatures, table: &Costs) -> Tile {
    {
        {
            let mut tile = t.tile;
            // A textured entry's memory work: a fixed part, the rest a share of the texels'
            // (round 1's display-on times: point and bilinear 565 agree only so).
            tile.tsp += table.tex_entry * t.tex_entries as f64 + table.tex_cold * t.tex_new as f64;
            tile.mem += table.mem_entry * t.tex_entries as f64;
            tile.isp += table.isp_tri * t.extra_tris as f64;
            for k in 0..2 {
                tile.isp += table.isp_mod_entry[k] * t.mod_entries[k] as f64 + table.isp_mod_tri[k] * t.mod_tris[k] as f64;
            }
            tile.tsp += table.tsp_trmod * t.mod_entries[1] as f64;
            tile.isp += table.isp_entry * t.isp_entries as f64 + table.isp_edge * t.isp_edges as f64;
            let tr_tsp = table.tr_poly * t.tile.tr as f64 + table.tr_row * t.tr_rows as f64 + table.tr_pixel * t.tr_px;
            tile.tsp += if t.presort { table.presort_tr * tr_tsp } else { tr_tsp };
            tile.tsp += table.run_scale * run_cost(&t.runs, table) + table.tsp_vis_entry * t.vis_entries.saturating_sub(1) as f64;
            tile.tsp += tri_setup(t, table);
            let sort_layers = if t.presort { 1 } else { t.tr_layers_vis } as f64;
            tile.isp += table.isp_sort * t.tr_entries as f64 * sort_layers;
            if t.tile.pt > 0 {
                tile.isp += table.isp_pt;
            }
            tile.isp += table.isp_row * t.isp_rows as f64 + table.mod_row * t.mod_rows as f64;
            // An entry's own cost and its rows' overlap by `isp_overlap` (1: an entry
            // costs the larger of the two; hidden_n64).
            tile.isp -= table.isp_overlap
                * t.entry_rows.iter().enumerate().map(|(r, &n)| n as f64 * table.isp_entry.min(table.isp_row * (r + 1) as f64)).sum::<f64>();
            tile.isp += (table.isp_sort_row * t.tr_tri_rows as f64 + table.isp_sort_mod * t.mod_entries[1] as f64) * sort_layers;
            tile.isp += table.isp_tile - ISP_TILE;
            for u in &t.tex {
                let (ts, m) = table.price(u);
                tile.tsp += ts + if u.ss { table.ss_px[(u.key >> 1 & 1) as usize] * u.px as f64 } else { 0.0 } + if u.pal32 { table.pal32_px * u.px as f64 } else { 0.0 };
                tile.mem += m;
            }
            tile
        }
    }
}

/// The work of each tile of the render the registers and VRAM describe, before texturing,
/// and the pixels it textures.
pub fn features(vram: &Vram, regs: RegDump<'_>) -> Features {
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
    // The tiles in runs, a thread each (the console's thread may be waiting for the count):
    // each run its own polygons' shapes (those across a run's edge twice).
    let threads = COUNT_THREADS.min(std::thread::available_parallelism().map_or(1, |n| n.get())).max(1);
    let run = regions.len().div_ceil(threads).max(32);
    let tiles = if regions.len() <= run {
        tiles_of(vram, &cfg, &regions, write, h, two_vol)
    } else {
        std::thread::scope(|sc| {
            let hs: Vec<_> = regions.chunks(run).map(|c| sc.spawn(|| tiles_of(vram, &cfg, c, write, h, two_vol))).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        })
    };
    let mut tiles = tiles;
    // A paletted texel's colour from an ARGB8888 palette ([`Costs::pal32_px`]).
    if regs.get(r::PAL_RAM_CTRL) & 3 == 3 {
        for u in tiles.iter_mut().flat_map(|t| t.tex.iter_mut()) {
            u.pal32 = matches!(u.key >> 2, 2 | 3);
        }
    }
    let display_line = ((regs.get(r::FB_R_SIZE) & 0x3FF) + 1) * 4;
    Features { tiles, display_line }
}

/// Threads the count splits its tiles over (at most).
const COUNT_THREADS: usize = 8;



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
    let t0 = start as f64 + w.fixed;
    let ahead = w.isp_ahead.round().max(0.0) as usize;
    let mut ends: Vec<f64> = Vec::with_capacity(w.tiles.len());
    let (mut isp_t, mut tsp_t, mut mem_t) = (t0, t0, t0);
    for (k, tile) in w.tiles.iter().enumerate() {
        if ahead == 0 {
            // (No pipeline: each tile the longer of its parts, one after another.)
            mem_t += tile_time(tile, slow(mem_t as u64), w.overlap, w.isp_hide);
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
    // The display's reads slow the memory by this much: 1.371 times for a 1280-byte
    // line (640 wide, 16 bits; 24 bits the same), 1.279 for 640 bytes (320x240): three
    // points, not understood.
    let slow = 1.0 + DISPLAY_SLOW * (0.5 + 0.5 * (w.display_line as f64 / 1280.0).min(1.0));
    let s_at = |t: u64| if reading(t) { slow } else { 1.0 };
    let ends = tsp_ends(w, start, s_at);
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
