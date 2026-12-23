// The count's per-pixel core (included in timing.rs): each tile rasterised, its opaque and
// punch-through polygons depth-tested into a 1/w buffer, its translucent polygons tested
// against that.

/// What a run of tiles is counted with: the render's VRAM and registers' settings.
#[derive(Clone, Copy)]
struct Scene<'a> {
    vram: &'a Vram,
    cfg: &'a Config,
    /// A tile's framebuffer write.
    write: f64,
    /// Where a pixel's centre is in it.
    h: f64,
    two_vol: bool,
    /// Each entry's texel reads with the tile repeated too, for the tiles' steady times.
    steady: bool,
}

/// [`features`] for a run of tiles: rasterised per pixel ([`Pixels`], what [`COSTS`] is
/// fitted to), then their texel reads ([`Texels`]), a tile after the other.
fn tiles_of(scene: Scene, regions: &[objlist::Region]) -> Vec<TileFeatures> {
    let (mut pixels, mut texels) = (Pixels::new(scene), Texels::new(scene));
    regions.iter().map(|reg| texels.tile(pixels.tile(reg))).collect()
}

/// The pixels of tile (`bx`, `by`) whose centres (`h` in) are inside a triangle, a row's
/// a run of columns, with their 1/w (linear across the screen). A centre on an edge is
/// inside.
struct Rows {
    /// The rows it may have pixels in (first, last).
    r: (usize, usize),
    /// Each row's first and last column (none: the first is past the last).
    lo: [i32; 32],
    hi: [i32; 32],
    /// 1/w at (column, row): `z.0 * column + z.1 * row + z.2`, summed in that order
    /// ([`Rows::z_row`]).
    z: (f64, f64, f64),
}

impl Rows {
    /// Row `r`'s part of 1/w: a pixel's is `z.0 * column + z_row + z.2`.
    #[inline(always)]
    fn z_row(&self, r: usize) -> f64 {
        self.z.1 * r as f64
    }

    /// (Every row's ends are worked out a few rows at a time, the same arithmetic for
    /// each as one alone ([`raster_ref`], which the tests hold it to): the loops over the
    /// rows are ones the compiler makes vector code of.)
    fn of(v: [(f64, f64, f64); 3], bx: f64, by: f64, h: f64) -> Option<Rows> {
        let area = (v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[2].0 - v[0].0) * (v[1].1 - v[0].1);
        if area == 0.0 || !area.is_finite() {
            return None;
        }
        let xmin = v[0].0.min(v[1].0).min(v[2].0) - bx - h;
        let xmax = v[0].0.max(v[1].0).max(v[2].0) - bx - h;
        let ymin = v[0].1.min(v[1].1).min(v[2].1) - by - h;
        let ymax = v[0].1.max(v[1].1).max(v[2].1) - by - h;
        if xmax < 0.0 || ymax < 0.0 || xmin > 31.0 || ymin > 31.0 {
            return None;
        }
        let (c0, c1) = (up(xmin).max(0), down(xmax).min(31));
        let (r0, r1) = (up(ymin).max(0), down(ymax).min(31));
        if c1 < c0 || r1 < r0 {
            return None;
        }
        // The barycentric weights at (column, row) in tile pixels: w_k = a_k c + b_k r + d_k.
        let inv = 1.0 / area;
        let (ox, oy) = (bx + h, by + h);
        let wf = |a: (f64, f64, f64), b: (f64, f64, f64)| {
            // ((b.x - a.x) (py - a.y) - (b.y - a.y) (px - a.x)) / area
            let (dx, dy) = ((b.0 - a.0) * inv, (b.1 - a.1) * inv);
            (-dy, dx, dx * (oy - a.1) - dy * (ox - a.0))
        };
        let w = [wf(v[1], v[2]), wf(v[2], v[0]), wf(v[0], v[1])];
        // 1/w as a plane over the same coordinates.
        let za = w[0].0 * v[0].2 + w[1].0 * v[1].2 + w[2].0 * v[2].2;
        let zb = w[0].1 * v[0].2 + w[1].1 * v[1].2 + w[2].1 * v[2].2;
        let zd = w[0].2 * v[0].2 + w[1].2 * v[1].2 + w[2].2 * v[2].2;
        let (r0, r1) = (r0 as usize, r1 as usize);
        // (Four rows at a time: up to three past the last are worked out and not looked at.)
        let n = (r1 - r0 + 4) & !3;
        let mut rows = Rows { r: (r0, r1), lo: [c0; 32], hi: [c1; 32], z: (za, zb, zd) };
        let (lo, hi) = (&mut rows.lo[..n], &mut rows.hi[..n]);
        // Each edge's part of its weight that is the row's, b r: a weight at column c is
        // a c + b r + d, summed in that order.
        let mut br = [[0f64; 32]; 3];
        for (k, &(a, b, d)) in w.iter().enumerate() {
            let br = &mut br[k][..n];
            for (i, x) in br.chunks_exact_mut(4).enumerate() {
                for j in 0..4 {
                    x[j] = b * (r0 + i * 4 + j) as f64;
                }
            }
            // The columns where the weight is at least 0 (it is linear in the column).
            if a == 0.0 {
                // (Level: the whole row or none of it. None: [`NONE`], below every first.)
                for (hi, br) in hi.chunks_exact_mut(4).zip(br.chunks_exact(4)) {
                    for j in 0..4 {
                        hi[j] = if br[j] + d < 0.0 { NONE } else { hi[j] };
                    }
                }
            } else {
                let inv_a = 1.0 / a;
                if a > 0.0 {
                    for (lo, br) in lo.chunks_exact_mut(4).zip(br.chunks_exact(4)) {
                        for j in 0..4 {
                            lo[j] = lo[j].max(up(-(br[j] + d) * inv_a));
                        }
                    }
                } else {
                    for (hi, br) in hi.chunks_exact_mut(4).zip(br.chunks_exact(4)) {
                        for j in 0..4 {
                            hi[j] = hi[j].min(down(-(br[j] + d) * inv_a));
                        }
                    }
                }
            }
        }
        // Rounding at the ends: the weights decide, a column either way. Most rows' ends
        // are right as they are: both inside, the columns beyond them not.
        for i in (0..n).step_by(4) {
            let (lo, hi): (&mut [i32; 4], &mut [i32; 4]) = ((&mut lo[i..i + 4]).try_into().unwrap(), (&mut hi[i..i + 4]).try_into().unwrap());
            let br: [&[f64; 4]; 3] = [0, 1, 2].map(|k| (&br[k][i..i + 4]).try_into().unwrap());
            let mut odd = [false; 4];
            for j in 0..4 {
                let inside = |c: i32| {
                    let c = c as f64;
                    (w[0].0 * c + br[0][j] + w[0].2 >= 0.0) & (w[1].0 * c + br[1][j] + w[1].2 >= 0.0) & (w[2].0 * c + br[2][j] + w[2].2 >= 0.0)
                };
                let (l, h) = (lo[j], hi[j]);
                odd[j] = (l <= h) & !(inside(l) & inside(h) & ((l == c0) | !inside(l - 1)) & ((h == c1) | !inside(h + 1)));
            }
            if odd != [false; 4] {
                for j in (0..4).filter(|&j| odd[j]) {
                    let rf = (r0 + i + j) as f64;
                    let inside = |c: i32| w.iter().all(|&(a, b, d)| a * c as f64 + b * rf + d >= 0.0);
                    let (mut l, mut h) = (lo[j], hi[j]);
                    while l <= h && !inside(l) {
                        l += 1;
                    }
                    while h >= l && !inside(h) {
                        h -= 1;
                    }
                    if l <= h {
                        while l > c0 && inside(l - 1) {
                            l -= 1;
                        }
                        while h < c1 && inside(h + 1) {
                            h += 1;
                        }
                    }
                    (lo[j], hi[j]) = (l, h);
                }
            }
        }
        Some(rows)
    }

    /// Its rows that have pixels: (row, first column, last column).
    #[inline(always)]
    fn spans(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        let (r0, r1) = self.r;
        (r0..=r1).zip(self.lo.iter().zip(&self.hi)).filter(|(_, (lo, hi))| lo <= hi).map(|(r, (&lo, &hi))| (r, lo as usize, hi as usize))
    }
}

/// A row no column of which is inside a level edge: its last column, below any first.
const NONE: i32 = -2;

/// `x` rounded up and down to a column, or the one beyond the tile on its side (without
/// libm: the baseline build has no rounding instruction; what is not a number is 0).
#[inline(always)]
fn up(x: f64) -> i32 {
    let (x, t) = column(x);
    t + ((t as f64) < x) as i32
}
#[inline(always)]
fn down(x: f64) -> i32 {
    let (x, t) = column(x);
    t - ((t as f64) > x) as i32
}
/// `x` held to -1..=32 (0 if it is not a number), and cut to a whole number.
#[inline(always)]
fn column(x: f64) -> (f64, i32) {
    let x = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 32.0) };
    // SAFETY: a number in -1..=32. (Unchecked, so that four rows' are one instruction.)
    (x, unsafe { x.to_int_unchecked::<i32>() })
}

/// [`Rows`]' pixels one by one: `each(row, column, 1/w)`.
#[cfg(test)]
fn raster(v: [(f64, f64, f64); 3], bx: f64, by: f64, h: f64, mut each: impl FnMut(usize, usize, f64)) {
    let Some(rows) = Rows::of(v, bx, by, h) else { return };
    for (r, lo, hi) in rows.spans() {
        for c in lo..=hi {
            each(r, c, rows.z.0 * c as f64 + rows.z_row(r) + rows.z.2);
        }
    }
}

/// [`Rows::of`]'s pixels, each row worked out alone as the count first did: what it must
/// give (`each(row, column, 1/w)`).
#[cfg(test)]
fn raster_ref(v: [(f64, f64, f64); 3], bx: f64, by: f64, h: f64, mut each: impl FnMut(usize, usize, f64)) {
    let area = (v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[2].0 - v[0].0) * (v[1].1 - v[0].1);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    let xmin = v[0].0.min(v[1].0).min(v[2].0) - bx - h;
    let xmax = v[0].0.max(v[1].0).max(v[2].0) - bx - h;
    let ymin = v[0].1.min(v[1].1).min(v[2].1) - by - h;
    let ymax = v[0].1.max(v[1].1).max(v[2].1) - by - h;
    if xmax < 0.0 || ymax < 0.0 || xmin > 31.0 || ymin > 31.0 {
        return;
    }
    let up = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) < x { t + 1 } else { t }
    };
    let down = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) > x { t - 1 } else { t }
    };
    let (c0, c1) = (up(xmin).max(0), down(xmax).min(31));
    let (r0, r1) = (up(ymin).max(0), down(ymax).min(31));
    if c1 < c0 || r1 < r0 {
        return;
    }
    // The barycentric weights at (column, row) in tile pixels: w_k = a_k c + b_k r + d_k.
    let inv = 1.0 / area;
    let (ox, oy) = (bx + h, by + h);
    let wf = |a: (f64, f64, f64), b: (f64, f64, f64)| {
        // ((b.x - a.x) (py - a.y) - (b.y - a.y) (px - a.x)) / area
        let (dx, dy) = ((b.0 - a.0) * inv, (b.1 - a.1) * inv);
        (-dy, dx, dx * (oy - a.1) - dy * (ox - a.0))
    };
    let w = [wf(v[1], v[2]), wf(v[2], v[0]), wf(v[0], v[1])];
    // 1/w as a plane over the same coordinates.
    let za = w[0].0 * v[0].2 + w[1].0 * v[1].2 + w[2].0 * v[2].2;
    let zb = w[0].1 * v[0].2 + w[1].1 * v[1].2 + w[2].1 * v[2].2;
    let zd = w[0].2 * v[0].2 + w[1].2 * v[1].2 + w[2].2 * v[2].2;
    // Each edge's step a column's reciprocal (none: the edge is level).
    let inv_a = w.map(|(a, _, _)| if a == 0.0 { 0.0 } else { 1.0 / a });
    // Rounding inside the tile without libm (the baseline build has no rounding
    // instruction): x clamped to [-1, 32] first.
    let ceil = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) < x { t + 1 } else { t }
    };
    let floor = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) > x { t - 1 } else { t }
    };
    for r in r0..=r1 {
        let rf = r as f64;
        // The columns where every weight is at least 0 (each is linear in the column).
        let (mut lo, mut hi) = (c0, c1);
        for (k, &(a, b, d)) in w.iter().enumerate() {
            let base = b * rf + d;
            if a == 0.0 {
                if base < 0.0 {
                    hi = lo - 1;
                }
            } else {
                let x = -base * inv_a[k];
                if a > 0.0 {
                    lo = lo.max(ceil(x));
                } else {
                    hi = hi.min(floor(x));
                }
            }
        }
        // (Rounding at the ends: the weights decide, a column either way.)
        let inside = |c: i32| w.iter().all(|&(a, b, d)| a * c as f64 + b * rf + d >= 0.0);
        while lo <= hi && !inside(lo) {
            lo += 1;
        }
        while hi >= lo && !inside(hi) {
            hi -= 1;
        }
        if lo > hi {
            continue;
        }
        while lo > c0 && inside(lo - 1) {
            lo -= 1;
        }
        while hi < c1 && inside(hi + 1) {
            hi += 1;
        }
        for c in lo..=hi {
            each(r as usize, c as usize, za * c as f64 + zb * rf + zd);
        }
    }
}

/// Whether depth compare `mode` passes a new 1/w `z` against the buffer's `old`.
#[cfg(test)]
fn depth_passes(mode: u32, z: f64, old: f64) -> bool {
    match mode {
        0 => false,
        1 => z < old,
        2 => z == old,
        3 => z <= old,
        4 => z > old,
        5 => z != old,
        6 => z >= old,
        _ => true,
    }
}

/// `$go` with depth compare `$mode`'s test ([`depth_passes`]) as a closure of (new 1/w,
/// the buffer's): the test chosen once for a run of pixels, the run's loop the
/// compiler's to make vector code of.
macro_rules! with_depth {
    ($mode:expr, $go:expr) => {
        match $mode {
            0 => $go(|_: f64, _: f64| false),
            1 => $go(|z: f64, old: f64| z < old),
            2 => $go(|z: f64, old: f64| z == old),
            3 => $go(|z: f64, old: f64| z <= old),
            4 => $go(|z: f64, old: f64| z > old),
            5 => $go(|z: f64, old: f64| z != old),
            6 => $go(|z: f64, old: f64| z >= old),
            _ => $go(|_: f64, _: f64| true),
        }
    };
}

/// A row's run of an opaque or punch-through primitive's pixels (from column `c0`, 1/w
/// `za * column + zr + zd`) into the depth buffer's `zs` and the tags' `tags`: where
/// compare `mode` passes, the pixel is primitive `tag`'s and, with `write`, the buffer
/// has its 1/w. How many of them were another entry's (a tag below `first`, the entry's
/// first).
#[inline(always)]
fn depth_run(mode: u32, write: bool, zs: &mut [f64], tags: &mut [u32], c0: usize, (za, zr, zd): (f64, f64, f64), tag: u32, first: u32) -> u32 {
    #[inline(always)]
    fn go(pass: impl Fn(f64, f64) -> bool, write: bool, zs: &mut [f64], tags: &mut [u32], c0: usize, (za, zr, zd): (f64, f64, f64), tag: u32, first: u32) -> u32 {
        let mut taken = 0u32;
        for (i, (old, t)) in zs.iter_mut().zip(tags.iter_mut()).enumerate() {
            let z = za * (c0 + i) as f64 + zr + zd;
            let p = pass(z, *old);
            *old = if p & write { z } else { *old };
            taken += (p & (*t < first)) as u32;
            *t = if p { tag } else { *t };
        }
        taken
    }
    with_depth!(mode, |pass| go(pass, write, zs, tags, c0, (za, zr, zd), tag, first))
}

/// A row's run of a translucent primitive's pixels against the depth buffer's `zs`: bit
/// k set where compare `mode` passes the run's pixel k.
#[inline(always)]
fn depth_mask(mode: u32, zs: &[f64], c0: usize, (za, zr, zd): (f64, f64, f64)) -> u32 {
    #[inline(always)]
    fn go(pass: impl Fn(f64, f64) -> bool, zs: &[f64], c0: usize, (za, zr, zd): (f64, f64, f64)) -> u32 {
        let mut m = 0u32;
        for (i, &old) in zs.iter().enumerate() {
            m |= (pass(za * (c0 + i) as f64 + zr + zd, old) as u32) << i;
        }
        m
    }
    with_depth!(mode, |pass| go(pass, zs, c0, (za, zr, zd)))
}

/// A shape's triangles (a quad's two) with each vertex's 1/w.
fn shape_tris(p: &Shape) -> ([[(f64, f64, f64); 3]; 2], usize) {
    let v = |i: usize| (p.xy[i].0, p.xy[i].1, p.zs[i]);
    // (A culled polygon is in the lists, but covers nothing.)
    ([[v(0), v(1), v(2)], [v(0), v(2), v(3)]], if p.culled { 0 } else if p.nverts == 4 { 2 } else { 1 })
}

/// Whether a shape's box reaches inside tile (`bx`, `by`), not only to its edge.
fn reaches_inside(p: &Shape, bx: f64, by: f64) -> bool {
    let n = p.nverts.clamp(3, 4);
    let xs = p.xy[..n].iter().map(|q| q.0);
    let ys = p.xy[..n].iter().map(|q| q.1);
    let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
    let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
    x1 > bx && x0 < bx + 32.0 && y1 > by && y0 < by + 32.0
}

/// The rows of the tile at (`bx`, `by`) a primitive's box reaches (pixels of it there or
/// not).
fn box_rows(p: &Shape, bx: f64, by: f64, h: f64) -> u32 {
    let nv = p.nverts.clamp(3, 4);
    let ys = p.xy[..nv].iter().map(|q| q.1 - by - h);
    let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
    let xs = p.xy[..nv].iter().map(|q| q.0 - bx);
    let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
    let (r0, r1) = (y0.ceil().max(0.0), y1.floor().min(31.0));
    if x1 > 0.0 && x0 < 32.0 && r1 >= r0 { (r1 - r0 + 1.0) as u32 } else { 0 }
}

/// An entry's vertices: a strip's triangles and two, a quad's four.
fn entry_verts(shapes: &[Shape], tri_shapes: &[u32]) -> u8 {
    let quad = tri_shapes.len() == 1 && shapes[tri_shapes[0] as usize].nverts == 4;
    if quad { 4 } else { (tri_shapes.len() + 2).min(255) as u8 }
}

/// The pixels a surface must show to count as one that shows (`vis_entries`): a 1x1
/// dot a tile costs nothing (round 2's op_dots_1).
const VIS_PIXELS: u32 = 4;

/// [`features`] for a run of tiles, rasterised: the opaque and punch-through polygons
/// depth-tested into a 1/w buffer (each by its own compare mode, the background plane's
/// depth the clear), the owner of each pixel the last that passed; the translucent ones'
/// pixels tested against it (a pass, rows and pixels counted only where they pass; the
/// layers before the test for the ISP's sort). An entry costs the ISP its full rate
/// unless its polygon only reaches the tile's edge.
/// An entry that shows in a tile: its primitives, pixels and which, its spans and their
/// crowding ([`VisEntry`]'s).
#[derive(Clone, Copy, Default)]
struct Shown {
    prims: u32,
    px: u32,
    mask: u16,
    runs: [u16; 7],
    crowd: f32,
}

/// A run of tiles' pixel pass: what it keeps from tile to tile (the polygons' shapes, the
/// textures the tile before used) and its working space.
struct Pixels<'a> {
    scene: Scene<'a>,
    rank: Vec<u32>,
    vis_at: Vec<u16>,
    crowd_of: [f32; 33],
    /// (A tile's primitives' pixels, the order the rows meet them, the entries that show.)
    px_of: Vec<u32>,
    order: Vec<u32>,
    of_entry: Vec<Shown>,
    index: std::collections::HashMap<objlist::Source, u32, FastHash>,
    shapes: Vec<Shape>,
    scatter: std::collections::HashMap<u32, f32, FastHash>,
    /// The background plane's depth, and its texture's reads if it has one (its pixels'
    /// samples as an entry's).
    bg: f64,
    bg_samp: Option<Sampler>,
    entries_of: Vec<(u32, Vec<u32>)>,
    /// The textures the tile before used, and this one's.
    prev_tex: Vec<u32>,
    cur_tex: Vec<u32>,
}

/// A tile after its pixel pass: its features but for its entries' texel reads, and what
/// the texture pass ([`Texels::tile`]) reads them from: its runs of textured pixels in
/// the order the TSP shades them (the opaque pass's, the translucent ones'), each one's
/// sampler by its place in `samplers`, and where the tile's first pixel's centre is.
struct Shaded {
    f: TileFeatures,
    spans: Vec<TexSpan>,
    tr_spans: Vec<TexSpan>,
    samplers: Vec<Sampler>,
    origin: (f64, f64),
}

/// A run of tiles' texture pass: the TSP's texture cache from tile to tile.
struct Texels<'a> {
    scene: Scene<'a>,
    bg_samp: Option<Sampler>,
    cache: TexCache,
    alone: TexCache,
}

impl<'a> Texels<'a> {
    fn new(scene: Scene<'a>) -> Self {
        let bg_samp = Shape::of(&scene.cfg.background(scene.vram), scene.vram, &mut Default::default(), scene.cfg).samp;
        Texels { scene, bg_samp, cache: TexCache::default(), alone: TexCache::default() }
    }

    /// The run's next tile: its entries' texel reads the cache does not have.
    fn tile(&mut self, tile: Shaded) -> TileFeatures {
        let Shaded { mut f, spans, tr_spans, samplers, origin } = tile;
        if !spans.is_empty() || !tr_spans.is_empty() {
            let (vram, texel_center) = (self.scene.vram, self.scene.cfg.texel_center);
            let bg_s = self.bg_samp.as_ref();
            let (mut n_op, mut n_tr) = (vec![[0f32; 3]; f.vis_op.len()], vec![[0f32; 3]; f.vis_tr.len()]);
            tex_spans(&spans, &samplers, bg_s, &mut self.cache, vram, texel_center, origin, 0.0, &mut n_op);
            tex_spans(&tr_spans, &samplers, bg_s, &mut self.cache, vram, texel_center, origin, TR_SLACK, &mut n_tr);
            for (e, n) in f.vis_op.iter_mut().zip(&n_op).chain(f.vis_tr.iter_mut().zip(&n_tr)) {
                e.tex_n = *n;
            }
            if self.scene.steady {
                // (The tile after itself: once to fill the cache, once counted.)
                self.alone.clear();
                for counted in [false, true] {
                    let (mut s_op, mut s_tr) = (vec![[0f32; 3]; f.vis_op.len()], vec![[0f32; 3]; f.vis_tr.len()]);
                    tex_spans(&spans, &samplers, bg_s, &mut self.alone, vram, texel_center, origin, 0.0, &mut s_op);
                    tex_spans(&tr_spans, &samplers, bg_s, &mut self.alone, vram, texel_center, origin, TR_SLACK, &mut s_tr);
                    if counted {
                        for (e, n) in f.vis_op.iter_mut().zip(&s_op).chain(f.vis_tr.iter_mut().zip(&s_tr)) {
                            e.tex_s = *n;
                        }
                    }
                }
            }
        }
        f
    }
}

impl<'a> Pixels<'a> {
    fn new(scene: Scene<'a>) -> Self {
        let mut scatter = Default::default();
        let bg_poly = scene.cfg.background(scene.vram);
        let bg_samp = Shape::of(&bg_poly, scene.vram, &mut scatter, scene.cfg).samp;
        Pixels {
            scene,
            rank: Vec::new(),
            vis_at: Vec::new(),
            crowd_of: std::array::from_fn(|m| crowding(m as u32)),
            px_of: Vec::new(),
            order: Vec::new(),
            of_entry: Vec::new(),
            index: Default::default(),
            shapes: Vec::new(),
            scatter,
            bg: bg_poly.verts[0].z as f64,
            bg_samp,
            entries_of: Vec::new(),
            prev_tex: Vec::new(),
            cur_tex: Vec::new(),
        }
    }

    /// The run's next tile.
    fn tile(&mut self, reg: &objlist::Region) -> Shaded {
        let Pixels { scene, rank, vis_at, crowd_of, px_of, order, of_entry, index, shapes, scatter, bg, bg_samp, entries_of, prev_tex, cur_tex } = self;
        let Scene { vram, cfg, write, h, two_vol, .. } = *scene;
        let (bg, bg_samp) = (*bg, &*bg_samp);
        let (mut spans, mut tr_spans): (Vec<TexSpan>, Vec<TexSpan>) = (Vec::new(), Vec::new());
        {
        std::mem::swap(prev_tex, cur_tex);
        cur_tex.clear();
        let mut t = Tile { isp: ISP_TILE, tsp: TSP_OPAQUE, mem: write, tr: 0, pt: 0 };
        let mut f = TileFeatures::default();
        let (bx, by) = (reg.tile_x as f64 * 32.0, reg.tile_y as f64 * 32.0);
        let (mut tris, mut entries) = (0u32, 0u32);
        for (k, l) in [objlist::LIST_OP_MOD, objlist::LIST_TR_MOD].into_iter().enumerate() {
            let Some(ol) = reg.lists[l] else { continue };
            let mut last = None;
            objlist::for_each(vram, ol, cfg.param_base, two_vol, |src, read| {
                f.mod_tris[k] += 1;
                if last != Some(src.addr) {
                    f.mod_entries[k] += 1;
                    last = Some(src.addr);
                }
                // The tile's rows the triangle's box reaches.
                let i = *index.entry(src).or_insert_with(|| {
                    shapes.push(Shape::of(&read(), vram, scatter, cfg));
                    shapes.len() as u32 - 1
                });
                let p = &shapes[i as usize];
                let ys = p.xy[..3].iter().map(|q| q.1 - by - h);
                let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
                let xs = p.xy[..3].iter().map(|q| q.0 - bx);
                let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
                if x1 > 0.0 && x0 < 32.0 {
                    let (r0, r1) = (y0.ceil().max(0.0), y1.floor().min(31.0));
                    if r1 >= r0 {
                        f.mod_rows += (r1 - r0 + 1.0) as u32;
                    }
                }
            });
        }
        let presort = cfg.presort || reg.presort;
        let mut zb = [bg; 1024];
        // Which triangle shows at each pixel (0 the background; one number a triangle, a
        // strip's apart: the console's tags are by triangle). Its entry is the pixel's
        // owner (`prim_entry`).
        let mut tri_owner = [[0u32; 32]; 32];
        let mut tri_no = 0u32;
        // Each primitive's entry (its owner number; the background's 0).
        let mut prim_entry: Vec<u16> = vec![0];
        // Each primitive's shape if it is textured (the background's and the rest
        // `u32::MAX`).
        let mut prim_shape: Vec<u32> = vec![u32::MAX];
        // Each opaque or punch-through entry's vertices (the background's 3), its
        // parameters' address and cache-bypass bit, and its first primitive's tag.
        let mut op_verts: Vec<u8> = vec![3];
        let mut op_key: Vec<(u32, bool, u32, bool, u8)> = vec![(BG_KEY, false, 0, bg_samp.is_some(), bg_samp.as_ref().map_or(0, |s| s.class << 1 | (s.filter != 0) as u8))];
        // The translucent primitives' visible spans in each row, and how many the ISP
        // has met.
        let mut tr_row_spans = [0u16; 32];
        let mut tr_seen = 0u32;
        // Each translucent primitive that shows: its entry's place in `vis_tr`, its rows.
        let mut tr_span_rows: Vec<(u32, u32)> = Vec::new();
        // Each opaque or punch-through entry's first shape (NO_TEX: punch-through's), its
        // owner number its place plus one.
        let mut op_shapes: Vec<u32> = Vec::new();
        let (mut pt_layers, mut pt_cover) = (0u32, 0.0f64);
        let mut layers = [0u8; 1024];
        let mut layers_vis = [0u8; 1024];
        for l in [LIST_OP, LIST_PT, LIST_TR] {
            let Some(ol) = reg.lists[l] else { continue };
            // The list's entries: a polygon's run of triangles (their shapes).
            entries_of.clear();
            objlist::for_each(vram, ol, cfg.param_base, two_vol, |src, read| {
                let i = *index.entry(src).or_insert_with(|| {
                    shapes.push(Shape::of(&read(), vram, scatter, cfg));
                    shapes.len() as u32 - 1
                });
                tris += 1;
                match entries_of.last_mut() {
                    Some(e) if e.0 == src.addr => e.1.push(i),
                    _ => {
                        entries += 1;
                        f.two_vol_entries += (src.form & 8 != 0 && two_vol) as u32;
                        entries_of.push((src.addr, vec![i]));
                    }
                }
            });
            for (addr, tri_shapes) in entries_of.iter() {
                let inside = tri_shapes.iter().any(|&i| reaches_inside(&shapes[i as usize], bx, by));
                if inside {
                    f.isp_entries += 1;
                } else {
                    f.isp_edges += 1;
                }
                if l == LIST_TR {
                    f.tr_entries += 1;
                    let (mut vis_prims, mut vis_mask) = (0u16, 0u16);
                    let (mut all, mut vis) = ([0u32; 32], [0u32; 32]);
                    let mut entry_runs = [0u16; 7];
                    let rows_from = tr_span_rows.len();
                    // (An entry's rows once: a strip or a quad is one polygon to the ISP;
                    // round 1's layers, two-triangle strips, cost 126.6 a layer.)
                    let mut rows = 0u32;
                    for (k, &si) in tri_shapes.iter().enumerate() {
                        let p = &shapes[si as usize];
                        let (ts, n) = shape_tris(p);
                        // (The primitive's visible pixels in each row: its spans.)
                        let mut span = [0u8; 32];
                        let mut span_rows = 0u32;
                        for tri in &ts[..n] {
                            let Some(tri) = Rows::of(*tri, bx, by, h) else { continue };
                            for (r, c0, c1) in tri.spans() {
                                rows |= 1 << r;
                                all[r] |= (u32::MAX >> (31 - (c1 - c0))) << c0;
                                // (A pixel on the edge two of the entry's triangles
                                // share is the first one's.)
                                let pass = depth_mask(p.depth, &zb[r * 32 + c0..=r * 32 + c1], c0, (tri.z.0, tri.z_row(r), tri.z.2)) << c0;
                                // (Presorted, one that writes its depth hides what
                                // comes behind it: `tr_presort`'s triangles.)
                                if presort && !p.no_z_write {
                                    let mut m = pass;
                                    while m != 0 {
                                        let c = m.trailing_zeros() as usize;
                                        zb[r * 32 + c] = tri.z.0 * c as f64 + tri.z_row(r) + tri.z.2;
                                        m &= m - 1;
                                    }
                                }
                                let new = pass & !vis[r];
                                vis[r] |= new;
                                span[r] += new.count_ones() as u8;
                                span_rows |= ((new != 0) as u32) << r;
                            }
                        }
                        if span_rows != 0 {
                            vis_prims += 1;
                            vis_mask |= 1 << k.min(15);
                        }
                        // The ISP's rows of it (its box's, as an opaque primitive's): each
                        // pass's, if it shows at all; beyond the ISP's own cache its
                        // fetch each pass too.
                        if inside {
                            let box_rows = if n > 0 { box_rows(p, bx, by, h) } else { 0 };
                            f.tr_prims += 1;
                            f.tr_prim_rows += box_rows;
                            if tr_seen >= ISP_CACHE {
                                f.tr_uncached += 1;
                                f.tr_uncached_rows += box_rows;
                            } else if span_rows != 0 {
                                f.tr_later_rows += box_rows;
                            }
                            tr_seen += 1;
                        }
                        tr_span_rows.push((0, span_rows));
                        let mut m = span_rows;
                        while m != 0 {
                            let r = m.trailing_zeros() as usize;
                            f.tr_runs[run_class(span[r] as u32)] += 1;
                            entry_runs[run_class(span[r] as u32)] += 1;
                            tr_row_spans[r] = tr_row_spans[r].saturating_add(1);
                            m &= m - 1;
                        }
                    }
                    f.isp_rows += rows.count_ones();
                    f.tr_tri_rows += rows.count_ones();
                    let mut px = 0u32;
                    for r in 0..32 {
                        let (mut a, mut v) = (all[r], vis[r]);
                        while a != 0 {
                            let c = a.trailing_zeros() as usize;
                            layers[r * 32 + c] = layers[r * 32 + c].saturating_add(1);
                            a &= a - 1;
                        }
                        px += v.count_ones();
                        while v != 0 {
                            let c = v.trailing_zeros() as usize;
                            layers_vis[r * 32 + c] = layers_vis[r * 32 + c].saturating_add(1);
                            v &= v - 1;
                        }
                    }
                    if px == 0 {
                        tr_span_rows.truncate(rows_from);
                        continue;
                    }
                    t.tr += 1;
                    for e in &mut tr_span_rows[rows_from..] {
                        e.0 = f.vis_tr.len() as u32;
                    }
                    f.vis_tr.push(VisEntry {
                        prims: vis_prims,
                        px: px.min(u16::MAX as u32) as u16,
                        verts: entry_verts(&shapes, tri_shapes),
                        key: *addr,
                        mask: vis_mask,
                        bypass: shapes[tri_shapes[0] as usize].bypass,
                        tex: shapes[tri_shapes[0] as usize].samp.is_some(),
                        runs: entry_runs,
                        crowd: 0.0,
                        class: shapes[tri_shapes[0] as usize].samp.as_ref().map_or(0, |s| s.class << 1 | (s.filter != 0) as u8),
                        ..Default::default()
                    });
                    if shapes[tri_shapes[0] as usize].samp.is_some() {
                        let ent = f.vis_tr.len() as u16 - 1;
                        for (r, &m) in vis.iter().enumerate() {
                            let mut m = m;
                            while m != 0 {
                                let c0 = m.trailing_zeros();
                                let len = (m >> c0).trailing_ones();
                                tr_spans.push(TexSpan { order: ent as u32, ent, shape: tri_shapes[0], row: r as u8, c0: c0 as u8, c1: (c0 + len - 1) as u8 });
                                m &= !(((1u64 << len) - 1) << c0) as u32;
                            }
                        }
                    }
                    f.tr_rows += vis.iter().filter(|&&m| m != 0).count() as u32;
                    f.tr_px += px as f64;
                    let p = &shapes[tri_shapes[0] as usize];
                    if let Some(s) = &p.samp {
                        f.tex_entries += 1;
                        f.tex_new += !prev_tex.contains(&s.tcw) as u32;
                        cur_tex.push(s.tcw);
                        let (x, y) = p.middle_in(reg.tile_x, reg.tile_y);
                        f.tex.push(s.uses(s.at(x, y), px as f64, true));
                    }
                    continue;
                }
                // Opaque or punch-through: into the depth buffer.
                op_shapes.push(if l == LIST_PT { NO_TEX } else { tri_shapes[0] });
                let me = op_shapes.len() as u16;
                // (A pixel is the entry's own where its tag is one of the entry's.)
                let first_tag = tri_no + 1;
                let mut covered = 0u32;
                let mut rows = 0u32;
                op_verts.push(entry_verts(&shapes, tri_shapes));
                let first = &shapes[tri_shapes[0] as usize];
                op_key.push((*addr, first.bypass, tri_no + 1, first.samp.is_some(), first.samp.as_ref().map_or(0, |s| s.class << 1 | (s.filter != 0) as u8)));
                if inside {
                    f.op_entries += 1;
                    f.op_prims += tri_shapes.len() as u32;
                    f.op_verts += entry_verts(&shapes, tri_shapes) as u32;
                } else {
                    f.op_edge_prims += tri_shapes.len() as u32;
                }
                for &si in tri_shapes {
                    let p = &shapes[si as usize];
                    let (ts, n) = shape_tris(p);
                    // (A primitive one tag: a triangle, or a quad array's quad whole.)
                    tri_no += 1;
                    prim_entry.push(me);
                    prim_shape.push(if l != LIST_PT && p.samp.is_some() { si } else { u32::MAX });
                    // The ISP's rows: the tile's that the primitive's box reaches, pixels
                    // of it there or not (pvr_timing's op_layers: a full-screen quad's
                    // two triangles cost every tile 32 rows each).
                    if n > 0 {
                        f.op_prim_rows += box_rows(p, bx, by, h);
                    }
                    for tri in &ts[..n] {
                        let Some(tri) = Rows::of(*tri, bx, by, h) else { continue };
                        for (r, c0, c1) in tri.spans() {
                            rows |= 1 << r;
                            covered += depth_run(p.depth, !p.no_z_write, &mut zb[r * 32 + c0..=r * 32 + c1], &mut tri_owner[r][c0..=c1], c0, (tri.z.0, tri.z_row(r), tri.z.2), tri_no, first_tag);
                        }
                    }
                }
                f.isp_rows += rows.count_ones();
                if l == LIST_PT {
                    pt_layers += 1;
                    pt_cover = pt_cover.max(covered.min(1024) as f64 / 1024.0);
                }
            }
        }
        // The opaque surfaces: which show, their runs, their texture samples (each 8x8
        // block of an entry's pixels sampled at their middle).
        let mut shows = vec![0u32; op_shapes.len() + 1];
        let mut blocks: Vec<[(u32, u32, u32); 16]> = vec![[(0, 0, 0); 16]; op_shapes.len() + 1];
        for (r, row) in tri_owner.iter().enumerate() {
            for (c, &tag) in row.iter().enumerate() {
                let o = prim_entry[tag as usize];
                shows[o as usize] += 1;
                let b = &mut blocks[o as usize][r / 8 * 4 + c / 8];
                *b = (b.0 + 1, b.1 + c as u32, b.2 + r as u32);
            }
        }
        // (`ACCUCAST_TAG_DUMP=file`: each tile's maps appended, for analysis: "x y", then a
        // row a line, each pixel "entry.triangle" as numbered here, 0 the background.)
        static TAG_DUMP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(path) = TAG_DUMP.get_or_init(|| std::env::var("ACCUCAST_TAG_DUMP").ok()) {
            use std::io::Write as _;
            let mut text = format!("{} {}\n", reg.tile_x, reg.tile_y);
            for r in 0..32 {
                let row: Vec<String> = (0..32).map(|c| format!("{}.{}", prim_entry[tri_owner[r][c] as usize], tri_owner[r][c])).collect();
                text += &row.join(" ");
                text.push('\n');
            }
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = file.write_all(text.as_bytes());
            }
        }
        // The primitives that show (the background one), each visible entry's pixels a
        // primitive, in the order the rows meet them, and the pixel pairs (aligned,
        // across) that show two.
        if tri_no == 0 {
            // (Only the background.)
            f.vis_op.push(VisEntry { prims: 1, px: 1024, verts: op_verts[0], key: BG_KEY, mask: 1, tex: bg_samp.is_some(), class: op_key[0].4, ..Default::default() });
            f.spans += 32;
            if bg_samp.is_some() {
                spans.extend((0..32).map(|r| TexSpan { order: 0, ent: 0, shape: u32::MAX, row: r, c0: 0, c1: 31 }));
            }
        } else {
            f.runs = run_counts(&tri_owner);
            // (Each primitive's pixels; each row's runs, the background's apart.)
            px_of.clear();
            px_of.resize(tri_no as usize + 1, 0);
            order.clear();
            of_entry.clear();
            of_entry.resize(op_shapes.len() + 1, Shown::default());
            for (r, row) in tri_owner.iter().enumerate() {
                // (The row's runs: where each starts and whose it is.)
                let mut starts = [(0u8, 0u32); 32];
                let (mut runs, mut bg_runs) = (0usize, 0u32);
                for (c, &o) in row.iter().enumerate() {
                    let n = &mut px_of[o as usize];
                    if *n == 0 {
                        order.push(o);
                    }
                    *n += 1;
                    if c == 0 || row[c - 1] != o {
                        starts[runs] = (c as u8, o);
                        runs += 1;
                        bg_runs += (o == 0) as u32;
                        f.mix2 += (c & 1) as u32;
                    }
                }
                f.spans += runs as u32;
                for k in 0..runs {
                    let (start, o) = starts[k];
                    if if o == 0 { bg_samp.is_some() } else { prim_shape[o as usize] != u32::MAX } {
                        let end = if k + 1 < runs { starts[k + 1].0 } else { 32 };
                        spans.push(TexSpan { order: o, ent: 0, shape: prim_shape[o as usize], row: r as u8, c0: start, c1: end - 1 });
                    }
                }
                if runs == 1 {
                    continue;
                }
                // The row's primitives (one a run but the background, and what covers
                // another's middle) crowd each of its spans.
                let crowd = crowd_of[(runs as u32 - bg_runs.saturating_sub(1)).min(32) as usize];
                for k in 0..runs {
                    let (start, o) = starts[k];
                    let end = if k + 1 < runs { starts[k + 1].0 } else { 32 };
                    let e = &mut of_entry[prim_entry[o as usize] as usize];
                    e.runs[run_class((end - start) as u32)] += 1;
                    e.crowd += crowd;
                }
            }
            for &o in order.iter() {
                let at = prim_entry[o as usize] as usize;
                let e = &mut of_entry[at];
                e.prims += 1;
                e.px += px_of[o as usize];
                e.mask |= 1 << (o - op_key[at].2).min(15);
            }
            // (The order the TSP shades in: the entries as they show, each one's
            // primitives as the rows meet them.)
            rank.clear();
            rank.resize(tri_no as usize + 1, 0);
            for (i, &o) in order.iter().enumerate() {
                rank[o as usize] = i as u32;
            }
            vis_at.clear();
            vis_at.resize(op_shapes.len() + 1, 0);
            for &o in order.iter() {
                let e = prim_entry[o as usize] as usize;
                let shown = std::mem::take(&mut of_entry[e]);
                if shown.prims > 0 {
                    vis_at[e] = f.vis_op.len() as u16;
                    f.vis_op.push(VisEntry {
                        prims: shown.prims as u16,
                        px: shown.px as u16,
                        verts: op_verts[e],
                        key: op_key[e].0,
                        mask: shown.mask,
                        bypass: op_key[e].1,
                        tex: op_key[e].3,
                        runs: shown.runs,
                        crowd: shown.crowd,
                        class: op_key[e].4,
                        ..Default::default()
                    });
                }
            }
            for sp in spans.iter_mut() {
                let o = sp.order as usize;
                sp.ent = vis_at[prim_entry[o] as usize];
                sp.order = (sp.ent as u32) << 16 | rank[o];
            }
            spans.sort_by_key(|sp| sp.order);
        }
        // The samplers of the runs of textured pixels, for the texture pass: each run's by
        // its place among them (a primitive's runs are together).
        let mut samplers: Vec<Sampler> = Vec::new();
        let mut last = (u32::MAX, u32::MAX);
        for sp in spans.iter_mut().chain(tr_spans.iter_mut()).filter(|sp| sp.shape != u32::MAX) {
            if sp.shape != last.0 {
                last = (sp.shape, NO_SAMPLER);
                if let Some(s) = &shapes[sp.shape as usize].samp {
                    // (Its planes set up here, once for the run's tiles.)
                    s.planes();
                    samplers.push(s.clone());
                    last.1 = samplers.len() as u32 - 1;
                }
            }
            sp.shape = last.1;
        }
        // The background, where it shows, is a surface too.
        f.vis_entries += (shows[0] >= VIS_PIXELS) as u32;
        if let (Some(s), true) = (&bg_samp, shows[0] > 0) {
            f.tex_entries += 1;
            f.tex_new += !prev_tex.contains(&s.tcw) as u32;
            cur_tex.push(s.tcw);
            for &(n, sc, sr) in blocks[0].iter().filter(|b| b.0 > 0) {
                let (x, y) = (bx + sc as f64 / n as f64 + h, by + sr as f64 / n as f64 + h);
                f.tex.push(s.uses(s.at(x, y), n as f64, false));
            }
        }
        for (k, &si) in op_shapes.iter().enumerate() {
            if shows[k + 1] == 0 || si == NO_TEX {
                continue;
            }
            f.vis_entries += (shows[k + 1] >= VIS_PIXELS) as u32;
            let Some(s) = &shapes[si as usize].samp else { continue };
            f.tex_entries += 1;
            f.tex_new += !prev_tex.contains(&s.tcw) as u32;
            cur_tex.push(s.tcw);
            for &(n, sc, sr) in blocks[k + 1].iter().filter(|b| b.0 > 0) {
                let (x, y) = (bx + sc as f64 / n as f64 + h, by + sr as f64 / n as f64 + h);
                f.tex.push(s.uses(s.at(x, y), n as f64, false));
            }
        }
        f.tr_layers = layers.iter().copied().max().unwrap_or(0) as u32;
        f.tr_layers_vis = layers_vis.iter().copied().max().unwrap_or(0) as u32;
        // A translucent span's row is as crowded as a layer of it (stripes a pixel wide
        // cost each layer of them the same, `hil/gen/trsort.recipe`).
        let deep = f.tr_layers_vis.max(1);
        let tr_crowd: [f32; 32] = std::array::from_fn(|r| crowd_of[((tr_row_spans[r] as u32).div_ceil(deep) + 1).min(32) as usize]);
        for &(e, rows) in &tr_span_rows {
            let mut m = rows;
            while m != 0 {
                f.vis_tr[e as usize].crowd += tr_crowd[m.trailing_zeros() as usize];
                m &= m - 1;
            }
            f.spans += rows.count_ones();
        }
        f.presort = presort;
        t.tsp += PT_LAYERS[pt_layers.min(3) as usize] * pt_cover;
        t.mem += PT_MEM[pt_layers.min(3) as usize] * pt_cover;
        t.pt = pt_layers;
        f.tile = t;
        f.extra_tris = tris - entries;
        Shaded { f, spans, tr_spans, samplers, origin: (bx + h, by + h) }
        }
    }
}

/// A run of textured pixels whose primitive has no sampler (none is made: only a
/// textured primitive's pixels are a run): its place in [`Shaded::samplers`], past them.
const NO_SAMPLER: u32 = u32::MAX - 1;

#[cfg(test)]
mod px_tests {
    use super::*;

    /// A small generator (xorshift64*), so that the cases are the same every run.
    struct Gen(u64);
    impl Gen {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        /// In [0, 1).
        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
        /// A coordinate of kind `kind` near a tile at 0: anywhere, a vertex's `f32`, on a
        /// grid of quarters (edges through pixels' centres and along their rows), far
        /// off, or one a console would never send.
        fn coord(&mut self, kind: u64) -> f64 {
            match kind {
                0 => self.unit() * 120.0 - 44.0,
                1 => (self.unit() * 120.0 - 44.0) as f32 as f64,
                2 => self.below(200) as f64 / 4.0 - 9.0,
                3 => self.below(40) as f64 - 4.0 + [0.0, 0.5][self.below(2) as usize],
                4 => (self.unit() - 0.5) * [1e-3, 1e3, 1e6, 1e18, 1e150, 1e300][self.below(6) as usize],
                _ => [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, f64::MAX, f64::MIN_POSITIVE, -0.0, 0.0, 16.5][self.below(8) as usize],
            }
        }
    }

    /// A 1/w's bits, one value for all that are not numbers (which of them an operation
    /// gives is the compiler's choice, and no depth compare tells them apart).
    fn bits(z: f64) -> u64 {
        if z.is_nan() { f64::NAN.to_bits() } else { z.to_bits() }
    }

    /// The row-at-a-time rasteriser gives every triangle the pixels and the 1/w, to the
    /// bit, that the one-row one does. `RASTER_CASES` sets how many (2 million).
    #[test]
    fn rows_are_the_one_row_rasterisers() {
        let cases: u64 = std::env::var("RASTER_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000_000);
        let mut g = Gen(0x9E37_79B9_7F4A_7C15);
        let (mut with_pixels, mut pixels) = (0u64, 0u64);
        for case in 0..cases {
            // (Mostly one kind a triangle; one in eight mixes them, one in 64 has an odd
            // coordinate.)
            let kind = g.below(5);
            let pick = |g: &mut Gen| match g.below(64) {
                0 => g.coord(5),
                1..=8 => {
                    let k = g.below(5);
                    g.coord(k)
                }
                _ => g.coord(kind),
            };
            let mut v = [(0.0, 0.0, 0.0); 3];
            for p in &mut v {
                *p = (pick(&mut g), pick(&mut g), if g.below(50) == 0 { g.coord(5) } else { g.unit() * 4.0 });
            }
            // (One in four a sliver along a row or a column, or two corners the same.)
            match g.below(16) {
                0 => v[1].1 = v[0].1,
                1 => v[2].0 = v[1].0,
                2 => v[2] = v[1],
                3 => v[1].1 = v[0].1 + 1e-9,
                _ => {}
            }
            let (bx, by) = ([0.0, 32.0, 608.0][g.below(3) as usize], [0.0, 64.0, 448.0][g.below(3) as usize]);
            for p in &mut v {
                (p.0, p.1) = (p.0 + bx, p.1 + by);
            }
            let h = [0.5, 0.0][(g.below(8) == 0) as usize];
            let (mut want, mut got) = (Vec::new(), Vec::new());
            raster_ref(v, bx, by, h, |r, c, z| want.push((r, c, bits(z))));
            raster(v, bx, by, h, |r, c, z| got.push((r, c, bits(z))));
            assert_eq!(got, want, "case {case}: {v:?} in the tile at ({bx}, {by}), centres {h} in");
            with_pixels += !want.is_empty() as u64;
            pixels += want.len() as u64;
        }
        // (The cases are of triangles that have pixels: not all empty.)
        assert!(with_pixels * 4 > cases && pixels > 20 * cases, "{with_pixels} of {cases} with pixels, {pixels} pixels");
    }

    /// A run of pixels through [`depth_run`] and [`depth_mask`] is each pixel through
    /// [`depth_passes`].
    #[test]
    fn a_run_is_its_pixels() {
        let mut g = Gen(0x0123_4567_89AB_CDEF);
        let value = |g: &mut Gen| match g.below(12) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => 0.0,
            _ => (g.below(6) as f64) / 4.0,
        };
        for _ in 0..200_000 {
            let (mode, write) = (g.below(8) as u32, g.below(4) != 0);
            let c0 = g.below(32) as usize;
            let len = 1 + g.below(32 - c0 as u64) as usize;
            let (za, zr, zd) = (value(&mut g) * 0.03125, value(&mut g), value(&mut g));
            let (tag, first) = (40 + g.below(4) as u32, 40);
            let zs: Vec<f64> = (0..len).map(|_| value(&mut g)).collect();
            let tags: Vec<u32> = (0..len).map(|_| 36 + g.below(8) as u32).collect();
            let (mut want_z, mut want_tags, mut want_taken, mut want_mask) = (zs.clone(), tags.clone(), 0u32, 0u32);
            for i in 0..len {
                let z = za * (c0 + i) as f64 + zr + zd;
                if depth_passes(mode, z, zs[i]) {
                    want_mask |= 1 << i;
                    if write {
                        want_z[i] = z;
                    }
                    want_taken += (tags[i] < first) as u32;
                    want_tags[i] = tag;
                }
            }
            let (mut got_z, mut got_tags) = (zs.clone(), tags.clone());
            let taken = depth_run(mode, write, &mut got_z, &mut got_tags, c0, (za, zr, zd), tag, first);
            let bits = |z: &[f64]| z.iter().map(|&z| bits(z)).collect::<Vec<_>>();
            assert_eq!((bits(&got_z), got_tags, taken), (bits(&want_z), want_tags, want_taken), "mode {mode}, write {write}");
            assert_eq!(depth_mask(mode, &zs, c0, (za, zr, zd)), want_mask, "mode {mode}");
        }
    }
}
