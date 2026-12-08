//! Render a raw (decompressed) capture to unquantised ARGB8888, for fitting
//! framebuffer packing/dither against hardware output.
//!
//! `cargo run --release -p accucast-pvr --example raw_argb -- <dir with pvr_regs.bin, vram_pre.bin> <out.bin>`
//! writes width*height little-endian u32 ARGB pixels.

use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::{Vram, map32};
use accucast_pvr::render::Renderer;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::Path::new(&a[1]);
    let mut regs = std::fs::read(dir.join("pvr_regs.bin")).unwrap();
    let mut vram = std::fs::read(dir.join("vram_pre.bin")).unwrap();
    let g = |regs: &[u8], o: u32| RegDump(regs).get(o);
    let w = ((g(&regs, r::FB_X_CLIP) >> 16) & 0x7FF) + 1;
    let h = ((g(&regs, r::FB_Y_CLIP) >> 16) & 0x3FF) + 1;
    let base = 0x60_0000u32;
    let set = |regs: &mut Vec<u8>, o: u32, v: u32| regs[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
    let ctrl = g(&regs, r::FB_W_CTRL);
    set(&mut regs, r::FB_W_CTRL, (ctrl & !0xF) | 6);
    set(&mut regs, r::FB_W_SOF1, base);
    set(&mut regs, r::FB_W_LINESTRIDE, w * 4 / 8);
    Renderer::new().unwrap().render(&mut vram, RegDump(&regs)).unwrap();
    let vram = Vram::from_dump64(&vram).unwrap();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for i in 0..w * h {
        out.extend_from_slice(&vram.read32_64(map32(base + i * 4)).to_le_bytes());
    }
    std::fs::write(&a[2], out).unwrap();
    println!("{w}x{h}");
}
