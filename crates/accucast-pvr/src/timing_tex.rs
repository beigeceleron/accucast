// The TSP's texture cache for the count (included in timing.rs): which of a tile's texel
// reads go to VRAM, in the order the TSP shades the tile.

/// Words each of the four chips' caches holds (`hil/gen/texcache.recipe`: a tile within
/// 64 costs nothing for its texels, one of 65 does).
const TEX_CACHE: usize = 64;

/// VRAM's 64-bit words (a texel's address past them is the word it mirrors).
const TEX_WORDS: usize = 1 << 20;

/// One SDRAM chip's part of the cache: the last [`TEX_CACHE`] words read from it, the
/// oldest replaced.
#[derive(Clone, Copy)]
struct Ring {
    words: [u32; TEX_CACHE],
    next: u8,
}

impl Ring {
    const EMPTY: Ring = Ring { words: [u32::MAX; TEX_CACHE], next: 0 };
}

/// The maps of which words the caches hold ([`TexCache::held`]) not in use: a megabyte
/// each, kept from count to count.
static TEX_HELD: std::sync::Mutex<Vec<Box<[u8]>>> = std::sync::Mutex::new(Vec::new());

/// A sample's reads of one kind: each a chip (the 16-bit lane of the 64-bit word) and a
/// word's address.
#[derive(Clone, Copy, Default)]
struct Taps {
    n: usize,
    t: [(u8, u32); 4],
}

impl Taps {
    #[inline]
    fn push(&mut self, addr: u32) {
        let e = (((addr >> 1) & 3) as u8, (addr >> 3) & (TEX_WORDS as u32 - 1));
        if !self.t[..self.n].contains(&e) {
            self.t[self.n] = e;
            self.n += 1;
        }
    }
}

/// The TSP's texture cache (`hil/gen/texcache.recipe`, `texcache2.recipe`;
/// `examples/texcache` is this against the console's tiles). VRAM is four SDRAM chips, 16
/// bits of a 64-bit word each, and the TSP keeps the last 64 words read from each, from
/// tile to tile. A sample whose texels are all there costs nothing more. One that is not
/// reads in rounds, every chip at most one word a round: a point sample's word from all
/// four; a bilinear sample's texels each from its own chip (a twiddled 16-bit texture's
/// four are always on four), a chip whose texel was there reading along with the chip
/// two lanes on (its neighbour in u). A VQ texel's codebook entry is read after its
/// index, through a cache of its own and with a row of its own open (index and
/// codebook reads in turn cost no row changes: `texcache.recipe` on a VQ texture). A
/// round costs [`Costs::tex_round`], and [`Costs::tex_row`] more when a chip's SDRAM row
/// (256 words) changes, unless another chip's changed the round before (the two
/// overlap). (`held` answers whether a word is there without a search.)
pub(crate) struct TexCache {
    /// The texels' rings (0) and the codebook entries' (1), a chip each.
    rings: [[Ring; 4]; 2],
    /// Which of them hold each word: bit `kind * 4 + chip`.
    held: Box<[u8]>,
    row: [[u32; 4]; 2],
    /// The chips whose row changed in the round before.
    changed: u8,
}

impl Default for TexCache {
    fn default() -> Self {
        let held = TEX_HELD.lock().unwrap().pop().unwrap_or_else(|| vec![0u8; TEX_WORDS].into_boxed_slice());
        TexCache { rings: [[Ring::EMPTY; 4]; 2], held, row: [[u32::MAX; 4]; 2], changed: 0 }
    }
}

impl Drop for TexCache {
    fn drop(&mut self) {
        self.clear();
        TEX_HELD.lock().unwrap().push(std::mem::take(&mut self.held));
    }
}

impl TexCache {
    /// Nothing held, as at a render's start.
    fn clear(&mut self) {
        for w in self.rings.iter().flatten().flat_map(|r| r.words).filter(|&w| w != u32::MAX) {
            self.held[w as usize] = 0;
        }
        (self.rings, self.row, self.changed) = ([[Ring::EMPTY; 4]; 2], [[u32::MAX; 4]; 2], 0);
    }

    /// Whether chip `c` holds word `w` (`code`: among the codebook entries).
    #[inline(always)]
    fn has(&self, code: bool, c: usize, w: u32) -> bool {
        self.held[w as usize] & (1 << (code as usize * 4 + c)) != 0
    }

    /// Whether the cache holds what is at address `a` (a texel's, or a codebook entry's).
    #[inline(always)]
    fn has_at(&self, code: bool, a: u32) -> bool {
        self.has(code, ((a >> 1) & 3) as usize, (a >> 3) & (TEX_WORDS as u32 - 1))
    }

    /// Chip `c` reads word `w`: its oldest gives way.
    #[inline]
    fn put(&mut self, code: bool, c: usize, w: u32) {
        if !self.has(code, c, w) {
            let bit = 1u8 << (code as usize * 4 + c);
            let r = &mut self.rings[code as usize][c];
            let old = std::mem::replace(&mut r.words[r.next as usize], w);
            r.next = (r.next + 1) % TEX_CACHE as u8;
            if old != u32::MAX {
                self.held[old as usize] &= !bit;
            }
            self.held[w as usize] |= bit;
        }
    }

    /// A sample's reads of one kind (`code`: a VQ texel's codebook entries); `counts`:
    /// rounds, row changes, and the words it needs of one chip past the first (a chip
    /// gives one a clock, cached or not: a non-twiddled texture's bilinear samples, two
    /// rows on the same chips, cost a clock more each however magnified, pvr_timing's
    /// lin_b_16). Whether any were read.
    #[inline]
    fn fetch(&mut self, taps: &Taps, code: bool, counts: &mut [u32; 3]) -> bool {
        let mut missing = [(0u8, 0u32); 4];
        let mut n = 0;
        let mut has = 0u8;
        let mut of_chip = [0u8; 4];
        for &(c, w) in &taps.t[..taps.n] {
            of_chip[c as usize] += 1;
            has |= 1 << c;
            if !self.has(code, c as usize, w) {
                missing[n] = (c, w);
                n += 1;
            }
        }
        counts[2] += (of_chip.into_iter().max().unwrap_or(1).max(1) - 1) as u32;
        if n == 0 {
            return false;
        }
        while n > 0 {
            let mut need = [u32::MAX; 4];
            let mut left = 0;
            for i in 0..n {
                let (c, w) = missing[i];
                if need[c as usize] == u32::MAX {
                    need[c as usize] = w;
                } else {
                    missing[left] = (c, w);
                    left += 1;
                }
            }
            n = left;
            let any = need.iter().copied().find(|&w| w != u32::MAX).unwrap_or(u32::MAX);
            let mut changed = 0u8;
            for c in 0..4 {
                let w = if need[c] != u32::MAX {
                    need[c]
                } else if need[c ^ 2] != u32::MAX || has & (1 << c) != 0 {
                    need[c ^ 2]
                } else {
                    any
                };
                if w == u32::MAX {
                    continue;
                }
                self.put(code, c, w);
                if self.row[code as usize][c] != w >> 8 {
                    self.row[code as usize][c] = w >> 8;
                    changed |= 1 << c;
                }
            }
            counts[0] += 1;
            let with_last = self.changed != 0 && self.changed & changed == 0;
            if changed != 0 && !with_last {
                counts[1] += 1;
            }
            self.changed = if with_last { self.changed | changed } else { changed };
        }
        true
    }
}

/// A texture's coordinate `c` at a level `size` across, wrapped, clamped or flipped (the
/// shader's `tex_address`).
#[inline]
fn tex_wrap(c: i64, size: u32, clamp: bool, flip: bool) -> u32 {
    let s = size as i64;
    if clamp {
        return c.clamp(0, s - 1) as u32;
    }
    // (A power of two.)
    let m = c & (s - 1);
    if flip && (c >> size.trailing_zeros()) & 1 == 1 { (s - 1 - m) as u32 } else { m as u32 }
}

/// A coordinate's bits on the even bits (a twiddled address's half).
static SPREAD: [u32; 1024] = {
    let mut t = [0u32; 1024];
    let mut i = 0;
    while i < 1024 {
        let mut b = 0;
        while b < 10 {
            t[i] |= ((i as u32 >> b) & 1) << (2 * b);
            b += 1;
        }
        i += 1;
    }
    t
};

/// A texture's level as a span's samples read it: its size, where its texels are (the
/// shader's `texel`) and how coordinates outside it fold.
struct Level {
    lw: u32,
    lh: u32,
    /// The twiddled square's side (its log2) and which way the blocks of a rectangle go.
    side: u32,
    wide: bool,
    twiddled: bool,
    /// 0: 16 bits a texel, 1: 8, 2: 4, 3: VQ.
    kind: u8,
    /// The level's first texel (VQ: its first index byte) from the texture's address.
    base: u32,
    addr: u32,
    clamp: [bool; 2],
    flip: [bool; 2],
    filtered: bool,
    /// What the texel-centre half is at this level, each way.
    half: [f64; 2],
}

impl Level {
    fn of(s: &Sampler, drop: u32, texel_center: bool) -> Level {
        let t = &s.tex;
        let (lw, lh) = ((t.w >> drop).max(1), (t.h >> drop).max(1));
        // (The level's log2 size where there are mipmaps.)
        let level = s.mips.then(|| s.maxl - drop.min(s.maxl));
        let (iw, ih) = if t.vq { ((lw / 2).max(1), (lh / 2).max(1)) } else { (lw, lh) };
        let base = if t.vq {
            2048 + match level {
                Some(0) | None => 0,
                Some(l) => 1 + ((1u32 << (2 * (l - 1))) - 1) / 3,
            }
        } else {
            level.map_or(0, |l| 3 + ((1u32 << (2 * l)) - 1) / 3)
        };
        let h = if texel_center && s.filter != 0 { 0.5 } else { 0.0 };
        Level {
            lw,
            lh,
            side: iw.min(ih).trailing_zeros(),
            wide: iw > ih,
            twiddled: t.twiddled,
            kind: if t.vq { 3 } else { match t.fmt { 5 => 2, 6 => 1, _ => 0 } },
            base,
            addr: t.addr,
            clamp: [s.tsp & (1 << 16) != 0, s.tsp & (1 << 15) != 0],
            flip: [s.tsp & (1 << 18) != 0, s.tsp & (1 << 17) != 0],
            filtered: s.filter != 0,
            half: [h * lw as f64 / t.w as f64, h * lh as f64 / t.h as f64],
        }
    }

    /// A texel's place in the level when twiddled (the shader's `twiddle`).
    #[inline(always)]
    fn place(&self, x: u32, y: u32) -> u32 {
        let m = (1u32 << self.side) - 1;
        let blk = if self.wide { x >> self.side } else { y >> self.side };
        (blk << (2 * self.side)) + (SPREAD[(y & m) as usize & 1023] | SPREAD[(x & m) as usize & 1023] << 1)
    }

    /// Where texel (`x`, `y`) is read: its data's address, and for VQ its index's and
    /// then its codebook entry's (else `u32::MAX`).
    #[inline(always)]
    fn texel_at(&self, x: u32, y: u32, vram: &[u8]) -> (u32, u32) {
        if self.kind == 3 {
            let (at, sub) = if self.twiddled {
                (self.place(x / 2, y / 2), if self.lw == 1 { 0 } else { (x & 1) << 1 | (y & 1) })
            } else {
                let lin = y * self.lw + x;
                (lin >> 2, lin & 3)
            };
            let ia = self.addr + self.base + at;
            let code = vram[(ia as usize) & (vram.len() - 1)] as u32;
            return (ia, self.addr + (code * 4 + sub) * 2);
        }
        let tt = self.base + if self.twiddled { self.place(x, y) } else { y * self.lw + x };
        (
            match self.kind {
                2 => self.addr + tt / 2,
                1 => self.addr + tt,
                _ => self.addr + tt * 2,
            },
            u32::MAX,
        )
    }

    /// The texel a sample reads (its four's first when filtering) where the level's
    /// coordinates are `fu`, `fv` (the shader's `coords_fx`); none where they are not
    /// finite.
    #[inline(always)]
    fn sample_at(&self, fu: f64, fv: f64) -> Option<(i64, i64)> {
        if !fu.is_finite() || !fv.is_finite() {
            return None;
        }
        Some(((fu - self.half[0]).floor() as i64, (fv - self.half[1]).floor() as i64))
    }

    /// Where the sample at texel (`cu`, `cv`) reads: the texel, or the four from it when
    /// filtering ((0,0), (1,0), (0,1), (1,1)). `prev`: the sample before's, if it was one
    /// texel to the left (its right texels are this one's left).
    #[inline(always)]
    fn sample_texels(&self, cu: i64, cv: i64, vram: &[u8], prev: Option<&[(u32, u32); 4]>) -> [(u32, u32); 4] {
        let none = (u32::MAX, u32::MAX);
        let y0 = tex_wrap(cv, self.lh, self.clamp[1], self.flip[1]);
        if !self.filtered {
            let x0 = tex_wrap(cu, self.lw, self.clamp[0], self.flip[0]);
            return [self.texel_at(x0, y0, vram), none, none, none];
        }
        let x1 = tex_wrap(cu + 1, self.lw, self.clamp[0], self.flip[0]);
        let y1 = tex_wrap(cv + 1, self.lh, self.clamp[1], self.flip[1]);
        let (t00, t01) = match prev {
            Some(p) => (p[1], p[3]),
            None => {
                let x0 = tex_wrap(cu, self.lw, self.clamp[0], self.flip[0]);
                (self.texel_at(x0, y0, vram), self.texel_at(x0, y1, vram))
            }
        };
        [t00, self.texel_at(x1, y0, vram), t01, self.texel_at(x1, y1, vram)]
    }
}

/// What a round of reads, an SDRAM row change and a chip's second word stall a pixel
/// for, in cycles, as the lab's sheets have them (`hil/gen/README.md`): for how much of
/// a translucent pixel's reads its second clock hides ([`TR_SLACK`]).
const TEX_NOMINAL: [f32; 3] = [2.2, 17.0, 2.0];

/// A translucent pixel takes two clocks where an opaque one takes one, and its texel
/// reads stall it only past the second (`hil/gen/texcache_tr.recipe`: a tile whose
/// every pixel misses costs 2.0 cycles a pixel less of its reads than the same tile
/// opaque, a 1:1 bilinear one a fifth).
pub(crate) const TR_SLACK: f32 = 2.0;

/// How much of that time pixels that read nothing leave for later ones' reads (the
/// same sheet: 16 to 24 fit it alike).
const TR_SLACK_KEPT: f32 = 20.0;

/// The part of a row change each pixel that reads nothing saves the next read's: the
/// TSP knows its texels' addresses some pixels ahead and opens the row while it waits
/// (`texcache.recipe`, `texcache2.recipe`: a run of misses after a run of hits costs
/// most of a row change less than the same run after misses; 0.03 to 0.12 fit alike).
const ROW_AHEAD: f32 = 0.1;

/// A run of one primitive's pixels in a tile's row, to shade: its place in the TSP's
/// order (the visible entry, then the primitive), its shape (`u32::MAX`: the
/// background; for the texture pass its sampler's place in [`Shaded::samplers`]), row
/// and columns.
#[derive(Clone, Copy)]
struct TexSpan {
    order: u32,
    ent: u16,
    shape: u32,
    row: u8,
    c0: u8,
    c1: u8,
}

/// The spans' texel reads through `cache`, in order: each visible entry's rounds and
/// row changes added to `counts` (by `TexSpan::ent`).
fn tex_spans(spans: &[TexSpan], samplers: &[Sampler], bg: Option<&Sampler>, cache: &mut TexCache, vram: &[u8], texel_center: bool, origin: (f64, f64), slack: f32, counts: &mut [[f32; 3]]) {
    // (The time the pixels so far have left a read to hide in.)
    let mut credit = 0.0f32;
    // (The part of a row change the pixels since the last read have let open ahead.)
    let mut ahead = 0.0f32;
    for sp in spans {
        let Some(s) = (if sp.shape == u32::MAX { bg } else { samplers.get(sp.shape as usize) }) else { continue };
        let Planes { hz, hu, hv, .. } = s.planes();
        let y = origin.1 + sp.row as f64;
        let x0 = origin.0 + sp.c0 as f64;
        // (The level read: the span's middle's; trilinear the one below it as well.)
        let drop = if s.mips { s.at(origin.0 + (sp.c0 as f64 + sp.c1 as f64) / 2.0, y).2 } else { 0 };
        let below = (s.mips && s.filter >= 2 && drop < s.maxl).then_some(drop + 1);
        for drop in std::iter::once(drop).chain(below) {
        let lv = Level::of(s, drop, texel_center);
        let (mut z, mut u, mut v) = (hz.eval(x0, y), hu.eval(x0, y) * lv.lw as f64, hv.eval(x0, y) * lv.lh as f64);
        let (du, dv) = (hu.a * lv.lw as f64, hv.a * lv.lh as f64);
        let n = &mut counts[sp.ent as usize];
        // Each pixel's texel (its four's first when filtering; none where the
        // coordinates are not finite), then the reads.
        let npx = (sp.c1 - sp.c0) as usize + 1;
        let (mut cus, mut cvs) = ([i64::MIN; 32], [0i64; 32]);
        for (cu, cv) in cus.iter_mut().zip(cvs.iter_mut()).take(npx) {
            let inv = 1.0 / z;
            if let Some(at) = lv.sample_at(u * inv, v * inv) {
                (*cu, *cv) = at;
            }
            z += hz.a;
            u += du;
            v += dv;
        }
        // (The sample before's texel, where it read, and what it needed of one chip past
        // the first: the same texel again reads nothing.)
        let (mut last, mut last_port) = ((i64::MIN, 0i64), 0);
        let mut texels = [(u32::MAX, u32::MAX); 4];
        for (&cu, &cv) in cus.iter().zip(&cvs).take(npx) {
            let mut d = [0u32; 3];
            credit = (credit + slack).min(TR_SLACK_KEPT);
            if cu == i64::MIN {
            } else if (cu, cv) == last {
                d[2] = last_port;
                cache.changed = 0;
            } else {
                let next = last.0 != i64::MIN && last.0 + 1 == cu && last.1 == cv;
                texels = lv.sample_texels(cu, cv, vram, next.then_some(&texels));
                // (A twiddled texture's texels are each on a chip of its own, or in one
                // word: with all of them held there is nothing to count.)
                if lv.twiddled && texels.iter().all(|&(a, b)| (a == u32::MAX || cache.has_at(false, a)) && (b == u32::MAX || cache.has_at(true, b))) {
                    cache.changed = 0;
                    (last, last_port) = ((cu, cv), 0);
                    ahead = (ahead + ROW_AHEAD).min(1.0);
                    continue;
                }
                let (mut first, mut second) = (Taps::default(), Taps::default());
                for &(a, b) in &texels {
                    if a != u32::MAX {
                        first.push(a);
                    }
                    if b != u32::MAX {
                        second.push(b);
                    }
                }
                let a = cache.fetch(&first, false, &mut d);
                let b = second.n > 0 && cache.fetch(&second, true, &mut d);
                if !a && !b {
                    cache.changed = 0;
                }
                (last, last_port) = ((cu, cv), d[2]);
            }
            if d != [0; 3] {
                let mut f = [d[0] as f32, d[1] as f32, d[2] as f32];
                if d[1] > 0 {
                    f[1] -= ahead;
                }
                if slack > 0.0 {
                    let m = TEX_NOMINAL[0] * f[0] + TEX_NOMINAL[1] * f[1] + TEX_NOMINAL[2] * f[2];
                    let hidden = m.min(credit);
                    credit -= hidden;
                    let keep = 1.0 - hidden / m.max(1e-6);
                    f = f.map(|x| x * keep);
                }
                for i in 0..3 {
                    n[i] += f[i];
                }
            }
            ahead = if d[0] > 0 { 0.0 } else { (ahead + ROW_AHEAD).min(1.0) };
        }
        }
    }
}
