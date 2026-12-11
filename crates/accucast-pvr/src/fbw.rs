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
            // fb_alpha_threshold is bits 23:16 and fb_kval 15:8 (manual; fbw_1555_t0 and
            // fbw_1555_a80 on the console).
            alpha_threshold: (ctrl >> 16) & 0xFF,
            k: (ctrl >> 8) & 0xFF,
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
        let (mut a, mut rr, mut g, mut b) = (c >> 24, (c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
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
            // 4444 dithers alpha too (fbw_4444_dither).
            if self.mode == FbPackMode::Argb4444 {
                a = (a + d4).min(255);
            }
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

/// The Y scaler (`SCALER_CTL` bits 15:0, 17, 18 and `Y_COEFF`), which works on whole
/// lines as tiles are written out, so the renderer leaves it to the CPU: with it on,
/// the shader puts each finished pixel (after the X scaler) in a line buffer instead of
/// the framebuffer, and [`YScale::write`] makes the framebuffer's lines from those.
///
/// Measured (`pvr_suite` `yscale_*`): output line `k` sits at `p = k * factor` (6.10
/// fixed point) source lines; between source lines `i = p >> 10` and `i + 1` it takes
/// `F(i) + (((F(i + 1) - F(i)) * q) >> 4)`, `q` the fraction's top four bits, rounded
/// down. When scaling down (factor above 0x400) each source line is first filtered with
/// its neighbours (the edge lines repeated): each of `c02 * L(i-1)`, `c1 * L(i)` and `c02 *
/// L(i+1)` loses its low four bits, the sum four more, and the result wraps at 8 bits
/// (`Y_COEFF` 0xFFFF: weights past 1 wrap rather than saturate); the coefficients are
/// `Y_COEFF`'s. Channels are 8-bit, alpha included. Lines are made while `p` is at
/// most the last source line (0x401 makes 479 of 480, 0x800 240; field 2's last line
/// sits on the last source line exactly). With `interlace` (flicker-free type
/// B) field 2 starts one source line down (`p` + 0x400) and field 1 at 0; both are
/// written as consecutive lines. (Measured at factor 0x800 only, where one source line
/// is also half the factor.) Scaling up (factor 0x300) interpolates the same way,
/// unfiltered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YScale {
    pub factor: u32,
    pub interlace: bool,
    pub field: u32,
    pub c1: u32,
    pub c02: u32,
}

impl YScale {
    pub fn from_regs(regs: RegDump<'_>) -> Self {
        let s = regs.get(r::SCALER_CTL);
        let c = regs.get(r::Y_COEFF);
        Self { factor: s & 0xFFFF, interlace: s & 1 << 17 != 0, field: (s >> 18) & 1, c1: (c >> 8) & 0xFF, c02: c & 0xFF }
    }

    /// Whether the framebuffer's lines differ from the render's.
    pub fn active(&self) -> bool {
        self.factor != 0x400 || self.interlace
    }

    fn filter(&self, a: u32, b: u32, c: u32) -> u32 {
        let mut o = 0;
        for i in 0..4 {
            let ch = |v: u32| (v >> (i * 8)) & 0xFF;
            let f = if self.factor > 0x400 {
                ((self.c02 * ch(a) >> 4) + (self.c1 * ch(b) >> 4) + (self.c02 * ch(c) >> 4)) >> 4 & 0xFF
            } else {
                ch(b)
            };
            o |= f << (i * 8);
        }
        o
    }

    /// The framebuffer's line `k`, or None past the last: from `lines` (`w` by `h`).
    fn line(&self, lines: &[u32], w: usize, h: usize, k: u32, out: &mut [u32]) -> bool {
        let p = k as u64 * self.factor as u64 + if self.interlace && self.field != 0 { 0x400 } else { 0 };
        let i = (p >> 10) as usize;
        if p > ((h as u64 - 1) << 10) {
            return false;
        }
        let q = ((p >> 6) & 15) as i32;
        let row = |j: usize| &lines[j.min(h - 1) * w..j.min(h - 1) * w + w];
        let (u, a, b, c) = (row(i.saturating_sub(1)), row(i), row(i + 1), row(i + 2));
        for x in 0..w {
            let f0 = self.filter(u[x], a[x], b[x]);
            let f1 = self.filter(a[x], b[x], c[x]);
            let mut o = 0;
            for ch in 0..4 {
                let (v0, v1) = (((f0 >> (ch * 8)) & 0xFF) as i32, ((f1 >> (ch * 8)) & 0xFF) as i32);
                o |= ((v0 + (((v1 - v0) * q) >> 4)) as u32) << (ch * 8);
            }
            out[x] = o;
        }
        true
    }
}

impl Target {
    /// Write the framebuffer from the line buffer through the Y scaler (see [`YScale`]):
    /// `lines` is `w` by `h` pixels, `vram` the 64-bit layout.
    pub fn write_scaled(&self, ys: &YScale, vram: &mut [u8], lines: &[u32], w: usize, h: usize) {
        let bpp = self.mode.bytes_per_pixel();
        let mut out = vec![0u32; w];
        for k in 0..=self.y_clip.1 {
            if !ys.line(lines, w, h, k, &mut out) {
                break;
            }
            if k < self.y_clip.0 {
                continue;
            }
            for x in self.x_clip.0..=self.x_clip.1.min(w as u32 - 1) {
                let px = self.pack(out[x as usize], x, k);
                let o = self.base + k * self.stride + x * bpp;
                for b in 0..bpp {
                    let a = (o + b) & VRAM_MASK;
                    let p = if self.path64 { a } else { map32(a) };
                    vram[p as usize] = (px >> (b * 8)) as u8;
                }
            }
        }
    }
}
