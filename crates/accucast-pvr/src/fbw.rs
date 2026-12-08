//! Tile buffer -> framebuffer write (`FB_W_*` registers).

use crate::TILE;
use accucast_core::pvr_regs::{self as r, FbPackMode, RegDump};
use accucast_core::vram::{VRAM_MASK, Vram, map32};

pub struct Target {
    pub base: u32,
    pub path64: bool,
    pub stride: u32,
    pub mode: FbPackMode,
    pub x_clip: (u32, u32),
    pub y_clip: (u32, u32),
    pub alpha_threshold: u32,
    pub k: u32,
    pub dither: bool,
    /// `SCALER_CTL` bit 16: the render is twice the output width and each
    /// output pixel is the average of two horizontal samples (FSAA).
    pub hscale: bool,
}

/// 2x2 ordered-dither kernel, `[y][x]`, fitted against hardware (`shading`).
const DITHER2: [[u32; 2]; 2] = [[1, 3], [2, 0]];

/// 4x4 ordered-dither value 0..15, built recursively from [`DITHER2`].
fn dither4(x: u32, y: u32) -> u32 {
    4 * DITHER2[(y & 1) as usize][(x & 1) as usize] + DITHER2[((y >> 1) & 1) as usize][((x >> 1) & 1) as usize]
}

impl Target {
    pub fn from_regs(regs: RegDump<'_>) -> Self {
        let ctrl = regs.get(r::FB_W_CTRL);
        let xc = regs.get(r::FB_X_CLIP);
        let yc = regs.get(r::FB_Y_CLIP);
        let sof1 = regs.get(r::FB_W_SOF1);
        Self {
            base: sof1 & 0x7F_FFFC,
            path64: sof1 & 0x0100_0000 != 0,
            stride: (regs.get(r::FB_W_LINESTRIDE) & 0x1FF) * 8,
            mode: FbPackMode::from_fb_w_ctrl(ctrl),
            x_clip: (xc & 0x7FF, (xc >> 16) & 0x7FF),
            y_clip: (yc & 0x3FF, (yc >> 16) & 0x3FF),
            alpha_threshold: (ctrl >> 8) & 0xFF,
            k: (ctrl >> 16) & 0xFF,
            dither: ctrl & 8 != 0,
            hscale: regs.get(r::SCALER_CTL) & 0x1_0000 != 0,
        }
    }

    fn put(&self, vram: &mut Vram, o: u32, b: u8) {
        let o = o & VRAM_MASK;
        let p = if self.path64 { o } else { map32(o) };
        vram.at(p as usize, 1)[0] = b;
    }

    fn pack(&self, c: u32, x: u32, y: u32) -> u32 {
        let (a, mut rr, mut g, mut b) = (c >> 24, (c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
        if self.dither {
            let d = dither4(x, y);
            let (d5, d6, d4) = (d >> 1, d >> 2, d);
            let (dr, dg, db) = match self.mode {
                FbPackMode::Rgb565 => (d5, d6, d5),
                FbPackMode::Krgb0555 | FbPackMode::Argb1555 => (d5, d5, d5),
                FbPackMode::Argb4444 => (d4, d4, d4),
                _ => (0, 0, 0),
            };
            rr = (rr + dr).min(255);
            g = (g + dg).min(255);
            b = (b + db).min(255);
        }
        match self.mode {
            FbPackMode::Krgb0555 => (self.k >> 7) << 15 | (rr >> 3) << 10 | (g >> 3) << 5 | b >> 3,
            FbPackMode::Rgb565 => (rr >> 3) << 11 | (g >> 2) << 5 | b >> 3,
            FbPackMode::Argb4444 => (a >> 4) << 12 | (rr >> 4) << 8 | (g >> 4) << 4 | b >> 4,
            FbPackMode::Argb1555 => {
                u32::from(a >= self.alpha_threshold) << 15 | (rr >> 3) << 10 | (g >> 3) << 5 | b >> 3
            }
            FbPackMode::Rgb888 => c & 0xFF_FFFF,
            FbPackMode::Krgb0888 => self.k << 24 | (c & 0xFF_FFFF),
            FbPackMode::Argb8888 | FbPackMode::Reserved => c,
        }
    }

    pub fn write_tile(&self, vram: &mut Vram, tx: u32, ty: u32, color: &[u32]) {
        let bpp = self.mode.bytes_per_pixel();
        let (cols, xs) = if self.hscale { (TILE / 2, 2) } else { (TILE, 1) };
        for row in 0..TILE {
            for col in 0..cols {
                let x = tx * cols as u32 + col as u32;
                let y = ty * TILE as u32 + row as u32;
                if x < self.x_clip.0 || x > self.x_clip.1 || y < self.y_clip.0 || y > self.y_clip.1 {
                    continue;
                }
                let c = if xs == 1 {
                    color[row * TILE + col]
                } else {
                    let (a, b) = (color[row * TILE + 2 * col], color[row * TILE + 2 * col + 1]);
                    let mut o = 0;
                    for i in 0..4 {
                        let (p, q) = ((a >> (i * 8)) & 0xFF, (b >> (i * 8)) & 0xFF);
                        // Truncating average (fitted against `fsaa`).
                        o |= ((p + q) >> 1) << (i * 8);
                    }
                    o
                };
                let px = self.pack(c, x, y);
                let o = self.base + y * self.stride + x * bpp;
                for b in 0..bpp {
                    self.put(vram, o + b, (px >> (b * 8)) as u8);
                }
            }
        }
    }
}
