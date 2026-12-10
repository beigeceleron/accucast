//! Read the console's Gouraud colour-plane coefficients out of a fixture.
//!
//! `cargo run --release -p accucast-hil --example colfit -- <fixture>... [--dump DIR]`
//!
//! Needs the debug builds of render.comp (`dbg1..4.spv`, made with -DDBG=n from a copy
//! whose `poly_color` returns the shade index, X2, Y2 and d, and whose `fb_pack`
//! returns them raw) in `$COLFIT_SPV`. For every pixel of an opaque, untextured
//! Gouraud polygon it recomputes the colour on the CPU (the shader's integer path) and
//! keeps the pixels where that equals the Vulkan render. Per polygon and colour
//! channel it then searches the plane's a, b and c on their 16-bit lattice for the
//! offsets that reproduce the console at every kept pixel, and prints them.
//! `--dump` writes per-polygon vertices and the found coefficients for the setup
//! synthesis (experiments/z3).

use accucast_core::vram::{Vram, map32, VRAM_MASK};
use accucast_hil::fb::FbLayout;
use accucast_hil::fixture::Fixture;
use accucast_pvr::fx::{FxPlane, FX_BYTES, FX_A_NEG, FX_A_NEGZERO, FX_C0, FX_SOFT, FX_ZERO};
use accucast_pvr::isp::Plane;
use accucast_pvr::tsp::{expo, pow2, RECIP_SLOPE};
use std::collections::BTreeMap;
use std::path::Path;

fn msb64(v: u64) -> i32 {
    63 - v.leading_zeros() as i32
}

fn floor24(v: i64) -> i64 {
    if v == 0 {
        return 0;
    }
    let neg = v < 0;
    let mag = v.unsigned_abs();
    let k = msb64(mag);
    if k <= 23 {
        return v;
    }
    let drop = (k - 23) as u32;
    let mut m = mag >> drop;
    if neg && mag & ((1 << drop) - 1) != 0 {
        m += 1;
    }
    m <<= drop;
    if neg { -(m as i64) } else { m as i64 }
}

fn fx_ev(p: &FxPlane, x2: u32, y2: u32, d: u32) -> i64 {
    if p.flags & FX_ZERO != 0 {
        return 0;
    }
    if p.flags & FX_C0 != 0 {
        let ax = if p.ma == 0 { 0 } else { (p.ma as i64 * x2 as i64) << p.sa };
        let by = if p.mb == 0 { 0 } else { (p.mb as i64 * y2 as i64) << p.sb };
        let da = if p.ma == 0 { 0 } else { (p.ma as i64 * d as i64) << p.gu };
        return floor24(floor24(ax) + floor24(by)) + da;
    }
    let qx: i64 = if p.flags & FX_A_NEGZERO != 0 || (p.flags & FX_A_NEG != 0 && x2 == 0) {
        -1
    } else if p.ma == 0 || x2 == 0 {
        0
    } else {
        let m = p.ma as i64 * x2 as i64;
        if p.sa >= 0 {
            m << p.sa
        } else if p.sa > -63 {
            m >> (-p.sa)
        } else if m < 0 {
            -1
        } else {
            0
        }
    };
    let by = if p.mb == 0 { 0 } else { (p.mb as i64 * y2 as i64) << p.sb };
    (qx << p.gu) + (by + p.c - p.del) + d as i64 * p.qa
}

/// (M, E): the value M * 2^(E-15), |M| in [2^15, 2^16).
fn bits16(v: i64, u: i32, flr: bool) -> (i64, i32) {
    if v == 0 {
        return (0, 0);
    }
    let neg = v < 0;
    let mag = v.unsigned_abs();
    let mut k = msb64(mag);
    let m = if k > 15 {
        let drop = (k - 15) as u32;
        let mut m = mag >> drop;
        if flr && neg && mag & ((1 << drop) - 1) != 0 {
            m += 1;
            if m == 65536 {
                m >>= 1;
                k += 1;
            }
        }
        m
    } else {
        mag << (15 - k)
    };
    (if neg { -(m as i64) } else { m as i64 }, u + k)
}

/// (R, ez) of the 1/w plane at a sample, or None where the shader fails.
fn recip(z: &FxPlane, x2: u32, y2: u32, d: u32) -> Option<(i64, i32)> {
    let (m, e) = bits16(fx_ev(z, x2, y2, d), z.u, false);
    if m == 0 {
        return None;
    }
    let mm = m.unsigned_abs();
    let t = (1u64 << 32) / (mm & !63) + 1;
    let lo = mm & 63;
    let idx = ((mm - 32768) >> 6).min(511) as usize;
    let rr = ((t * 64 - 1 - RECIP_SLOPE[idx] as u64 * lo) >> 7).min(65535) as i64;
    Some((if m < 0 { -rr } else { rr }, e))
}

fn channel(p: &FxPlane, r: (i64, i32), x2: u32, y2: u32, d: u32) -> u32 {
    let (n, ne) = bits16(fx_ev(p, x2, y2, d), p.u, true);
    let pp = n * r.0;
    let sh = ne - 31 - r.1;
    let v: i64 = if pp == 0 {
        0
    } else if sh >= 0 {
        if sh >= 30 { if pp > 0 { 256 } else { -1 } } else { pp << sh }
    } else if sh > -63 {
        (pp + (1i64 << (-sh - 1))) >> (-sh)
    } else {
        0
    };
    v.clamp(0, 255) as u32
}

fn dither4(x: u32, y: u32) -> u32 {
    const D: [[u32; 2]; 2] = [[1, 3], [2, 0]];
    4 * D[(y & 1) as usize][(x & 1) as usize] + D[((y >> 1) & 1) as usize][((x >> 1) & 1) as usize]
}

/// 8-bit channel value -> the framebuffer field it lands in (565 or 555; `bits` of it).
fn field(v: u32, bits: u32, dith: u32) -> u32 {
    (v + dith).min(255) >> (8 - bits)
}

struct Px {
    x: u32,
    y: u32,
    x2: u32,
    y2: u32,
    d: u32,
    hw: [u32; 3], // fields R, G, B as stored
}

fn read16(vram: &[u8], layout: &FbLayout, x: u32, y: u32) -> u32 {
    let o = layout.pixel_offset32(x, y);
    let rd = |o: u32| {
        let o = o & VRAM_MASK;
        vram[if layout.path64 { o } else { map32(o) } as usize] as u32
    };
    rd(o) | rd(o + 1) << 8
}

fn shade_planes(sh: &[u8], s: usize) -> ([Plane; 11], u32, u32) {
    let rec = &sh[s * accucast_pvr::prep::SHADE_BYTES..];
    let at = 11 * FX_BYTES;
    let u = |i: usize| u32::from_le_bytes(rec[at + 4 * i..at + 4 * i + 4].try_into().unwrap());
    let f = |i: usize| f64::from_bits(u64::from_le_bytes(rec[at + 40 + 8 * i..at + 48 + 8 * i].try_into().unwrap()));
    let pl = std::array::from_fn(|k| Plane { a: f(3 * k), b: f(3 * k + 1), c: f(3 * k + 2) });
    (pl, u(0), u(1))
}

fn pkey(pl: &[Plane]) -> Vec<u64> {
    pl[..5].iter().flat_map(|p| [p.a.to_bits(), p.b.to_bits(), p.c.to_bits()]).collect()
}

fn lat(v: f64, d: i32) -> f64 {
    if v == 0.0 { if d == 0 { v } else { f64::NAN } } else { v + d as f64 * pow2(expo(v) - 15) }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dump = args.iter().position(|a| a == "--dump").map(|i| args[i + 1].clone());
    let names: Vec<&String> = args.iter().enumerate().filter(|(i, a)| !a.starts_with("--") && Some(*i) != args.iter().position(|a| a == "--dump").map(|p| p + 1)).map(|x| x.1).collect();
    let spv = std::env::var("COLFIT_SPV").expect("COLFIT_SPV: directory of dbg1..4.spv");
    let range: i32 = std::env::var("COLFIT_R").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let mut out_lines = Vec::new();
    let mut jl: Vec<String> = Vec::new();
    let (mut tot_px, mut tot_fixed, mut tot_left) = (0usize, 0usize, 0usize);
    for name in names {
        let fx = Fixture::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name))?;
        let layout = FbLayout::from_write_regs(fx.regs());
        let mode = layout.mode;
        let bits: [u32; 3] = match mode {
            accucast_core::pvr_regs::FbPackMode::Rgb565 => [5, 6, 5],
            accucast_core::pvr_regs::FbPackMode::Krgb0555 | accucast_core::pvr_regs::FbPackMode::Argb1555 => [5, 5, 5],
            _ => {
                eprintln!("{name}: framebuffer mode {mode:?} not handled");
                continue;
            }
        };
        let shifts: [u32; 3] = if bits[1] == 6 { [11, 5, 0] } else { [10, 5, 0] };
        let dither = fx.regs().get(accucast_core::pvr_regs::FB_W_CTRL) & 8 != 0;
        let mut vk = fx.vram_pre.clone();
        accucast_pvr::render::Renderer::new()?.render(&mut vk, fx.regs())?;
        let mut dbg = Vec::new();
        for n in 1..=4 {
            // SAFETY: single-threaded here; the renderer reads it in new().
            unsafe { std::env::set_var("ACCUCAST_VK_SPV", format!("{spv}/dbg{n}.spv")) };
            let mut v = fx.vram_pre.clone();
            accucast_pvr::render::Renderer::new()?.render(&mut v, fx.regs())?;
            dbg.push(v);
        }
        unsafe { std::env::remove_var("ACCUCAST_VK_SPV") };
        let vram = Vram::from_dump64(&fx.vram_pre).expect("vram");
        let prep = accucast_pvr::prep::prepare(&vram, fx.regs());
        let nshades = prep.shades.len() / accucast_pvr::prep::SHADE_BYTES;
        let cfg = accucast_pvr::Config::from_regs(fx.regs());
        let mut by_key: std::collections::HashMap<Vec<u64>, accucast_pvr::param::Poly> = Default::default();
        for reg in accucast_pvr::objlist::regions(&vram, cfg.region_base, cfg.region_type2) {
            for ol in reg.lists.iter().flatten() {
                for p in accucast_pvr::objlist::polys(&vram, *ol, cfg.param_base, cfg.cheap_shadow.is_none()) {
                    for q in [p.clone(), p.vol1()] {
                        let sh = accucast_pvr::tsp::Shade::new(&q);
                        let pl = [sh.hz, sh.base[0], sh.base[1], sh.base[2], sh.base[3]];
                        by_key.entry(pkey(&pl)).or_insert(q);
                    }
                }
            }
        }
        // Pixels per shade, kept where the CPU model equals the Vulkan render.
        let mut per: BTreeMap<usize, Vec<Px>> = BTreeMap::new();
        let (mut seen, mut kept) = (0usize, 0usize);
        for y in 0..layout.height {
            for x in 0..layout.width {
                let s = read16(&dbg[0], &layout, x, y) as usize;
                if s >= nshades {
                    continue;
                }
                let (x2, y2, d) = (read16(&dbg[1], &layout, x, y), read16(&dbg[2], &layout, x, y), read16(&dbg[3], &layout, x, y) & 0x7FFF);
                let (pl, isp, tsp) = shade_planes(&prep.shades, s);
                let gouraud = isp & (1 << 23) != 0;
                let texd = isp & (1 << 25) != 0;
                let fogc = (tsp >> 22) & 3;
                if !gouraud || texd || fogc != 2 || tsp & (1 << 21) != 0 {
                    continue;
                }
                let fz: Vec<FxPlane> = pl.iter().map(FxPlane::for_shader).collect();
                if fz[0].flags & FX_SOFT != 0 || fz[1..4].iter().any(|f| f.flags & FX_SOFT != 0) {
                    continue;
                }
                seen += 1;
                let Some(r) = recip(&fz[0], x2, y2, d) else { continue };
                let dth = if dither { dither4(x, y) } else { 0 };
                let dd = [dth >> 1, if bits[1] == 6 { dth >> 2 } else { dth >> 1 }, dth >> 1];
                let px_vk = read16(&vk, &layout, x, y);
                let px_hw = read16(&fx.vram_post, &layout, x, y);
                let get = |px: u32, i: usize| (px >> shifts[i]) & ((1 << bits[i]) - 1);
                // R G B = planes 3 2 1.
                let model: [u32; 3] = std::array::from_fn(|i| field(channel(&fz[3 - i], r, x2, y2, d), bits[i], dd[i]));
                if (0..3).any(|i| model[i] != get(px_vk, i)) {
                    continue;
                }
                kept += 1;
                per.entry(s).or_default().push(Px { x, y, x2, y2, d, hw: std::array::from_fn(|i| get(px_hw, i)) });
            }
        }
        println!("{name}: {seen} Gouraud pixels, {kept} reproduced on the CPU, {} polygons", per.len());
        for (s, pxs) in &per {
            let (pl, _, _) = shade_planes(&prep.shades, *s);
            let fz0 = FxPlane::for_shader(&pl[0]);
            for i in 0..3 {
                let k = 3 - i;
                let dith = |p: &Px| {
                    let dth = if dither { dither4(p.x, p.y) } else { 0 };
                    if i == 1 && bits[1] == 6 { dth >> 2 } else { dth >> 1 }
                };
                let miss = |pp: &Plane| -> Option<usize> {
                    let f = FxPlane::check(pp).ok()?;
                    Some(pxs.iter().filter(|p| {
                        let r = recip(&fz0, p.x2, p.y2, p.d).unwrap();
                        field(channel(&f, r, p.x2, p.y2, p.d), bits[i], dith(p)) != p.hw[i]
                    }).count())
                };
                let base = miss(&pl[k]).unwrap_or(usize::MAX);
                if base == 0 && dump.is_none() {
                    continue;
                }
                tot_px += base;
                let mut best = (base, (0, 0, 0));
                let mut sols = Vec::new();
                for dc in -range..=range {
                    for da in -range..=range {
                        for db in -range..=range {
                            let q = Plane { a: lat(pl[k].a, da), b: lat(pl[k].b, db), c: lat(pl[k].c, dc) };
                            if q.a.is_nan() || q.b.is_nan() || q.c.is_nan() {
                                continue;
                            }
                            let Some(m) = miss(&q) else { continue };
                            if m == 0 {
                                sols.push((da, db, dc));
                            }
                            let cost = |o: (i32, i32, i32)| o.0.abs() + o.1.abs() + o.2.abs();
                            if m < best.0 || (m == best.0 && cost((da, db, dc)) < cost(best.1)) {
                                best = (m, (da, db, dc));
                            }
                        }
                    }
                }
                if best.0 == 0 { tot_fixed += base } else { tot_left += best.0 }
                if let Some(poly) = by_key.get(&pkey(&pl)) {
                    let v: Vec<String> = poly.verts[..3].iter().map(|v| format!("[{},{},{},{}]", v.x.to_bits(), v.y.to_bits(), v.z.to_bits(), v.base)).collect();
                    let so: Vec<String> = sols.iter().map(|o| format!("[{},{},{}]", o.0, o.1, o.2)).collect();
                    jl.push(format!(
                        "{{\"fx\":\"{name}\",\"s\":{s},\"ch\":{},\"miss\":{base},\"px\":{},\"v\":[{}],\"pl\":[{},{},{}],\"z\":[{},{},{}],\"ok\":[{}]}}",
                        3 - i, pxs.len(), v.join(","), pl[k].a.to_bits(), pl[k].b.to_bits(), pl[k].c.to_bits(), pl[0].a.to_bits(), pl[0].b.to_bits(), pl[0].c.to_bits(), so.join(",")
                    ));
                } else {
                    eprintln!("{name} shade {s}: no polygon matched");
                }
                if base == 0 {
                    continue;
                }
                let line = format!(
                    "{name} shade {s} ch {} px {} misses {base} -> {} best (da,db,dc)={:?} solutions {} a={:e} b={:e} c={:e}",
                    ["R", "G", "B"][i], pxs.len(), best.0, best.1, sols.len(), pl[k].a, pl[k].b, pl[k].c
                );
                println!("{line}");
                if !sols.is_empty() {
                    let s_str: Vec<String> = sols.iter().take(12).map(|o| format!("{},{},{}", o.0, o.1, o.2)).collect();
                    println!("    solutions: {}", s_str.join(" "));
                }
                out_lines.push(line);
            }
        }
    }
    println!("total: {tot_px} channel misses; {tot_fixed} fixable by lattice offsets within +-{range}, {tot_left} not");
    if let Some(d) = dump {
        std::fs::write(d, jl.join("\n"))?;
        let _ = &out_lines;
    }
    Ok(())
}
