//! A captured render (`ACCUCAST_FRAME_DUMP`'s `frame_N.vram`, `.regs`) changed for a
//! replay on the console that isolates part of its cost:
//!   `tex8`: every textured polygon's texture made 8x8 565 twiddled, no mipmaps, no VQ (the
//!   same vertex layout; textures of 16x16 or less cost nothing measurable), so the
//!   console's time is the render without its texture reads.
//!
//!   cargo run --release -p accucast-hil --example framepatch -- <in prefix> <out prefix> tex8
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use accucast_pvr::objlist;
use std::collections::BTreeSet;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 4 && a[3] == "tex8", "usage: framepatch <in prefix> <out prefix> tex8");
    let mut vram = Vram::from_dump64(&std::fs::read(format!("{}.vram", a[1]))?).ok_or_else(|| anyhow::anyhow!("VRAM size"))?;
    let regs = std::fs::read(format!("{}.regs", a[1]))?;
    let cfg = accucast_pvr::Config::from_regs(RegDump(&regs));
    let two_vol = cfg.cheap_shadow.is_none();
    // Every polygon's header (and whether it has a second volume's words), once.
    let mut heads: BTreeSet<(u32, bool)> = BTreeSet::new();
    for reg in objlist::regions(&vram, cfg.region_base, cfg.region_type2) {
        for l in [objlist::LIST_OP, objlist::LIST_PT, objlist::LIST_TR] {
            let Some(ol) = reg.lists[l] else { continue };
            objlist::for_each(&vram, ol, cfg.param_base, two_vol, |src, _| {
                heads.insert((src.addr, src.form & 8 != 0 && two_vol));
            });
        }
    }
    let mut n = 0;
    for &(at, shadow) in &heads {
        let isp = vram.read32_32(at);
        if isp & (1 << 25) == 0 {
            continue;
        }
        n += 1;
        let words: &[(u32, u32)] = if shadow { &[(4, 8), (12, 16)] } else { &[(4, 8)] };
        for &(tsp, tcw) in words {
            let t = vram.read32_32(at + tsp);
            vram.write32_32(at + tsp, t & !0x3F);
            let c = vram.read32_32(at + tcw);
            // Mipmaps, VQ, format, non-twiddled and stride off; 565 (format 1).
            vram.write32_32(at + tcw, (c & !0xFE00_0000) | 1 << 27);
        }
    }
    std::fs::write(format!("{}.vram", a[2]), vram.as_bytes())?;
    std::fs::write(format!("{}.regs", a[2]), &regs)?;
    println!("{} polygons, {n} textured made 8x8", heads.len());
    Ok(())
}
