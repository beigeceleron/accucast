//! A captured or generated render (`frame_N.vram`, `.regs`) drawn by the renderer into a
//! PPM picture: `framepng <dir>/frame_N <out.ppm>` (32-bit framebuffer in free VRAM, so
//! the frame's own is untouched; its size from the clip registers).
use accucast_core::pvr_regs::{self as r, RegDump};
use accucast_core::vram::{Vram, map32};
use accucast_pvr::render::Renderer;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() == 3, "usage: framepng <dir>/frame_N <out.ppm>");
    let mut regs = std::fs::read(format!("{}.regs", a[1]))?;
    let mut vram = std::fs::read(format!("{}.vram", a[1]))?;
    let g = |regs: &[u8], o: u32| RegDump(regs).get(o);
    let w = ((g(&regs, r::FB_X_CLIP) >> 16) & 0x7FF) + 1;
    let h = ((g(&regs, r::FB_Y_CLIP) >> 16) & 0x3FF) + 1;
    // Where nothing of a 640x480 frame's lives in KOS's layouts: the top 2 MB less the
    // picture (1.2 MB at 32 bits).
    let base = 0x80_0000u32 - w * h * 4;
    let set = |regs: &mut Vec<u8>, o: u32, v: u32| regs[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
    let ctrl = g(&regs, r::FB_W_CTRL);
    set(&mut regs, r::FB_W_CTRL, (ctrl & !0xF) | 6);
    set(&mut regs, r::FB_W_SOF1, base);
    set(&mut regs, r::FB_W_LINESTRIDE, w * 4 / 8);
    Renderer::new()?.render(&mut vram, RegDump(&regs))?;
    let vram = Vram::from_dump64(&vram).ok_or_else(|| anyhow::anyhow!("VRAM size"))?;
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for i in 0..w * h {
        let p = vram.read32_64(map32(base + i * 4));
        out.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    std::fs::write(&a[2], out)?;
    Ok(())
}
