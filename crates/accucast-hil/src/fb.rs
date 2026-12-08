//! Framebuffer extraction from a VRAM image using the PVR write registers.

use anyhow::{Result, bail};
use accucast_core::pvr_regs::{self as r, FbPackMode, RegDump};
use accucast_core::vram::map32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FbLayout {
    /// VRAM offset of pixel (0,0): a 32-bit-path offset, or a 64-bit-path
    /// (physical) offset when `path64` is set.
    pub base32: u32,
    /// `FB_W_SOF1` bit 24: render-to-texture writes go through the 64-bit path.
    pub path64: bool,
    /// Bytes per line.
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub mode: FbPackMode,
}

impl FbLayout {
    /// Render-target layout described by `FB_W_*` registers.
    pub fn from_write_regs(regs: RegDump) -> Self {
        let x_clip = regs.get(r::FB_X_CLIP);
        let y_clip = regs.get(r::FB_Y_CLIP);
        let sof1 = regs.get(r::FB_W_SOF1);
        Self {
            base32: sof1 & 0x7F_FFFC,
            path64: sof1 & 0x0100_0000 != 0,
            stride: (regs.get(r::FB_W_LINESTRIDE) & 0x1FF) * 8,
            width: ((x_clip >> 16) & 0x7FF) + 1,
            height: ((y_clip >> 16) & 0x3FF) + 1,
            mode: FbPackMode::from_fb_w_ctrl(regs.get(r::FB_W_CTRL)),
        }
    }

    pub fn byte_len(&self) -> usize {
        (self.stride * self.height) as usize
    }

    /// 64-bit-layout offsets of every byte belonging to visible pixels.
    pub fn pixel_offset32(&self, x: u32, y: u32) -> u32 {
        self.base32 + y * self.stride + x * self.mode.bytes_per_pixel()
    }

    /// Decode to tightly-packed RGBA8 (alpha forced to 255 for modes without it).
    pub fn decode_rgba8(&self, vram64: &[u8]) -> Result<Vec<u8>> {
        let bpp = self.mode.bytes_per_pixel();
        let mut out = Vec::with_capacity((self.width * self.height * 4) as usize);
        let path64 = self.path64;
        let rd = |o: u32| {
            let o = o & accucast_core::vram::VRAM_MASK;
            vram64[if path64 { o } else { map32(o) } as usize]
        };
        for y in 0..self.height {
            for x in 0..self.width {
                let o = self.pixel_offset32(x, y);
                let px = match bpp {
                    2 => u32::from(rd(o)) | u32::from(rd(o + 1)) << 8,
                    3 => u32::from(rd(o)) | u32::from(rd(o + 1)) << 8 | u32::from(rd(o + 2)) << 16,
                    _ => {
                        u32::from(rd(o))
                            | u32::from(rd(o + 1)) << 8
                            | u32::from(rd(o + 2)) << 16
                            | u32::from(rd(o + 3)) << 24
                    }
                };
                let x5 = |v: u32| ((v << 3) | (v >> 2)) as u8;
                let x6 = |v: u32| ((v << 2) | (v >> 4)) as u8;
                let x4 = |v: u32| (v * 17) as u8;
                let rgba = match self.mode {
                    FbPackMode::Krgb0555 => [x5(px >> 10 & 31), x5(px >> 5 & 31), x5(px & 31), 255],
                    FbPackMode::Rgb565 => [x5(px >> 11 & 31), x6(px >> 5 & 63), x5(px & 31), 255],
                    FbPackMode::Argb4444 => {
                        [x4(px >> 8 & 15), x4(px >> 4 & 15), x4(px & 15), x4(px >> 12 & 15)]
                    }
                    FbPackMode::Argb1555 => [
                        x5(px >> 10 & 31),
                        x5(px >> 5 & 31),
                        x5(px & 31),
                        if px & 0x8000 != 0 { 255 } else { 0 },
                    ],
                    FbPackMode::Rgb888 | FbPackMode::Krgb0888 => {
                        [(px >> 16) as u8, (px >> 8) as u8, px as u8, 255]
                    }
                    FbPackMode::Argb8888 => [(px >> 16) as u8, (px >> 8) as u8, px as u8, (px >> 24) as u8],
                    FbPackMode::Reserved => bail!("reserved FB pack mode"),
                };
                out.extend_from_slice(&rgba);
            }
        }
        Ok(out)
    }
}

pub fn write_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}
