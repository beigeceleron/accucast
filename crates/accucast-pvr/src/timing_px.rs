// The count's per-pixel core (included in timing.rs): each tile rasterised, its opaque and
// punch-through polygons depth-tested into a 1/w buffer, its translucent polygons tested
// against that.

/// [`features`] for a run of tiles: rasterised per pixel ([`tile_pixels`], what
/// [`COSTS`] is fitted to).
fn tiles_of(vram: &Vram, cfg: &Config, regions: &[objlist::Region], write: f64, h: f64, two_vol: bool) -> Vec<TileFeatures> {
    tile_pixels(vram, cfg, regions, write, h, two_vol)
}

/// The pixels of tile (`bx`, `by`) whose centres (`h` in) are inside triangle `v`, with
/// their 1/w (linear across the screen): `each(row, column, 1/w)`. A centre on an edge is
/// inside.
fn raster(v: [(f64, f64, f64); 3], bx: f64, by: f64, h: f64, mut each: impl FnMut(usize, usize, f64)) {
    let area = (v[1].0 - v[0].0) * (v[2].1 - v[0].1) - (v[2].0 - v[0].0) * (v[1].1 - v[0].1);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    let xmin = v[0].0.min(v[1].0).min(v[2].0) - bx - h;
    let xmax = v[0].0.max(v[1].0).max(v[2].0) - bx - h;
    let ymin = v[0].1.min(v[1].1).min(v[2].1) - by - h;
    let ymax = v[0].1.max(v[1].1).max(v[2].1) - by - h;
    if xmax < 0.0 || ymax < 0.0 || xmin > 31.0 || ymin > 31.0 {
        return;
    }
    let up = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) < x { t + 1 } else { t }
    };
    let down = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) > x { t - 1 } else { t }
    };
    let (c0, c1) = (up(xmin).max(0), down(xmax).min(31));
    let (r0, r1) = (up(ymin).max(0), down(ymax).min(31));
    if c1 < c0 || r1 < r0 {
        return;
    }
    // The barycentric weights at (column, row) in tile pixels: w_k = a_k c + b_k r + d_k.
    let inv = 1.0 / area;
    let (ox, oy) = (bx + h, by + h);
    let wf = |a: (f64, f64, f64), b: (f64, f64, f64)| {
        // ((b.x - a.x) (py - a.y) - (b.y - a.y) (px - a.x)) / area
        let (dx, dy) = ((b.0 - a.0) * inv, (b.1 - a.1) * inv);
        (-dy, dx, dx * (oy - a.1) - dy * (ox - a.0))
    };
    let w = [wf(v[1], v[2]), wf(v[2], v[0]), wf(v[0], v[1])];
    // 1/w as a plane over the same coordinates.
    let za = w[0].0 * v[0].2 + w[1].0 * v[1].2 + w[2].0 * v[2].2;
    let zb = w[0].1 * v[0].2 + w[1].1 * v[1].2 + w[2].1 * v[2].2;
    let zd = w[0].2 * v[0].2 + w[1].2 * v[1].2 + w[2].2 * v[2].2;
    // Each edge's step a column's reciprocal (none: the edge is level).
    let inv_a = w.map(|(a, _, _)| if a == 0.0 { 0.0 } else { 1.0 / a });
    // Rounding inside the tile without libm (the baseline build has no rounding
    // instruction): x clamped to [-1, 32] first.
    let ceil = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) < x { t + 1 } else { t }
    };
    let floor = |x: f64| {
        let x = x.clamp(-1.0, 32.0);
        let t = x as i32;
        if (t as f64) > x { t - 1 } else { t }
    };
    for r in r0..=r1 {
        let rf = r as f64;
        // The columns where every weight is at least 0 (each is linear in the column).
        let (mut lo, mut hi) = (c0, c1);
        for (k, &(a, b, d)) in w.iter().enumerate() {
            let base = b * rf + d;
            if a == 0.0 {
                if base < 0.0 {
                    hi = lo - 1;
                }
            } else {
                let x = -base * inv_a[k];
                if a > 0.0 {
                    lo = lo.max(ceil(x));
                } else {
                    hi = hi.min(floor(x));
                }
            }
        }
        // (Rounding at the ends: the weights decide, a column either way.)
        let inside = |c: i32| w.iter().all(|&(a, b, d)| a * c as f64 + b * rf + d >= 0.0);
        while lo <= hi && !inside(lo) {
            lo += 1;
        }
        while hi >= lo && !inside(hi) {
            hi -= 1;
        }
        if lo > hi {
            continue;
        }
        while lo > c0 && inside(lo - 1) {
            lo -= 1;
        }
        while hi < c1 && inside(hi + 1) {
            hi += 1;
        }
        for c in lo..=hi {
            each(r as usize, c as usize, za * c as f64 + zb * rf + zd);
        }
    }
}

/// Whether depth compare `mode` passes a new 1/w `z` against the buffer's `old`.
fn depth_passes(mode: u32, z: f64, old: f64) -> bool {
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

/// A shape's triangles (a quad's two) with each vertex's 1/w.
fn shape_tris(p: &Shape) -> ([[(f64, f64, f64); 3]; 2], usize) {
    let v = |i: usize| (p.xy[i].0, p.xy[i].1, p.zs[i]);
    // (A culled polygon is in the lists, but covers nothing.)
    ([[v(0), v(1), v(2)], [v(0), v(2), v(3)]], if p.culled { 0 } else if p.nverts == 4 { 2 } else { 1 })
}

/// Whether a shape's box reaches inside tile (`bx`, `by`), not only to its edge.
fn reaches_inside(p: &Shape, bx: f64, by: f64) -> bool {
    let n = p.nverts.clamp(3, 4);
    let xs = p.xy[..n].iter().map(|q| q.0);
    let ys = p.xy[..n].iter().map(|q| q.1);
    let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
    let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
    x1 > bx && x0 < bx + 32.0 && y1 > by && y0 < by + 32.0
}

/// An entry's vertices: a strip's triangles and two, a quad's four.
fn entry_verts(shapes: &[Shape], tri_shapes: &[u32]) -> u8 {
    let quad = tri_shapes.len() == 1 && shapes[tri_shapes[0] as usize].nverts == 4;
    if quad { 4 } else { (tri_shapes.len() + 2).min(255) as u8 }
}

/// The pixels a surface must show to count as one that shows (`vis_entries`): a 1x1
/// dot a tile costs nothing (round 2's op_dots_1).
const VIS_PIXELS: u32 = 4;

/// [`features`] for a run of tiles, rasterised: the opaque and punch-through polygons
/// depth-tested into a 1/w buffer (each by its own compare mode, the background plane's
/// depth the clear), the owner of each pixel the last that passed; the translucent ones'
/// pixels tested against it (a pass, rows and pixels counted only where they pass; the
/// layers before the test for the ISP's sort). An entry costs the ISP its full rate
/// unless its polygon only reaches the tile's edge.
fn tile_pixels(vram: &Vram, cfg: &Config, regions: &[objlist::Region], write: f64, h: f64, two_vol: bool) -> Vec<TileFeatures> {
    let mut tiles = Vec::with_capacity(regions.len());
    let mut index: std::collections::HashMap<objlist::Source, u32, FastHash> = Default::default();
    let mut shapes: Vec<Shape> = Vec::new();
    let mut scatter: std::collections::HashMap<u32, f32, FastHash> = Default::default();
    let bg_poly = cfg.background(vram);
    let bg = bg_poly.verts[0].z as f64;
    // (The background plane textured: its pixels' samples as an entry's.)
    let bg_samp = Shape::of(&bg_poly, vram, &mut scatter, cfg).samp;
    let mut entries_of: Vec<(u32, Vec<u32>)> = Vec::new();
    // The textures the tile before used, and this one's.
    let (mut prev_tex, mut cur_tex): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    for reg in regions {
        std::mem::swap(&mut prev_tex, &mut cur_tex);
        cur_tex.clear();
        let mut t = Tile { isp: ISP_TILE, tsp: TSP_OPAQUE, mem: write, tr: 0, pt: 0 };
        let mut f = TileFeatures::default();
        let (bx, by) = (reg.tile_x as f64 * 32.0, reg.tile_y as f64 * 32.0);
        let (mut tris, mut entries) = (0u32, 0u32);
        for (k, l) in [objlist::LIST_OP_MOD, objlist::LIST_TR_MOD].into_iter().enumerate() {
            let Some(ol) = reg.lists[l] else { continue };
            let mut last = None;
            objlist::for_each(vram, ol, cfg.param_base, two_vol, |src, read| {
                f.mod_tris[k] += 1;
                if last != Some(src.addr) {
                    f.mod_entries[k] += 1;
                    last = Some(src.addr);
                }
                // The tile's rows the triangle's box reaches.
                let i = *index.entry(src).or_insert_with(|| {
                    shapes.push(Shape::of(&read(), vram, &mut scatter, cfg));
                    shapes.len() as u32 - 1
                });
                let p = &shapes[i as usize];
                let ys = p.xy[..3].iter().map(|q| q.1 - by - h);
                let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
                let xs = p.xy[..3].iter().map(|q| q.0 - bx);
                let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
                if x1 > 0.0 && x0 < 32.0 {
                    let (r0, r1) = (y0.ceil().max(0.0), y1.floor().min(31.0));
                    if r1 >= r0 {
                        f.mod_rows += (r1 - r0 + 1.0) as u32;
                    }
                }
            });
        }
        let mut zb = [bg; 1024];
        let mut owner = [[0u16; 32]; 32];
        // Which triangle shows at each pixel (0 the background; one number a triangle, a
        // strip's apart: the console's tags are by triangle).
        let mut tri_owner = [[0u32; 32]; 32];
        let mut tri_no = 0u32;
        // Each primitive's entry (its owner number; the background's 0).
        let mut prim_entry: Vec<u16> = vec![0];
        // Each opaque or punch-through entry's vertices (the background's 3).
        let mut op_verts: Vec<u8> = vec![3];
        // Each opaque or punch-through entry's first shape (NO_TEX: punch-through's), its
        // owner number its place plus one.
        let mut op_shapes: Vec<u32> = Vec::new();
        let (mut pt_layers, mut pt_cover) = (0u32, 0.0f64);
        let mut layers = [0u8; 1024];
        let mut layers_vis = [0u8; 1024];
        for l in [LIST_OP, LIST_PT, LIST_TR] {
            let Some(ol) = reg.lists[l] else { continue };
            // The list's entries: a polygon's run of triangles (their shapes).
            entries_of.clear();
            objlist::for_each(vram, ol, cfg.param_base, two_vol, |src, read| {
                let i = *index.entry(src).or_insert_with(|| {
                    shapes.push(Shape::of(&read(), vram, &mut scatter, cfg));
                    shapes.len() as u32 - 1
                });
                tris += 1;
                match entries_of.last_mut() {
                    Some(e) if e.0 == src.addr => e.1.push(i),
                    _ => {
                        entries += 1;
                        f.two_vol_entries += (src.form & 8 != 0 && two_vol) as u32;
                        entries_of.push((src.addr, vec![i]));
                    }
                }
            });
            for (_, tri_shapes) in &entries_of {
                let inside = tri_shapes.iter().any(|&i| reaches_inside(&shapes[i as usize], bx, by));
                if inside {
                    f.isp_entries += 1;
                } else {
                    f.isp_edges += 1;
                }
                if l == LIST_TR {
                    f.tr_entries += 1;
                    f.tr_isp_entries += inside as u32;
                    f.tr_extra_tris += tri_shapes.len() as u32 - 1;
                    let mut vis_prims = 0u16;
                    let (mut all, mut vis) = ([0u32; 32], [0u32; 32]);
                    // (An entry's rows once: a strip or a quad is one polygon to the ISP;
                    // round 1's layers, two-triangle strips, cost 126.6 a layer.)
                    let mut rows = 0u32;
                    for &si in tri_shapes {
                        let p = &shapes[si as usize];
                        let (ts, n) = shape_tris(p);
                        // (The primitive's visible pixels in each row: its spans.)
                        let mut span = [0u8; 32];
                        let mut span_rows = 0u32;
                        for tri in &ts[..n] {
                            raster(*tri, bx, by, h, |r, c, z| {
                                rows |= 1 << r;
                                all[r] |= 1 << c;
                                if depth_passes(p.depth, z, zb[r * 32 + c]) {
                                    vis[r] |= 1 << c;
                                    span[r] += 1;
                                    span_rows |= 1 << r;
                                }
                            });
                        }
                        vis_prims += (span_rows != 0) as u16;
                        let (mut m, mut ppx) = (span_rows, 0u32);
                        while m != 0 {
                            let k = span[m.trailing_zeros() as usize] as u32;
                            f.tr_runs[run_class(k)] += 1;
                            ppx += k;
                            m &= m - 1;
                        }
                        if let Some(c) = narrow_class(ppx, span_rows.count_ones()) {
                            f.tr_narrow[c] += 1;
                        }
                    }
                    f.isp_rows += rows.count_ones();
                    f.tr_tri_rows += rows.count_ones();
                    let mut px = 0u32;
                    for r in 0..32 {
                        let (mut a, mut v) = (all[r], vis[r]);
                        while a != 0 {
                            let c = a.trailing_zeros() as usize;
                            layers[r * 32 + c] = layers[r * 32 + c].saturating_add(1);
                            a &= a - 1;
                        }
                        px += v.count_ones();
                        while v != 0 {
                            let c = v.trailing_zeros() as usize;
                            layers_vis[r * 32 + c] = layers_vis[r * 32 + c].saturating_add(1);
                            v &= v - 1;
                        }
                    }
                    if px == 0 {
                        continue;
                    }
                    t.tr += 1;
                    f.vis_tr.push(VisEntry { prims: vis_prims, px: px.min(u16::MAX as u32) as u16, verts: entry_verts(&shapes, tri_shapes) });
                    f.tr_rows += vis.iter().filter(|&&m| m != 0).count() as u32;
                    f.tr_px += px as f64;
                    let p = &shapes[tri_shapes[0] as usize];
                    if let Some(s) = &p.samp {
                        f.tex_entries += 1;
                        f.tex_new += !prev_tex.contains(&s.tcw) as u32;
                        cur_tex.push(s.tcw);
                        let (x, y) = p.middle_in(reg.tile_x, reg.tile_y);
                        f.tex.push(s.uses(s.at(x, y), px as f64, true));
                    }
                    continue;
                }
                // Opaque or punch-through: into the depth buffer.
                op_shapes.push(if l == LIST_PT { NO_TEX } else { tri_shapes[0] });
                let me = op_shapes.len() as u16;
                let mut covered = 0u32;
                let mut rows = 0u32;
                op_verts.push(entry_verts(&shapes, tri_shapes));
                if inside {
                    f.op_entries += 1;
                    f.op_prims += tri_shapes.len() as u32;
                    f.op_verts += entry_verts(&shapes, tri_shapes) as u32;
                } else {
                    f.op_edge_prims += tri_shapes.len() as u32;
                }
                for &si in tri_shapes {
                    let p = &shapes[si as usize];
                    let (ts, n) = shape_tris(p);
                    // (A primitive one tag: a triangle, or a quad array's quad whole.)
                    tri_no += 1;
                    prim_entry.push(me);
                    // The ISP's rows: the tile's that the primitive's box reaches, pixels
                    // of it there or not (pvr_timing's op_layers: a full-screen quad's
                    // two triangles cost every tile 32 rows each).
                    if n > 0 {
                        let nv = p.nverts.clamp(3, 4);
                        let ys = p.xy[..nv].iter().map(|q| q.1 - by - h);
                        let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min), ys.fold(f64::MIN, f64::max));
                        let xs = p.xy[..nv].iter().map(|q| q.0 - bx);
                        let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max));
                        let (r0, r1) = (y0.ceil().max(0.0), y1.floor().min(31.0));
                        if x1 > 0.0 && x0 < 32.0 && r1 >= r0 {
                            f.op_prim_rows += (r1 - r0 + 1.0) as u32;
                        }
                    }
                    for tri in &ts[..n] {
                        raster(*tri, bx, by, h, |r, c, z| {
                            rows |= 1 << r;
                            let at = r * 32 + c;
                            if depth_passes(p.depth, z, zb[at]) {
                                if !p.no_z_write {
                                    zb[at] = z;
                                }
                                covered += (owner[r][c] != me) as u32;
                                owner[r][c] = me;
                                tri_owner[r][c] = tri_no;
                            }
                        });
                    }
                }
                f.isp_rows += rows.count_ones();
                if l == LIST_PT {
                    pt_layers += 1;
                    pt_cover = pt_cover.max(covered.min(1024) as f64 / 1024.0);
                }
            }
        }
        // The opaque surfaces: which show, their runs, their texture samples (each 8x8
        // block of an entry's pixels sampled at their middle).
        let mut shows = vec![0u32; op_shapes.len() + 1];
        let mut blocks: Vec<[(u32, u32, u32); 16]> = vec![[(0, 0, 0); 16]; op_shapes.len() + 1];
        for (r, row) in owner.iter().enumerate() {
            for (c, &o) in row.iter().enumerate() {
                shows[o as usize] += 1;
                let b = &mut blocks[o as usize][r / 8 * 4 + c / 8];
                *b = (b.0 + 1, b.1 + c as u32, b.2 + r as u32);
            }
        }
        // (`ACCUCAST_TAG_DUMP=file`: each tile's maps appended, for analysis: "x y", then a
        // row a line, each pixel "entry.triangle" as numbered here, 0 the background.)
        static TAG_DUMP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(path) = TAG_DUMP.get_or_init(|| std::env::var("ACCUCAST_TAG_DUMP").ok()) {
            use std::io::Write as _;
            let mut text = format!("{} {}\n", reg.tile_x, reg.tile_y);
            for r in 0..32 {
                let row: Vec<String> = (0..32).map(|c| format!("{}.{}", owner[r][c], tri_owner[r][c])).collect();
                text += &row.join(" ");
                text.push('\n');
            }
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = file.write_all(text.as_bytes());
            }
        }
        // The primitives that show (the background one), each visible entry's pixels a
        // primitive, in the order the rows meet them, and the pixel pairs (aligned,
        // across) that show two.
        if tri_no == 0 {
            // (Only the background.)
            f.vis_op.push(VisEntry { prims: 1, px: 1024, verts: op_verts[0] });
        } else {
            f.runs = run_counts(&tri_owner);
            // (Each primitive's pixels and spans.)
            let mut px_of = vec![(0u32, 0u32); tri_no as usize + 1];
            let mut order: Vec<u32> = Vec::new();
            for row in tri_owner.iter() {
                for (c, &o) in row.iter().enumerate() {
                    let n = &mut px_of[o as usize];
                    if n.0 == 0 {
                        order.push(o);
                    }
                    let new = c == 0 || row[c - 1] != o;
                    *n = (n.0 + 1, n.1 + new as u32);
                    if c & 1 == 1 && new {
                        f.mix2 += 1;
                    }
                }
            }
            for &(px, spans) in &px_of[1..] {
                if let Some(c) = narrow_class(px, spans) {
                    f.op_narrow[c] += 1;
                }
            }
            let px_of: Vec<u32> = px_of.into_iter().map(|n| n.0).collect();
            let mut of_entry = vec![(0u32, 0u32); op_shapes.len() + 1];
            for &o in &order {
                let e = &mut of_entry[prim_entry[o as usize] as usize];
                *e = (e.0 + 1, e.1 + px_of[o as usize]);
            }
            for &o in &order {
                let e = prim_entry[o as usize] as usize;
                let (prims, px) = std::mem::take(&mut of_entry[e]);
                if prims > 0 {
                    f.vis_op.push(VisEntry { prims: prims as u16, px: px as u16, verts: op_verts[e] });
                }
            }
        }
        // The background, where it shows, is a surface too.
        f.vis_entries += (shows[0] >= VIS_PIXELS) as u32;
        if let (Some(s), true) = (&bg_samp, shows[0] > 0) {
            f.tex_entries += 1;
            f.tex_new += !prev_tex.contains(&s.tcw) as u32;
            cur_tex.push(s.tcw);
            for &(n, sc, sr) in blocks[0].iter().filter(|b| b.0 > 0) {
                let (x, y) = (bx + sc as f64 / n as f64 + h, by + sr as f64 / n as f64 + h);
                f.tex.push(s.uses(s.at(x, y), n as f64, false));
            }
        }
        for (k, &si) in op_shapes.iter().enumerate() {
            if shows[k + 1] == 0 || si == NO_TEX {
                continue;
            }
            f.vis_entries += (shows[k + 1] >= VIS_PIXELS) as u32;
            let Some(s) = &shapes[si as usize].samp else { continue };
            f.tex_entries += 1;
            f.tex_new += !prev_tex.contains(&s.tcw) as u32;
            cur_tex.push(s.tcw);
            for &(n, sc, sr) in blocks[k + 1].iter().filter(|b| b.0 > 0) {
                let (x, y) = (bx + sc as f64 / n as f64 + h, by + sr as f64 / n as f64 + h);
                f.tex.push(s.uses(s.at(x, y), n as f64, false));
            }
        }
        f.tr_layers = layers.iter().copied().max().unwrap_or(0) as u32;
        f.tr_layers_vis = layers_vis.iter().copied().max().unwrap_or(0) as u32;
        f.presort = cfg.presort || reg.presort;
        t.tsp += PT_LAYERS[pt_layers.min(3) as usize] * pt_cover;
        t.mem += PT_MEM[pt_layers.min(3) as usize] * pt_cover;
        t.pt = pt_layers;
        f.tile = t;
        f.extra_tris = tris - entries;
        tiles.push(f);
    }
    tiles
}
