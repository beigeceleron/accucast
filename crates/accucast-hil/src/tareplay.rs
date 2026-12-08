//! TA model check. The fixtures hold what the hardware TA
//! left in VRAM but not what the CPU sent it, so this rebuilds a plausible
//! input stream from the hardware's own parameter records and object lists
//! (polygon headers, vertices, list types, strip lengths), feeds it to
//! `accucast_pvr::ta::Ta` on a VRAM with those areas cleared, and compares the
//! parameter buffer and object pointer blocks word for word.
//!
//! What this does and does not prove: tile division, object list entry
//! encoding, strip masks, array merging, OPB linking and the parameter record
//! layout are checked against the hardware. The stream itself is derived from
//! the output, so input parsing is only as good as the manual says.
//! Records the model does not support yet (sprites, modifier volumes) are
//! left out of the replay and the fixture is reported as partial.

use crate::fixture::Fixture;
use accucast_core::pvr_regs as r;
use accucast_core::vram::Vram;
use accucast_pvr::ta::{Ta, TaConfig};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
struct Rec {
    list: usize,
    /// 0 strip, 1 triangle array, 2 quad array
    kind: u8,
    skip: u32,
    shadow: bool,
    /// Highest triangle index seen in strip masks.
    max_tri: u32,
}

/// Result of replaying one fixture through the TA model.
#[derive(Debug, Default)]
pub struct Report {
    pub name: String,
    pub records: usize,
    pub param_words: u32,
    pub param_diff: usize,
    pub ol_diff: usize,
    pub ignored: u32,
    /// Records for which no user tile clip rectangle reproduces the hardware's tiles.
    pub unexplained_clips: usize,
    pub diffs: Vec<String>,
}

/// A fixture and the TA input stream rebuilt from its hardware output.
pub struct Rebuilt {
    pub fx: Fixture,
    pub stream: Vec<u32>,
    /// TA configuration as the fixture's list layout implies it.
    pub cfg: TaConfig,
    pub isp_min: u32,
    pub ol_min: u32,
    pub ol_end: u32,
    pub last_end: u32,
    pub records: usize,
}

/// Rebuild an input stream from the fixture's hardware output, run the TA
/// model on it and compare parameter buffer and object lists word for word.
pub fn replay(name: &str, fixtures: &std::path::Path) -> anyhow::Result<Report> {
    replay_with(name, fixtures, false)
}

/// The same check with the stream the CPU really sent (`ta_stream.bin` in the
/// fixture) instead of the rebuilt one; `None` when the fixture has none.
pub fn replay_real(name: &str, fixtures: &std::path::Path) -> anyhow::Result<Option<Report>> {
    if Fixture::load(fixtures.join(name))?.ta_stream.is_none() {
        return Ok(None);
    }
    replay_with(name, fixtures, true).map(Some)
}

/// The same check with a stream from elsewhere: what a program run on the
/// emulator sent (the `<scene>.ta_stream.bin` its capture code writes).
pub fn replay_stream(name: &str, fixtures: &std::path::Path, stream: Vec<u32>) -> anyhow::Result<Report> {
    replay_inner(name, fixtures, Some(stream))
}

fn replay_with(name: &str, fixtures: &std::path::Path, real: bool) -> anyhow::Result<Report> {
    let stream = if real { Fixture::load(fixtures.join(name))?.ta_stream } else { None };
    replay_inner(name, fixtures, stream)
}

fn replay_inner(name: &str, fixtures: &std::path::Path, given: Option<Vec<u32>>) -> anyhow::Result<Report> {
    let mut report = Report {
        name: name.to_string(),
        ..Default::default()
    };
    let rb = rebuild(name, fixtures, &mut report)?;
    let Rebuilt {
        fx,
        stream,
        cfg,
        isp_min,
        ol_min,
        ol_end,
        last_end,
        records,
    } = rb;
    let stream = given.unwrap_or(stream);
    let hw = Vram::from_dump64(&fx.vram_pre).unwrap();
    // 3. Run the model on a VRAM with the TA's output areas cleared.
    let mut sw = Vram::from_dump64(&fx.vram_pre).unwrap();
    for a in (isp_min..last_end.max(isp_min)).step_by(4) {
        sw.write32_32(a, 0);
    }
    for a in (ol_min..ol_end).step_by(4) {
        sw.write32_32(a, 0);
    }
    let mut ta = Ta::new(cfg);
    ta.list_init(&mut sw);
    ta.feed(&mut sw, &stream);
    // 4. Compare.
    for a in (isp_min..last_end.max(ta.isp_cur)).step_by(4) {
        if hw.read32_32(a) != sw.read32_32(a) {
            report.param_diff += 1;
            if report.diffs.len() < 40 {
                report.diffs.push(format!(
                    "param +{:#x}: hw {:08x} sw {:08x}",
                    a - isp_min,
                    hw.read32_32(a),
                    sw.read32_32(a)
                ));
            }
        }
    }
    for a in (ol_min..ol_end.max(ta.next_opb)).step_by(4) {
        if hw.read32_32(a) != sw.read32_32(a) {
            report.ol_diff += 1;
            if report.diffs.len() < 40 {
                report.diffs.push(format!(
                    "ol +{:#x}: hw {:08x} sw {:08x}",
                    a - ol_min,
                    hw.read32_32(a),
                    sw.read32_32(a)
                ));
            }
        }
    }
    report.records = records;
    report.param_words = (last_end - isp_min) / 4;
    report.ignored = ta.ignored;
    Ok(report)
}

/// Collect the hardware's records and build the stream (steps 1 and 2 of [`replay`]).
pub fn rebuild(
    name: &str,
    fixtures: &std::path::Path,
    report: &mut Report,
) -> anyhow::Result<Rebuilt> {
    let fx = Fixture::load(fixtures.join(name))?;
    let regs = fx.regs();
    let hw = Vram::from_dump64(&fx.vram_pre).unwrap();
    let region = regs.get(r::REGION_BASE);
    let param_base = regs.get(r::PARAM_BASE);
    let two_volume = regs.get(r::FPU_SHAD_SCALE) & 0x100 == 0;
    let alloc = regs.get(r::TA_ALLOC_CTRL);
    let clip = regs.get(r::TA_GLOB_TILE_CLIP);

    // 1. Collect records and the object list extent from the hardware's lists.
    let mut recs: BTreeMap<u32, Rec> = BTreeMap::new();
    // Tiles each record appears in, to reconstruct user tile clip rectangles.
    let mut seen: BTreeMap<u32, BTreeSet<(u32, u32)>> = BTreeMap::new();
    let mut ol_min = u32::MAX;
    let mut blocks: Vec<(u32, usize)> = Vec::new();
    // Every link, by tile: a tile linked to the limit ran out of object list memory.
    let mut links: Vec<((u32, u32), u32)> = Vec::new();
    let mut a = region;
    loop {
        let ctrl = hw.read32_32(a);
        for k in 0..5 {
            let p = hw.read32_32(a + 4 + 4 * k);
            if p & 0x8000_0000 != 0 {
                continue;
            }
            let tile = ((ctrl >> 2) & 0x3F, (ctrl >> 8) & 0x3F);
            let mut q = p & 0xFF_FFFC;
            ol_min = ol_min.min(q);
            blocks.push((q, k as usize));
            for _ in 0..4096 {
                let w = hw.read32_32(q);
                q += 4;
                let addr = param_base + (w & 0x1F_FFFF) * 4;
                let skip = (w >> 21) & 7;
                let shadow = w & (1 << 24) != 0;
                match w >> 29 {
                    0..=3 => {
                        let mask = (w >> 25) & 0x3F;
                        if mask != 0 {
                            let last = 5 - mask.trailing_zeros();
                            seen.entry(addr).or_default().insert(tile);
                            let e = recs.entry(addr).or_insert(Rec {
                                list: k as usize,
                                kind: 0,
                                skip,
                                shadow,
                                max_tri: 0,
                            });
                            e.max_tri = e.max_tri.max(last);
                        }
                    }
                    4 | 5 => {
                        let quad = w >> 29 == 5;
                        let n = if quad { 4 } else { 3 };
                        let count = ((w >> 25) & 0xF) + 1;
                        let hdr = if shadow && two_volume { 5 } else { 3 };
                        let vw = 3 + skip * if shadow && two_volume { 2 } else { 1 };
                        let size = (hdr + n * vw) * 4;
                        for i in 0..count {
                            seen.entry(addr + i * size).or_default().insert(tile);
                            recs.entry(addr + i * size).or_insert(Rec {
                                list: k as usize,
                                kind: if quad { 2 } else { 1 },
                                skip,
                                shadow,
                                max_tri: 0,
                            });
                        }
                    }
                    7 => {
                        if w & (1 << 28) != 0 {
                            break;
                        }
                        q = w & 0xFF_FFFC;
                        blocks.push((q, k as usize));
                        links.push((tile, q));
                    }
                    _ => break,
                }
            }
        }
        if ctrl & 0x8000_0000 != 0 {
            break;
        }
        a += 24;
    }
    let isp_min = *recs.keys().next().unwrap_or(&0);
    // The limit, as far past the object lists' start as the captured registers put it
    // (they hold KallistiOS's other buffer, laid out the same).
    let (ol_base, ol_limit) = (regs.get(r::TA_OL_BASE) & 0x00FF_FFFC, regs.get(r::TA_OL_LIMIT) & 0x00FF_FFFC);
    let ol_limit = (ol_limit > ol_base).then(|| ol_min + (ol_limit - ol_base));
    let ran_out: BTreeSet<(u32, u32)> = links.iter().filter(|l| Some(l.1) == ol_limit).map(|l| l.0).collect();

    // 2. Stream: records in address order, grouped by list.
    let mut stream: Vec<u32> = Vec::new();
    let addrs: Vec<u32> = recs.keys().copied().collect();
    let mut cur_list = usize::MAX;
    let mut closed = [false; 5];
    let mut last_end = isp_min;
    for (i, &addr) in addrs.iter().enumerate() {
        let rec = &recs[&addr];
        if cur_list != rec.list {
            if cur_list != usize::MAX {
                stream.extend([0u32; 8]);
                closed[cur_list] = true;
            }
            cur_list = rec.list;
        }
        if rec.list == 1 || rec.list == 3 {
            // Modifier volume triangle: a header with the volume bit when the
            // ISP word's volume instruction is non-zero, then a 64-byte vertex.
            let isp_w = hw.read32_32(addr);
            let w = |k: u32| hw.read32_32(addr + 4 * k);
            let last = isp_w >> 29 != 0;
            stream.extend([
                4u32 << 29 | (rec.list as u32) << 24 | (last as u32) << 6,
                isp_w,
                w(1),
                w(2),
                0,
                0,
                0,
                0,
            ]);
            let mut p = vec![0u32; 16];
            p[0] = 7 << 29 | (rec.list as u32) << 24 | 1 << 28;
            for k in 0..9 {
                p[1 + k as usize] = w(3 + k);
            }
            stream.extend(p);
            last_end = addr + 12 * 4;
            continue;
        }
        if rec.kind == 2 {
            // Sprite: four stored vertices go back into one 64-byte parameter.
            let isp_w = hw.read32_32(addr);
            let tex = isp_w >> 25 & 1;
            let off = isp_w >> 24 & 1;
            let vw = 3 + rec.skip;
            let w = |v: u32, k: u32| hw.read32_32(addr + (3 + v * vw + k) * 4);
            let cw = 3 + tex;
            let obj = tex << 3 | off << 2 | 1 | (rec.shadow as u32) << 7;
            stream.extend([
                5u32 << 29 | (rec.list as u32) << 24 | obj,
                isp_w,
                hw.read32_32(addr + 4),
                hw.read32_32(addr + 8),
                w(2, cw),
                if tex == 1 && off == 1 {
                    w(2, cw + 1)
                } else {
                    0
                },
                0,
                0,
            ]);
            let mut p = vec![0u32; 16];
            p[0] = 7 << 29 | (rec.list as u32) << 24 | 1 << 28;
            for v in 0..3 {
                for k in 0..3 {
                    p[1 + (3 * v + k) as usize] = w(v, k);
                }
                if tex == 1 {
                    p[13 + v as usize] = w(v, 3);
                }
            }
            p[10] = w(3, 0);
            p[11] = w(3, 1);
            stream.extend(p);
            last_end = addr + (3 + 4 * vw) * 4;
            continue;
        }
        let isp_w = hw.read32_32(addr);
        let tex = isp_w >> 25 & 1;
        let off = isp_w >> 24 & 1;
        let gou = isp_w >> 23 & 1;
        let uv16 = isp_w >> 22 & 1;
        let vol = rec.shadow && two_volume;
        let hdr = if vol { 5 } else { 3 };
        let vw = 3 + rec.skip * if vol { 2 } else { 1 };
        let total_words = match rec.kind {
            1 => hdr + 3 * vw,
            _ => {
                let next = addrs
                    .get(i + 1)
                    .copied()
                    .unwrap_or(addr + (hdr + (rec.max_tri + 3) * vw) * 4);
                (next - addr) / 4
            }
        };
        let nverts = (total_words - hdr) / vw;
        let tris = nverts - 2;
        if nverts < 3 || (total_words - hdr) % vw != 0 {
            anyhow::bail!("{name}: record at {addr:x} has {total_words} words, hdr {hdr}, vw {vw}");
        }
        let code = if rec.kind == 1 {
            0
        } else if tris <= 2 {
            1
        } else if tris <= 4 {
            2
        } else {
            3
        };
        let obj =
            (tex << 3 | off << 2 | gou << 1 | uv16) | (rec.shadow as u32) << 7 | (vol as u32) << 6;
        // User tile clip: pick the mode and rectangle that turn the tiles the
        // polygon's own bounding boxes cover (U) into the set the hardware
        // registered (S): none, inside B(S), or outside B(U \ S).
        let st = &seen[&addr];
        let gx = (clip & 0x3F) as i64;
        let gy = ((clip >> 16) & 0xF) as i64;
        let vtx: Vec<(f32, f32)> = (0..nverts)
            .map(|v| {
                let va = addr + (hdr + v * vw) * 4;
                (
                    f32::from_bits(hw.read32_32(va)),
                    f32::from_bits(hw.read32_32(va + 4)),
                )
            })
            .collect();
        let mut u: BTreeSet<(u32, u32)> = BTreeSet::new();
        for t in 0..tris as usize {
            let tri = &vtx[t..t + 3];
            let xs: Vec<i64> = tri.iter().map(|v| v.0 as i64 >> 5).collect();
            let ys: Vec<i64> = tri.iter().map(|v| v.1 as i64 >> 5).collect();
            let (x0, x1) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
            let (y0, y1) = (*ys.iter().min().unwrap(), *ys.iter().max().unwrap());
            for y in y0.max(0)..=y1.min(gy) {
                for x in x0.max(0)..=x1.min(gx) {
                    u.insert((x as u32, y as u32));
                }
            }
        }
        let bound = |set: &BTreeSet<(u32, u32)>| {
            (
                set.iter().map(|t| t.0).min().unwrap_or(0),
                set.iter().map(|t| t.1).min().unwrap_or(0),
                set.iter().map(|t| t.0).max().unwrap_or(0),
                set.iter().map(|t| t.1).max().unwrap_or(0),
            )
        };
        let in_rect = |t: &(u32, u32), b: (u32, u32, u32, u32)| {
            t.0 >= b.0 && t.0 <= b.2 && t.1 >= b.1 && t.1 <= b.3
        };
        // Tiles that ran out of object list memory lost records without a clip.
        let (mode, rect) = if &u == st || (st.is_subset(&u) && u.difference(st).all(|t| ran_out.contains(t))) {
            (0u32, (0, 0, 0, 0))
        } else {
            let b = bound(st);
            let inside: BTreeSet<_> = u.iter().filter(|t| in_rect(t, b)).copied().collect();
            if &inside == st {
                (2, b)
            } else {
                let diff: BTreeSet<_> = u.difference(st).copied().collect();
                let b = bound(&diff);
                let outside: BTreeSet<_> = u.iter().filter(|t| !in_rect(t, b)).copied().collect();
                if &outside != st {
                    report.unexplained_clips += 1;
                    if report.diffs.len() < 40 {
                        report.diffs.push(format!("record {addr:#x}: no user clip rectangle explains the hardware's tiles (U {} tiles, S {} tiles)", u.len(), st.len()));
                        for y in 0..=gy as u32 {
                            let row: String = (0..=gx as u32)
                                .map(|x| {
                                    if st.contains(&(x, y)) {
                                        '#'
                                    } else if u.contains(&(x, y)) {
                                        '.'
                                    } else {
                                        ' '
                                    }
                                })
                                .collect();
                            report.diffs.push(format!("    {row}"));
                        }
                    }
                }
                (3, b)
            }
        };
        let pcw = 4u32 << 29 | (rec.list as u32) << 24 | 1 << 23 | code << 18 | mode << 16 | obj;
        stream.extend([1u32 << 29, 0, 0, 0, rect.0, rect.1, rect.2, rect.3]);
        let mut g = [0u32; 8];
        g[0] = pcw;
        g[1] = isp_w;
        g[2] = hw.read32_32(addr + 4);
        g[3] = hw.read32_32(addr + 8);
        if vol {
            g[4] = hw.read32_32(addr + 12);
            g[5] = hw.read32_32(addr + 16);
        }
        stream.extend(g);
        for v in 0..nverts {
            let va = addr + (hdr + v * vw) * 4;
            let w = |k: u32| hw.read32_32(va + 4 * k);
            let mut p = vec![0u32; if (tex == 1 && vol) || false { 16 } else { 8 }];
            p[0] = 7 << 29 | (rec.list as u32) << 24 | if v == nverts - 1 { 1 << 28 } else { 0 };
            p[1] = w(0);
            p[2] = w(1);
            p[3] = w(2);
            let mut o = 3;
            if !vol {
                if tex == 1 {
                    p[4] = w(o);
                    o += 1;
                    if uv16 == 0 {
                        p[5] = w(o);
                        o += 1;
                    }
                    p[6] = w(o);
                    o += 1;
                    if off == 1 {
                        p[7] = w(o);
                    }
                } else {
                    p[6] = w(o);
                }
            } else if tex == 1 {
                for k in 0..2 {
                    p[4 + 4 * k] = w(o);
                    o += 1;
                    if uv16 == 0 {
                        p[5 + 4 * k] = w(o);
                        o += 1;
                    }
                    p[6 + 4 * k] = w(o);
                    o += 1;
                    if off == 1 {
                        p[7 + 4 * k] = w(o);
                        o += 1;
                    }
                }
            } else {
                p[4] = w(o);
                p[5] = w(o + 1);
            }
            stream.extend(p);
        }
        last_end = addr + total_words * 4;
    }
    if cur_list != usize::MAX {
        stream.extend([0u32; 8]);
        closed[cur_list] = true;
    }

    let mut cfg = TaConfig {
        isp_base: isp_min,
        isp_limit: u32::MAX,
        ol_base: ol_min,
        ol_limit: u32::MAX,
        next_opb_init: 0,
        tile_x_max: 0,
        tile_y_max: 0,
        opb_words: [0; 5],
        opb_down: false,
        param_base,
    }
    .with_regs(clip, alloc);
    // KOS ends every enabled list it never opened with a blank polygon header
    // and an End Of List (pvr_scene.c); the TA writes those lists' end words then.
    for l in 0..5 {
        if cfg.opb_words[l] != 0 && !closed[l] {
            stream.extend([(l as u32) << 24 | 0x8084_0012, 0, 0, 0, 0, 0, 0, 0]);
            stream.extend([0u32; 8]);
        }
    }
    let init_words: u32 = cfg.opb_words.iter().sum::<u32>() * cfg.tiles();
    cfg.next_opb_init = ol_min + init_words * 4;
    if let Some(l) = ol_limit {
        cfg.ol_limit = l;
    }
    // The object list area includes the additional blocks reached through links.
    let mut ol_end = cfg.next_opb_init;
    for (b, k) in &blocks {
        ol_end = ol_end.max(b + cfg.opb_words[*k] * 4);
    }
    Ok(Rebuilt {
        fx,
        stream,
        cfg,
        isp_min,
        ol_min,
        ol_end,
        last_end,
        records: recs.len(),
    })
}
