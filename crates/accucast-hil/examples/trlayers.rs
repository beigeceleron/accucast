//! Each tile's translucent layering, rasterised per pixel (an analysis tool, not the
//! count): `trlayers <dir>/frame_N <out.tsv>`. A pixel is covered where its centre is
//! inside a triangle (edge functions); the opaque and punch-through polygons are
//! depth-tested into a 1/w buffer (by their own compare mode; the background at the
//! clear depth), then every translucent polygon's pixels are tested against it. Per tile:
//! x y, translucent entries, those with a pixel left, the most layers over a pixel before
//! and after the test, their pixels before and after, and opaque entries.
use accucast_core::pvr_regs::RegDump;
use accucast_core::vram::Vram;
use accucast_pvr::objlist::{self, LIST_OP, LIST_PT, LIST_TR};
use accucast_pvr::param::Poly;
use std::fmt::Write as _;

/// The pixels of tile (bx, by) inside triangle v (centres at +h), with each one's 1/w.
fn raster(v: [(f64, f64, f64); 3], bx: f64, by: f64, h: f64, mut each: impl FnMut(usize, usize, f64)) {
    let area = (v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[2].0 - v[0].0) * (v[1].1 - v[0].1);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    let x0 = (v.iter().map(|p| p.0).fold(f64::MAX, f64::min) - bx - h).floor().max(0.0) as usize;
    let x1 = (v.iter().map(|p| p.0).fold(f64::MIN, f64::max) - bx - h).ceil().min(31.0).max(-1.0) as i64;
    let y0 = (v.iter().map(|p| p.1).fold(f64::MAX, f64::min) - by - h).floor().max(0.0) as usize;
    let y1 = (v.iter().map(|p| p.1).fold(f64::MIN, f64::max) - by - h).ceil().min(31.0).max(-1.0) as i64;
    if x1 < 0 || y1 < 0 {
        return;
    }
    for r in y0..=y1 as usize {
        for c in x0..=x1 as usize {
            let (px, py) = (bx + c as f64 + h, by + r as f64 + h);
            let e = |a: (f64, f64, f64), b: (f64, f64, f64)| ((b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0)) / area;
            let (w0, w1, w2) = (e(v[1], v[2]), e(v[2], v[0]), e(v[0], v[1]));
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                each(r, c, w0 * v[0].2 + w1 * v[1].2 + w2 * v[2].2);
            }
        }
    }
}

fn tris(p: &Poly) -> Vec<[(f64, f64, f64); 3]> {
    let v = |i: usize| (p.verts[i].x as f64, p.verts[i].y as f64, p.verts[i].z as f64);
    let mut t = vec![[v(0), v(1), v(2)]];
    if p.nverts == 4 {
        t.push([v(0), v(2), v(3)]);
    }
    t
}

/// Whether the depth compare `mode` passes for a new 1/w `z` against `old`.
fn passes(mode: u32, z: f64, old: f64) -> bool {
    match mode {
        0 => false,
        1 => z < old,
        2 => z == old,
        3 => z <= old,
        4 => z > old,
        5 => z != old,
        6 => z >= old,
        _ => true,
    }
}

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 3, "usage: trlayers <dir>/frame_N <out.tsv>");
    let vram = Vram::from_dump64(&std::fs::read(format!("{}.vram", a[1]))?).ok_or_else(|| anyhow::anyhow!("VRAM size"))?;
    let regs = std::fs::read(format!("{}.regs", a[1]))?;
    let cfg = accucast_pvr::Config::from_regs(RegDump(&regs));
    let two_vol = cfg.cheap_shadow.is_none();
    let h = if cfg.pixel_center { 0.5 } else { 0.0 };
    let bg = cfg.background(&vram).verts[0].z as f64;
    let mut out = String::from("x\ty\ttr\ttr_vis\tlayers\tlayers_vis\ttr_px\ttr_px_vis\top\n");
    for reg in objlist::regions(&vram, cfg.region_base, cfg.region_type2) {
        if !reg.flush && reg.lists.iter().all(|l| l.is_none()) {
            continue;
        }
        let (bx, by) = (reg.tile_x as f64 * 32.0, reg.tile_y as f64 * 32.0);
        let mut zb = [[bg; 32]; 32];
        let mut n_op = 0;
        for l in [LIST_OP, LIST_PT] {
            let Some(ol) = reg.lists[l] else { continue };
            let mut last = None;
            objlist::for_each(&vram, ol, cfg.param_base, two_vol, |src, read| {
                if last != Some(src.addr) {
                    n_op += 1;
                    last = Some(src.addr);
                }
                let p = read();
                let mode = p.isp.depth_mode();
                for t in tris(&p) {
                    raster(t, bx, by, h, |r, c, z| {
                        if passes(mode, z, zb[r][c]) {
                            zb[r][c] = z;
                        }
                    });
                }
            });
        }
        let (mut layers, mut layers_vis) = ([[0u16; 32]; 32], [[0u16; 32]; 32]);
        let (mut n_tr, mut n_vis, mut px, mut px_vis) = (0, 0, 0, 0);
        if let Some(ol) = reg.lists[LIST_TR] {
            // An entry's pixels (a strip's triangles together), counted once each.
            let mut cur: Option<(u32, [[bool; 32]; 32], [[bool; 32]; 32])> = None;
            let mut close = |e: Option<(u32, [[bool; 32]; 32], [[bool; 32]; 32])>| {
                let Some((_, all, vis)) = e else { return };
                n_tr += 1;
                let mut any = false;
                for r in 0..32 {
                    for c in 0..32 {
                        if all[r][c] {
                            layers[r][c] += 1;
                            px += 1;
                        }
                        if vis[r][c] {
                            layers_vis[r][c] += 1;
                            px_vis += 1;
                            any = true;
                        }
                    }
                }
                n_vis += any as u32;
            };
            objlist::for_each(&vram, ol, cfg.param_base, two_vol, |src, read| {
                if cur.as_ref().is_some_and(|c| c.0 != src.addr) {
                    close(cur.take());
                }
                let e = cur.get_or_insert((src.addr, [[false; 32]; 32], [[false; 32]; 32]));
                let p = read();
                let mode = p.isp.depth_mode();
                for t in tris(&p) {
                    raster(t, bx, by, h, |r, c, z| {
                        e.1[r][c] = true;
                        if passes(mode, z, zb[r][c]) {
                            e.2[r][c] = true;
                        }
                    });
                }
            });
            close(cur.take());
        }
        let max = |m: &[[u16; 32]; 32]| m.iter().flatten().copied().max().unwrap_or(0);
        writeln!(out, "{}\t{}\t{n_tr}\t{n_vis}\t{}\t{}\t{px}\t{px_vis}\t{n_op}", reg.tile_x, reg.tile_y, max(&layers), max(&layers_vis))?;
    }
    std::fs::write(&a[2], out)?;
    Ok(())
}
