//! Holly's display side: what the console sends to the screen each field.
//!
//! [`scan`] reads one field the way the display controller does. [`Area::Raster`] lays it
//! out as the whole visible raster: everything between the horizontal blank
//! (`SPG_HBLANK`: `hbend` to `hbstart`, in pixel clocks) and the vertical blank
//! (`SPG_VBLANK`: `vbend` to `vbstart`, in lines), border included. [`Area::Image`] is
//! the part of that the framebuffer's image covers (640 by 480 in the usual modes). The framebuffer's image starts at `VO_STARTX` clocks and
//! `VO_STARTY` lines (bits 9:0 for the first field, 25:16 for the second); the rest is
//! `VO_BORDER_COL`, and so is everything while `VO_CONTROL.blank_video` is set or
//! `FB_R_CTRL.fb_enable` is clear.
//!
//! The framebuffer (`FB_R_SOF1` for the first field, `FB_R_SOF2` for the second, byte
//! addresses on VRAM's 32-bit path) holds `FB_R_SIZE.x + 1` words a line and `y + 1`
//! lines, each line `modulus - 1` words after the last one's end. `FB_R_CTRL.fb_depth`
//! is its format: 0555 and 565 (16-bit, the missing low bits from `fb_concat`), 888
//! (24-bit packed) or 0888 (32-bit). `VO_CONTROL.pixel_double` shows each pixel for two
//! clocks, `FB_R_CTRL.fb_line_double` each line twice.
//!
//! Each field is read whole when it ends (at `vbstart`), with the registers as they are
//! then; the console reads it line by line as it goes, so a program that changes the
//! framebuffer or its registers while a field is shown can look different here. Not
//! modelled: the chroma key (`fb_chroma_threshold`), the palette's and the 32-bit
//! format's alpha, sync polarities and the video DAC.

use crate::pvr_regs as r;
use crate::vram::Vram;

/// One picture: `width` by `height` pixels, RGB, 3 bytes each.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

/// What [`scan`] lays out.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Area {
    /// The framebuffer's image as placed on the screen (doubling applied).
    #[default]
    Image,
    /// Everything between the blanks: the image and the border round it.
    Raster,
}

/// Where fields go: a video file, a window, a test.
pub trait Display: Send {
    /// A field has ended: `frame` is the picture on screen now (an interlaced field
    /// woven with the one before), `cycle` the CPU cycle, `rate` the fields per second.
    fn field(&mut self, frame: &Frame, cycle: u64, rate: f64);
}

/// The display registers [`scan`] reads, by their offset from `PVR_REG_BASE`.
pub fn regs_needed() -> [u32; 12] {
    [
        r::FB_R_CTRL,
        r::FB_R_SIZE,
        r::FB_R_SOF1,
        r::FB_R_SOF2,
        r::VO_CONTROL,
        r::VO_STARTX,
        r::VO_STARTY,
        r::VO_BORDER_COL,
        r::SPG_HBLANK,
        r::SPG_VBLANK,
        r::SPG_CONTROL,
        r::SPG_LOAD,
    ]
}

/// Fields per second from the SPG's settings: a line is `hcount + 1` clocks of 27 MHz
/// (13.5 without `vclk_div`), a field `vcount + 1` lines (half lines when interlaced).
pub fn field_rate(reg: &impl Fn(u32) -> u32) -> f64 {
    let clock = if reg(r::FB_R_CTRL) & (1 << 23) != 0 { 27e6 } else { 13.5e6 };
    let load = reg(r::SPG_LOAD);
    let (h, v) = ((load & 0x3FF) as f64 + 1.0, ((load >> 16) & 0x3FF) as f64 + 1.0);
    let interlace = reg(r::SPG_CONTROL) & (1 << 4) != 0;
    clock / (h * v) * if interlace { 2.0 } else { 1.0 }
}

/// Read field `second` (0 or 1) into `out`. A progressive picture replaces `out`; an
/// interlaced field fills its own lines of a picture twice as tall and leaves the
/// other field's.
pub fn scan(reg: &impl Fn(u32) -> u32, vram: &mut Vram, second: bool, area: Area, out: &mut Frame) {
    let hblank = reg(r::SPG_HBLANK);
    let vblank = reg(r::SPG_VBLANK);
    let (hb_start, hb_end) = ((hblank & 0x3FF) as usize, ((hblank >> 16) & 0x3FF) as usize);
    let (vb_start, vb_end) = ((vblank & 0x3FF) as usize, ((vblank >> 16) & 0x3FF) as usize);
    let ctrl = reg(r::FB_R_CTRL);
    let vo = reg(r::VO_CONTROL);
    let border = reg(r::VO_BORDER_COL);
    let border = [(border >> 16) as u8, (border >> 8) as u8, border as u8];
    let show = ctrl & 1 != 0 && vo & (1 << 3) == 0;
    let depth = (ctrl >> 2) & 3;
    let concat = ((ctrl >> 4) & 7) as u8;
    let size = reg(r::FB_R_SIZE);
    let (words, fb_lines, modulus) = ((size & 0x3FF) + 1, ((size >> 10) & 0x3FF) + 1, (size >> 20) & 0x3FF);
    let pixels = match depth {
        0 | 1 => words * 2,
        2 => words * 4 / 3,
        _ => words,
    } as usize;
    let stride = (words + modulus.saturating_sub(1)) * 4;
    let start = reg(if second { r::FB_R_SOF2 } else { r::FB_R_SOF1 }) & 0x00FF_FFFC;
    let pd = if vo & (1 << 8) != 0 { 2 } else { 1 };
    let ld = if ctrl & 2 != 0 { 2 } else { 1 };
    let startx = (reg(r::VO_STARTX) & 0x3FF) as usize;
    let sy = reg(r::VO_STARTY);
    let starty = (if second { (sy >> 16) & 0x3FF } else { sy & 0x3FF }) as usize;
    // The clocks and lines laid out: the visible ones, or those of the image within them.
    let (x0, x1, y0, y1) = match area {
        Area::Raster => (hb_end, hb_start, vb_end, vb_start),
        Area::Image => (
            startx.max(hb_end),
            (startx + pixels * pd).min(hb_start),
            starty.max(vb_end),
            (starty + fb_lines as usize * ld).min(vb_start),
        ),
    };
    let width = x1.saturating_sub(x0);
    let lines = y1.saturating_sub(y0);
    let interlace = reg(r::SPG_CONTROL) & (1 << 4) != 0;
    let height = if interlace { lines * 2 } else { lines };
    if (out.width, out.height) != (width, height) {
        *out = Frame { width, height, rgb: vec![0; width * height * 3] };
    }

    // A render still on its way to what is shown lands here ([`Vram::defer`]).
    let mut byte = |a: u32| -> u8 {
        let w = vram.load32_32(a & !3);
        (w >> (8 * (a & 3))) as u8
    };
    let mut pixel = |line: u32, x: u32| -> [u8; 3] {
        let base = start + line * stride;
        match depth {
            0 | 1 => {
                let a = base + 2 * x;
                let v = byte(a) as u16 | (byte(a + 1) as u16) << 8;
                let x5 = |c: u16| ((c as u8 & 31) << 3) | concat;
                if depth == 0 {
                    [x5(v >> 10), x5(v >> 5), x5(v)]
                } else {
                    [x5(v >> 11), (((v >> 5) as u8 & 63) << 2) | (concat & 3), x5(v)]
                }
            }
            2 => {
                let a = base + 3 * x;
                [byte(a + 2), byte(a + 1), byte(a)]
            }
            _ => {
                let a = base + 4 * x;
                [byte(a + 2), byte(a + 1), byte(a)]
            }
        }
    };

    for row in 0..lines {
        let y = if interlace { 2 * row + second as usize } else { row };
        let line = y0 + row;
        let img_line = line.checked_sub(starty).map(|l| l / ld).filter(|&l| show && l < fb_lines as usize);
        let out_row = &mut out.rgb[y * width * 3..(y + 1) * width * 3];
        for col in 0..width {
            let clock = x0 + col;
            let px = img_line.and_then(|l| {
                let x = clock.checked_sub(startx)? / pd;
                (x < pixels).then(|| pixel(l as u32, x as u32))
            });
            out_row[col * 3..col * 3 + 3].copy_from_slice(&px.unwrap_or(border));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// KOS's 640x480 VGA mode, RGB565, the framebuffer at 0x200000 (`vid_set_mode`).
    fn vga() -> HashMap<u32, u32> {
        HashMap::from([
            (r::FB_R_CTRL, 0x0080_0005),
            (r::FB_R_SIZE, (1 << 20) | (479 << 10) | 319),
            (r::FB_R_SOF1, 0x0020_0000),
            (r::FB_R_SOF2, 0x0020_0000),
            (r::VO_CONTROL, 0x0016_0000),
            (r::VO_STARTX, 0xA8),
            (r::VO_STARTY, 0x0028_0028),
            (r::VO_BORDER_COL, 0x0011_2233),
            (r::SPG_HBLANK, 0x007E_0345),
            (r::SPG_VBLANK, 0x0028_0208),
            (r::SPG_CONTROL, 0x100),
            (r::SPG_LOAD, 0x020C_0359),
        ])
    }

    #[test]
    fn vga_565_sits_in_its_border() {
        let regs = vga();
        let reg = |o: u32| *regs.get(&o).unwrap_or(&0);
        let mut vram = Vram::new();
        // Pixel (0,0) pure red, (639,0) pure blue, (0,479) green: 565.
        let put = |vram: &mut Vram, x: u32, y: u32, v: u16| {
            let a = 0x20_0000 + y * 1280 + 2 * x;
            let w = vram.read32_32(a & !3);
            let sh = 8 * (a & 2);
            let w = (w & !(0xFFFF << sh)) | (v as u32) << sh;
            let o = crate::vram::map32(a & !3) as usize;
            vram.as_bytes_mut()[o..o + 4].copy_from_slice(&w.to_le_bytes());
        };
        put(&mut vram, 0, 0, 0xF800);
        put(&mut vram, 639, 0, 0x001F);
        put(&mut vram, 0, 479, 0x07E0);
        let mut f = Frame::default();
        scan(&reg, &mut vram, false, Area::Image, &mut f);
        assert_eq!((f.width, f.height), (640, 480));
        assert_eq!(&f.rgb[..3], &[0xF8, 0, 0]);
        assert_eq!(&f.rgb[639 * 3..640 * 3], &[0, 0, 0xF8]);
        scan(&reg, &mut vram, false, Area::Raster, &mut f);
        assert_eq!((f.width, f.height), (711, 480));
        let at = |x: usize, y: usize| &f.rgb[(y * f.width + x) * 3..(y * f.width + x) * 3 + 3];
        // The image starts 0xA8 - 0x7E = 42 clocks in, on the first visible line.
        assert_eq!(at(41, 0), &[0x11, 0x22, 0x33], "border");
        assert_eq!(at(42, 0), &[0xF8, 0, 0]);
        assert_eq!(at(42 + 639, 0), &[0, 0, 0xF8]);
        assert_eq!(at(42 + 640, 0), &[0x11, 0x22, 0x33]);
        assert_eq!(at(42, 479), &[0, 0xFC, 0]);
        assert!((field_rate(&reg) - 59.94).abs() < 0.01, "{}", field_rate(&reg));
    }

    #[test]
    fn blanked_video_is_all_border() {
        let mut regs = vga();
        regs.insert(r::VO_CONTROL, 0x0016_0008);
        let reg = |o: u32| *regs.get(&o).unwrap_or(&0);
        let mut f = Frame::default();
        scan(&reg, &mut Vram::new(), false, Area::Raster, &mut f);
        assert!(f.rgb.chunks(3).all(|p| p == [0x11, 0x22, 0x33]));
    }
}
