//! The TSP's texture cache against the lab frames that measure it (`hil/gen/texcache.recipe`,
//! `texcache2.recipe`): each tile's texel reads in shading order through a model of the
//! cache, and what the model's misses explain of the console's tile times.
//!   texcache <fmt> <texture address, hex> <frame.vram or -> [options] -- <gen_N_hw.txt> <frame_N.tiles> ...
//! `fmt`: tw16, lin16, pal8, pal4, vq (its index bytes from the frame's VRAM).
//!
//! The model: VRAM is four SDRAM chips, 16 bits of a 64-bit word each, and each has a
//! cache of the last `cap` (64) words read from it. A point sample that misses reads its
//! word from all four; a bilinear sample reads each chip at its own texel's word (a
//! twiddled 16-bit texture's four texels are always on four chips), and a chip whose
//! texel is cached reads along with its neighbour in u when that one misses (`along`).
//! The sample point is the pixel's centre (`samp`, 0.49: a hair under).
//!
//! Printed: how many tiles the model has free that cost and the other way (a tile costs
//! if it is 150 cycles over the least of its kind), then a least-squares fit of the tile
//! time to the samples that miss, those whose chips change SDRAM row (256 words; a
//! change one sample after another chip's counts with it: `overlap`) among misses and
//! after `gap` samples without one, and a constant a kind of tile. `fix=m,r` holds the
//! costs; `tl=acc,row,ahead` uses a timeline instead; `only=0|1` point or bilinear
//! tiles; `sets`, `shift`, `lru=1`, `fill=own`: other caches; `detail` lists the tiles.
//! What the sheets showed is in `hil/gen/README.md`.
use std::collections::HashMap;

fn twid(u: u32, v: u32) -> u32 {
    let mut r = 0;
    for b in 0..10 {
        r |= ((v >> b) & 1) << (2 * b) | ((u >> b) & 1) << (2 * b + 1);
    }
    r
}

#[derive(Clone, Copy, PartialEq)]
enum Fmt { Tw16, Lin16, Pal8, Pal4, Vq }

struct Tex<'a> { fmt: Fmt, base: u32, vram: &'a [u8] }

impl Tex<'_> {
    /// A texel's reads: (byte address) of its data; for VQ the index byte then the codebook entry.
    fn addrs(&self, u: i64, v: i64, out: &mut Vec<(u32, bool)>) {
        let (u, v) = (u.rem_euclid(256) as u32, v.rem_euclid(256) as u32);
        match self.fmt {
            Fmt::Tw16 => out.push((self.base + 2 * twid(u, v), false)),
            Fmt::Lin16 => out.push((self.base + 2 * (v * 256 + u), false)),
            Fmt::Pal8 => out.push((self.base + twid(u, v), false)),
            Fmt::Pal4 => out.push((self.base + twid(u, v) / 2, false)),
            Fmt::Vq => {
                let ia = self.base + 2048 + twid(u >> 1, v >> 1);
                out.push((ia, false));
                let code = self.vram.get(ia as usize).copied().unwrap_or(0) as u32;
                // (the entry's four texels: a word, every chip at one address)
                out.push((self.base + 8 * code + 2 * ((u & 1) << 1 | (v & 1)), true));
            }
        }
    }
}

struct Opts { cap: usize, fill_all: bool, samp: f64, boff: f64, detail: bool, lru: bool, tl: Option<(f64, f64, usize)>, sets: usize, shift: u32, gap: usize, overlap: bool, along: bool }

struct Sim { cache: [Vec<Vec<u32>>; 4], row: [u32; 4] }

/// A tile's samples: each a list of (chip, word, whole-word read).
fn stream(p: &HashMap<String, f64>, tex: &Tex, o: &Opts) -> Vec<Vec<(usize, u32, bool)>> {
    let g = |k: &str, d: f64| *p.get(k).unwrap_or(&d);
    let (gw, gh) = (g("gw", 32.0) as i32, g("gh", 32.0) as i32);
    let (du, dv) = (g("du", 1.0), g("dv", 1.0));
    let uvk = g("uvk", 1e9) as usize;
    let (us, vs) = (g("ustep", 0.0), g("vstep", 0.0));
    let bil = g("filter", 0.0) == 1.0;
    let mut out = Vec::new();
    let mut k = 0usize;
    let mut a = Vec::new();
    for _r in 0..32 / gh {
        for _c in 0..(g("cols", 99.0) as i32).min(32 / gw) {
            let turn = (k % uvk) as f64;
            k += 1;
            let (u0, v0) = (g("u0", 0.0) + turn * us, g("v0", 0.0) + turn * vs);
            for y in 0..gh {
                for x in 0..gw {
                    let (u, v) = (u0 + (x as f64 + o.samp) * du, v0 + (y as f64 + o.samp) * dv);
                    a.clear();
                    if bil {
                        let (iu, iv) = ((u - o.boff + 1e-9).floor() as i64, (v - o.boff + 1e-9).floor() as i64);
                        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            tex.addrs(iu + dx, iv + dy, &mut a);
                        }
                    } else {
                        tex.addrs((u + 1e-9).floor() as i64, (v + 1e-9).floor() as i64, &mut a);
                    }
                    let mut s: Vec<(usize, u32, bool)> = Vec::new();
                    for &(addr, whole) in &a {
                        let e = (((addr >> 1) & 3) as usize, addr >> 3, whole || (!bil && o.fill_all));
                        if !s.contains(&e) {
                            s.push(e);
                        }
                    }
                    out.push(s);
                }
            }
        }
    }
    out
}

/// The texel fetches on a timeline: a sample is issued a clock (2 cycles) after the one
/// before and no more than `ahead` samples before the pixel stage; a chip takes `acc`
/// cycles a read, `rowc` more when its row changes, one read at a time; a pixel leaves 2
/// cycles after the one before or when its texels are in. Extra cycles of the last pass.
fn timeline(st: &[Vec<(usize, u32, bool)>], o: &Opts, acc: f64, rowc: f64, ahead: usize) -> f64 {
    let mut sim = Sim { cache: std::array::from_fn(|_| vec![Vec::new(); 1]), row: [u32::MAX; 4] };
    let mut free = [0.0f64; 4];
    let mut outs: Vec<f64> = Vec::new();
    let (mut a, mut out) = (0.0f64, 0.0f64);
    let mut marks = Vec::new();
    for _ in 0..3 {
        for s in st {
            let i = outs.len();
            a = (a + 2.0).max(if i > ahead { outs[i - 1 - ahead] } else { 0.0 });
            let mut d = a + 2.0;
            // which chips read, at what word
            let mut reads: [Option<u32>; 4] = [None; 4];
            for &(chip, word, whole) in s {
                if sim.cache[chip][0].contains(&word) {
                    continue;
                }
                if whole {
                    reads = [Some(word); 4];
                } else {
                    reads[chip] = Some(word);
                }
            }
            for c in 0..4 {
                let Some(word) = reads[c] else { continue };
                if !sim.cache[c][0].contains(&word) {
                    if sim.cache[c][0].len() >= o.cap {
                        sim.cache[c][0].remove(0);
                    }
                    sim.cache[c][0].push(word);
                }
                let start = a.max(free[c]);
                let mut t = start + acc;
                if sim.row[c] != word >> 8 {
                    sim.row[c] = word >> 8;
                    t += rowc;
                }
                free[c] = t;
                d = d.max(t);
            }
            out = (out + 2.0).max(d);
            outs.push(out);
        }
        marks.push(out);
    }
    (marks[2] - marks[1]) - 2.0 * st.len() as f64
}

/// [samples that miss, those with a row change among misses, chip reads, chip row changes,
/// row changes after a gap] of the last of three passes.
fn run(st: &[Vec<(usize, u32, bool)>], o: &Opts) -> [f64; 5] {
    let mut sim = Sim { cache: std::array::from_fn(|_| vec![Vec::new(); o.sets]), row: [u32::MAX; 4] };
    let ways = o.cap / o.sets;
    let set = |w: u32| ((w >> o.shift) as usize) % o.sets;
    let mut res = [0.0; 5];
    let (mut since, mut last_changed) = (0usize, 0u8);
    for _ in 0..3 {
        let mut r = [0.0; 5];
        for s in st {
            let mut miss = false;
            let mut rowchg = false;
            let mut changed = 0u8;
            // (bilinear: a chip whose tap is cached reads along with its partner, the
            // chip of the other u parity and the same v parity, when that one misses)
            let mut extra: Vec<(usize, u32, bool)> = Vec::new();
            if o.along {
                for &(chip, word, whole) in s {
                    if whole || sim.cache[chip][set(word)].contains(&word) {
                        continue;
                    }
                    let partner = chip ^ 2;
                    let partner_misses = s.iter().any(|&(c, w, _)| c == partner && !sim.cache[c][set(w)].contains(&w));
                    if !partner_misses {
                        extra.push((partner, word, false));
                    }
                }
            }
            for &(chip, word, whole) in s.iter().chain(&extra) {
                let chips: &[usize] = if whole { &[0, 1, 2, 3] } else { std::slice::from_ref(&chip) };
                // (hit if the texel's own chip has the word)
                if let Some(i) = sim.cache[chip][set(word)].iter().position(|&w| w == word) {
                    if o.lru {
                        let w = sim.cache[chip][set(word)].remove(i);
                        sim.cache[chip][set(word)].push(w);
                    }
                    continue;
                }
                miss = true;
                for &c in chips {
                    let cs = &mut sim.cache[c][set(word)];
                    if !cs.contains(&word) {
                        if cs.len() >= ways {
                            cs.remove(0);
                        }
                        cs.push(word);
                    }
                    r[2] += 1.0;
                    if sim.row[c] != word >> 8 {
                        sim.row[c] = word >> 8;
                        r[3] += 1.0;
                        rowchg = true;
                        changed |= 1 << c;
                    }
                }
            }
            r[0] += miss as u32 as f64;
            // (a row change right after another chip's: with it)
            let with_last = o.overlap && rowchg && last_changed != 0 && last_changed & changed == 0;
            if rowchg && !with_last {
                // after `gap` samples without a miss, or among misses
                if since >= o.gap { r[4] += 1.0 } else { r[1] += 1.0 }
            }
            last_changed = if with_last { last_changed | changed } else { changed };
            since = if miss { 0 } else { since + 1 };
        }
        res = r;
    }
    res
}

fn lstsq(a: &[Vec<f64>], y: &[f64]) -> Vec<f64> {
    let n = a[0].len();
    let mut m = vec![vec![0.0; n + 1]; n];
    for (r, &yy) in a.iter().zip(y) {
        for i in 0..n {
            for j in 0..n {
                m[i][j] += r[i] * r[j];
            }
            m[i][n] += r[i] * yy;
        }
    }
    for i in 0..n {
        m[i][i] += 1e-9;
    }
    for i in 0..n {
        let p = (i..n).max_by(|&a, &b| m[a][i].abs().partial_cmp(&m[b][i].abs()).unwrap()).unwrap();
        m.swap(i, p);
        let d = m[i][i];
        if d.abs() < 1e-12 {
            continue;
        }
        for j in i..=n {
            m[i][j] /= d;
        }
        for k in 0..n {
            if k != i {
                let f = m[k][i];
                for j in i..=n {
                    m[k][j] -= f * m[i][j];
                }
            }
        }
    }
    (0..n).map(|i| m[i][n]).collect()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let fmt = match a[1].as_str() { "tw16" => Fmt::Tw16, "lin16" => Fmt::Lin16, "pal8" => Fmt::Pal8, "pal4" => Fmt::Pal4, "vq" => Fmt::Vq, _ => panic!("fmt") };
    let base = u32::from_str_radix(a[2].trim_start_matches("0x"), 16).unwrap();
    let vram = if a[3] == "-" { Vec::new() } else { std::fs::read(&a[3]).unwrap() };
    let tex = Tex { fmt, base, vram: &vram };
    let split = a.iter().position(|s| s == "--").unwrap();
    let mut o = Opts { cap: 64, fill_all: true, samp: 0.0, boff: 0.0, detail: false, lru: false, tl: None, sets: 1, shift: 0, gap: 32, overlap: true, along: true };
    let mut fixed: Option<(f64, f64)> = None;
    let mut only = -1;
    for s in &a[4..split] {
        match s.split_once('=') {
            Some(("cap", v)) => o.cap = v.parse().unwrap(),
            Some(("fill", v)) => o.fill_all = v == "all",
            Some(("samp", v)) => o.samp = v.parse().unwrap(),
            Some(("boff", v)) => o.boff = v.parse().unwrap(),
            Some(("lru", v)) => o.lru = v == "1",
            Some(("tl", v)) => { let f: Vec<f64> = v.split(',').map(|x| x.parse().unwrap()).collect(); o.tl = Some((f[0], f[1], f[2] as usize)); fixed = Some((1.0, 0.0)); }
            Some(("along", v)) => o.along = v == "1",
            Some(("gap", v)) => o.gap = v.parse().unwrap(),
            Some(("overlap", v)) => o.overlap = v == "1",
            Some(("sets", v)) => o.sets = v.parse().unwrap(),
            Some(("shift", v)) => o.shift = v.parse().unwrap(),
            Some(("only", v)) => only = v.parse().unwrap(),
            Some(("fix", v)) => { let (m, r) = v.split_once(',').unwrap(); fixed = Some((m.parse().unwrap(), r.parse().unwrap())); }
            _ if s == "detail" => o.detail = true,
            _ => panic!("option {s}"),
        }
    }
    let mut rows = Vec::new();
    let mut y = Vec::new();
    let mut info = Vec::new();
    let mut kinds: Vec<(u32, u32, u32)> = Vec::new();
    let mut kind_of = Vec::new();
    for pair in a[split + 1..].chunks(2) {
        let mut hw: HashMap<(usize, u32), f64> = HashMap::new();
        for l in String::from_utf8_lossy(&std::fs::read(&pair[0]).unwrap()).lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() == 8 && f[0] == "T" {
                if let (Ok(e), Ok(r), Ok(t)) = (f[1].parse::<usize>(), f[4].parse::<u32>(), f[7].parse::<f64>()) {
                    hw.insert((e, r), t);
                }
            }
        }
        let par: Vec<HashMap<String, f64>> = std::fs::read_to_string(&pair[1]).unwrap().lines().map(|l| l.split_whitespace().skip(2).filter_map(|kv| kv.split_once('=')).filter_map(|(k, v)| Some((k.to_string(), v.parse().ok()?))).collect()).collect();
        for (i, p) in par.iter().enumerate() {
            if p.is_empty() || !hw.contains_key(&(i + 1, 1)) || !hw.contains_key(&(i + 1, 8)) {
                continue;
            }
            if only >= 0 && p.get("filter").copied().unwrap_or(0.0) as i32 != only {
                continue;
            }
            let t = (hw[&(i + 1, 8)] - hw[&(i + 1, 1)]) / 7.0;
            let st = stream(p, &tex, &o);
            let mut f = run(&st, &o);
            if let Some((acc, rowc, ahead)) = o.tl {
                f[2] = f[0];
                f[0] = timeline(&st, &o, acc, rowc, ahead);
                f[1] = 0.0;
            }
            let kd = (p["gw"] as u32, p["gh"] as u32, p.get("cols").map_or(0, |&c| c as u32));
            if !kinds.contains(&kd) {
                kinds.push(kd);
            }
            kind_of.push(kinds.iter().position(|&k| k == kd).unwrap());
            rows.push(f);
            y.push(t);
            info.push(format!("{}:{i} f={} du={} dv={} u0={} v0={} K={}", pair[1].rsplit('_').next().unwrap().trim_end_matches(".tiles"), p.get("filter").copied().unwrap_or(0.0), p.get("du").copied().unwrap_or(1.0), p.get("dv").copied().unwrap_or(1.0), p.get("u0").copied().unwrap_or(0.0), p.get("v0").copied().unwrap_or(0.0), p.get("uvk").copied().unwrap_or(0.0)));
        }
    }
    // T = base(kind) + m * misses + r * row-change samples
    let design: Vec<Vec<f64>> = rows.iter().zip(&kind_of).map(|(f, &k)| {
        let mut v = if fixed.is_some() { vec![] } else { vec![f[0], f[1], f[4]] };
        v.extend((0..kinds.len()).map(|j| (j == k) as u32 as f64));
        v
    }).collect();
    let yy: Vec<f64> = match fixed { Some((m, r)) => y.iter().zip(&rows).map(|(y, f)| y - m * f[0] - r * f[1]).collect(), None => y.clone() };
    let x = lstsq(&design, &yy);
    let e: Vec<f64> = design.iter().zip(&yy).map(|(r, y)| r.iter().zip(&x).map(|(a, b)| a * b).sum::<f64>() - y).collect();
    let rms = (e.iter().map(|e| e * e).sum::<f64>() / e.len() as f64).sqrt();
    let wi = (0..e.len()).max_by(|&a, &b| e[a].abs().partial_cmp(&e[b].abs()).unwrap()).unwrap();
    // (free or not: measured against the least of its kind)
    let mut least = vec![f64::MAX; kinds.len()];
    for (t, &k) in y.iter().zip(&kind_of) {
        least[k] = least[k].min(*t);
    }
    let (mut wrong_free, mut wrong_cost) = (Vec::new(), Vec::new());
    for i in 0..y.len() {
        let extra = y[i] - least[kind_of[i]];
        let m = if o.tl.is_some() { rows[i][2] } else { rows[i][0] };
        if extra > 150.0 && m == 0.0 {
            wrong_free.push(info[i].clone());
        } else if extra < 90.0 && m > 0.0 {
            wrong_cost.push(info[i].clone());
        }
    }
    println!("classes: {} predicted free but cost, {} predicted to cost but free", wrong_free.len(), wrong_cost.len());
    if o.detail {
        for w in &wrong_free { println!("   costs, predicted free: {w}"); }
        for w in &wrong_cost { println!("   free, predicted to cost: {w}"); }
    }
    let nb = if fixed.is_some() { 0 } else { 3 };
    println!("cap {} fill {} samp {} boff {} lru {}: {} tiles rms {rms:.1}  miss {:.2} row {:.2} row after gap {:.2}  base {}  worst {} {:+.0}", o.cap, if o.fill_all { "all" } else { "own" }, o.samp, o.boff, o.lru, e.len(),
        fixed.map_or(x[0], |f| f.0), fixed.map_or(x[1], |f| f.1), if fixed.is_some() { 0.0 } else { x[2] }, x[nb..].iter().map(|b| format!("{b:.0}")).collect::<Vec<_>>().join(" "), info[wi], e[wi]);
    if o.detail {
        for i in 0..e.len() {
            println!("  {:44} T {:6.0} miss {:5} rowsamp {:4} reads {:5} chiprows {:4} iso {:4} err {:+6.0}", info[i], y[i], rows[i][0], rows[i][1], rows[i][2], rows[i][3], rows[i][4], e[i]);
        }
    }
}
