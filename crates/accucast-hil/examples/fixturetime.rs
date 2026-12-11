//! A fixture's render as the time model sees it, beside the console's
//! (`hil/hw/pvr_render_times_*.txt`, display off): totals over the tiles and what the
//! texturing costs by kind.
//!
//!   cargo run --release -p accucast-hil --example fixturetime -- fixtures/<name> [...]
use accucast_hil::Fixture;
use accucast_pvr::timing::{self, COSTS};

fn console(name: &str) -> Option<(u64, u64)> {
    let mut r: Option<(u64, u64)> = None;
    for e in std::fs::read_dir("hil/hw").ok()?.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        if !f.starts_with("pvr_render_times_") {
            continue;
        }
        for l in std::fs::read_to_string(e.path()).ok()?.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() >= 9 && w[2] == name && w[7] == "disp=0" {
                let t: u64 = w[6].trim_start_matches("tsp=").parse().ok()?;
                r = Some(r.map_or((t, t), |(a, b)| (a.min(t), b.max(t))));
            }
        }
    }
    r
}

fn main() -> anyhow::Result<()> {
    for dir in std::env::args().skip(1) {
        let fx = Fixture::load(&dir)?;
        let vram = accucast_core::vram::Vram::from_dump64(&fx.vram_pre).unwrap();
        let fe = timing::features(&vram, fx.regs());
        let w = timing::price(&fe, &COSTS);
        let done = timing::done_at(&w, 0, |_| false)[2];
        let (isp, tsp, mem): (f64, f64, f64) =
            w.tiles.iter().fold((0.0, 0.0, 0.0), |a, t| (a.0 + t.isp, a.1 + t.tsp, a.2 + t.mem));
        let bound = |f: &dyn Fn(&timing::Tile) -> bool| w.tiles.iter().filter(|t| f(t)).count();
        println!("{}: {} tiles, model {done}, console {:?}", fx.meta.name, w.tiles.len(), console(&fx.meta.name));
        println!(
            "  sums: isp {isp:.0} tsp {tsp:.0} mem {mem:.0}; tiles bound by isp {} tsp {} mem {}; fixed {:.0}",
            bound(&|t| t.isp >= t.tsp && t.isp >= t.mem),
            bound(&|t| t.tsp > t.isp && t.tsp >= t.mem),
            bound(&|t| t.mem > t.isp && t.mem > t.tsp),
            w.fixed
        );
        let mut by: std::collections::BTreeMap<u8, (f64, f64, f64, usize)> = Default::default();
        let mut feats = (0u64, 0u64, 0u64, 0u64, 0f64, 0u64);
        for t in &fe.tiles {
            feats.0 += t.isp_entries as u64;
            feats.1 += t.tex_entries as u64;
            feats.2 += t.vis_entries as u64;
            feats.3 += t.tr_entries as u64;
            feats.4 += t.tr_px;
            feats.5 += t.isp_rows as u64;
            for u in &t.tex {
                let (c, _) = COSTS.price(u);
                let e = by.entry(u.key).or_default();
                e.0 += u.px as f64;
                e.1 += c;
                e.2 += u.lf as f64 * u.px as f64;
                e.3 += 1;
            }
        }
        println!(
            "  isp entries {} rows {} tex entries {} visible entries {} tr entries {} tr px {:.0}",
            feats.0, feats.5, feats.1, feats.2, feats.3, feats.4
        );
        for (k, (px, c, lf, n)) in by {
            println!("  texture key {k:3}: {n:5} uses {px:9.0} px, mean log2 texels/px {:5.2}, {c:9.0} cycles ({:.2}/px)", lf / px, c / px);
        }
    }
    Ok(())
}
