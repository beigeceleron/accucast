//! Region array and object list walking.

use crate::param::{Poly, read_poly};
use accucast_core::vram::Vram;

/// One region array entry (one 32x32 tile).
#[derive(Debug, Clone, Copy)]
pub struct Region {
    pub tile_x: u32,
    pub tile_y: u32,
    pub last: bool,
    pub z_clear: bool,
    pub presort: bool,
    pub flush: bool,
    /// Object list pointers: opaque, opaque modvol, translucent,
    /// translucent modvol, punch-through. `None` = empty.
    pub lists: [Option<u32>; 5],
}

pub const LIST_OP: usize = 0;
pub const LIST_OP_MOD: usize = 1;
pub const LIST_TR: usize = 2;
pub const LIST_TR_MOD: usize = 3;
pub const LIST_PT: usize = 4;

/// Walk the region array at `base` (32-bit path). `type2` selects the
/// 6-word format (`FPU_PARAM_CFG` bit 21); type 1 has no punch-through
/// pointer.
pub fn regions(vram: &Vram, base: u32, type2: bool) -> Vec<Region> {
    regions_with(|a| vram.read32_32(a), base, type2)
}

/// [`regions`] of VRAM as `read` reads its words (32-bit path).
pub fn regions_with(mut read: impl FnMut(u32) -> u32, base: u32, type2: bool) -> Vec<Region> {
    let words = if type2 { 6 } else { 5 };
    let mut out = Vec::new();
    let mut a = base;
    // Bound the walk: 64x64 tiles is the hardware maximum.
    for _ in 0..4096 {
        let ctrl = read(a);
        let mut lists = [None; 5];
        for (i, l) in lists.iter_mut().enumerate().take(words - 1) {
            let p = read(a + 4 + i as u32 * 4);
            if p & 0x8000_0000 == 0 {
                *l = Some(p & 0x00FF_FFFC);
            }
        }
        let r = Region {
            tile_x: (ctrl >> 2) & 0x3F,
            tile_y: (ctrl >> 8) & 0x3F,
            last: ctrl & 0x8000_0000 != 0,
            z_clear: ctrl & 0x4000_0000 == 0,
            presort: ctrl & 0x2000_0000 != 0,
            flush: ctrl & 0x1000_0000 == 0,
            lists,
        };
        out.push(r);
        a += words as u32 * 4;
        if r.last {
            break;
        }
    }
    out
}

/// Where a polygon of an object list comes from: its parameters' address, their layout
/// (the skip count, the shadow flag, the vertex count: 0 for a strip) and, in a strip, the
/// triangle's number. In one image of VRAM two polygons from the same source are the same
/// polygon, so a renderer that has read one need not read it again for every tile it
/// is listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Source {
    pub addr: u32,
    pub form: u8,
    pub tri: u8,
}

/// Decode every polygon referenced by the object list at `ol`.
/// `param_base` is `PARAM_BASE`; OL entries hold word offsets from it.
///
/// `two_volume` is false in cheap-shadow mode (see [`read_poly`]).
pub fn polys(vram: &Vram, ol: u32, param_base: u32, two_volume: bool) -> Vec<Poly> {
    let mut out = Vec::new();
    for_each(vram, ol, param_base, two_volume, |_, read| out.push(read()));
    out
}

/// [`polys`], one at a time and in the same order: `each` gets every polygon's
/// [`Source`] and a function that reads it.
pub fn for_each(vram: &Vram, ol: u32, param_base: u32, two_volume: bool, mut each: impl FnMut(Source, &mut dyn FnMut() -> Poly)) {
    let mut a = ol;
    for _ in 0..1 << 16 {
        let w = vram.read32_32(a);
        a += 4;
        let addr = param_base.wrapping_add((w & 0x1F_FFFF) * 4) & 0x7F_FFFF;
        let skip = (w >> 21) & 7;
        let flag = w & (1 << 24) != 0;
        let shadow = flag && two_volume;
        let form = |n: u32| (skip | (flag as u32) << 3 | n << 4) as u8;
        match w >> 29 {
            0..=3 => {
                // Triangle strip: bits 30:25 enable triangles 0..5.
                let mask = (w >> 25) & 0x3F;
                if mask == 0 {
                    continue;
                }
                let last = 5 - mask.trailing_zeros() as usize;
                // The strip's header and vertices, read when a triangle is first asked for.
                let mut strip: Option<(Poly, Vec<_>)> = None;
                for t in 0..=last {
                    if mask & (0x20 >> t) == 0 {
                        continue;
                    }
                    each(Source { addr, form: form(0), tri: t as u8 }, &mut || {
                        let (strip, verts) = strip.get_or_insert_with(|| {
                            let strip = read_poly(vram, addr, skip, flag, two_volume, 0, None);
                            let verts = (0..last + 3).map(|i| crate::param::read_vertex_pair(vram, strip.isp, addr, skip, shadow, i as u32)).collect();
                            (strip, verts)
                        });
                        let mut p = strip.clone();
                        p.nverts = 3;
                        for k in 0..3 {
                            (p.verts[k], p.verts1[k]) = verts[t + k];
                        }
                        if t & 1 == 1 {
                            p.odd = true;
                            p.verts.swap(0, 1);
                            p.verts1.swap(0, 1);
                        }
                        p
                    });
                }
            }
            4 | 5 => {
                let quad = w >> 29 == 5;
                let n = if quad { 4 } else { 3 };
                let count = ((w >> 25) & 0xF) + 1;
                let size = (if shadow { 5 } else { 3 } + n as u32 * (3 + skip * if shadow { 2 } else { 1 })) * 4;
                for i in 0..count {
                    let at = addr + i * size;
                    each(Source { addr: at, form: form(n as u32), tri: 0 }, &mut || read_poly(vram, at, skip, flag, two_volume, n, None));
                }
            }
            7 => {
                if w & (1 << 28) != 0 {
                    break;
                }
                a = w & 0x00FF_FFFC;
            }
            _ => break, // 6: reserved
        }
    }
}
