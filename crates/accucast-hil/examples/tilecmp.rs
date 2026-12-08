//! A captured render's tiles, the model's against the console's (`hil/tests/frame_replay`
//! with TILES: each region-array entry alone, and TILE_REPS times over):
//!   tilecmp <dir>/frame_N <records.txt> [out.tsv]
//! Prints how the model's per-tile cost (the longest of its ISP, TSP and memory parts)
//! compares with the console's steady per-tile cost (the repeats' time over one), and
//! writes a row a tile for looking further: tile x y, the model's isp tsp mem, the
//! console's steady cost and its ISP done / TSP done for the tile alone, then what the
//! tile has (entries by list, translucent passes, punch-through layers, modifier entries
//! and triangles, textured pixels).
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use std::collections::HashMap;
use std::fmt::Write as _;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 3, "usage: tilecmp <dir>/frame_N <records.txt> [out.tsv]");
    let vram = Vram::from_dump64(&std::fs::read(format!("{}.vram", a[1]))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
    let regs = std::fs::read(format!("{}.regs", a[1]))?;
    let regs = RegDump(&regs);
    let cfg = accucast_pvr::Config::from_regs(regs);
    let f = accucast_pvr::timing::features(&vram, regs);
    let w = accucast_pvr::timing::price(&f, &accucast_pvr::timing::COSTS);
    // The tiles in the count's order: the region array's entries less KOS's empty first.
    let regions: Vec<_> = accucast_pvr::objlist::regions(&vram, cfg.region_base, cfg.region_type2)
        .into_iter()
        .filter(|r| r.flush || r.lists.iter().any(|l| l.is_some()))
        .collect();
    anyhow::ensure!(regions.len() == w.tiles.len(), "{} regions, {} tiles counted", regions.len(), w.tiles.len());
    // The console's records: T <entry> <x> <y> <reps> <video> <isp> <tsp>, by (x, y).
    let mut hw: HashMap<(u32, u32), [Option<(u64, u64)>; 2]> = HashMap::new();
    let text = String::from_utf8_lossy(&std::fs::read(&a[2])?).into_owned();
    let mut reps = 0;
    for l in text.lines() {
        let v: Vec<&str> = l.split_whitespace().collect();
        if v.len() != 8 || v[0] != "T" {
            continue;
        }
        let Ok(n): Result<Vec<u64>, _> = v[1..].iter().map(|s| s.parse::<u64>()).collect() else { continue };
        let e = hw.entry((n[1] as u32, n[2] as u32)).or_default();
        if n[3] == 1 {
            e[0] = Some((n[5], n[6]));
        } else {
            e[1] = Some((n[5], n[6]));
            reps = n[3];
        }
    }
    anyhow::ensure!(reps > 1, "no repeated tiles in {}", a[2]);
    let mut out = String::from("x\ty\tisp\ttsp\tmem\thw\thw_isp1\thw_tsp1\top\topmod\ttr\ttrmod\tpt\tpasses\tpt_layers\tmod_entries\tmod_tris\ttex_px\tisp_entries\tisp_edges\tvis_entries\ttr_entries\ttr_layers\ttr_layers_vis\ttr_px\ttr_rows\truns\textra_tris\tisp_rows\tmod_rows\ttr_tri_rows\ttwo_vol\n");
    let (mut sum_m, mut sum_h, mut sq, mut n) = (0.0, 0.0, 0.0, 0);
    for ((reg, t), tf) in regions.iter().zip(&w.tiles).zip(&f.tiles) {
        let Some([Some(one), Some(many)]) = hw.get(&(reg.tile_x, reg.tile_y)) else { continue };
        let steady = (many.1 as f64 - one.1 as f64) / (reps - 1) as f64;
        let model = t.isp.max(t.tsp).max(t.mem);
        // Entries in each list (a polygon's run of triangles one entry).
        let mut entries = [0u32; 5];
        for (l, c) in entries.iter_mut().enumerate() {
            if let Some(ol) = reg.lists[l] {
                let mut last = None;
                accucast_pvr::objlist::for_each(&vram, ol, cfg.param_base, cfg.cheap_shadow.is_none(), |src, _| {
                    if last != Some(src.addr) {
                        *c += 1;
                        last = Some(src.addr);
                    }
                });
            }
        }
        let tex_px: f32 = tf.tex.iter().map(|u| u.px).sum();
        writeln!(
            out,
            "{}\t{}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.0}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.0}\t{}\t{:.1}\t{}\t{}\t{}\t{}\t{}",
            reg.tile_x,
            reg.tile_y,
            t.isp,
            t.tsp,
            t.mem,
            steady,
            one.0,
            one.1,
            entries[0],
            entries[1],
            entries[2],
            entries[3],
            entries[4],
            t.tr,
            t.pt,
            tf.mod_entries[0] + tf.mod_entries[1],
            tf.mod_tris[0] + tf.mod_tris[1],
            tex_px,
            tf.isp_entries,
            tf.isp_edges,
            tf.vis_entries,
            tf.tr_entries,
            tf.tr_layers,
            tf.tr_layers_vis,
            tf.tr_px,
            tf.tr_rows,
            accucast_pvr::timing::run_cost(&tf.runs, &accucast_pvr::timing::COSTS),
            tf.extra_tris,
            tf.isp_rows,
            tf.mod_rows,
            tf.tr_tri_rows,
            tf.two_vol_entries
        )?;
        sum_m += model;
        sum_h += steady;
        sq += (model / steady).ln().powi(2);
        n += 1;
    }
    println!("{n} tiles: model {sum_m:.0}, console {sum_h:.0} ({:+.1}%); per tile rms {:.1}%", (sum_m / sum_h - 1.0) * 100.0, (sq / n as f64).sqrt() * 100.0);
    if let Some(p) = a.get(3) {
        std::fs::write(p, out)?;
    }
    Ok(())
}
