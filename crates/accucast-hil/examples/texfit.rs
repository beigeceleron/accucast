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
//! each curve and a weak pull to the table it starts from as priors. Prints each group's
//! error before and after, the worst measurements, the scalar terms (also to
//! `hil/out/texfit/scalars.txt`) and the table as Rust: `hil/tools/texfit_apply.py`
//! copies both into `timing::COSTS` (then `examples/memshare` for the memory's shares).
//!
//!   cargo run --release -p accucast-hil --example texfit -- [options] [--iters 30]
//!
//! - `--only PREFIX`, `--skip PREFIX` (`=tag` exactly): the measurements used; `--hold
//!   PREFIX` leaves tags out of the fit but reports them.
//! - `--fix NAME`, `--free NAME`: a scalar term ([`SCALARS`]), a group (`size`, `runs`,
//!   `bus_vis`, `all`) or, to free, a table curve by `class,filtered,lower`; `--set
//!   NAME=VALUE` a starting value.
//! - `--anchor-weight` (rounds 1-2), `--synth-weight` (the other rounds),
//!   `--game-weight` (replayed frames), `--tile-weight` and `--lab-weight` (tiles' steady
//!   times: games', and the generated grids' from `hil/gen`'s frame 9 on),
//!   `--frame-tile-weight`, `--suite-weight` (pvr_suite's scenes).
//!
//! The order that works: the geometry terms on the untextured measurements alone (the
//! generated grids and rounds 1-5 and 9-12: `--only`, `--fix all`, the terms freed);
//! then the tables with those held; then everything together, each stage from the one
//! before applied.
use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::Vram;
use accucast_pvr::timing::{self, CLASSES, Features, KNOTS, COSTS, Costs};
use std::collections::HashMap;
use std::path::Path;

const NK: usize = KNOTS.len();
/// The table's knots and VQ's scatter curves; the scalar terms ([`SCALARS`]) follow.
const NT: usize = CLASSES * 2 * 2 * NK + 2 * 2 * NK;
/// The scalar terms (`Costs`' fields), by name, after the table's curves.
type Acc = fn(&mut Costs) -> &mut f64;
const SCALARS: &[(&str, Acc)] = &[
    ("tr_hide", |c| &mut c.tr_hide),
    ("tex_entry", |c| &mut c.tex_entry),
    ("isp_mod_entry_op", |c| &mut c.isp_mod_entry[0]),
    ("isp_mod_entry_tr", |c| &mut c.isp_mod_entry[1]),
    ("isp_mod_tri_op", |c| &mut c.isp_mod_tri[0]),
    ("isp_mod_tri_tr", |c| &mut c.isp_mod_tri[1]),
    ("tsp_trmod", |c| &mut c.tsp_trmod),
    ("isp_edge", |c| &mut c.isp_edge),
    ("tr_poly", |c| &mut c.tr_poly),
    ("tr_row", |c| &mut c.tr_row),
    ("tr_pixel", |c| &mut c.tr_pixel),
    ("run_scale", |c| &mut c.run_scale),
    ("overlap", |c| &mut c.overlap),
    ("isp_pt", |c| &mut c.isp_pt),
    ("mod_row", |c| &mut c.mod_row),
    ("isp_sort_mod", |c| &mut c.isp_sort_mod),
    ("tr_base", |c| &mut c.tr_base),
    ("tr_pass", |c| &mut c.tr_pass),
    ("tr_slack", |c| &mut c.tr_slack),
    ("isp_tile", |c| &mut c.isp_tile),
    ("tex_cold", |c| &mut c.tex_cold),
    ("isp_ahead", |c| &mut c.isp_ahead),
    ("mem_stage", |c| &mut c.mem_stage),
    ("fixed", |c| &mut c.fixed),
    ("isp_hide", |c| &mut c.isp_hide),
    ("mix2", |c| &mut c.mix2),
    ("ss_point", |c| &mut c.ss_px[0]),
    ("ss_bilinear", |c| &mut c.ss_px[1]),
    ("presort_tr", |c| &mut c.presort_tr),
    ("pal32_px", |c| &mut c.pal32_px),
    ("isp_fetch", |c| &mut c.isp_fetch),
    ("isp_fetch_free", |c| &mut c.isp_fetch_free),
    ("isp_op_entry", |c| &mut c.isp_op_entry),
    ("isp_prim_row", |c| &mut c.isp_prim_row),
    ("tri_floor", |c| &mut c.tri_floor),
    ("tex_setup", |c| &mut c.tex_setup),
    ("tex_round_0", |c| &mut c.tex_round[0]),
    ("tex_round_1", |c| &mut c.tex_round[1]),
    ("tex_round_2", |c| &mut c.tex_round[2]),
    ("tex_round_3", |c| &mut c.tex_round[3]),
    ("tex_round_4", |c| &mut c.tex_round[4]),
    ("tex_round_5", |c| &mut c.tex_round[5]),
    ("tex_round_6", |c| &mut c.tex_round[6]),
    ("tex_round_7", |c| &mut c.tex_round[7]),
    ("tex_round_8", |c| &mut c.tex_round[8]),
    ("tex_round_9", |c| &mut c.tex_round[9]),
    ("tex_row", |c| &mut c.tex_row),
    ("tex_prim", |c| &mut c.tex_prim),
    ("tex_port", |c| &mut c.tex_port),
    ("tex_old", |c| &mut c.tex_old),
    ("bus_isp", |c| &mut c.bus_isp),
    ("bus_free", |c| &mut c.bus_free),
    ("half_frac", |c| &mut c.half_frac),
    ("crowd", |c| &mut c.crowd),
    ("group", |c| &mut c.group),
    ("group_crowd", |c| &mut c.group_crowd),
    ("isp_span", |c| &mut c.isp_span),
    ("tr_run", |c| &mut c.tr_run),
    ("bus_vis_0", |c| &mut c.bus_vis[0]),
    ("bus_vis_1", |c| &mut c.bus_vis[1]),
    ("bus_vis_2", |c| &mut c.bus_vis[2]),
    ("bus_vis_3", |c| &mut c.bus_vis[3]),
    ("bus_vis_4", |c| &mut c.bus_vis[4]),
    ("bus_vis_5", |c| &mut c.bus_vis[5]),
    ("bus_vis_6", |c| &mut c.bus_vis[6]),
    ("bus_vis_7", |c| &mut c.bus_vis[7]),
    ("bus_vis_8", |c| &mut c.bus_vis[8]),
    ("bus_vis_9", |c| &mut c.bus_vis[9]),
    ("bus_vis_10", |c| &mut c.bus_vis[10]),
    ("bus_vis_11", |c| &mut c.bus_vis[11]),
];
const NS: usize = SCALARS.len();
const NP: usize = NT + NS + SIZES + 8;
/// The texture-size factors (`Costs::size`), held in 0..2.
const SIZES: usize = timing::SIZE_KNOTS.len();
const SIZE0: usize = NT + NS;
/// The run costs (`Costs::run_cost`, then `run_slack`), the last.
const RUN0: usize = SIZE0 + SIZES;

/// A scalar term's place.
fn scalar(name: &str) -> Option<usize> {
    SCALARS.iter().position(|(n, _)| *n == name).map(|j| NT + j)
}

/// The terms a name stands for: a scalar, or a group (`size`, `runs`, `entry_cost`,
/// `all`).
fn terms(name: &str) -> anyhow::Result<Vec<usize>> {
    Ok(match name {
        "size" => (SIZE0..SIZE0 + SIZES).collect(),
        "runs" => (RUN0..RUN0 + 8).collect(),
        "bus_vis" => (0..timing::PPP_BINS).map(|k| scalar(&format!("bus_vis_{k}")).unwrap()).collect(),
        "all" | "old" => (0..NP).collect(),
        n => vec![scalar(n).ok_or_else(|| anyhow::anyhow!("no term {n}"))?],
    })
}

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
    let mut c = t.clone();
    for (_, acc) in SCALARS {
        v.push(*acc(&mut c));
    }
    v.extend_from_slice(&t.size);
    v.extend_from_slice(&t.run_cost);
    v.push(t.run_slack);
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
    for (k, (_, acc)) in SCALARS.iter().enumerate() {
        *acc(&mut t) = v[NT + k];
    }
    t.size.copy_from_slice(&v[SIZE0..SIZE0 + SIZES]);
    t.run_cost.copy_from_slice(&v[RUN0..RUN0 + 7]);
    t.run_slack = v[RUN0 + 7];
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
    let only: Vec<String> = args.windows(2).filter(|w| w[0] == "--only").map(|w| w[1].clone()).collect();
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
    // The generated renders with a regular grid a tile (`hil/gen`'s frames 9 on: one
    // effect each, exact to a few cycles): their tiles' steady times.
    let lab_weight: f64 = args.windows(2).find(|w| w[0] == "--lab-weight").map_or(tile_weight, |w| w[1].parse().unwrap());
    let lab = |tag: &str| tag.strip_prefix("tgen:").and_then(|t| t.split(':').next()).and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n >= 9);
    let frame_tile_weight: f64 = args.windows(2).find(|w| w[0] == "--frame-tile-weight").map_or(0.2, |w| w[1].parse().unwrap());
    let mut ms = Vec::new();
    for l in data.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 4 {
            continue;
        }
        let (prefix, console, tag) = (f[0], f[2].parse::<f64>()?, f[3]);
        // (`--only PREFIX`, any number: just the measurements so tagged.)
        if !only.is_empty() && !only.iter().any(|o| tag.starts_with(o.as_str())) {
            continue;
        }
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
            ms.push(M { tag: tag.to_string(), console, f: feats.clone(), tile: Some(i), isp_alone, in_frame, alone, keys, tr, fit: !hold.iter().any(|h| h.strip_prefix('=').map_or(tag.starts_with(h.as_str()), |e| tag == e)), weight: if in_frame || alone { frame_tile_weight } else if lab(tag) { lab_weight } else { tile_weight } });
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
        ms.push(M { tag: tag.to_string(), console, f: std::rc::Rc::new(feats), tile: None, isp_alone: false, in_frame: false, alone: false, keys, tr, fit: !hold.iter().any(|h| h.strip_prefix('=').map_or(tag.starts_with(h.as_str()), |e| tag == e)), weight });
    }
    println!("{} measurements, {} frames", ms.len(), frames.len());
    // Starting values (`--set name=value`) for the scalar terms.
    let mut t0 = to_vec(&COSTS);
    for w in args.windows(2).filter(|w| w[0] == "--set") {
        let (k, v) = w[1].split_once('=').ok_or_else(|| anyhow::anyhow!("--set name=value"))?;
        let j = scalar(k).ok_or_else(|| anyhow::anyhow!("--set: no term {k}"))?;
        t0[j] = v.parse()?;
    }
    report(&ms, &from_vec(&t0), "the starting values");
    // Terms held at their starting values (`--fix name`, a group's name, or `all`), less
    // those freed again (`--free name`, a group, or a table curve by
    // class,filtered,lower).
    let mut fixed: Vec<usize> = Vec::new();
    for w in args.windows(2).filter(|w| w[0] == "--fix") {
        fixed.extend(terms(&w[1])?);
    }
    for w in args.windows(2).filter(|w| w[0] == "--free") {
        let free: Vec<usize> = match terms(&w[1]) {
            Ok(v) => v,
            Err(_) => {
                let v: Vec<usize> = w[1].split(',').map(|x| x.parse()).collect::<Result<_, _>>().map_err(|_| anyhow::anyhow!("--free: no term {}", w[1]))?;
                anyhow::ensure!(v.len() == 3, "--free class,filtered,lower");
                let at = ((v[0] * 2 + v[1]) * 2 + v[2]) * NK;
                (at..at + NK).collect()
            }
        };
        fixed.retain(|j| !free.contains(j));
    }
    let (overlap, half_frac) = (scalar("overlap").unwrap(), scalar("half_frac").unwrap());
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
                .map(|(j, (x, d))| if j == NT { (x + d).clamp(0.0, 4.0) } else if j == overlap || j == half_frac { (x + d).clamp(0.0, 1.0) } else if (SIZE0..RUN0).contains(&j) { (x + d).clamp(0.0, 2.0) } else { (x + d).max(0.0) })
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
    // The scalar terms, as `Costs`' fields are named (`hil/out/texfit/scalars.txt`:
    // name value, for copying into `timing::COSTS`).
    let mut scalars = String::new();
    for (k, (name, _)) in SCALARS.iter().enumerate() {
        scalars += &format!("{name} {:.4}\n", t[NT + k]);
    }
    scalars += &format!("size {:?}\nrun_cost {:?}\nrun_slack {:.3}\n", &t[SIZE0..SIZE0 + SIZES], &t[RUN0..RUN0 + 7], t[RUN0 + 7]);
    std::fs::write(root.join("hil/out/texfit/scalars.txt"), &scalars)?;
    print!("{scalars}");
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
