//! Fit the render-time model's texture costs (`accucast_pvr::timing::Costs`) to the
//! console: renders captured on the emulator (`ACCUCAST_FRAME_DUMP`) and their times on the
//! console, listed by `hil/tools/texfit_data.py` in `hil/out/texfit/data.txt`:
//!   `<frame prefix> <mask> <console TSP cycles, display off> <tag>`
//! (mask: region-array list words left out, as `hil/tests/frame_replay`'s variants do), or
//!   `<frame prefix> tile:<x>,<y> <console cycles> <tag>`
//! a tile's steady time (frame_replay's TILES: the tile repeated, a repeat's time), priced
//! as that tile alone (`timing::price_tile`, `tile_time`) without cold textures; `isp:x,y`
//! the ISP's time for it alone; `frame:x,y` its cost inside the frame (PREFIX: the frame's
//! first k tiles less its first k-1), priced as the frame prices it.
//!
//! Each measurement is priced by the model's own code (`timing::features`, `price`,
//! `done_at`), the display off. The fit is Levenberg-Marquardt on log(model / console) over
//! every knot of the table and the translucent pass's hide, with second differences along
//! each curve and a weak pull to the table it starts from as priors. `--hold PREFIX`
//! (repeatable) leaves out tags starting so from the fit but reports them. Prints each
//! group's error before and after, the worst measurements, and the table as Rust.
//!
//!   cargo run --release -p accucast-hil --example texfit -- [--hold jgr] [--iters 30]
use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::Vram;
use accucast_pvr::timing::{self, CLASSES, Features, KNOTS, COSTS, Costs};
use std::collections::HashMap;
use std::path::Path;

const NK: usize = KNOTS.len();
/// The table's knots, VQ's scatter curves, then the hide, the textured entry's, the ISP's
/// triangle and four modifier terms, the translucent modifier's TSP, and the geometry's
/// eight (`Costs::isp_entry` .. `overlap`).
const NT: usize = CLASSES * 2 * 2 * NK + 2 * 2 * NK;
const NP: usize = NT + 32 + SIZES + 8 + 6;
/// `Costs::ss_px` (two), `presort_tr`, `pal32_px`, `tri_px` and `isp_overlap`, the last
/// six.
const SSPX: usize = NP - 6;
const PRESORT: usize = NP - 4;
const PAL32: usize = NP - 3;
const TRIPX: usize = NP - 2;
const OVLP: usize = NP - 1;
/// The run costs (`Costs::run_cost`, then `run_slack`), after the sizes.
const RUN0: usize = NT + 32 + SIZES;
/// `Costs::isp_ahead` (tiles; rounded when used).
const AHEAD: usize = NT + 24;
/// The cold-texture term's place (`Costs::tex_cold`).
const WARM: usize = NT + 23;
/// The texture-size factors (`Costs::size`), the last, held in 0..2.
const SIZES: usize = timing::SIZE_KNOTS.len();
const SIZE0: usize = NT + 32;
/// The overlap's place (held in 0..1).
const OVERLAP: usize = NT + 15;

struct M {
    tag: String,
    console: f64,
    f: std::rc::Rc<Features>,
    /// A tile's measurement: its place in `f.tiles`, and whether it is the ISP's time
    /// for the tile alone (from the render's start to ISP done: its ISP work and a fixed
    /// part) instead of the tile's steady time.
    tile: Option<usize>,
    isp_alone: bool,
    in_frame: bool,
    /// The tile alone: its TSP done (5137, its ISP work, then its TSP work).
    alone: bool,
    /// The table's rows (key) it uses, and whether translucent.
    keys: Vec<u8>,
    tr: bool,
    fit: bool,
    weight: f64,
}

fn to_vec(t: &Costs) -> Vec<f64> {
    let mut v = Vec::with_capacity(NP);
    for c in &t.cost {
        for f in c {
            for s in f {
                v.extend_from_slice(s);
            }
        }
    }
    for f in &t.vq_scatter {
        for s in f {
            v.extend_from_slice(s);
        }
    }
    v.extend([t.tr_hide, t.tex_entry, t.isp_tri, t.isp_mod_entry[0], t.isp_mod_entry[1], t.isp_mod_tri[0], t.isp_mod_tri[1], t.tsp_trmod]);
    v.extend([t.isp_entry, t.isp_edge, t.tr_poly, t.tr_row, t.tr_pixel, t.run_scale, t.tsp_vis_entry, t.overlap, t.isp_sort, t.isp_pt, t.isp_row, t.mod_row, t.isp_sort_row, t.isp_sort_mod, t.isp_tile, t.tex_cold, t.isp_ahead, t.mem_stage, t.fixed, t.isp_hide, t.tri_setup, t.tri_rows, t.tri_free, t.mix2]);
    v.extend_from_slice(&t.size);
    v.extend_from_slice(&t.run_cost);
    v.push(t.run_slack);
    v.extend_from_slice(&t.ss_px);
    v.push(t.presort_tr);
    v.push(t.pal32_px);
    v.push(t.tri_px);
    v.push(t.isp_overlap);
    v
}

/// The costs, and the same for a tile's steady time: that comes from the tile rendered
/// eight times over, its textures' first reads already done after the first time; a
/// render meets each tile once. `hil/gen/warm.recipe` measured it: a tile with a texture
/// costs ~450 more alone than in its repeats whatever its texel density (magnified, the
/// texture part is ~15 warm against ~450 cold; minified, warm and cold alike past that).
/// So a steady time has no cold textures (`Costs::tex_cold` none of its entries).
struct Tab {
    c: Costs,
    warm: Costs,
}

impl std::ops::Deref for Tab {
    type Target = Costs;
    fn deref(&self) -> &Costs {
        &self.c
    }
}

impl Tab {
    fn cold(c: Costs) -> Tab {
        Tab { warm: c.clone(), c }
    }
}

fn from_vec(v: &[f64]) -> Tab {
    let c = costs_of(v);
    let mut warm = c.clone();
    warm.tex_cold = 0.0;
    Tab { c, warm }
}

fn costs_of(v: &[f64]) -> Costs {
    let mut t = COSTS.clone();
    let mut i = 0;
    for c in t.cost.iter_mut() {
        for f in c.iter_mut() {
            for s in f.iter_mut() {
                for k in s.iter_mut() {
                    *k = v[i];
                    i += 1;
                }
            }
        }
    }
    for f in t.vq_scatter.iter_mut() {
        for s in f.iter_mut() {
            for k in s.iter_mut() {
                *k = v[i];
                i += 1;
            }
        }
    }
    [t.tr_hide, t.tex_entry, t.isp_tri, t.isp_mod_entry[0], t.isp_mod_entry[1], t.isp_mod_tri[0], t.isp_mod_tri[1], t.tsp_trmod] = [v[i], v[i + 1], v[i + 2], v[i + 3], v[i + 4], v[i + 5], v[i + 6], v[i + 7]];
    let i = i + 8;
    [t.isp_entry, t.isp_edge, t.tr_poly, t.tr_row, t.tr_pixel, t.run_scale, t.tsp_vis_entry, t.overlap, t.isp_sort, t.isp_pt, t.isp_row] =
        [v[i], v[i + 1], v[i + 2], v[i + 3], v[i + 4], v[i + 5], v[i + 6], v[i + 7], v[i + 8], v[i + 9], v[i + 10]];
    [t.mod_row, t.isp_sort_row, t.isp_sort_mod, t.isp_tile, t.tex_cold] = [v[i + 11], v[i + 12], v[i + 13], v[i + 14], v[i + 15]];
    t.isp_ahead = v[AHEAD];
    t.mem_stage = v[AHEAD + 1];
    t.fixed = v[AHEAD + 2];
    t.isp_hide = v[AHEAD + 3];
    [t.tri_setup, t.tri_rows, t.tri_free, t.mix2] = [v[AHEAD + 4], v[AHEAD + 5], v[AHEAD + 6], v[AHEAD + 7]];
    t.size.copy_from_slice(&v[SIZE0..SIZE0 + SIZES]);
    t.run_cost.copy_from_slice(&v[RUN0..RUN0 + 7]);
    t.run_slack = v[RUN0 + 7];
    t.ss_px = [v[SSPX], v[SSPX + 1]];
    t.presort_tr = v[PRESORT];
    t.pal32_px = v[PAL32];
    t.tri_px = v[TRIPX];
    t.isp_overlap = v[OVLP];
    t
}

/// The table row (key) parameter `j` is in (None: one of the rest; VQ's scatter curves
/// are VQ's keys, 16-19).
fn key_of(j: usize) -> Option<u8> {
    let nc = CLASSES * 2 * 2 * NK;
    if j < nc {
        Some((j / NK) as u8)
    } else if j < NT {
        Some(16 + ((j - nc) / NK) as u8)
    } else {
        None
    }
}

/// The ISP's time for a tile alone: its work (`timing::price_tile`'s isp, `isp_tile` 170
/// in it) and ~480, at least 677 (the tile records: in the probe's 70-cycle polls).
const ISP_ALONE: f64 = 480.0;
const ISP_ALONE_LEAST: f64 = 677.0;

fn model(m: &M, tab: &Tab) -> f64 {
    if let (Some(i), true) = (m.tile, m.isp_alone) {
        return (timing::price_tile(&m.f.tiles[i], &tab.c).isp + ISP_ALONE).max(ISP_ALONE_LEAST);
    }
    if let (Some(i), true) = (m.tile, m.in_frame) {
        return timing::tile_time(&timing::price_tile(&m.f.tiles[i], &tab.c), 1.0, tab.overlap, tab.isp_hide);
    }
    if let Some(i) = m.tile {
        return timing::tile_time(&timing::price_tile(&m.f.tiles[i], &tab.warm), 1.0, tab.overlap, tab.isp_hide);
    }
    let t = &tab.c;
    let w = timing::price(&m.f, t);
    timing::done_at(&w, 0, |_| false)[2] as f64
}

/// Mark the region array's list words in `mask` empty, as frame_replay's variants do.
fn leave_out(vram: &mut Vram, regs: RegDump<'_>, mask: u32) {
    let base = regs.get(r::REGION_BASE) & 0x7F_FFFC;
    let words = if regs.get(r::FPU_PARAM_CFG) >> 21 & 1 != 0 { 6 } else { 5 };
    for i in 0..4096u32 {
        let at = base + 4 * words * i;
        let ctrl = vram.read32_32(at);
        for k in 1..words {
            if mask >> k & 1 != 0 {
                let a = at + 4 * k;
                let v = vram.read32_32(a);
                vram.write32_32(a, v | 0x8000_0000);
            }
        }
        if ctrl & 0x8000_0000 != 0 {
            break;
        }
    }
}

/// Solve the symmetric positive definite `a x = b` (Cholesky).
fn solve(mut a: Vec<f64>, mut b: Vec<f64>, n: usize) -> Vec<f64> {
    for j in 0..n {
        let mut d = a[j * n + j];
        for k in 0..j {
            d -= a[j * n + k] * a[j * n + k];
        }
        let d = d.max(1e-12).sqrt();
        a[j * n + j] = d;
        for i in j + 1..n {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= a[i * n + k] * a[j * n + k];
            }
            a[i * n + j] = s / d;
        }
    }
    for i in 0..n {
        for k in 0..i {
            b[i] -= a[i * n + k] * b[k];
        }
        b[i] /= a[i * n + i];
    }
    for i in (0..n).rev() {
        for k in i + 1..n {
            b[i] -= a[k * n + i] * b[k];
        }
        b[i] /= a[i * n + i];
    }
    b
}

/// The priors' residuals and their Jacobian rows: second differences along each curve
/// (weight `ws`), the pull to `t0` (weight `wp`).
fn priors(t: &[f64], t0: &[f64], ws: f64, wp: f64) -> (Vec<f64>, Vec<Vec<(usize, f64)>>) {
    let (mut r, mut j) = (Vec::new(), Vec::new());
    for row in 0..NT / NK {
        for k in 1..NK - 1 {
            let i = row * NK + k;
            r.push(ws * (t[i - 1] - 2.0 * t[i] + t[i + 1]));
            j.push(vec![(i - 1, ws), (i, -2.0 * ws), (i + 1, ws)]);
        }
    }
    for i in 0..NP {
        r.push(wp * (t[i] - t0[i]));
        j.push(vec![(i, wp)]);
    }
    (r, j)
}

/// The model's values for measurements `idx` (in order): a tile's cost inside its frame
/// from the frame's pipeline (`timing::tsp_ends`, worked out once a frame), a tile alone
/// as the ISP's and the TSP's work one after the other, the rest by [`model`].
fn models(ms: &[M], idx: &[usize], tab: &Tab) -> Vec<f64> {
    let mut ends: HashMap<*const Features, Vec<f64>> = HashMap::new();
    idx.iter()
        .map(|&i| {
            let m = &ms[i];
            match (m.tile, m.in_frame, m.alone) {
                (Some(k), true, _) => {
                    let e = ends.entry(std::rc::Rc::as_ptr(&m.f)).or_insert_with(|| timing::tsp_ends(&timing::price(&m.f, &tab.c), 0, |_| 1.0));
                    if k == 0 { e[0] - tab.fixed } else { e[k] - e[k - 1] }
                }
                (Some(k), _, true) => {
                    // The tile alone: the pipeline with that tile in it.
                    let w = timing::price(&Features { tiles: vec![m.f.tiles[k].clone()], display_line: m.f.display_line }, &tab.c);
                    *timing::tsp_ends(&w, 0, |_| 1.0).last().unwrap()
                }
                _ => model(m, tab),
            }
        })
        .collect()
}

fn report(ms: &[M], t: &Tab, label: &str) -> f64 {
    let mut groups: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    let mut total = 0.0;
    let all: Vec<usize> = (0..ms.len()).collect();
    let vals = models(ms, &all, t);
    for (m, v) in ms.iter().zip(vals) {
        let e = (v / m.console).ln();
        let g = m.tag.split(':').next().unwrap().to_string() + if m.fit { "" } else { " (held out)" };
        groups.entry(g).or_default().push(e);
        if m.fit {
            total += e * e;
        }
    }
    println!("{label}:");
    for (g, v) in &groups {
        let rms = (v.iter().map(|e| e * e).sum::<f64>() / v.len() as f64).sqrt();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let worst = v.iter().fold(0.0f64, |a, &e| if e.abs() > a.abs() { e } else { a });
        println!("  {g:20} {:3}  rms {:5.1}%  mean {:+5.1}%  worst {:+6.1}%", v.len(), rms * 100.0, mean * 100.0, worst * 100.0);
    }
    total
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let hold: Vec<String> = args.windows(2).filter(|w| w[0] == "--hold").map(|w| w[1].clone()).collect();
    // Measurements left out altogether (tags containing these), and the weight of games'.
    let skip: Vec<String> = args.windows(2).filter(|w| w[0] == "--skip").map(|w| w[1].clone()).collect();
    let game_weight: f64 = args.windows(2).find(|w| w[0] == "--game-weight").map_or(3.0, |w| w[1].parse().unwrap());
    // Rounds 1 and 2 (one cost at a time, the model's foundation) held hardest.
    let anchor_weight: f64 = args.windows(2).find(|w| w[0] == "--anchor-weight").map_or(10.0, |w| w[1].parse().unwrap());
    // Rounds 3 on (one effect each, whole frames).
    let synth_weight: f64 = args.windows(2).find(|w| w[0] == "--synth-weight").map_or(1.0, |w| w[1].parse().unwrap());
    // pvr_suite's scenes (hil/hw/pvr_render_times_*.txt).
    let suite_weight: f64 = args.windows(2).find(|w| w[0] == "--suite-weight").map_or(1.0, |w| w[1].parse().unwrap());
    let iters: usize = args.windows(2).find(|w| w[0] == "--iters").map_or(25, |w| w[1].parse().unwrap());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data = std::fs::read_to_string(root.join("hil/out/texfit/data.txt"))?;
    let mut frames: HashMap<String, (Vram, Vec<u8>)> = HashMap::new();
    // Each frame's features unmasked, and its tiles' places by (x, y).
    let mut whole: HashMap<String, (std::rc::Rc<Features>, HashMap<(u32, u32), usize>)> = HashMap::new();
    let tile_weight: f64 = args.windows(2).find(|w| w[0] == "--tile-weight").map_or(0.2, |w| w[1].parse().unwrap());
    let frame_tile_weight: f64 = args.windows(2).find(|w| w[0] == "--frame-tile-weight").map_or(0.2, |w| w[1].parse().unwrap());
    let mut ms = Vec::new();
    for l in data.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        let (prefix, console, tag) = (f[0], f[2].parse::<f64>()?, f[3]);
        let isp_alone = f[1].starts_with("isp:");
        let in_frame = f[1].starts_with("frame:");
        let alone = f[1].starts_with("alone:");
        let tile_xy = f[1].strip_prefix("tile:").or(f[1].strip_prefix("isp:")).or(f[1].strip_prefix("frame:")).or(f[1].strip_prefix("alone:")).map(|xy| {
            let (x, y) = xy.split_once(',').unwrap();
            (x.parse::<u32>().unwrap(), y.parse::<u32>().unwrap())
        });
        let mask = if tile_xy.is_some() { 0 } else { f[1].parse::<u32>()? };
        if skip.iter().any(|k| k.strip_prefix('=').map_or(tag.contains(k.as_str()), |e| tag == e)) {
            continue;
        }
        if !frames.contains_key(prefix) {
            let p = root.join(prefix);
            let vram = Vram::from_dump64(&std::fs::read(p.with_extension("vram"))?).ok_or_else(|| anyhow::anyhow!("{prefix}: VRAM size"))?;
            frames.insert(prefix.to_string(), (vram, std::fs::read(p.with_extension("regs"))?));
        }
        let (vram, regs) = &frames[prefix];
        if let Some(xy) = tile_xy {
            if !whole.contains_key(prefix) {
                let cfg = accucast_pvr::Config::from_regs(RegDump(regs));
                let at: HashMap<(u32, u32), usize> = accucast_pvr::objlist::regions(vram, cfg.region_base, cfg.region_type2)
                    .into_iter()
                    .filter(|r| r.flush || r.lists.iter().any(|l| l.is_some()))
                    .enumerate()
                    .map(|(i, r)| ((r.tile_x, r.tile_y), i))
                    .collect();
                whole.insert(prefix.to_string(), (std::rc::Rc::new(timing::features(vram, RegDump(regs))), at));
            }
            let (feats, at) = &whole[prefix];
            let Some(&i) = at.get(&xy) else { continue };
            // (Inside the frame a tile's cost turns on the tiles before it too.)
            let of: Vec<&timing::TileFeatures> = if in_frame { feats.tiles.iter().collect() } else { vec![&feats.tiles[i]] };
            let mut keys: Vec<u8> = of.iter().flat_map(|t| t.tex.iter().map(|u| u.key)).collect();
            keys.sort_unstable();
            keys.dedup();
            let tr = of.iter().any(|t| t.tex.iter().any(|u| u.tr));
            ms.push(M { tag: tag.to_string(), console, f: feats.clone(), tile: Some(i), isp_alone, in_frame, alone, keys, tr, fit: !hold.iter().any(|h| tag.starts_with(h.as_str())), weight: if in_frame || alone { frame_tile_weight } else { tile_weight } });
            continue;
        }
        let feats = if mask == 0 {
            timing::features(vram, RegDump(regs))
        } else {
            let mut v = Vram::from_dump64(vram.as_bytes()).unwrap();
            leave_out(&mut v, RegDump(regs), mask);
            timing::features(&v, RegDump(regs))
        };
        let mut keys: Vec<u8> = feats.tiles.iter().flat_map(|t| t.tex.iter().map(|u| u.key)).collect();
        keys.sort_unstable();
        keys.dedup();
        let tr = feats.tiles.iter().any(|t| t.tex.iter().any(|u| u.tr));
        let weight = if tag.starts_with("r1:") || tag.starts_with("r2:") {
            anchor_weight
        } else if tag.starts_with("suite:") {
            suite_weight
        } else if tag.starts_with('r') {
            synth_weight
        } else {
            game_weight
        };
        ms.push(M { tag: tag.to_string(), console, f: std::rc::Rc::new(feats), tile: None, isp_alone: false, in_frame: false, alone: false, keys, tr, fit: !hold.iter().any(|h| tag.starts_with(h.as_str())), weight });
    }
    println!("{} measurements, {} frames", ms.len(), frames.len());
    // Starting values (`--set name=value`) for the terms past the table.
    const NAMES: [&str; 32] = [
        "tr_hide", "tex_entry", "isp_tri", "isp_mod_entry_op", "isp_mod_entry_tr", "isp_mod_tri_op", "isp_mod_tri_tr", "tsp_trmod", "isp_entry",
        "isp_edge", "tr_poly", "tr_row", "tr_pixel", "run_scale", "tsp_vis_entry", "overlap", "isp_sort", "isp_pt", "isp_row",
        "mod_row", "isp_sort_row", "isp_sort_mod", "isp_tile", "tex_cold", "isp_ahead", "mem_stage", "fixed", "isp_hide", "tri_setup", "tri_rows", "tri_free", "mix2",
    ];
    let mut t0 = to_vec(&COSTS);
    for w in args.windows(2).filter(|w| w[0] == "--set") {
        let (k, v) = w[1].split_once('=').ok_or_else(|| anyhow::anyhow!("--set name=value"))?;
        let j = match k {
            "tri_px" => TRIPX,
            "isp_overlap" => OVLP,
            _ => NT + NAMES.iter().position(|n| *n == k).ok_or_else(|| anyhow::anyhow!("--set: no term {k}"))?,
        };
        t0[j] = v.parse()?;
    }
    report(&ms, &from_vec(&t0), "the starting values");
    // Terms held at their starting values (`--fix name`).
    let fixed: Vec<usize> = args
        .windows(2)
        .filter(|w| w[0] == "--fix")
        .map(|w| match w[1].as_str() {
            // (The texture-size factors together.)
            "size" => Ok((SIZE0..SIZE0 + SIZES).collect::<Vec<_>>()),
            "runs" => Ok((RUN0..RUN0 + 8).collect::<Vec<_>>()),
            // Everything but the terms added with pvr_suite's timings (ss_px, presort_tr,
            // pal32_px): fit those alone against the table as it is.
            "old" => Ok((0..SSPX).collect::<Vec<_>>()),
            n => NAMES.iter().position(|m| *m == n).map(|j| vec![NT + j]).ok_or_else(|| anyhow::anyhow!("--fix: no term {}", n)),
        })
        .collect::<anyhow::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    // `--free c,f,l`: a table curve (class, filtered, lower level) fitted although `--fix
    // old` holds the rest.
    let fixed: Vec<usize> = {
        let free: Vec<usize> = args
            .windows(2)
            .filter(|w| w[0] == "--free")
            .flat_map(|w| -> Vec<usize> {
                // A term by name, or a table curve by class,filtered,lower.
                if let Some(j) = NAMES.iter().position(|n| *n == w[1]) {
                    return vec![NT + j];
                }
                match w[1].as_str() {
                    "tri_px" => return vec![TRIPX],
                    _ => {}
                }
                let v: Vec<usize> = w[1].split(',').map(|x| x.parse().unwrap()).collect();
                let at = ((v[0] * 2 + v[1]) * 2 + v[2]) * NK;
                (at..at + NK).collect()
            })
            .collect();
        fixed.into_iter().filter(|j| !free.contains(j)).collect()
    };
    let mut t = t0.clone();
    report(&ms, &Tab::cold(COSTS.clone()), "the table now");
    let fit: Vec<usize> = (0..ms.len()).filter(|&i| ms[i].fit).collect();
    let (ws, wp) = (0.05, 0.01);
    let mut lambda = 1e-3;
    let cost_of = |t: &[f64]| -> f64 {
        let tab = from_vec(t);
        let d: f64 = fit.iter().zip(models(&ms, &fit, &tab)).map(|(&i, v)| ms[i].weight * (v / ms[i].console).ln().powi(2)).sum();
        let (pr, _) = priors(t, &t0, ws, wp);
        d + pr.iter().map(|x| x * x).sum::<f64>()
    };
    let mut cost = cost_of(&t);
    for it in 0..iters {
        let tab = from_vec(&t);
        let base: Vec<f64> = models(&ms, &fit, &tab);
        // The Jacobian of log(model) by finite differences, only where a parameter's row is used.
        let mut jt: Vec<Vec<(usize, f64)>> = vec![Vec::new(); NP];
        for j in 0..NP {
            if fixed.contains(&j) {
                continue;
            }
            let h = (1e-3 * t[j].abs()).max(0.01);
            let mut tp = t.clone();
            tp[j] += h;
            let tab = from_vec(&tp);
            let used: Vec<usize> = (0..fit.len())
                .filter(|&fi| {
                    let i = fit[fi];
                    match key_of(j) {
                        Some(k) => ms[i].keys.contains(&k),
                        None if j == NT => ms[i].tr,
                        None => true,
                    }
                })
                .collect();
            let idx: Vec<usize> = used.iter().map(|&fi| fit[fi]).collect();
            for (&fi, v) in used.iter().zip(models(&ms, &idx, &tab)) {
                let d = ms[fit[fi]].weight.sqrt() * ((v / base[fi]).ln()) / h;
                if d != 0.0 {
                    jt[j].push((fi, d));
                }
            }
        }
        let resid: Vec<f64> = fit.iter().zip(&base).map(|(&i, b)| ms[i].weight.sqrt() * (b / ms[i].console).ln()).collect();
        let (pr, pj) = priors(&t, &t0, ws, wp);
        // Normal equations.
        let mut a = vec![0.0; NP * NP];
        let mut g = vec![0.0; NP];
        let mut col: Vec<Vec<f64>> = vec![vec![0.0; fit.len()]; NP];
        for j in 0..NP {
            for &(fi, d) in &jt[j] {
                col[j][fi] = d;
                g[j] += d * resid[fi];
            }
        }
        for j in 0..NP {
            if jt[j].is_empty() {
                continue;
            }
            for k in j..NP {
                if jt[k].is_empty() {
                    continue;
                }
                let s: f64 = jt[j].iter().map(|&(fi, d)| d * col[k][fi]).sum();
                a[j * NP + k] = s;
                a[k * NP + j] = s;
            }
        }
        for (ri, row) in pr.iter().zip(&pj) {
            if row.iter().any(|(j, _)| fixed.contains(j)) {
                continue;
            }
            for &(j, dj) in row {
                g[j] += dj * ri;
                for &(k, dk) in row {
                    a[j * NP + k] += dj * dk;
                }
            }
        }
        // Try steps, raising the damping until the cost falls.
        loop {
            let mut am = a.clone();
            for j in 0..NP {
                am[j * NP + j] *= 1.0 + lambda;
                am[j * NP + j] += 1e-9;
            }
            let step = solve(am, g.iter().map(|x| -x).collect(), NP);
            let tn: Vec<f64> = t
                .iter()
                .zip(&step)
                .enumerate()
                .map(|(j, (x, d))| if j == NT { (x + d).clamp(0.0, 4.0) } else if j == OVERLAP || j == OVLP { (x + d).clamp(0.0, 1.0) } else if (SIZE0..RUN0).contains(&j) { (x + d).clamp(0.0, 2.0) } else { (x + d).max(0.0) })
                .collect();
            let cn = cost_of(&tn);
            if cn < cost {
                t = tn;
                cost = cn;
                lambda = (lambda / 3.0).max(1e-7);
                break;
            }
            lambda *= 4.0;
            if lambda > 1e6 {
                break;
            }
        }
        println!("iteration {it}: cost {cost:.4}, damping {lambda:.1e}");
        if lambda > 1e6 {
            break;
        }
    }
    let tab = from_vec(&t);
    report(&ms, &tab, "fitted");
    let all: Vec<usize> = (0..ms.len()).collect();
    let mut worst: Vec<(f64, &str, f64, f64)> = ms.iter().zip(models(&ms, &all, &tab)).map(|(m, v)| ((v / m.console).ln(), m.tag.as_str(), v, m.console)).collect();
    // Every measurement, for looking at pairs (a frame and its tex8 copy) and groups.
    let all: String = worst.iter().map(|(e, tag, v, c)| format!("{tag} {v:.0} {c:.0} {:+.2}\n", e * 100.0)).collect();
    std::fs::write(root.join("hil/out/texfit/results.txt"), all)?;
    worst.sort_by(|a, b| b.0.abs().total_cmp(&a.0.abs()));
    println!("worst:");
    for (e, tag, v, c) in worst.iter().take(20) {
        println!("  {tag:28} model {v:9.0} console {c:9.0} {:+6.1}%", e * 100.0);
    }
    println!("tr_hide {:.4} tex_entry {:.2} isp_tri {:.2} isp_mod_entry {:.2?} isp_mod_tri {:.2?} tsp_trmod {:.2}", tab.tr_hide, tab.tex_entry, tab.isp_tri, tab.isp_mod_entry, tab.isp_mod_tri, tab.tsp_trmod);
    println!(
        "isp_entry {:.2} isp_edge {:.2} tr_poly {:.2} tr_row {:.3} tr_pixel {:.3} run_scale {:.3} tsp_vis_entry {:.2} overlap {:.3} isp_sort {:.2} isp_pt {:.0} isp_row {:.2} mod_row {:.2} isp_sort_row {:.3} isp_sort_mod {:.2} isp_tile {:.0}",
        tab.isp_entry, tab.isp_edge, tab.tr_poly, tab.tr_row, tab.tr_pixel, tab.run_scale, tab.tsp_vis_entry, tab.overlap, tab.isp_sort, tab.isp_pt, tab.isp_row,
        tab.mod_row, tab.isp_sort_row, tab.isp_sort_mod, tab.isp_tile
    );
    println!("tex_cold (a textured entry's texture new to the tile) {:.1}", t[WARM]);
    println!("size {:.3?} isp_ahead {:.1} mem_stage {} fixed {:.0} isp_hide {:.0}", &t[SIZE0..SIZE0 + SIZES], t[AHEAD], t[AHEAD + 1], t[AHEAD + 2], t[AHEAD + 3]);
    println!("run_cost {:.3?} run_slack {:.2} ss_px {:.2?} presort_tr {:.4} pal32_px {:.3} tri_px {:.5} isp_overlap {:.4}", &t[RUN0..RUN0 + 7], t[RUN0 + 7], &t[SSPX..SSPX + 2], t[PRESORT], t[PAL32], t[TRIPX], t[OVLP]);
    println!("tri_setup {:.2} tri_rows {:.2} tri_free {:.1} mix2 {:.3}", t[AHEAD + 4], t[AHEAD + 5], t[AHEAD + 6], t[AHEAD + 7]);
    println!("#[rustfmt::skip]\nconst TEX_COST: [[[[f64; KNOTS.len()]; 2]; 2]; CLASSES] = [");
    for (c, name) in tab.cost.iter().zip(timing::CLASS_NAMES) {
        println!("    // {name}\n    [");
        for (f, fname) in c.iter().zip(["point", "bilinear"]) {
            let rows: Vec<String> = f.iter().map(|s| format!("[{}]", s.iter().map(|x| format!("{x:.4}")).collect::<Vec<_>>().join(", "))).collect();
            println!("        [{}], // {fname}: top, lower", rows.join(", "));
        }
        println!("    ],");
    }
    println!("];");
    println!("#[rustfmt::skip]\nconst VQ_SCATTER: [[[f64; KNOTS.len()]; 2]; 2] = [");
    for (f, fname) in tab.vq_scatter.iter().zip(["point", "bilinear"]) {
        let rows: Vec<String> = f.iter().map(|s| format!("[{}]", s.iter().map(|x| format!("{x:.4}")).collect::<Vec<_>>().join(", "))).collect();
        println!("    [{}], // {fname}: top, lower", rows.join(", "));
    }
    println!("];");
    Ok(())
}
