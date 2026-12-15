//! How long the render-time count takes on a captured frame (host time, the render
//! thread's work): `countbench <dir>/frame_N [reps]`. With `ACCUCAST_COUNT_DUMP=file`, all
//! that the count works out for the frame as text instead (two builds' must be the same).
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let prefix = a.get(1).ok_or_else(|| anyhow::anyhow!("usage: countbench <dir>/frame_N [reps]"))?;
    let reps: u32 = a.get(2).map_or(Ok(20), |s| s.parse())?;
    let vram = Vram::from_dump64(&std::fs::read(format!("{prefix}.vram"))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
    let regs = std::fs::read(format!("{prefix}.regs"))?;
    if let Ok(xy) = std::env::var("ACCUCAST_TILE") {
        // One tile's texture uses and what they cost (x,y as the region array has it).
        let (x, y) = xy.split_once(',').unwrap();
        let (x, y): (u32, u32) = (x.parse()?, y.parse()?);
        let cfg = accucast_pvr::Config::from_regs(RegDump(&regs));
        let at = accucast_pvr::objlist::regions(&vram, cfg.region_base, cfg.region_type2)
            .into_iter()
            .filter(|r| r.flush || r.lists.iter().any(|l| l.is_some()))
            .position(|r| (r.tile_x, r.tile_y) == (x, y))
            .unwrap();
        let f = accucast_pvr::timing::features(&vram, RegDump(&regs));
        let t = &f.tiles[at];
        for u in &t.tex {
            let (ts, m) = accucast_pvr::timing::COSTS.price(u);
            println!("key {:2} ({} {} {}) tri {} tr {} lf {:+.2} px {:5.0} scatter {:.2}  tsp {:7.1} mem {:7.1}", u.key, accucast_pvr::timing::CLASS_NAMES[(u.key >> 2) as usize], if u.key >> 1 & 1 == 1 { "bil" } else { "point" }, if u.key & 1 == 1 { "lower" } else { "top" }, u.tri, u.tr, u.lf, u.px, u.scatter, ts, m);
        }
        println!("tex_entries {} tex_new {}", t.tex_entries, t.tex_new);
        return Ok(());
    }
    if std::env::var_os("ACCUCAST_FEATURES").is_some() {
        // A few tiles' features, for looking at.
        let f = accucast_pvr::timing::features(&vram, RegDump(&regs));
        let mut h = std::collections::BTreeMap::new();
        for t in &f.tiles {
            *h.entry((t.isp_entries, t.extra_tris)).or_insert(0) += 1;
        }
        println!("(entries, extra tris): tiles {h:?}");
        if let Some(t) = f.tiles.get(40) {
            println!("mix2 {} visible entries {} opaque, {} translucent", t.mix2, t.vis_op.len(), t.vis_tr.len());
        }
        for t in f.tiles.iter().skip(40).take(3) {
            let w = accucast_pvr::timing::price_tile(t, &accucast_pvr::timing::COSTS);
            println!("{:?} isp_entries {} edges {} vis {} runs {:?} tr {} tr_px {} rows {} extra_tris {} tex {} | isp {:.0} tsp {:.0} mem {:.0}", t.tile, t.isp_entries, t.isp_edges, t.vis_entries, t.runs, t.tr_entries, t.tr_px, t.isp_rows, t.extra_tris, t.tex.len(), w.isp, w.tsp, w.mem);
        }
        return Ok(());
    }
    if let Ok(path) = std::env::var("ACCUCAST_COUNT_DUMP") {
        // Everything the count works out, as text: the tiles' features (with their
        // steady texel reads) and the work, to compare one build's count with another's.
        use std::io::Write as _;
        let f = accucast_pvr::timing::features(&vram, RegDump(&regs));
        let w = accucast_pvr::timing::work(&vram, RegDump(&regs));
        let mut out = std::io::BufWriter::new(std::fs::File::create(&path)?);
        writeln!(out, "display line {}", f.display_line)?;
        for (i, t) in f.tiles.iter().enumerate() {
            writeln!(out, "tile {i}: {t:?}")?;
        }
        writeln!(out, "work: {w:?}")?;
        return Ok(());
    }
    // (The count prices in its threads: the same as its features priced in order.)
    let (a, b) = (accucast_pvr::timing::work(&vram, RegDump(&regs)), accucast_pvr::timing::price(&accucast_pvr::timing::features(&vram, RegDump(&regs)), &accucast_pvr::timing::COSTS));
    let differ = a.tiles.iter().zip(&b.tiles).filter(|(x, y)| (x.isp, x.tsp, x.mem) != (y.isp, y.tsp, y.mem)).count();
    anyhow::ensure!(a.tiles.len() == b.tiles.len() && differ == 0, "{differ} tiles priced differently in the count's threads");
    let t = std::time::Instant::now();
    let mut s = 0.0;
    for _ in 0..reps {
        let w = accucast_pvr::timing::work(&vram, RegDump(&regs));
        s += w.tiles.len() as f64;
    }
    println!("{:.2} ms a count ({s})", t.elapsed().as_secs_f64() * 1e3 / reps as f64);
    Ok(())
}
