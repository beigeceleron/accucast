//! What a captured render is made of, for making synthetic scenes like it
//! (`examples/framegen`): `anatomy <dir>/frame_N [...]`, one summary a frame.
//!   - per tile: entries in each list (a polygon's run of triangles in a tile one entry),
//!     the opaque layers' overdraw (pixels covered over 1024), translucent passes;
//!   - per polygon (each once): triangles, screen area, strips' lengths, by list;
//!   - texturing: the share of textured pixels by class and filter, and of texels a pixel
//!     at the level read (the count's `TexUse`), VQ scatter;
//!   - modifier volumes: triangles, their area, entries a tile.
//! Percentiles are p10 / p50 / p90.
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use accucast_pvr::objlist::{self, LIST_OP, LIST_OP_MOD, LIST_PT, LIST_TR, LIST_TR_MOD};
use accucast_pvr::timing::{CLASS_NAMES, features};
use std::collections::{HashMap, HashSet};

fn pct(v: &mut [f64]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    v.sort_by(f64::total_cmp);
    let at = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    format!("{:.0}/{:.0}/{:.0}", at(0.1), at(0.5), at(0.9))
}

fn tri_area(v: &[(f64, f64)]) -> f64 {
    ((v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[2].0 - v[0].0) * (v[1].1 - v[0].1)).abs() / 2.0
}

fn main() -> anyhow::Result<()> {
    for prefix in std::env::args().skip(1) {
        let vram = Vram::from_dump64(&std::fs::read(format!("{prefix}.vram"))?).ok_or_else(|| anyhow::anyhow!("VRAM dump size"))?;
        let regs = std::fs::read(format!("{prefix}.regs"))?;
        let regs = RegDump(&regs);
        let cfg = accucast_pvr::Config::from_regs(regs);
        let two_vol = cfg.cheap_shadow.is_none();
        let regions: Vec<_> = objlist::regions(&vram, cfg.region_base, cfg.region_type2)
            .into_iter()
            .filter(|r| r.flush || r.lists.iter().any(|l| l.is_some()))
            .collect();
        let names = ["opaque", "op-mod", "transl", "tr-mod", "punch"];
        let mut per_tile: [Vec<f64>; 5] = Default::default();
        // Each polygon once (by its parameters' address and strip triangle): its list,
        // its triangles' areas, its strip's length.
        let mut seen: HashSet<(u32, u8, u8)> = HashSet::new();
        let mut area: [Vec<f64>; 5] = Default::default();
        let mut strips: HashMap<u32, u32> = HashMap::new();
        let mut strip_list: HashMap<u32, usize> = HashMap::new();
        let mut textured = [0u32; 2];
        for reg in &regions {
            for l in [LIST_OP, LIST_OP_MOD, LIST_TR, LIST_TR_MOD, LIST_PT] {
                let Some(ol) = reg.lists[l] else {
                    per_tile[l].push(0.0);
                    continue;
                };
                let (mut n, mut last) = (0, None);
                objlist::for_each(&vram, ol, cfg.param_base, two_vol, |src, read| {
                    if last != Some(src.addr) {
                        n += 1;
                        last = Some(src.addr);
                    }
                    if seen.insert((src.addr, src.form, src.tri)) {
                        let p = read();
                        let v: Vec<(f64, f64)> = p.verts[..3].iter().map(|v| (v.x as f64, v.y as f64)).collect();
                        let mut a = tri_area(&v);
                        if p.nverts == 4 {
                            let w: Vec<(f64, f64)> = [0, 2, 3].iter().map(|&i| (p.verts[i].x as f64, p.verts[i].y as f64)).collect();
                            a += tri_area(&w);
                        }
                        area[l].push(a);
                        if src.form >> 4 == 0 {
                            *strips.entry(src.addr).or_default() += 1;
                            strip_list.insert(src.addr, l);
                        }
                        if l != LIST_OP_MOD && l != LIST_TR_MOD {
                            textured[p.isp.texture() as usize] += 1;
                        }
                    }
                });
                per_tile[l].push(n as f64);
            }
        }
        let f = features(&vram, regs);
        println!("== {prefix}: {} tiles, FB_W_CTRL {:08x}, ISP_FEED_CFG {:08x}", regions.len(), regs.get(accucast_core::pvr_regs::FB_W_CTRL), regs.get(accucast_core::pvr_regs::ISP_FEED_CFG));
        println!("  entries a tile p10/p50/p90 and polygons (triangles), their area p10/p50/p90:");
        for l in 0..5 {
            println!("    {:7} {:>11}  {:6} tris  area {:>11}", names[l], pct(&mut per_tile[l].clone()), area[l].len(), pct(&mut area[l].clone()));
        }
        let mut lens: [Vec<f64>; 5] = Default::default();
        for (a, n) in &strips {
            lens[strip_list[a]].push(*n as f64);
        }
        println!("  strips' triangles (enabled in a tile's entries, at most 6) by list: {}", (0..5).map(|l| format!("{} {}", names[l], pct(&mut lens[l]))).collect::<Vec<_>>().join(", "));
        println!("  polygons textured: {} of {}", textured[1], textured[0] + textured[1]);
        let mut passes: Vec<f64> = f.tiles.iter().map(|t| t.tile.tr as f64).collect();
        let mut pt: Vec<f64> = f.tiles.iter().map(|t| t.tile.pt as f64).collect();
        let mut mods: Vec<f64> = f.tiles.iter().map(|t| (t.mod_tris[0] + t.mod_tris[1]) as f64).collect();
        println!("  a tile: translucent passes {}, punch-through layers {}, modifier triangles {}", pct(&mut passes), pct(&mut pt), pct(&mut mods));
        // Texturing, by textured pixels.
        let mut by: HashMap<(u8, bool), f64> = HashMap::new();
        let mut lf_hist = [0f64; 8];
        let (mut px, mut scatter) = (0f64, 0f64);
        for t in &f.tiles {
            for u in &t.tex {
                let p = u.px as f64;
                px += p;
                *by.entry((u.key >> 2, u.key >> 1 & 1 == 1)).or_default() += p;
                let b = ((u.lf + 4.0).floor() as i32).clamp(0, 7) as usize;
                lf_hist[b] += p;
                scatter += u.scatter as f64 * p;
            }
        }
        let mut keys: Vec<_> = by.into_iter().collect();
        keys.sort_by(|a, b| b.1.total_cmp(&a.1));
        println!(
            "  textured pixels {px:.0} ({:.2} a screen pixel): {}",
            px / (regions.len() as f64 * 1024.0),
            keys.iter().map(|((c, b), p)| format!("{} {} {:.0}%", CLASS_NAMES[*c as usize], if *b { "bil" } else { "point" }, p / px * 100.0)).collect::<Vec<_>>().join(", ")
        );
        println!(
            "  texels a pixel (log2, at the level read) <-3 -3 -2 -1 0 1 2 3+: {}; VQ scatter {:.2}",
            lf_hist.iter().map(|p| format!("{:.0}%", p / px * 100.0)).collect::<Vec<_>>().join(" "),
            scatter / px.max(1.0)
        );
        let mut over: Vec<f64> = Vec::new();
        for reg in &regions {
            let Some(ol) = reg.lists[LIST_OP] else {
                over.push(0.0);
                continue;
            };
            let mut a = 0.0;
            objlist::for_each(&vram, ol, cfg.param_base, two_vol, |_, read| {
                let p = read();
                let (bx, by) = (reg.tile_x as f64 * 32.0, reg.tile_y as f64 * 32.0);
                // Each triangle's area inside the tile (by its box clipped: an upper bound).
                let xs = p.verts[..p.nverts.clamp(3, 4)].iter().map(|v| v.x as f64);
                let ys = p.verts[..p.nverts.clamp(3, 4)].iter().map(|v| v.y as f64);
                let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min).max(bx), xs.fold(f64::MIN, f64::max).min(bx + 32.0));
                let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min).max(by), ys.fold(f64::MIN, f64::max).min(by + 32.0));
                a += ((x1 - x0).max(0.0) * (y1 - y0).max(0.0)).min(1024.0) * if p.nverts == 4 { 1.0 } else { 0.5 };
            });
            over.push(a / 1024.0 * 100.0);
        }
        println!("  opaque overdraw a tile (covered over the tile, %, by triangles' boxes): {}", pct(&mut over));
    }
    Ok(())
}
