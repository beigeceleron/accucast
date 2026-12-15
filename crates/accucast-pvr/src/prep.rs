//! What the CPU prepares for a render: the per-polygon work, done once per polygon
//! with the model's own setup code (isp.rs, tsp.rs), and the
//! frame's tile work as the shader walks it.
//!
//! - Polygon records: the ISP setup (`isp::Setup`: edges and inclusion) and the
//!   TSP setup (`tsp::Shade`: colour, offset, 1/w, u/w, v/w planes and the mip
//!   constant K) of every distinct polygon the object lists name. Index 0 is the
//!   background polygon. The edges go as exact 24-bit-mantissa numbers (`F24`): the
//!   shader evaluates them in integers (`inside` in render.comp).
//! - Per list entry, the depth plane's values at the origins the tile's samples step
//!   from (`isp::isp_z_origin`), as integers in units of 2^(e-26) of the origin
//!   value: the shader's per-sample sum is then exact integer arithmetic, and equal
//!   to the model's f64 sums because they are exact too (checked here).
//! - What falls outside those bounds (non-finite or extreme values: rare) goes as
//!   the setup's own doubles instead, evaluated on the GPU in software doubles
//!   (`shaders/d64.glsl`), the same operations as the integer forms stand for. A list
//!   entry whose edges or depth cannot go as integers gets a slot: its edges and depth
//!   origins as doubles (`soft_isp`, `SOFT_ISP_BYTES` each), which `isp_soft.comp`
//!   turns into every sample's coverage and depth; its depth origin records then hold
//!   the slot with exponent `ZO_RAW`, and its tile box is the whole tile. A shade
//!   with a plane outside fx.rs's bounds is marked `soft`. The shader also takes a
//!   sample's shading to the doubles when its integer arithmetic leaves the bounds it
//!   was proven in. A chain with a slot or a soft shade is marked (its word 3) for the
//!   shader's SOFT build. `ACCUCAST_VK_SOFT` sends everything that way (to check that
//!   path against the fixtures).
//! - Regions, grouped into chains: a chain is the regions up to and including one
//!   that flushes its tile; the shader gives each chain a workgroup.
//! - One frame block: the registers the per-pixel work reads, the fog table, the
//!   palette and the TSP/bump tables.
//!
//! Layouts are std430 and mirrored in `shaders/render.comp`.

use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::Vram;
use crate::isp::{Plane, PolyShade, Setup};
use crate::objlist::{self, LIST_OP, LIST_OP_MOD, LIST_PT, LIST_TR, LIST_TR_MOD};
use crate::param::Poly;
use crate::tsp::{self as shade, Shade};
use crate::{Config, fbw};
use std::collections::HashMap;

pub const POLY_BYTES: usize = 128;
/// Per list entry and origin: S, A, B (i64) and the exponent.
pub const ZO_BYTES: usize = 32;
/// The fixed-point planes, 10 words, and the 11 planes' a, b, c as doubles.
pub const SHADE_BYTES: usize = 11 * crate::fx::FX_BYTES + 40 + 11 * 24;
/// The exponent of a list entry's depth origin records when it has a slot (their S).
pub const ZO_RAW: i32 = 0x7FFF;
/// A slot's input to isp_soft.comp: tile, edge count and inclusion, 2 spare words, the
/// 12 edge coefficients and the 4 depth origins' s, qa, qb, as doubles.
pub const SOFT_ISP_BYTES: usize = 16 + 24 * 8;
/// isp_soft.comp's output per slot: inside and depth for each of the tile's samples.
pub const SOFT_ISP_OUT_WORDS: usize = 2048;
pub const REGION_WORDS: usize = 12;
pub const CHAIN_WORDS: usize = 4;
pub const FRAME_HEADER: usize = 32;
pub const FOG_TABLE_AT: usize = FRAME_HEADER;
pub const PALETTE_AT: usize = FOG_TABLE_AT + 128;
pub const RECIP_AT: usize = PALETTE_AT + 1024;
pub const BUMP_SIN_AT: usize = RECIP_AT + 512;
pub const BUMP_COS_AT: usize = BUMP_SIN_AT + 256;
pub const FRAME_WORDS: usize = BUMP_COS_AT + 256;

/// Region flags.
pub const R_ZCLEAR: u32 = 1;
pub const R_FLUSH: u32 = 2;
pub const R_PRESORT: u32 = 4;

#[derive(Default)]
pub struct Prepared {
    pub polys: Vec<u8>,
    pub shades: Vec<u8>,
    pub regions: Vec<u32>,
    pub chains: Vec<u32>,
    /// Polygon indices of every region's lists.
    pub lists: Vec<u32>,
    pub frame: Vec<u32>,
    /// Per list entry, `origins` depth origin records (`ZO_BYTES` each).
    pub zdat: Vec<u8>,
    pub origins: usize,
    /// Words of per-chain scratch (autosort span masks: 32 per translucent polygon).
    pub scratch_words: usize,
    /// With the Y scaler on ([`fbw::YScale`]): where the line buffer starts in the
    /// scratch words, and its width and height in pixels.
    pub ys: Option<(usize, usize, usize)>,
    /// Shading planes outside fx.rs's bounds (evaluated in software doubles).
    pub soft_planes: usize,
    /// Polygons whose edges, and list entries whose depth, are in software doubles.
    pub soft_edges: usize,
    pub soft_depths: usize,
    /// isp_soft.comp's input, one record per slot.
    pub soft_isp: Vec<u8>,
    pub slots: usize,
    /// A polygon blends from or into the secondary accumulation buffer, or a chain
    /// starts without clearing its tile: tile state carries from chain to chain, so
    /// they must run in order.
    pub sequential: bool,
}

/// A record being written: its bytes, and how many are.
struct Rec<'a>(&'a mut [u8], usize);

impl Rec<'_> {
    fn put(&mut self, b: &[u8]) {
        self.0[self.1..self.1 + b.len()].copy_from_slice(b);
        self.1 += b.len();
    }
    fn u32(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }
}

/// A shade record: the TSP planes in fixed point (1/w, base colour, offset colour,
/// u/w, v/w: fx.rs), the mip constant K as an 8-bit mantissa and exponent, and the
/// planes as doubles. Returns the number of planes the shading uses that the fixed
/// point cannot take: the shade is then marked soft, and the shader evaluates it in
/// software doubles.
fn put_shade(out: &mut [u8], s: &Shade, force_soft: bool) -> usize {
    let mut out = Rec(out, 0);
    let isp = s.p.isp;
    // Table fog (fog control 0 or 3) reads the 1/w plane too.
    let fog_table = matches!(s.p.tsp.fog_ctrl(), 0 | 3);
    let (gouraud, texd) = (isp.gouraud(), isp.texture());
    let has_off = isp.offset() && texd;
    let planes = [s.hz, s.base[0], s.base[1], s.base[2], s.base[3], s.offset[0], s.offset[1], s.offset[2], s.offset[3], s.hu, s.hv];
    let mut soft = 0;
    for (k, p) in planes.iter().enumerate() {
        let used = match k {
            0 => gouraud || texd || fog_table,
            1..=4 => gouraud,
            5..=8 => gouraud && has_off,
            _ => texd,
        };
        let f = crate::fx::FxPlane::for_shader(p);
        soft += (used && f.flags & crate::fx::FX_SOFT != 0) as usize;
        out.put(&f.bytes());
    }
    let k = s.tex.filter(|t| t.has_mips()).map_or(0.0, |t| s.mip_k(&t));
    let kvalid = k > 0.0 && k.is_finite();
    let (mk, ek) = if kvalid { ((k / crate::fx::pow2(shade::expo(k) - 7)) as u32, shade::expo(k) + 1) } else { (0, 0) };
    for v in [isp.0, s.p.tsp.0, s.p.tcw, s.p.verts[2].base, s.p.verts[2].offset, mk, ek as u32, kvalid as u32, (soft > 0 || force_soft) as u32, 0] {
        out.u32(v);
    }
    for p in &planes {
        for v in [p.a, p.b, p.c] {
            out.put(&v.to_bits().to_le_bytes());
        }
    }
    debug_assert_eq!(out.1, SHADE_BYTES);
    soft
}

/// Identity of a polygon instance: the same polygon appears in every tile it touches.
type Key = [u32; 65];
fn key(p: &Poly) -> Key {
    let mut k = [0u32; 65];
    k[..9].copy_from_slice(&[p.addr, p.isp.0, p.tsp.0, p.tcw, p.nverts as u32, p.odd as u32, p.shadow as u32, p.tsp1.0, p.tcw1]);
    for (i, v) in p.verts.iter().chain(p.verts1.iter()).enumerate() {
        k[9 + 7 * i..16 + 7 * i].copy_from_slice(&[v.x.to_bits(), v.y.to_bits(), v.z.to_bits(), v.u.to_bits(), v.v.to_bits(), v.base, v.offset]);
    }
    k
}

/// The distinct polygons of a frame by their identity ([`key`]): a polygon's number,
/// found by a few of its words (its address among them: two with the same identity are
/// the same parameters read by two routes, which is rare) and then compared whole. The
/// identities themselves are not kept: a table of them was a quarter of a kilobyte
/// written per polygon.
#[derive(Default)]
struct Distinct {
    /// A polygon's number plus one, or 0: open addressing, a power of two of them.
    slots: Vec<u32>,
}

impl Distinct {
    fn clear(&mut self) {
        self.slots.fill(0);
    }

    fn start(p: &Poly) -> u64 {
        let mut h = 0u64;
        for v in [p.addr, p.verts[0].x.to_bits(), p.verts[0].y.to_bits(), p.verts[1].x.to_bits(), p.verts[2].y.to_bits(), p.isp.0] {
            h = (h.rotate_left(5) ^ v as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
        h >> 20
    }

    /// `p`'s number among `all`, where it is added if no polygon there has its identity.
    fn number(&mut self, all: &mut Vec<Poly>, p: Poly) -> u32 {
        if self.slots.len() < 4 * (all.len() + 1) {
            // Room for twice as many as there are, each found again.
            self.slots.clear();
            self.slots.resize((8 * (all.len() + 1)).next_power_of_two().max(1 << 13), 0);
            for i in 0..all.len() {
                let at = self.free(Self::start(&all[i]));
                self.slots[at] = i as u32 + 1;
            }
        }
        let mask = self.slots.len() - 1;
        let mut at = Self::start(&p) as usize & mask;
        while self.slots[at] != 0 {
            let id = self.slots[at] - 1;
            if key(&all[id as usize]) == key(&p) {
                return id;
            }
            at = (at + 1) & mask;
        }
        self.slots[at] = all.len() as u32 + 1;
        all.push(p);
        all.len() as u32 - 1
    }

    fn free(&self, start: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut at = start as usize & mask;
        while self.slots[at] != 0 {
            at = (at + 1) & mask;
        }
        at
    }
}

/// A fast hash for the keys (FxHash's mix; the default SipHash dominated prep).
#[derive(Default)]
struct FxHasher(u64);
impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut w = [0u8; 8];
            w[..c.len()].copy_from_slice(c);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(w)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
type FxMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FxHasher>>;

/// A value the setup truncated to 24 bits, as the shader's F24: mantissa (with the sign
/// in bit 31) and exponent; `None` if it is not such a value in the shader's range.
fn f24(v: f64) -> Option<(u32, i32)> {
    if v == 0.0 {
        return Some((0, 0));
    }
    let b = v.to_bits();
    let e = ((b >> 52) & 0x7FF) as i32 - 1023;
    if !v.is_finite() || b & ((1 << 29) - 1) != 0 || !(-900..=900).contains(&e) {
        return None;
    }
    let m = ((b >> 29) & 0x7F_FFFF) as u32 | 1 << 23;
    Some((m | ((b >> 63) as u32) << 31, e))
}

/// What the rest of the preparation keeps of one distinct polygon (its records are
/// written where they go).
#[derive(Clone, Copy, Default)]
struct PolyMeta {
    soft: usize,
    raw_edges: bool,
    /// The edges as the setup has them, and count | inclusion bits << 4.
    edges: [Plane; 4],
    edge_bits: u32,
    zplane: Option<Plane>,
    secondary: bool,
    bounds: Bounds,
}

/// Byte offset of the shade indices in a polygon record.
const POLY_SHADES_AT: usize = 112;

/// One distinct polygon's records, worked out on its own (prepare runs these in
/// parallel): the polygon record into `poly`, with `s0` as its first shade's index, and
/// its one or two shade records (volume 1 or the cheap-shadow shading: a polygon with
/// the shadow bit has two) into `shades`.
fn poly_records(p: &Poly, cfg: &Config, force_soft: bool, s0: u32, poly: &mut [u8], shades: &mut [u8]) -> PolyMeta {
    let mut o = Rec(poly, 0);
    let setup = Setup::new(p, cfg);
    let empty = [Plane::default(); 4];
    let (edges, incl, n) = match &setup {
        Some(s) => (s.edges, s.incl, s.nedges as u32),
        None => (empty, [false; 4], 0),
    };
    // Edges F24 cannot hold: the polygon's list entries get slots (isp_soft.comp).
    let raw_edges = setup.is_some() && (force_soft || edges.iter().flat_map(|e| [e.a, e.b, e.c]).any(|v| f24(v).is_none()));
    for e in &edges {
        for v in [e.a, e.b, e.c] {
            let (m, x) = f24(v).unwrap_or((0, 0));
            o.u32(m);
            o.u32(x as u32);
        }
    }
    let incl = incl.iter().enumerate().fold(0, |m, (i, &b)| m | (b as u32) << i);
    o.u32(incl);
    o.u32(n);
    o.u32(p.isp.0);
    o.u32(setup.is_some() as u32);
    let ps = PolyShade::new(p, cfg);
    debug_assert_eq!(ps.modified.is_some(), p.shadow);
    let mut soft = put_shade(&mut shades[..SHADE_BYTES], &ps.vol0, force_soft);
    if let Some(m) = &ps.modified {
        soft += put_shade(&mut shades[SHADE_BYTES..], m, force_soft);
    }
    debug_assert_eq!(o.1, POLY_SHADES_AT);
    o.u32(s0);
    o.u32(if p.shadow { s0 + 1 } else { u32::MAX });
    o.u32(p.tsp.0);
    // Volume 1's, for its samples' blending (the polygon's own if it has one volume).
    o.u32(p.tsp1.0);
    debug_assert_eq!(o.1, POLY_BYTES);
    PolyMeta {
        soft,
        raw_edges,
        edges,
        edge_bits: n | incl << 4,
        zplane: setup.as_ref().map(|s| s.z),
        secondary: p.tsp.src_select() || p.tsp.dst_select() || p.tsp1.src_select() || p.tsp1.dst_select(),
        bounds: Bounds::of(p),
    }
}

/// Two rounds of work in parts, on one set of threads (up to 8): `fa` on each piece of
/// `a`, and when every one of those is done, `fb` on each piece of `b` (which may read
/// what the first round wrote); `fb`'s results in order. Each function gets its piece's
/// number too. With one piece of each, on this thread.
/// (The threads are started for each call. Starting a set for each round was measured:
/// most of what the second round took. So were threads kept waiting from frame to
/// frame: a third longer over the polygons, about a millisecond a frame; woken threads
/// are not spread over the cores the way new ones are.)
fn two_rounds<A: Send, B: Send, R: Send>(a: Vec<A>, b: Vec<B>, fa: impl Fn(usize, A) + Sync, fb: impl Fn(usize, B) -> R + Sync) -> Vec<R> {
    if a.len() <= 1 && b.len() <= 1 {
        a.into_iter().for_each(|a| fa(0, a));
        return b.into_iter().map(|b| fb(0, b)).collect();
    }
    let n = a.len().max(b.len());
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    let gate = std::sync::Barrier::new(n);
    std::thread::scope(|sc| {
        let (fa, fb, gate) = (&fa, &fb, &gate);
        let hs: Vec<_> = (0..n)
            .map(|k| {
                let (a, b) = (a.next(), b.next());
                sc.spawn(move || {
                    // (The gate is passed even if the first round panics here: the others
                    // wait at it.)
                    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.into_iter().for_each(|a| fa(k, a))));
                    gate.wait();
                    if let Err(e) = first {
                        std::panic::resume_unwind(e);
                    }
                    b.map(|b| fb(k, b))
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().unwrap()).collect()
    })
}

/// A slice that the first of [`two_rounds`] writes, each piece its own places, and the
/// second reads.
struct Shared<T>(*mut T, usize);
// SAFETY: as it is used (above): no place is written by two threads, and none is read
// before the gate, after which none is written.
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

/// Where `0..n` is cut for [`two_rounds`]: one part below 512 items or with one thread.
fn cuts(n: usize) -> Vec<usize> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if n < 512 || threads < 2 {
        return vec![0, n];
    }
    let chunk = n.div_ceil(threads);
    (0..n).step_by(chunk).chain([n]).collect()
}

/// The part of [`tile_box`] that is the same in every tile: the vertices' box and the
/// margin, or none (a vertex not finite, an edge of no length: the whole tile).
#[derive(Clone, Copy, Default)]
enum Bounds {
    #[default]
    Whole,
    Box { x: (f64, f64), y: (f64, f64), margin: f64 },
}

impl Bounds {
    fn of(p: &Poly) -> Self {
        let n = p.nverts.clamp(3, 4);
        let v = &p.verts[..n];
        let mut m = 2100f64;
        let mut min_len = f64::INFINITY;
        for i in 0..n {
            let (a, b) = (&v[i], &v[(i + 1) % n]);
            if !(a.x.is_finite() && a.y.is_finite()) {
                return Self::Whole;
            }
            m = m.max((a.x as f64).abs()).max((a.y as f64).abs());
            min_len = min_len.min(((b.x - a.x) as f64).hypot((b.y - a.y) as f64));
        }
        if min_len == 0.0 {
            return Self::Whole;
        }
        let margin = 1.0 + m * m * crate::fx::pow2(-20) / min_len + m * crate::fx::pow2(-17);
        let x = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), q| (lo.min(q.x as f64), hi.max(q.x as f64)));
        let y = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), q| (lo.min(q.y as f64), hi.max(q.y as f64)));
        Self::Box { x, y, margin }
    }

    /// The box in tile (tx, ty): [`tile_box`].
    fn in_tile(&self, tx: u32, ty: u32, h: f64) -> u32 {
        let Self::Box { x: (x0, x1), y: (y0, y1), margin } = *self else {
            return 31 << 8 | 31 << 24;
        };
        // Sample (col, row) is at (tx*32 + col + h, ty*32 + row + h).
        let lo = |v: f64, t: u32| ((v - margin - h).floor() - (t * 32) as f64).clamp(-1.0, 32.0) as i32;
        let hi = |v: f64, t: u32| ((v + margin - h).ceil() - (t * 32) as f64).clamp(-1.0, 32.0) as i32;
        let (c0, c1, r0, r1) = (lo(x0, tx).max(0), hi(x1, tx).min(31), lo(y0, ty).max(0), hi(y1, ty).min(31));
        if c0 > c1 || r0 > r1 {
            return 1; // c0 = 1 > c1 = 0: empty
        }
        c0 as u32 | (c1 as u32) << 8 | (r0 as u32) << 16 | (r1 as u32) << 24
    }
}

/// A conservative box, in the tile's columns and rows, around the samples `Setup::inside`
/// can accept for polygon `p` in tile (tx, ty) with sample offset `h` (1/2 with pixel
/// centres): the vertices' box widened by a margin for the setup's truncating
/// arithmetic. Its edge equations are the exact ones moved by at most about
/// 2^-22 * M^2 / L (the constant term's truncation, M the largest coordinate, L the
/// edge's length) plus 2^-20 * M (the gradients' and the evaluation's); the margin is four
/// times that, plus a pixel. Packed as c0 | c1 << 8 | r0 << 16 | r1 << 24; c0 > c1 when
/// empty. `tests/bbox.rs` holds it to the model.
pub fn tile_box(p: &Poly, tx: u32, ty: u32, h: f64) -> u32 {
    Bounds::of(p).in_tile(tx, ty, h)
}

/// The depth origin record for the setup's s, qa, qb (`isp::isp_z_origin`): an
/// integer sum, or `None` when the shader's integer sum would not equal the model's
/// (see the module comment).
fn zorigin_int(s: f64, qa: f64, qb: f64) -> Option<[u8; ZO_BYTES]> {
    if s == 0.0 || !s.is_finite() || !qa.is_finite() || !qb.is_finite() {
        return None;
    }
    let es = shade::expo(s);
    if !(-100..=100).contains(&es) {
        return None;
    }
    // Units of 2^(es-26): s has 20 significant bits, qa and qb are multiples of
    // g = 2^(es-25), and the steps are half-integers, so the products are multiples of
    // 2^(es-26).
    let u = crate::fx::pow2(es - 26);
    let g = 2.0 * u;
    let (sv, av, bv) = (s / u, qa / g, qb / g);
    let lim = crate::fx::pow2(53);
    if sv.abs() + 64.0 * (av.abs() + bv.abs()) >= lim || sv.fract() != 0.0 || av.fract() != 0.0 || bv.fract() != 0.0 {
        return None;
    }
    let mut r = [0u8; ZO_BYTES];
    r[0..8].copy_from_slice(&(sv as i64).to_le_bytes());
    r[8..16].copy_from_slice(&(av as i64).to_le_bytes());
    r[16..24].copy_from_slice(&(bv as i64).to_le_bytes());
    r[24..28].copy_from_slice(&es.to_le_bytes());
    Some(r)
}

/// What one preparation leaves for the next on its thread: the tables and lists of the
/// walk, and the last frame's buffers once the renderer is done with them
/// ([`recycle`]). A frame's are megabytes; taking them anew each time was page faults
/// and a table grown from nothing.
#[derive(Default)]
struct Scratch {
    distinct: Distinct,
    /// Where a strip or a polygon of an array is in `numbers`, by its address and layout
    /// ([`objlist::Source`] less the triangle).
    seen: FxMap<u64, u32>,
    /// For each of those, its polygons' numbers plus one by triangle (0: not read yet).
    numbers: Vec<[u32; 6]>,
    uniques: Vec<Poly>,
    entry_region: Vec<u32>,
    entry_shades: Vec<bool>,
    metas: Vec<PolyMeta>,
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::default();
}

/// Frames' buffers handed back, for the next [`prepare`] to fill (on whichever thread:
/// the renderer hands them back on its own).
static SPARE: std::sync::Mutex<Vec<Prepared>> = std::sync::Mutex::new(Vec::new());

/// Hand a frame's buffers back for the next [`prepare`] to fill.
pub fn recycle(p: Prepared) {
    let mut spare = SPARE.lock().unwrap();
    // (As many as are ever on their way at once.)
    if spare.len() < 4 {
        spare.push(p);
    }
}

pub fn prepare(vram: &Vram, regs: RegDump<'_>) -> Prepared {
    SCRATCH.with(|s| prepare_with(&mut s.borrow_mut(), vram, regs))
}

fn prepare_with(sc: &mut Scratch, vram: &Vram, regs: RegDump<'_>) -> Prepared {
    let cfg = Config::from_regs(regs);
    // The last frame's buffers, empty.
    fn empty<T>(mut v: Vec<T>) -> Vec<T> {
        v.clear();
        v
    }
    // (The polygon, shade and depth records are written whole, every byte: theirs keep
    // what they held where the new frame's fall, and are not cleared for it.)
    let old = SPARE.lock().unwrap().pop().unwrap_or_default();
    let mut out = Prepared {
        polys: old.polys,
        shades: old.shades,
        regions: empty(old.regions),
        chains: empty(old.chains),
        lists: empty(old.lists),
        frame: empty(old.frame),
        zdat: old.zdat,
        soft_isp: empty(old.soft_isp),
        origins: if cfg.pixel_center { 1 } else { 4 },
        ..Default::default()
    };
    let force_soft = std::env::var_os("ACCUCAST_VK_SOFT").is_some();
    let bg = cfg.background(vram);
    let two_vol = cfg.cheap_shadow.is_none();
    let h = if cfg.pixel_center { 0.5 } else { 0.0 };

    let t0 = std::time::Instant::now();
    // 1. Walk the regions and lists in order: distinct polygons (the background is 0),
    //    list entries, regions and chains.
    let Scratch { distinct, seen, numbers, uniques, entry_region, entry_shades, metas, .. } = sc;
    distinct.clear();
    seen.clear();
    numbers.clear();
    uniques.clear();
    entry_region.clear();
    // Whether each entry is in a list that shades (not a modifier volume's).
    entry_shades.clear();
    distinct.number(uniques, bg.clone());
    // The strip (or array polygon) the entry before was of, and its place in `numbers`:
    // a strip's triangles come one after another.
    let mut last = (u64::MAX, 0usize);
    let mut chain_first = 0;
    let mut scratch = 0usize;
    let mut chain_scratch = 0usize;
    let mut chain_regions: Vec<(usize, usize)> = Vec::new();
    let regions = objlist::regions(vram, cfg.region_base, cfg.region_type2);
    let nreg = regions.len();
    for (ri, reg) in regions.iter().enumerate() {
        let mut words = [0u32; REGION_WORDS];
        words[0] = reg.tile_x | reg.tile_y << 8;
        for (on, f) in [(reg.z_clear, R_ZCLEAR), (reg.flush, R_FLUSH), (reg.presort, R_PRESORT)] {
            if on {
                words[1] |= f;
            }
        }
        let mut offs = [0u32; 5];
        let mut cnts = [0u32; 5];
        for l in [LIST_OP, LIST_OP_MOD, LIST_TR, LIST_TR_MOD, LIST_PT] {
            let Some(ol) = reg.lists[l] else { continue };
            offs[l] = out.lists.len() as u32;
            let shades = !matches!(l, LIST_OP_MOD | LIST_TR_MOD);
            objlist::for_each(vram, ol, cfg.param_base, two_vol, |src, read| {
                // A polygon is listed in every tile it touches: read it the first time.
                let of = src.addr as u64 | (src.form as u64) << 32;
                if of != last.0 {
                    let at = *seen.entry(of).or_insert_with(|| {
                        numbers.push([0; 6]);
                        numbers.len() as u32 - 1
                    });
                    last = (of, at as usize);
                }
                let id = match numbers[last.1][src.tri as usize] {
                    0 => {
                        let id = distinct.number(uniques, read());
                        numbers[last.1][src.tri as usize] = id + 1;
                        id
                    }
                    n => n - 1,
                };
                out.lists.push(id);
                entry_region.push(ri as u32);
                entry_shades.push(shades);
            });
            cnts[l] = out.lists.len() as u32 - offs[l];
        }
        if !(cfg.presort || reg.presort) {
            chain_scratch += 32 * cnts[LIST_TR] as usize;
        }
        words[2..7].copy_from_slice(&offs);
        words[7..12].copy_from_slice(&cnts);
        out.regions.extend(words);
        if ri == chain_first && !reg.z_clear {
            out.sequential = true;
        }
        if reg.flush || ri + 1 == nreg {
            out.chains.extend([chain_first as u32, (ri + 1 - chain_first) as u32, scratch as u32, 0]);
            scratch += chain_scratch;
            chain_regions.push((chain_first, ri + 1));
            chain_scratch = 0;
            chain_first = ri + 1;
        }
    }
    out.scratch_words = scratch;
    out.ys = None;
    if fbw::YScale::from_regs(regs).active() {
        let cols = if regs.get(r::SCALER_CTL) & 0x1_0000 != 0 { 16 } else { 32 };
        let (mx, my) = regions.iter().fold((0, 0), |(a, b), r| (a.max(r.tile_x), b.max(r.tile_y)));
        let (w, h) = ((mx as usize + 1) * cols, (my as usize + 1) * 32);
        out.ys = Some((scratch, w, h));
        out.scratch_words = scratch + w * h;
    }
    let (uniques, entry_region, entry_shades) = (&uniques[..], &entry_region[..], &entry_shades[..]);

    let t1 = std::time::Instant::now();
    // 2. Each distinct polygon's records, in parallel, written where they go: a polygon
    //    has one shade record, or two with the shadow bit, so every record's place is
    //    known before any is worked out.
    let np = uniques.len();
    let mut shade_at = Vec::with_capacity(np + 1);
    let mut ns = 0u32;
    for p in uniques {
        shade_at.push(ns);
        ns += 1 + p.shadow as u32;
    }
    shade_at.push(ns);
    out.polys.resize(np * POLY_BYTES, 0);
    out.shades.resize(ns as usize * SHADE_BYTES, 0);
    metas.clear();
    metas.resize(np, PolyMeta::default());
    // 3. Each list entry's depth origins and tile box, in parallel too (after the
    //    polygons, on the same threads), written where they go. An entry whose edges or
    //    depth the shader cannot take in integers gets a slot.
    let origins = out.origins;
    let origins_of = |reg: &objlist::Region| -> [(f64, f64); 4] {
        // The origins the tile's samples step from: (x0, y0), with pixel centres off
        // also the tile before in x, in y and in both (isp::isp_origin).
        let (ox, oy) = ((reg.tile_x * 32) as f64, (reg.tile_y * 32) as f64);
        let px = if reg.tile_x > 0 { ox - 32.0 } else { ox };
        let py = if reg.tile_y > 0 { oy - 32.0 } else { oy };
        [(ox, oy), (px, oy), (ox, py), (px, py)]
    };
    let ne = out.lists.len();
    let rec = origins * ZO_BYTES;
    out.zdat.resize(ne * rec, 0);
    let (pcut, ecut) = (cuts(np), cuts(ne));
    // A slot: its entry, whether its depth was outside the integers, and its input record.
    type Slot = (usize, bool, [u8; SOFT_ISP_BYTES]);
    let slots: Vec<Vec<Slot>> = {
        let (mut pb, mut sb) = (&mut out.polys[..], &mut out.shades[..]);
        let mut pdata = Vec::with_capacity(pcut.len());
        for w in pcut.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (p0, p1) = pb.split_at_mut((b - a) * POLY_BYTES);
            let (s0, s1) = sb.split_at_mut((shade_at[b] - shade_at[a]) as usize * SHADE_BYTES);
            (pb, sb) = (p1, s1);
            pdata.push((p0, s0));
        }
        let mut zb = &mut out.zdat[..];
        let mut zdata = Vec::with_capacity(ecut.len());
        for w in ecut.windows(2) {
            let (z0, z1) = zb.split_at_mut((w[1] - w[0]) * rec);
            zb = z1;
            zdata.push(z0);
        }
        let (lists, regions, shade_at, pcut, ecut) = (&out.lists[..], &regions[..], &shade_at, &pcut, &ecut);
        let shared = Shared(metas.as_mut_ptr(), np);
        let shared = &shared;
        two_rounds(
            pdata,
            zdata,
            |part, (polys, shades)| {
                let range = pcut[part]..pcut[part + 1];
                let first = shade_at[range.start];
                for (k, i) in range.enumerate() {
                    let (s0, s1) = ((shade_at[i] - first) as usize * SHADE_BYTES, (shade_at[i + 1] - first) as usize * SHADE_BYTES);
                    let m = poly_records(&uniques[i], &cfg, force_soft, shade_at[i], &mut polys[k * POLY_BYTES..(k + 1) * POLY_BYTES], &mut shades[s0..s1]);
                    // SAFETY: `i` is in this piece's range and below `np`.
                    unsafe { shared.0.add(i).write(m) };
                }
            },
            |part, zdat| {
                // SAFETY: the polygons' round is over.
                let metas = unsafe { std::slice::from_raw_parts(shared.0, shared.1) };
                let mut slots = Vec::new();
                for (k, e) in (ecut[part]..ecut[part + 1]).enumerate() {
                    let (id, reg) = (lists[e] as usize, &regions[entry_region[e] as usize]);
                    let bytes = &mut zdat[k * rec..(k + 1) * rec];
                    let m = &metas[id];
                    let Some(z) = m.zplane.as_ref() else {
                        // Culled: never drawn.
                        bytes.fill(0);
                        continue;
                    };
                    let at = origins_of(reg);
                    let mut doubles = [(0f64, 0f64, 0f64); 4];
                    let mut raw_depth = false;
                    for o in 0..origins {
                        let (s, qa, qb) = crate::isp::isp_z_origin(z, at[o].0, at[o].1);
                        doubles[o] = (s, qa, qb);
                        match zorigin_int(s, qa, qb) {
                            Some(r) => bytes[o * ZO_BYTES..(o + 1) * ZO_BYTES].copy_from_slice(&r),
                            None => raw_depth = true,
                        }
                    }
                    if !(raw_depth || m.raw_edges || force_soft) {
                        // The entry's box in the tile, in the first origin record's spare word.
                        let bx = m.bounds.in_tile(reg.tile_x, reg.tile_y, h);
                        bytes[28..32].copy_from_slice(&bx.to_le_bytes());
                        continue;
                    }
                    bytes.fill(0);
                    for o in 0..origins {
                        bytes[o * ZO_BYTES + 24..o * ZO_BYTES + 28].copy_from_slice(&ZO_RAW.to_le_bytes());
                    }
                    // isp_soft.comp's results are exact at every sample: the box is the tile.
                    bytes[28..32].copy_from_slice(&(31u32 << 8 | 31 << 24).to_le_bytes());
                    let mut input = [0u8; SOFT_ISP_BYTES];
                    let mut w = Rec(&mut input, 0);
                    for v in [reg.tile_x | reg.tile_y << 8, m.edge_bits, 0, 0] {
                        w.u32(v);
                    }
                    for v in m.edges.iter().flat_map(|e| [e.a, e.b, e.c]) {
                        w.put(&v.to_bits().to_le_bytes());
                    }
                    for (s, qa, qb) in doubles {
                        for v in [s, qa, qb] {
                            w.put(&v.to_bits().to_le_bytes());
                        }
                    }
                    debug_assert_eq!(w.1, SOFT_ISP_BYTES);
                    slots.push((e, raw_depth, input));
                }
                slots
            },
        )
    };
    let t2 = std::time::Instant::now();
    let metas = &metas[..];
    for m in metas {
        out.soft_planes += m.soft;
        out.sequential |= m.secondary;
        out.soft_edges += m.raw_edges as usize;
    }
    let soft_poly = |id: u32| metas[id as usize].soft > 0 || force_soft;
    let mut region_soft = vec![false; nreg];
    for (e, raw_depth, input) in slots.into_iter().flatten() {
        out.soft_depths += raw_depth as usize;
        // The slot's number, as every origin record's S.
        for o in 0..origins {
            out.zdat[e * rec + o * ZO_BYTES..e * rec + o * ZO_BYTES + 8].copy_from_slice(&(out.slots as u64).to_le_bytes());
        }
        out.soft_isp.extend(input);
        out.slots += 1;
        region_soft[entry_region[e] as usize] = true;
    }
    // A soft shade matters only where it is shaded: not a volume's, nor a culled
    // polygon's.
    if force_soft || metas.iter().any(|m| m.soft > 0) {
        for (e, &id) in out.lists.iter().enumerate() {
            region_soft[entry_region[e] as usize] |= soft_poly(id) && entry_shades[e] && metas[id as usize].zplane.is_some();
        }
    }
    // A chain needing the doubles is marked for the SOFT build; the background shades
    // every tile that clears.
    for (c, &(a, b)) in chain_regions.iter().enumerate() {
        out.chains[c * CHAIN_WORDS + 3] = (soft_poly(0) || region_soft[a..b].iter().any(|&x| x)) as u32;
    }
    if std::env::var_os("ACCUCAST_VK_PREP_TIMES").is_some() {
        eprintln!(
            "prep: walk {:.1} ms ({} entries, {} polygons), polygons and entries {:.1} ms, the rest {:.1} ms",
            (t1 - t0).as_secs_f64() * 1e3,
            ne,
            np,
            (t2 - t1).as_secs_f64() * 1e3,
            t2.elapsed().as_secs_f64() * 1e3
        );
    }

    let t = fbw::Target::from_regs(regs);
    let mut f = std::mem::take(&mut out.frame);
    f.resize(FRAME_WORDS, 0);
    let fog = |o: u32| regs.get(o);
    let head = [
        cfg.pixel_center as u32,
        cfg.texel_center as u32,
        cfg.pt_alpha_ref,
        cfg.presort as u32,
        bg.verts[0].z.to_bits(),
        (regs.get(r::TEXT_CONTROL) & 31) * 32,
        regs.get(r::PAL_RAM_CTRL) & 3,
        t.base,
        t.path64 as u32,
        t.stride,
        regs.get(r::FB_W_CTRL) & 7,
        t.x_clip.0,
        t.x_clip.1,
        t.y_clip.0,
        t.y_clip.1,
        t.alpha_threshold,
        t.k,
        t.dither as u32,
        t.hscale as u32,
        (out.chains.len() / CHAIN_WORDS) as u32,
        out.sequential as u32,
        fog(r::FOG_COL_RAM),
        fog(r::FOG_COL_VERT),
        fog(r::FOG_DENSITY),
        fog(r::FOG_CLAMP_MAX),
        fog(r::FOG_CLAMP_MIN),
        cfg.cheap_shadow.is_some() as u32,
        out.origins as u32,
        out.ys.map_or(0, |y| y.0 as u32),
        out.ys.map_or(0, |y| y.1 as u32),
        (regs.get(r::HALF_OFFSET) >> 1) & 1,
    ];
    f[..head.len()].copy_from_slice(&head);
    for i in 0..128 {
        f[FOG_TABLE_AT + i] = regs.get(r::FOG_TABLE + i as u32 * 4) & 0xFFFF;
    }
    for i in 0..1024 {
        f[PALETTE_AT + i] = regs.get(r::PALETTE_RAM + i as u32 * 4);
    }
    for (i, &v) in shade::RECIP_SLOPE.iter().enumerate() {
        f[RECIP_AT + i] = v as u32;
    }
    for (i, &v) in shade::BUMP_SIN.iter().enumerate() {
        f[BUMP_SIN_AT + i] = v as u32;
    }
    for (i, &v) in shade::BUMP_COS.iter().enumerate() {
        f[BUMP_COS_AT + i] = v as u32;
    }
    out.frame = f;
    out
}
