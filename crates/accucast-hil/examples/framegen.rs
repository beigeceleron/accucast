//! Synthetic renders shaped like games' (`examples/anatomy` measures them), for timing on
//! the console tile by tile (`hil/tests/frame_replay` with TILES):
//!   framegen <template dir/frame_N> <recipe> <out dir/frame_N>
//! The template (a captured render) gives the registers, the textures (left in VRAM) and the
//! polygons' header words (render modes and textures, copied from its polygons of the
//! kind asked for); its geometry, object lists and region array are replaced. Every tile
//! gets its own population, listed in that tile's lists only (a polygon reaching past the
//! tile is cut there), so each tile is an experiment of its own: one replay times 300.
//!
//! A recipe has a line a layer, drawn in order in every tile:
//!   op|tr|pt  count=N size=PX [shape=tri|quad|strip:K] [tex=none|CLASS/FILTER] [tpp=LOG2]
//!             [z=random|front|back|FLAT] [textures=N]
//!   mod list=op|tr volumes=N size=PX
//! CLASS: tw16 lin16 pal8 pal4 vq; FILTER: point bil tri. `tpp`: texels a pixel's log2 at
//! the top level (the level the TSP reads follows). `size`: a polygon's side in pixels
//! (a triangle half the square). `z`: 1/w, random in [0.1, 1], increasing (front: each in
//! front of the last), decreasing, or fixed. `textures`: how many of the template's
//! matching textures to use (default all, in turn); `uv=fixed` maps every polygon from
//! its texture's corner (the same texels each time; default: a random place). A modifier volume is a closed box,
//! twelve triangles, `size` across.
//! `shape=grid` is a regular grid instead of `count` polygons at random places: cells
//! `gw` x `gh` pixels from the tile's corner (`gxf`, `gyf`: less that fraction of a
//! cell), `cols` x `rows` of them (default, and at most, the tile filled), the whole grid
//! `reps` times over; `cw`, `ch` draw each cell that size at the top left of its place,
//! `xo`, `yo` move the grid that many pixels, `order=rev|shuffle` sends the cells last
//! to first or in a random order; `cell=strip|quad|tri` (a two-triangle strip, a quad
//! array's quad, the cell's upper right half); `depth=0..7` and `gouraud=0|1` set the depth mode and
//! shading, `bypass=0|1` the ISP word's cache-bypass bit, `texture`, `offset`, `uv16`
//! (the ISP word's bits) and `filter`, `shade`, `fog`, `alpha`, `texalpha`, `clampuv`,
//! `flipuv`, `ss`, `mipd` (the TSP word's fields) those; `du`, `dv` texels a pixel each
//! way (in place of `tpp`), `u0`, `v0` the texel at a cell's corner, `ustep`, `vstep`
//! more each cell on, over again every `uvk` cells; `tex=any` any textured header of
//! the template's; `col=vary` gives each polygon its own colour (default white). Its polygons
//! all have the layer's first header, never culled; `z` as
//! above (front and back over the layer's polygons in order, between `z0` and `z1`:
//! default 0.1 and 0.9) or a fixed value.
//! `tiles=a..b` puts a layer in tiles a to b-1 only (several sweeps in one render).
//! A value varies over the tiles (in region order, tile i): `a..b` linear from the first
//! tile to the last; `a,b,c` in turn (i mod 3); `a,b,c@k` in turn every k tiles (i/k mod
//! 3), to cross two lists of values. `#` starts a comment. The tile's parameters are
//! written to `<out>.tiles` (x, y, then each layer's values), for tilecmp's analysis.
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use accucast_pvr::objlist::{self, LIST_OP, LIST_OP_MOD, LIST_PT, LIST_TR, LIST_TR_MOD};
use accucast_pvr::param::{IspWord, TspWord, vertex_words};
use accucast_pvr::tsp::Texture;
use std::collections::HashMap;
use std::fmt::Write as _;

/// A value over the tiles.
#[derive(Clone, Debug)]
enum Val {
    Lin(f64, f64),
    Cycle(Vec<f64>, usize),
}

impl Val {
    fn parse(s: &str) -> anyhow::Result<Val> {
        if let Some((a, b)) = s.split_once("..") {
            return Ok(Val::Lin(a.parse()?, b.parse()?));
        }
        let (list, k) = match s.split_once('@') {
            Some((l, k)) => (l, k.parse()?),
            None => (s, 1),
        };
        Ok(Val::Cycle(list.split(',').map(|x| x.parse()).collect::<Result<_, _>>()?, k))
    }

    fn at(&self, i: usize, n: usize) -> f64 {
        match self {
            Val::Lin(a, b) => a + (b - a) * i as f64 / (n.max(2) - 1) as f64,
            Val::Cycle(v, k) => v[(i / k) % v.len()],
        }
    }
}

#[derive(Clone, Debug)]
struct Layer {
    kind: String,
    vals: Vec<(String, Val)>,
    words: HashMap<String, String>,
}

impl Layer {
    fn num(&self, key: &str, i: usize, n: usize, default: f64) -> f64 {
        self.vals.iter().find(|(k, _)| k == key).map_or(default, |(_, v)| v.at(i, n))
    }
}

/// VRAM in use, a flag a word on the 32-bit path.
struct Used(Vec<bool>);

impl Used {
    fn mark32(&mut self, at: u32, bytes: u32) {
        for w in at / 4..(at + bytes).div_ceil(4) {
            if let Some(f) = self.0.get_mut(w as usize) {
                *f = true;
            }
        }
    }

    /// Bytes from `at` on the 64-bit path (textures): the words they are on the 32-bit
    /// path.
    fn mark64(&mut self, at: u32, bytes: u32) {
        for o in (at & !3..at + bytes).step_by(4) {
            let w = accucast_core::vram::unmap32(o & 0x7F_FFFF) / 4;
            self.0[w as usize] = true;
        }
    }

    /// The first run of `n` free words at or after `*from` (and below `end`), taken.
    fn alloc(&mut self, from: &mut u32, n: u32, end: u32) -> anyhow::Result<u32> {
        let mut w = *from / 4;
        'search: loop {
            anyhow::ensure!((w + n) * 4 <= end.min(0x80_0000), "no free run of {n} words past {:#x}: fewer or smaller polygons", *from);
            for k in 0..n {
                if self.0[(w + k) as usize] {
                    w += k + 1;
                    continue 'search;
                }
            }
            for k in 0..n {
                self.0[(w + k) as usize] = true;
            }
            *from = (w + n) * 4;
            return Ok(w * 4);
        }
    }
}

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A template polygon's header: ISP/TSP, TSP, TCW words, and its texture's size.
#[derive(Clone, Copy, Debug)]
struct Header {
    words: [u32; 3],
    tw: u32,
    th: u32,
}

fn class_of(t: &Texture) -> &'static str {
    if t.vq {
        "vq"
    } else {
        match t.fmt {
            5 => "pal4",
            6 => "pal8",
            _ if !t.twiddled => "lin16",
            _ => "tw16",
        }
    }
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 4, "usage: framegen <template dir/frame_N> <recipe> <out dir/frame_N> [param=ADDR] [lists=ADDR]");
    // Where the parameters and the object lists go, if not where the template's are
    // (PARAM_BASE moved there, the background plane's parameters with it): which of the
    // two VRAM chips each is on changes what a render costs.
    let place = |key: &str| -> anyhow::Result<Option<u32>> {
        a[4..].iter().find_map(|x| x.strip_prefix(key)).map(|v| Ok(u32::from_str_radix(v.trim_start_matches("0x"), 16)?)).transpose()
    };
    let (param_at, lists_at) = (place("param=")?, place("lists=")?);
    let mut vram = Vram::from_dump64(&std::fs::read(format!("{}.vram", a[1]))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
    let mut regs = std::fs::read(format!("{}.regs", a[1]))?;
    let cfg = accucast_pvr::Config::from_regs(RegDump(&regs));
    let pbase = param_at.unwrap_or(cfg.param_base);
    let two_vol = cfg.cheap_shadow.is_none();

    // The recipe.
    let mut layers = Vec::new();
    for line in std::fs::read_to_string(&a[2])?.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let kind = it.next().unwrap().to_string();
        anyhow::ensure!(["op", "tr", "pt", "mod"].contains(&kind.as_str()), "unknown layer {kind}");
        let (mut vals, mut words) = (Vec::new(), HashMap::new());
        for kv in it {
            let (k, v) = kv.split_once('=').ok_or_else(|| anyhow::anyhow!("{kv}: key=value"))?;
            match Val::parse(v) {
                Ok(x) if !["tex", "shape", "z", "list", "tiles", "uv", "cell", "col"].contains(&k) => vals.push((k.to_string(), x)),
                _ => {
                    words.insert(k.to_string(), v.to_string());
                }
            }
        }
        layers.push(Layer { kind, vals, words });
    }

    // The template: its regions, polygon headers by list and texture, the space its
    // parameters and object lists took.
    let regions = objlist::regions(&vram, cfg.region_base, cfg.region_type2);
    let mut heads: [Vec<Header>; 5] = Default::default();
    let mut seen = std::collections::HashSet::new();
    let (mut pmax, mut olmin, mut olmax) = (cfg.param_base, u32::MAX, 0u32);
    for reg in &regions {
        for l in 0..5 {
            let Some(ol) = reg.lists[l] else { continue };
            olmin = olmin.min(ol);
            // The list's extent: its words up to the end mark (links followed).
            let mut p = ol;
            for _ in 0..1 << 16 {
                let w = vram.read32_32(p);
                olmax = olmax.max(p + 4);
                if w >> 29 == 7 {
                    if w & (1 << 28) != 0 {
                        break;
                    }
                    p = w & 0x00FF_FFFC;
                    olmin = olmin.min(p);
                } else {
                    p += 4;
                }
            }
            objlist::for_each(&vram, ol, cfg.param_base, two_vol, |src, read| {
                pmax = pmax.max(src.addr + 64);
                if seen.insert(src.addr) {
                    let p = read();
                    let t = Texture::new(p.tcw, p.tsp);
                    heads[l].push(Header { words: [p.isp.0, p.tsp.0, p.tcw], tw: t.w, th: t.h });
                }
            });
        }
    }
    let region_words = if cfg.region_type2 { 6 } else { 5 };
    let tiles: Vec<_> = regions.iter().enumerate().filter(|(_, r)| r.flush || r.lists.iter().any(|l| l.is_some())).map(|(i, _)| i).collect();
    let n = tiles.len();
    eprintln!(
        "template: {} regions ({n} tiles), parameters {:#x}..{pmax:#x}, object lists {olmin:#x}..{olmax:#x}, region array {:#x}",
        regions.len(),
        cfg.param_base,
        cfg.region_base
    );

    // Parameters from PARAM_BASE; object lists where the template's were.
    // What of VRAM the render reads or writes besides what is replaced: every texture of
    // the template's polygons (mip levels, VQ codebooks, a margin), the framebuffers
    // (written and displayed) and the region array. Parameters and object lists go only in
    // the rest (a word a flag, on the 32-bit path).
    let mut used = Used(vec![false; 0x80_0000 / 4]);
    for h in heads.iter().flatten() {
        let isp = IspWord(h.words[0]);
        if !isp.texture() {
            continue;
        }
        let t = Texture::new(h.words[2], TspWord(h.words[1]));
        let texels = (t.w * t.h) as f64 * if t.mipmap { 4.0 / 3.0 } else { 1.0 };
        let bytes = if t.vq {
            2048.0 + texels / 4.0
        } else {
            texels * match t.fmt {
                5 => 0.5,
                6 => 1.0,
                _ => 2.0,
            }
        };
        used.mark64(t.addr, bytes as u32 + 64);
    }
    let rg = RegDump(&regs);
    let (fw, fh) = (((rg.get(accucast_core::pvr_regs::FB_X_CLIP) >> 16) & 0x7FF) + 1, ((rg.get(accucast_core::pvr_regs::FB_Y_CLIP) >> 16) & 0x3FF) + 1);
    for r in [accucast_core::pvr_regs::FB_W_SOF1, accucast_core::pvr_regs::FB_W_SOF2, accucast_core::pvr_regs::FB_R_SOF1, accucast_core::pvr_regs::FB_R_SOF2] {
        used.mark32(rg.get(r) & 0x7F_FFFC, fw.max(640) * fh.max(480) * 4);
    }
    used.mark32(cfg.region_base, (regions.len() * region_words * 4) as u32);
    // The background plane's parameters are the template's: kept (they sit apart from
    // the polygons', before KOS's region array).
    used.mark32(cfg.param_base + ((cfg.bg_tag >> 3) & 0x1F_FFFF) * 4, 128);
    // (And at the same offset from a new base.)
    if pbase != cfg.param_base {
        let off = ((cfg.bg_tag >> 3) & 0x1F_FFFF) * 4;
        for k in 0..32 {
            let w = vram.read32_32((cfg.param_base + off + 4 * k) & 0x7F_FFFC);
            vram.write32_32((pbase + off + 4 * k) & 0x7F_FFFC, w);
        }
        used.mark32(pbase + off, 128);
        regs[0x20..0x24].copy_from_slice(&pbase.to_le_bytes());
    }
    let mut param = pbase;
    eprintln!("free: {} KB from PARAM_BASE", used.0[(pbase / 4) as usize..].iter().filter(|u| !**u).count() * 4 / 1024);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut table = String::new();
    // Each tile's lists: (list, entry word) in order.
    let mut new_lists: Vec<[Vec<u32>; 5]> = vec![Default::default(); n];
    // Parameters: the next free run from PARAM_BASE (within the 21-bit word offset).
    let mut write = |vram: &mut Vram, at: &mut u32, words: &[u32]| -> anyhow::Result<u32> {
        let start = used.alloc(at, words.len() as u32, pbase + 0x7F_FFFC)?;
        for (i, &w) in words.iter().enumerate() {
            vram.write32_32(start + 4 * i as u32, w);
        }
        Ok(start)
    };
    for (ti, &ri) in tiles.iter().enumerate() {
        let reg = regions[ri];
        let (bx, by) = (reg.tile_x as f64 * 32.0, reg.tile_y as f64 * 32.0);
        write!(table, "{} {}", reg.tile_x, reg.tile_y)?;
        for layer in &layers {
            // A layer only in tiles [a, b) of the region order (`tiles=a..b`).
            if let Some(r) = layer.words.get("tiles") {
                let (lo, hi) = r.split_once("..").ok_or_else(|| anyhow::anyhow!("tiles=a..b"))?;
                if ti < lo.parse()? || ti >= hi.parse()? {
                    continue;
                }
            }
            for (k, v) in &layer.vals {
                write!(table, " {k}={}", v.at(ti, n))?;
            }
            let size = layer.num("size", ti, n, 16.0);
            if layer.kind == "mod" {
                let list = if layer.words.get("list").map(String::as_str) == Some("tr") { LIST_TR_MOD } else { LIST_OP_MOD };
                let h = heads[LIST_OP_MOD].first().or(heads[LIST_TR_MOD].first()).ok_or_else(|| anyhow::anyhow!("the template has no modifier volumes"))?;
                for _ in 0..layer.num("volumes", ti, n, 1.0).round() as usize {
                    let (cx, cy) = (bx + rng.next() * 32.0, by + rng.next() * 32.0);
                    let (x0, x1, y0, y1) = (cx - size / 2.0, cx + size / 2.0, cy - size / 2.0, cy + size / 2.0);
                    let (z0, z1) = (0.2 + rng.next() * 0.3, 0.6 + rng.next() * 0.3);
                    // A box: its 8 corners, 12 triangles (two a face).
                    let c = |i: usize| ([x0, x1][i & 1], [y0, y1][i >> 1 & 1], [z0, z1][i >> 2]);
                    let faces = [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]];
                    for (fi, f) in faces.iter().enumerate() {
                        for (ti2, tri) in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]].iter().enumerate() {
                            let last = fi == 5 && ti2 == 1;
                            // The ISP word's volume instruction (bits 31:29): 1, inside, on the last.
                            let isp = (h.words[0] & !0xE000_0000) | if last { 1 << 29 } else { 0 };
                            let mut w = vec![isp, h.words[1], h.words[2]];
                            for &k in tri {
                                let (x, y, z) = c(k);
                                w.extend([(x as f32).to_bits(), (y as f32).to_bits(), (z as f32).to_bits()]);
                            }
                            let at = write(&mut vram, &mut param, &w)?;
                            new_lists[ti][list].push(0x8000_0000 | ((at - pbase) >> 2) & 0x1F_FFFF);
                        }
                    }
                }
                continue;
            }
            let list = match layer.kind.as_str() {
                "op" => LIST_OP,
                "tr" => LIST_TR,
                _ => LIST_PT,
            };
            // The header: the template's polygons in this list with this texture class
            // and filter (in turn), or untextured.
            let tex = layer.words.get("tex").map_or("none", String::as_str);
            let pool: Vec<Header> = if tex == "any" {
                // (Any of the template's textured ones.)
                heads[list].iter().filter(|h| IspWord(h.words[0]).texture()).copied().collect()
            } else if tex == "none" {
                // The template's untextured ones, or its first with the texture (and offset
                // colour) bits cleared.
                let plain: Vec<Header> = heads[list].iter().filter(|h| !IspWord(h.words[0]).texture()).copied().collect();
                if plain.is_empty() {
                    heads[list].first().map(|h| Header { words: [h.words[0] & !(3 << 24), h.words[1], h.words[2]], ..*h }).into_iter().collect()
                } else {
                    plain
                }
            } else {
                let (class, filter) = tex.split_once('/').ok_or_else(|| anyhow::anyhow!("tex={tex}: CLASS/FILTER"))?;
                let f = match filter {
                    "point" => 0,
                    "bil" => 1,
                    "tri" => 2,
                    _ => anyhow::bail!("filter {filter}"),
                };
                heads[list]
                    .iter()
                    .filter(|h| {
                        let t = Texture::new(h.words[2], TspWord(h.words[1]));
                        IspWord(h.words[0]).texture() && class_of(&t) == class && ((h.words[1] >> 13) & 3).min(2) == f && t.w * t.h > 256
                    })
                    .copied()
                    .collect()
            };
            anyhow::ensure!(!pool.is_empty(), "the template has no {} polygons with tex={tex}", layer.kind);
            let pool = &pool[..pool.len().min(layer.num("textures", ti, n, pool.len() as f64).max(1.0) as usize)];
            let count = layer.num("count", ti, n, 1.0).round() as usize;
            let tpp = layer.num("tpp", ti, n, 0.0);
            let shape = layer.words.get("shape").map_or("quad", String::as_str);
            let zmode = layer.words.get("z").map_or("random", String::as_str);
            // One polygon's parameters written, its object-list entry (`kind`: "tri",
            // "quad" (a quad array's), or a strip of its vertices less two triangles).
            // (`col=vary`: each polygon its own colour instead of white.)
            let vary = layer.words.get("col").map(String::as_str) == Some("vary");
            let mut serial = 0u32;
            let mut emit = |vram: &mut Vram, param: &mut u32, h: Header, kind: &str, z: f64, verts: &[(f64, f64, f64, f64)]| -> anyhow::Result<u32> {
                serial += 1;
                let colour = if vary { 0xFF00_0000 | (0x20_3040u32.wrapping_add(0x1F_2D3Bu32.wrapping_mul(serial)) & 0xFF_FFFF) } else { 0xFFFF_FFFF };
                let isp = IspWord(h.words[0]);
                let skip = vertex_words(isp) - 3;
                let mut w = vec![h.words[0], h.words[1], h.words[2]];
                for &(x, y, u, v) in verts {
                    w.extend([(x as f32).to_bits(), (y as f32).to_bits(), (z as f32).to_bits()]);
                    if isp.texture() {
                        if isp.uv16() {
                            w.push(((u as f32).to_bits() & 0xFFFF_0000) | (v as f32).to_bits() >> 16);
                        } else {
                            w.extend([(u as f32).to_bits(), (v as f32).to_bits()]);
                        }
                    }
                    w.push(colour);
                    if isp.texture() && isp.offset() {
                        w.push(0);
                    }
                }
                let at = write(vram, param, &w)?;
                let off = ((at - pbase) >> 2) & 0x1F_FFFF;
                Ok(match kind {
                    "tri" => 0x8000_0000 | skip << 21 | off,
                    "quad" => 0xA000_0000 | skip << 21 | off,
                    _ => {
                        let k = verts.len() - 2;
                        let mask = (0x3Fu32 << (6 - k)) & 0x3F;
                        mask << 25 | skip << 21 | off
                    }
                })
            };
            if shape == "grid" {
                // Cells gw x gh from the tile's corner (less gxf, gyf of a cell), `cols` x
                // `rows` of them (default and at most: the tile filled), `reps` times over.
                let (gw, gh) = (layer.num("gw", ti, n, size), layer.num("gh", ti, n, size));
                let (gxf, gyf) = (layer.num("gxf", ti, n, 0.0), layer.num("gyf", ti, n, 0.0));
                // (`cw`, `ch`: a cell drawn that size at the top left of its gw x gh place;
                // `xo`, `yo`: the grid that many pixels in from the tile's corner;
                // `order=rev|shuffle`: the cells sent last to first, or in a random order.)
                let (cw, ch) = (layer.num("cw", ti, n, gw), layer.num("ch", ti, n, gh));
                let (xo, yo) = (layer.num("xo", ti, n, 0.0), layer.num("yo", ti, n, 0.0));
                let full = |g: f64, f: f64, o: f64| ((32.0 - o + f * g) / g).ceil().max(0.0);
                let cols = layer.num("cols", ti, n, 1e9).min(full(gw, gxf, xo)) as usize;
                let rows = layer.num("rows", ti, n, 1e9).min(full(gh, gyf, yo)) as usize;
                let reps = layer.num("reps", ti, n, 1.0).round() as usize;
                let cell = layer.words.get("cell").map_or("strip", String::as_str);
                // The first header, never culled; `depth` (0-7) and `gouraud` (0/1) set
                // its depth mode and shading.
                let mut h = pool[0];
                h.words[0] &= !(3 << 27);
                let depth = layer.num("depth", ti, n, -1.0);
                if depth >= 0.0 {
                    h.words[0] = h.words[0] & !(7 << 29) | (depth as u32 & 7) << 29;
                }
                let gouraud = layer.num("gouraud", ti, n, -1.0);
                if gouraud >= 0.0 {
                    h.words[0] = h.words[0] & !(1 << 23) | (gouraud as u32 & 1) << 23;
                }
                // (`bypass=0|1`: the ISP word's cache-bypass bit, 21.)
                let bypass = layer.num("bypass", ti, n, -1.0);
                if bypass >= 0.0 {
                    h.words[0] = h.words[0] & !(1 << 21) | (bypass as u32 & 1) << 21;
                }
                // (The header's other fields by name: the ISP word's `texture`, `offset`,
                // `uv16`; the TSP word's `filter`, `shade`, `fog`, `alpha`, `texalpha`,
                // `clampuv`, `flipuv`, `ss`, `mipd`.)
                for (key, word, shift, bits) in [
                    ("texture", 0, 25, 1),
                    ("offset", 0, 24, 1),
                    ("uv16", 0, 22, 1),
                    ("filter", 1, 13, 2),
                    ("shade", 1, 6, 2),
                    ("fog", 1, 22, 2),
                    ("alpha", 1, 20, 1),
                    ("texalpha", 1, 19, 1),
                    ("clampuv", 1, 15, 2),
                    ("flipuv", 1, 17, 2),
                    ("ss", 1, 12, 1),
                    ("mipd", 1, 8, 4),
                ] {
                    let v = layer.num(key, ti, n, -1.0);
                    if v >= 0.0 {
                        let mask = ((1u32 << bits) - 1) << shift;
                        h.words[word] = h.words[word] & !mask | (v as u32) << shift & mask;
                    }
                }
                if ti == 0 {
                    eprintln!("grid header {:08x} {:08x} {:08x}", h.words[0], h.words[1], h.words[2]);
                }
                let total = reps * rows * cols;
                let mut k = 0;
                let mut cells: Vec<(usize, usize)> = (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c))).collect();
                match layer.words.get("order").map(String::as_str) {
                    Some("rev") => cells.reverse(),
                    Some("shuffle") => {
                        for i in (1..cells.len()).rev() {
                            cells.swap(i, (rng.next() * (i + 1) as f64) as usize % (i + 1));
                        }
                    }
                    Some(o) if o != "fwd" => anyhow::bail!("order {o}"),
                    _ => {}
                }
                for _ in 0..reps {
                    {
                        for &(r, c) in &cells {
                            k += 1;
                            // (`z0`, `z1`: the depths front, back and random run between.)
                            let (z0, z1) = (layer.num("z0", ti, n, 0.1), layer.num("z1", ti, n, 0.9));
                            let z = match zmode {
                                "random" => z0 + (z1 - z0) * rng.next(),
                                "front" => z0 + (z1 - z0) * k as f64 / (total + 1) as f64,
                                "back" => z1 - (z1 - z0) * k as f64 / (total + 1) as f64,
                                v => v.parse()?,
                            };
                            let (x0, y0) = (bx + xo + (c as f64 - gxf) * gw, by + yo + (r as f64 - gyf) * gh);
                            // (`du`, `dv`: texels a pixel each way, in place of `tpp`'s; `u0`,
                            // `v0`: the texel at the cell's corner, `ustep`, `vstep` more
                            // each cell on, over again every `uvk` cells.)
                            let (tw, th) = (h.tw.max(1) as f64, h.th.max(1) as f64);
                            let (du, dv) = (cw * layer.num("du", ti, n, 2f64.powf(tpp)) / tw, ch * layer.num("dv", ti, n, 2f64.powf(tpp)) / th);
                            let turn = ((k - 1) % (layer.num("uvk", ti, n, 1e9) as usize).max(1)) as f64;
                            let (u0, v0) = ((layer.num("u0", ti, n, 0.0) + turn * layer.num("ustep", ti, n, 0.0)) / tw, (layer.num("v0", ti, n, 0.0) + turn * layer.num("vstep", ti, n, 0.0)) / th);
                            let at = |fx: f64, fy: f64| (x0 + fx * cw, y0 + fy * ch, u0 + fx * du, v0 + fy * dv);
                            let verts: Vec<(f64, f64, f64, f64)> = match cell {
                                "tri" => vec![at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0)],
                                "quad" => vec![at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0), at(0.0, 1.0)],
                                // (The strip's order as below: wound as the quad is.)
                                "strip" => vec![at(0.0, 1.0), at(0.0, 0.0), at(1.0, 1.0), at(1.0, 0.0)],
                                _ => anyhow::bail!("cell {cell}"),
                            };
                            let entry = emit(&mut vram, &mut param, h, cell, z, &verts)?;
                            new_lists[ti][list].push(entry);
                        }
                    }
                }
                continue;
            }
            for k in 0..count {
                let h = pool[(ti * 7 + k) % pool.len()];
                let z = match zmode {
                    "random" => 0.1 + 0.9 * rng.next(),
                    "front" => 0.1 + 0.9 * (k + 1) as f64 / (count + 1) as f64,
                    "back" => 1.0 - 0.9 * (k + 1) as f64 / (count + 1) as f64,
                    v => v.parse()?,
                };
                let (cx, cy) = (bx + rng.next() * 32.0, by + rng.next() * 32.0);
                // Texels a pixel 2^tpp at the top level: u and v over the polygon's side.
                let du = size * 2f64.powf(tpp) / h.tw.max(1) as f64;
                let dv = size * 2f64.powf(tpp) / h.th.max(1) as f64;
                // Where in the texture: random, or its corner every time (`uv=fixed`).
                let (u0, v0) = if layer.words.get("uv").map(String::as_str) == Some("fixed") { (0.0, 0.0) } else { (rng.next(), rng.next()) };
                let corner = |i: usize| {
                    let (fx, fy) = ([0.0, 1.0, 1.0, 0.0][i], [0.0, 0.0, 1.0, 1.0][i]);
                    (cx - size / 2.0 + fx * size, cy - size / 2.0 + fy * size, u0 + fx * du, v0 + fy * dv)
                };
                // Vertices: a triangle, a quad's corners, or a strip's zigzag (K triangles).
                let verts: Vec<(f64, f64, f64, f64)> = match shape {
                    "tri" => (0..3).map(corner).collect(),
                    "quad" => (0..4).map(corner).collect(),
                    s if s.starts_with("strip:") => {
                        let k: usize = s[6..].parse()?;
                        anyhow::ensure!((1..=6).contains(&k), "strip:1..6");
                        // A ribbon k+2 vertices long across the square.
                        (0..k + 2)
                            .map(|j| {
                                let fx = (j / 2) as f64 / (((k + 1) / 2).max(1)) as f64;
                                // (Wound as a quad is, so the template's culling keeps it.)
                                let fy = (1 - j % 2) as f64;
                                (cx - size / 2.0 + fx * size, cy - size / 2.0 + fy * size, u0 + fx * du, v0 + fy * dv)
                            })
                            .collect()
                    }
                    _ => anyhow::bail!("shape {shape}"),
                };
                let kind = if shape.starts_with("strip") { "strip" } else { shape };
                let entry = emit(&mut vram, &mut param, h, kind, z, &verts)?;
                new_lists[ti][list].push(entry);
            }
        }
        table.push('\n');
    }

    // The object lists, and the region array pointing at them.
    let mut ptrs = vec![[0x8000_0000u32; 5]; n];
    let mut ol_at = lists_at.unwrap_or(olmin.min(0x70_0000));
    for (ti, lists) in new_lists.iter().enumerate() {
        for l in 0..5 {
            if lists[l].is_empty() {
                continue;
            }
            let words: Vec<u32> = lists[l].iter().copied().chain([0xF000_0000u32]).collect();
            let at = write(&mut vram, &mut ol_at, &words)?;
            ptrs[ti][l] = at;
        }
    }
    for (ti, &ri) in tiles.iter().enumerate() {
        let at = cfg.region_base + (ri * region_words * 4) as u32;
        for k in 0..region_words - 1 {
            // (Type 1 has no punch-through pointer.)
            vram.write32_32(at + 4 + k as u32 * 4, ptrs[ti][k]);
        }
    }
    std::fs::write(format!("{}.vram", a[3]), vram.as_bytes())?;
    std::fs::write(format!("{}.regs", a[3]), &regs)?;
    std::fs::write(format!("{}.tiles", a[3]), table)?;
    eprintln!("{n} tiles; parameters to {param:#x}, object lists to {ol_at:#x} (in free words: no texture, framebuffer or region array touched)");
    Ok(())
}
