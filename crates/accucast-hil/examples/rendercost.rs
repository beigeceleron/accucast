//! Render-time model, first look: the work in each fixture, counted from the same walk
//! of the region array and object lists the Vulkan renderer prepares from
//! (`accucast_pvr::prep`), against the console's render times for the same scenes
//! (`hil/hw/pvr_render_cycles.txt`, `pvr_suite`'s `@render` mode: CPU cycles from
//! `STARTRENDER` to the TSP's render-done bit, 8 runs).
//!
//! Per-sample counts would need the GPU's per-pixel work, so the sample columns are box
//! areas: the samples each set-up polygon's conservative tile box covers
//! (`prep::tile_box`, an upper bound on the samples inside it), per list and for the
//! textured, filtered and trilinear polygons.
//!
//! Prints one row of totals per scene, writes them to `hil/out/render_cost.csv`, and
//! fits the median time as a linear sum of the columns named on the command line
//! (all of them by default), by least squares on the relative error, with each
//! scene's residual.
//!
//!   cargo run --release -p accucast-hil --example rendercost [-- column ...]

use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;
use accucast_pvr::objlist::{self, LIST_OP, LIST_OP_MOD, LIST_PT, LIST_TR, LIST_TR_MOD};
use accucast_pvr::{Config, isp::Setup, prep::tile_box};
use std::collections::BTreeMap;
use std::path::Path;

const COLUMNS: &[&str] = &[
    "frame", "regions", "flushes", "op_polys", "op_setup", "op_box", "pt_polys", "pt_setup", "pt_box", "tr_polys",
    "tr_setup", "tr_box", "textured_box", "filtered_box", "trilinear_box", "volumes", "fb_bytes",
];

fn features(vram: &Vram, regs: accucast_core::pvr_regs::RegDump<'_>) -> Vec<f64> {
    let cfg = Config::from_regs(regs);
    // Bytes per pixel written out: FB_W_CTRL's packing mode (0555 565 4444 1555, 888, 0888 8888).
    let bpp = match regs.get(accucast_core::pvr_regs::FB_W_CTRL) & 7 {
        0..=3 => 2.0,
        4 => 3.0,
        _ => 4.0,
    };
    let h = if cfg.pixel_center { 0.5 } else { 0.0 };
    let two_vol = cfg.cheap_shadow.is_none();
    let mut f = vec![0.0; COLUMNS.len()];
    let mut add = |name: &str, v: f64| f[COLUMNS.iter().position(|c| *c == name).unwrap()] += v;
    add("frame", 1.0);
    for reg in objlist::regions(vram, cfg.region_base, cfg.region_type2) {
        add("regions", 1.0);
        if reg.flush {
            add("flushes", 1.0);
            add("fb_bytes", 1024.0 * bpp);
        }
        for (l, name) in [(LIST_OP, "op"), (LIST_PT, "pt"), (LIST_TR, "tr"), (LIST_OP_MOD, ""), (LIST_TR_MOD, "")] {
            let Some(ol) = reg.lists[l] else { continue };
            let polys = objlist::polys(vram, ol, cfg.param_base, two_vol);
            if name.is_empty() {
                add("volumes", polys.len() as f64);
                continue;
            }
            add(&format!("{name}_polys"), polys.len() as f64);
            for p in &polys {
                if Setup::new(p, &cfg).is_none() {
                    continue;
                }
                add(&format!("{name}_setup"), 1.0);
                let b = tile_box(p, reg.tile_x, reg.tile_y, h);
                let (c0, c1, r0, r1) = (b & 0xFF, b >> 8 & 0xFF, b >> 16 & 0xFF, b >> 24);
                let area = if c0 > c1 || r0 > r1 { 0.0 } else { ((c1 - c0 + 1) * (r1 - r0 + 1)) as f64 };
                add(&format!("{name}_box"), area);
                if p.isp.texture() {
                    add("textured_box", area);
                    match (p.tsp.0 >> 13) & 3 {
                        0 => {}
                        1 => add("filtered_box", area),
                        _ => {
                            add("filtered_box", area);
                            add("trilinear_box", area);
                        }
                    }
                }
            }
        }
    }
    f
}

/// Least squares by the normal equations (columns scaled to unit size first).
fn fit(rows: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let k = rows[0].len();
    let scale: Vec<f64> = (0..k).map(|j| rows.iter().map(|r| r[j].abs()).fold(0.0, f64::max).max(1e-12)).collect();
    let mut a = vec![vec![0.0; k + 1]; k];
    for (r, &t) in rows.iter().zip(y) {
        for i in 0..k {
            for j in 0..k {
                a[i][j] += r[i] / scale[i] * r[j] / scale[j];
            }
            a[i][k] += r[i] / scale[i] * t;
        }
    }
    for c in 0..k {
        let p = (c..k).max_by(|&i, &j| a[i][c].abs().partial_cmp(&a[j][c].abs()).unwrap())?;
        if a[p][c].abs() < 1e-9 {
            return None;
        }
        a.swap(c, p);
        for r in 0..k {
            if r != c {
                let m = a[r][c] / a[c][c];
                for j in c..=k {
                    a[r][j] -= m * a[c][j];
                }
            }
        }
    }
    Some((0..k).map(|i| a[i][k] / a[i][i] / scale[i]).collect())
}

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("hil/hw/pvr_render_cycles.txt"))?;
    let mut times: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() == 7
            && w[1] == "render"
            && let Some(t) = w[6].strip_prefix("tsp=").and_then(|v| v.parse::<f64>().ok())
        {
            times.entry(w[2].to_string()).or_default().push(t);
        }
    }
    let chosen: Vec<String> = std::env::args().skip(1).collect();
    let cols: Vec<usize> = if chosen.is_empty() {
        (0..COLUMNS.len()).collect()
    } else {
        chosen.iter().map(|c| COLUMNS.iter().position(|k| k == c).unwrap_or_else(|| panic!("no column {c}"))).collect()
    };

    let mut csv = format!("scene,cycles,{}\n", COLUMNS.join(","));
    let mut names = Vec::new();
    let mut rows = Vec::new();
    let mut y = Vec::new();
    for (scene, ts) in &times {
        let dir = root.join("fixtures").join(scene);
        if !dir.exists() {
            continue;
        }
        let fx = Fixture::load(&dir)?;
        let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
        let f = features(&vram, fx.regs());
        let mut s = ts.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = (s[s.len() / 2 - 1] + s[s.len() / 2]) / 2.0;
        csv += &format!("{scene},{median},{}\n", f.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","));
        names.push(scene.clone());
        rows.push(cols.iter().map(|&c| f[c]).collect::<Vec<f64>>());
        y.push(median);
    }
    std::fs::write(root.join("hil/out/render_cost.csv"), &csv)?;
    println!("{} scenes with fixtures and times; columns: {}", names.len(), cols.iter().map(|&c| COLUMNS[c]).collect::<Vec<_>>().join(" "));
    // Relative error: each scene's row and time divided by its time.
    let rel: Vec<Vec<f64>> = rows.iter().zip(&y).map(|(r, t)| r.iter().map(|v| v / t).collect()).collect();
    let Some(b) = fit(&rel, &vec![1.0; y.len()]) else {
        println!("singular: drop a column");
        return Ok(());
    };
    for (&c, v) in cols.iter().zip(&b) {
        println!("  {:10} {:12.3}", COLUMNS[c], v);
    }
    let mut worst = Vec::new();
    let mut sq = 0.0;
    for ((n, r), t) in names.iter().zip(&rows).zip(&y) {
        let p: f64 = r.iter().zip(&b).map(|(a, b)| a * b).sum();
        let e = (p - t) / t;
        sq += e * e;
        worst.push((e.abs(), n.clone(), *t, p));
    }
    worst.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    println!("rms error {:.2}%; worst:", 100.0 * (sq / y.len() as f64).sqrt());
    for (e, n, t, p) in worst.iter().take(12) {
        println!("  {n:24} console {t:10.0} model {p:10.0} ({:+.1}%)", 100.0 * e * if p > t { 1.0 } else { -1.0 });
    }
    Ok(())
}
