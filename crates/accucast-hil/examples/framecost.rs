//! A captured render (`ACCUCAST_FRAME_DUMP`'s `frame_N.vram` and `.regs`): the model's
//! time for it and what it charges for texturing, by kind of texture.
//!
//!   cargo run --release -p accucast-hil --example framecost -- <dir>/frame_N
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;

fn main() -> anyhow::Result<()> {
    let prefix = std::env::args().nth(1).ok_or_else(|| anyhow::anyhow!("usage: framecost <dir>/frame_N"))?;
    let vram = Vram::from_dump64(&std::fs::read(format!("{prefix}.vram"))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
    let regs = std::fs::read(format!("{prefix}.regs"))?;
    let regs = RegDump(&regs);
    let w = accucast_pvr::timing::work(&vram, regs);
    let done = accucast_pvr::timing::done_at(&w, 0, |_| false);
    println!("{} tiles; TSP done {} (display off)", w.tiles.len(), done[2]);
    // Entries in each list over the tiles (a strip or polygon's instance in a tile).
    let cfg = accucast_pvr::Config::from_regs(regs);
    let mut n = [0u64; 5];
    for reg in accucast_pvr::objlist::regions(&vram, cfg.region_base, cfg.region_type2) {
        for (l, c) in n.iter_mut().enumerate() {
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
    }
    let fe = accucast_pvr::timing::features(&vram, regs);
    let pt_tiles = fe.tiles.iter().filter(|t| t.tile.pt > 0).count();
    let mods: u32 = fe.tiles.iter().map(|t| t.mod_entries[0] + t.mod_entries[1]).sum();
    println!("tiles with punch-through {pt_tiles}; modifier entries {mods}");
    let mut sc: Vec<(f32, f32)> = Vec::new();
    for t in &fe.tiles {
        for u in t.tex.iter().filter(|u| u.key >> 2 == 4) {
            sc.push((u.scatter, u.px));
        }
    }
    if !sc.is_empty() {
        let px: f32 = sc.iter().map(|x| x.1).sum();
        let mean = sc.iter().map(|x| x.0 * x.1).sum::<f32>() / px;
        let mut hist = [0f32; 5];
        for &(s, p) in &sc {
            hist[((s * 5.0) as usize).min(4)] += p / px;
        }
        println!("VQ pixels {px:.0}, scatter mean {mean:.2}, share by fifths {hist:.2?}");
    }
    println!("entries: opaque {} opaque modifier {} translucent {} translucent modifier {} punch-through {}", n[0], n[1], n[2], n[3], n[4]);
    for (d, px, c) in accucast_pvr::timing::texture_histogram(&vram, regs).iter().take(25) {
        println!("{c:10.0} cycles {px:9.0} px  {:5.2}/px  {d}", c / px.max(1.0));
    }
    Ok(())
}
