//! Which TSP planes accucast-pvr's fixed point (fx.rs) refuses in a fixture, and why.
//!   cargo run --release -p accucast-hil --example fxrefused -- fixtures/<name> ...
use accucast_core::vram::Vram;
use accucast_hil::fixture::Fixture;
use accucast_pvr::Config;
use accucast_pvr::objlist;
use accucast_pvr::isp::PolyShade;
use accucast_pvr::fx::FxPlane;
use std::collections::BTreeMap;

fn main() -> anyhow::Result<()> {
    for d in std::env::args().skip(1) {
        let fx = Fixture::load(&d)?;
        let vram = Vram::from_dump64(&fx.vram_pre).unwrap();
        let cfg = Config::from_regs(fx.regs());
        let mut polys = vec![cfg.background(&vram)];
        for reg in objlist::regions(&vram, cfg.region_base, cfg.region_type2) {
            for ol in reg.lists.iter().flatten() {
                polys.extend(objlist::polys(&vram, *ol, cfg.param_base, cfg.cheap_shadow.is_none()));
            }
        }
        let mut why: BTreeMap<String, usize> = BTreeMap::new();
        let mut shown = 0;
        for (i, p) in polys.iter().enumerate() {
            let ps = PolyShade::new(p, &cfg);
            for s in std::iter::once(&ps.vol0).chain(ps.modified.iter()) {
                let isp = s.p.isp;
                let names = ["hz", "r0", "r1", "r2", "r3", "o0", "o1", "o2", "o3", "hu", "hv"];
                let planes = [s.hz, s.base[0], s.base[1], s.base[2], s.base[3], s.offset[0], s.offset[1], s.offset[2], s.offset[3], s.hu, s.hv];
                for (k, pl) in planes.iter().enumerate() {
                    let used = match k {
                        0 => isp.gouraud() || isp.texture(),
                        1..=4 => isp.gouraud(),
                        5..=8 => isp.gouraud() && isp.offset() && isp.texture(),
                        _ => isp.texture(),
                    };
                    if let (true, Err(e)) = (used, FxPlane::check(pl)) {
                        *why.entry(format!("{} {e}", names[k])).or_default() += 1;
                        if shown < 6 {
                            shown += 1;
                            println!("  poly {i}{} {}: a {:e} b {:e} c {:e}: {e}", if i == 0 { " (background)" } else { "" }, names[k], pl.a, pl.b, pl.c);
                        }
                    }
                }
            }
        }
        println!("{}: {} polygons; refused: {why:?}", fx.meta.name, polys.len());
    }
    Ok(())
}
