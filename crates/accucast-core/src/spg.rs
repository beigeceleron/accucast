//! Holly's sync pulse generator (SPG): the raster position, `SPG_STATUS`, and the
//! interrupts it raises. As `hil/tests/spg_time` measured it on the console in VGA, NTSC
//! interlaced, NTSC 240p and PAL interlaced (`hil/hw/spg_time.txt`, replayed by
//! `tests/spg_time.rs`).
//!
//! A line lasts `SPG_LOAD.hcount + 1` video clocks: 27 MHz with `FB_R_CTRL.vclk_div` set,
//! 13.5 MHz without. The counter `SPG_STATUS` shows steps every line, or with
//! `SPG_CONTROL.interlace` every half line (the manual: "in interlace mode, specify number
//! of lines per field / 2 - 1", arch.txt l. 17988); a field is `SPG_LOAD.vcount + 1` steps.
//! Interlaced, the whole lines run on regardless of the fields: with an odd count a field
//! ends half way through a line, and the other field's lines start at odd counts. That is
//! the second field (`fieldnum` 1) in NTSC (`SPG_CONTROL` bit 6), the first in PAL (bit 7).
//! Everything else counts whole lines, from 0 in each field (the first that starts in it):
//!
//! - VBlank In (`ISTNRM` bit 3) at the start of line `SPG_VBLANK_INT` bits 9:0, VBlank Out
//!   (bit 4) at the start of line bits 25:16 (so interlaced, at counts 2n and 2n + 1).
//! - HBlank (bit 5) `SPG_HBLANK_INT.hblank_in_interrupt` clocks into the line (never at
//!   position 0, or past the line), on the lines `hblank_int_mode` picks: line
//!   `line_comp_val` (0), every `line_comp_val`th (1), every line (2).
//!
//! `SPG_STATUS`: the count (bits 9:0), the field (bit 10, interlaced), and three signals
//! that are 1 when not asserted:
//! - hsync (bit 12) is 0 for the first `SPG_WIDTH.hswidth + 1` clocks of each line;
//! - vsync (bit 13) is 0 for the first `SPG_WIDTH.vswidth` counts of each field (half lines
//!   interlaced);
//! - blank (bit 11) is 1 in the picture: from `SPG_HBLANK.hbend` to `hbstart` clocks into
//!   the line, on lines a flip-flop allows, set at line `SPG_VBLANK.vbend` and cleared at
//!   `vbstart`. A line the field never reaches never moves it: KOS's 240p and interlaced
//!   settings put `vbstart` past the last line, and the bit is set on every line.
//!
//! NOT MEASURED: `SPG_TRIGGER_POS`, external sync, the light-gun latch, the equalising and
//! broad pulses (`SPG_WIDTH` bits 31:12), what a change of timing mid-field does (here the
//! position in the frame carries on), and the flip-flop's state when neither line is
//! reached (here clear). Time is CPU cycles at [`CPU_HZ`].

/// The SH-4 clock: 133/18 of the 27 MHz video clock. Measured on the console as CPU
/// cycles per frame over 119 frames of VGA (docs/sh4-timing.md, "Video against the CPU"):
/// 6,339.6664 a line against 858 x 133/18 = 6,339.6667. The two do not drift apart, so
/// they come from one crystal. (KOS's `TIMER_PCK * 4` is 199,499,520, which would give
/// 6,339.651.)
pub const CPU_HZ: u64 = 199_500_000;
pub const VIDEO_HZ: u64 = 27_000_000;

/// The registers the SPG reads.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpgRegs {
    pub hblank_int: u32,
    pub vblank_int: u32,
    pub control: u32,
    pub load: u32,
    pub vblank: u32,
    pub fb_r_ctrl: u32,
    pub hblank: u32,
    pub width: u32,
}

impl SpgRegs {
    /// The manual's reset values.
    pub const RESET: SpgRegs = SpgRegs {
        hblank_int: 0x031D_0000,
        vblank_int: 0x0150_0104,
        control: 0,
        load: 0x0106_0359,
        vblank: 0x0150_0104,
        fb_r_ctrl: 0,
        hblank: 0x007E_0345,
        width: 0x07F1_933F,
    };
}

/// `ISTNRM` bits.
pub const VBLANK_IN: u32 = 1 << 3;
pub const VBLANK_OUT: u32 = 1 << 4;
pub const HBLANK: u32 = 1 << 5;
/// Not an interrupt: the count where a field's picture ends (`SPG_VBLANK.vbstart`), for
/// [`crate::display`]; only while [`Spg::watch_fields`] is on.
pub const FIELD_END: u32 = 1 << 31;

/// The timing the registers give, in half clocks (`h`): whole lines are `2 H` of them.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
struct Geometry {
    /// Clocks a line.
    hclocks: u64,
    /// Counts a field.
    counts: u64,
    interlace: bool,
    /// Half clocks a count.
    step: u64,
    /// Half clocks a field, a frame (two fields interlaced).
    field: u64,
    frame: u64,
    /// Where the whole lines start in a frame: 0, or half a line in (interlaced PAL).
    offset: u64,
    /// Whole lines that start in the first field.
    lines0: u64,
    /// Half clocks a second.
    rate: u64,
}

impl Geometry {
    fn of(r: &SpgRegs) -> Geometry {
        let hclocks = (r.load & 0x3FF) as u64 + 1;
        let counts = ((r.load >> 16) & 0x3FF) as u64 + 1;
        let interlace = r.control & (1 << 4) != 0;
        let step = if interlace { hclocks } else { 2 * hclocks };
        let field = counts * step;
        let frame = if interlace { 2 * field } else { field };
        let offset = if interlace && r.control & (1 << 7) != 0 { hclocks } else { 0 };
        let lines0 = (field.saturating_sub(offset)).div_ceil(2 * hclocks);
        let rate = 2 * if r.fb_r_ctrl & (1 << 23) != 0 { VIDEO_HZ } else { VIDEO_HZ / 2 };
        Geometry { hclocks, counts, interlace, step, field, frame, offset, lines0, rate }
    }

    fn line(&self) -> u64 {
        2 * self.hclocks
    }

    /// Whole lines a frame.
    fn lines(&self) -> u64 {
        self.frame / self.line()
    }

    /// The line within its field of the frame's line `n` (the `n`th to start in it).
    fn field_line(&self, n: u64) -> u64 {
        if self.interlace && n >= self.lines0 {
            n - self.lines0
        } else {
            n
        }
    }

    /// The most lines a field has.
    fn field_lines(&self) -> u64 {
        if self.interlace { self.lines0.max(self.lines() - self.lines0) } else { self.counts }
    }

    /// The frame's line at frame position `p`, and how far into it `p` is (half clocks).
    fn line_of(&self, p: u64) -> (u64, u64) {
        let q = (p + self.frame - self.offset) % self.frame;
        (q / self.line(), q % self.line())
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Spg {
    regs: SpgRegs,
    g: Geometry,
    /// Half clocks since power-on at `epoch_cycle` (a whole number of frames plus the
    /// position in the frame, so the field and the line follow from it).
    epoch_h: u64,
    epoch_cycle: u64,
    /// The last position an event was handled at; the next event, and its cycle.
    done_h: u64,
    next_h: u64,
    next_cycle: u64,
    next_bits: u32,
    /// `SPG_STATUS` from one cycle to (not including) another: a program polling it asks
    /// thousands of times a line, and the answer otherwise takes a 128-bit division.
    /// Empty (`0, 0, _`) after a change of timing.
    seen: std::cell::Cell<(u64, u64, u32)>,
    /// Raise [`FIELD_END`] (something is showing the picture).
    fields: bool,
    /// Whether the last field that ended was the second of a pair (interlaced).
    pub last_field_second: bool,
}

impl Spg {
    pub fn new(regs: SpgRegs) -> Self {
        let g = Geometry::of(&regs);
        let mut s = Spg {
            regs,
            g,
            epoch_h: 0,
            epoch_cycle: 0,
            done_h: 0,
            next_h: 0,
            next_cycle: 0,
            next_bits: 0,
            seen: Default::default(),
            fields: false,
            last_field_second: false,
        };
        // (Position 0 itself is past: the first events are those after it.)
        s.schedule();
        s
    }

    /// The half clocks since power-on at cycle `t`.
    fn h_at(&self, t: u64) -> u64 {
        self.epoch_h + (t.saturating_sub(self.epoch_cycle) as u128 * self.g.rate as u128 / CPU_HZ as u128) as u64
    }

    /// The first cycle at which [`Spg::h_at`] reaches `h`.
    fn cycle_of(&self, h: u64) -> u64 {
        let d = (h - self.epoch_h) as u128 * CPU_HZ as u128;
        self.epoch_cycle + d.div_ceil(self.g.rate as u128) as u64
    }

    /// The count `SPG_STATUS` shows at cycle `t` (half lines when interlaced), from the
    /// start of the frame.
    pub fn line_at(&self, t: u64) -> u64 {
        let p = self.h_at(t) % self.g.frame;
        let second = p >= self.g.field && self.g.interlace;
        (p - if second { self.g.field } else { 0 }) / self.g.step
    }

    /// The whole line of its field the raster is in at cycle `t` (from 0, the first that
    /// starts in the field), and whether that is the second field of an interlaced frame.
    pub fn field_line_at(&self, t: u64) -> (u64, bool) {
        let p = self.h_at(t) % self.g.frame;
        let second = self.g.interlace && p >= self.g.field;
        ((p - if second { self.g.field } else { 0 }) / self.g.line(), second)
    }

    /// Whether the raster is at cycle `t` in lines `first[f]` to `first[f] + lines` of its
    /// field `f` (as [`Spg::field_line_at`] counts them; `f` 1 the second field of an
    /// interlaced frame), and the first cycle after `t` at which that may change.
    pub fn window_at(&self, t: u64, first: [u64; 2], lines: u64) -> (bool, u64) {
        let g = &self.g;
        let h = self.h_at(t);
        let p = h % g.frame;
        let frame0 = h - p;
        let second = g.interlace && p >= g.field;
        let f0 = frame0 + if second { g.field } else { 0 };
        let f_end = if g.interlace && !second { frame0 + g.field } else { frame0 + g.frame };
        let k = (h - f0) / g.line();
        let (a, b) = (first[second as usize], first[second as usize] + lines);
        let inside = k >= a && k < b;
        let next = if inside {
            f0 + b * g.line()
        } else if k < a {
            f0 + a * g.line()
        } else {
            f_end
        };
        (inside, self.cycle_of(next.min(f_end).max(h + 1)).max(t + 1))
    }

    /// Each field that starts from the one the raster is in at cycle `t` until cycle
    /// `until`: `f(second, start, end)`, `second` the second field of an interlaced frame,
    /// `start` the cycle its line 0 (as [`Spg::field_line_at`] counts) starts at, which
    /// may be before `t`, and `end` the next field's; a field's line `k` starts `k`
    /// [`Spg::line_cycles`] after it.
    pub fn field_starts(&self, t: u64, until: u64, mut f: impl FnMut(bool, f64, f64)) {
        let g = &self.g;
        let h = self.h_at(t);
        let p = h % g.frame;
        let frame0 = h - p;
        let mut second = g.interlace && p >= g.field;
        let mut f0 = frame0 + if second { g.field } else { 0 };
        loop {
            // (Exact to the cycle: the start's fraction kept.)
            let at = |h: u64| self.epoch_cycle as f64 + (h - self.epoch_h) as f64 * CPU_HZ as f64 / g.rate as f64;
            let c = at(f0);
            if c >= until as f64 {
                return;
            }
            let len = if g.interlace && !second { g.field } else if g.interlace { g.frame - g.field } else { g.frame };
            f(second, c, at(f0 + len));
            f0 += len;
            second = g.interlace && !second;
        }
    }

    /// CPU cycles a whole line.
    pub fn line_cycles(&self) -> f64 {
        self.g.line() as f64 * CPU_HZ as f64 / self.g.rate as f64
    }

    /// Whether line `k` of a field is in the picture vertically (`SPG_VBLANK`'s flip-flop).
    fn vertical(&self, k: u64) -> bool {
        let (start, end) = ((self.regs.vblank & 0x3FF) as u64, ((self.regs.vblank >> 16) & 0x3FF) as u64);
        let n = self.g.field_lines();
        match (end < n, start < n) {
            (true, true) if end <= start => (end..start).contains(&k),
            (true, true) => k >= end || k < start,
            (true, false) => true,
            _ => false,
        }
    }

    /// `SPG_STATUS` at frame position `p`, and the next position it can change at.
    fn status_at(&self, p: u64) -> (u32, u64) {
        let g = &self.g;
        let second = g.interlace && p >= g.field;
        let base = if second { g.field } else { 0 };
        let count = (p - base) / g.step;
        let (n, into) = g.line_of(p);
        let k = g.field_line(n);
        let x = into / 2;
        let hs = (self.regs.width & 0x7F) as u64 + 1;
        let vs = ((self.regs.width >> 8) & 0xF) as u64;
        let (hbend, hbstart) = (((self.regs.hblank >> 16) & 0x3FF) as u64, (self.regs.hblank & 0x3FF) as u64);
        let hsync = x >= hs;
        let vsync = count >= vs;
        let blank = self.vertical(k) && x >= hbend && x < hbstart;
        let v = count as u32 | (second as u32) << 10 | (blank as u32) << 11 | (hsync as u32) << 12 | (vsync as u32) << 13;
        // The next count, the next line, and the clocks within this line where a signal
        // turns.
        // In an interlaced frame's second field's top line (`offset`), the line began in the
        // previous frame: `line_start` is then below zero, so wrapping.
        let line_start = p.wrapping_sub(into);
        let mut next = (base + (count + 1) * g.step).min(line_start.wrapping_add(g.line()));
        for c in [hs, hbend, hbstart] {
            let at = line_start.wrapping_add(2 * c);
            if at > p && at < next {
                next = at;
            }
        }
        (v, next)
    }

    /// The interrupts of line `big_n` counted from power-on (`(position, bits)`, positions
    /// in half clocks from power-on).
    fn line_events(&self, big_n: u64, out: &mut Vec<(u64, u32)>) {
        let g = &self.g;
        let r = &self.regs;
        let start = g.offset + big_n * g.line();
        let k = g.field_line(big_n % g.lines());
        let mut at_start = 0;
        if k == (r.vblank_int & 0x3FF) as u64 {
            at_start |= VBLANK_IN;
        }
        if k == ((r.vblank_int >> 16) & 0x3FF) as u64 {
            at_start |= VBLANK_OUT;
        }
        if at_start != 0 {
            out.push((start, at_start));
        }
        let pos = ((r.hblank_int >> 16) & 0x3FF) as u64;
        let comp = (r.hblank_int & 0x3FF) as u64;
        let hit = match (r.hblank_int >> 12) & 3 {
            0 => k == comp,
            1 => comp == 0 || k % comp == 0,
            2 => true,
            _ => false,
        };
        if hit && pos != 0 && pos < g.hclocks {
            out.push((start + 2 * pos, HBLANK));
        }
    }

    /// The first position after `after` where a field's picture ends.
    fn next_field_end(&self, after: u64) -> Option<u64> {
        let g = &self.g;
        let end = (self.regs.vblank & 0x3FF) as u64;
        if !self.fields || end >= g.counts {
            return None;
        }
        let per = if g.interlace { g.field } else { g.frame };
        let first = end * g.step;
        Some(if after < first { first } else { first + ((after - first) / per + 1) * per })
    }

    /// Find the first event after `done_h`.
    fn schedule(&mut self) {
        let g = self.g;
        let mut ev = Vec::new();
        let mut best = (u64::MAX, 0u32);
        // Every event repeats each frame, so one frame's lines (and one more) are enough.
        let first = self.done_h.saturating_sub(g.offset) / g.line();
        for big_n in first..=first + g.lines() {
            ev.clear();
            self.line_events(big_n, &mut ev);
            for &(h, b) in &ev {
                if h > self.done_h && h <= best.0 {
                    best = if h == best.0 { (h, best.1 | b) } else { (h, b) };
                }
            }
            if best.0 != u64::MAX && g.offset + (big_n + 1) * g.line() > best.0 {
                break;
            }
        }
        if let Some(h) = self.next_field_end(self.done_h) {
            if h < best.0 {
                best = (h, FIELD_END);
            } else if h == best.0 {
                best.1 |= FIELD_END;
            }
        }
        self.next_h = best.0;
        self.next_bits = best.1;
        self.next_cycle = if best.0 == u64::MAX { u64::MAX } else { self.cycle_of(best.0) };
    }

    /// Raise [`FIELD_END`] from cycle `now` on, or stop.
    pub fn watch_fields(&mut self, on: bool, now: u64) {
        self.fields = on;
        self.done_h = self.h_at(now);
        self.schedule();
    }

    /// The cycle of the next interrupt.
    pub fn next_event(&self) -> u64 {
        self.next_cycle
    }

    /// Run up to cycle `now`: the `ISTNRM` bits raised on the way, and whether
    /// a VBlank Out passed (it starts a hardware-triggered Maple DMA).
    pub fn advance(&mut self, now: u64) -> u32 {
        let mut bits = 0;
        while self.next_cycle <= now {
            let e = self.next_bits;
            if e & FIELD_END != 0 {
                self.last_field_second = self.g.interlace && self.next_h % self.g.frame >= self.g.field;
            }
            bits |= e;
            self.done_h = self.next_h;
            self.schedule();
        }
        bits
    }

    /// New register values at cycle `now`: the position in the frame carries on with the
    /// new timing from here.
    pub fn configure(&mut self, regs: SpgRegs, now: u64) {
        if regs == self.regs {
            return;
        }
        let h = self.h_at(now);
        let g = Geometry::of(&regs);
        let (frames, p) = (h / self.g.frame, h % self.g.frame);
        self.epoch_h = frames * g.frame + p.min(g.frame - 1);
        self.epoch_cycle = now;
        self.done_h = self.epoch_h;
        self.regs = regs;
        self.g = g;
        self.seen.set((0, 0, 0));
        self.schedule();
    }

    /// `SPG_STATUS` at cycle `now`.
    pub fn status(&self, now: u64) -> u32 {
        let (from, to, v) = self.seen.get();
        if (from..to).contains(&now) {
            return v;
        }
        let h = self.h_at(now);
        let p = h % self.g.frame;
        let (v, next) = self.status_at(p);
        if now >= self.epoch_cycle {
            let start = self.cycle_of(h);
            self.seen.set((start.max(self.epoch_cycle), self.cycle_of(h - p + next), v));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KOS's 640x480 VGA mode: 858 clocks at 27 MHz, 525 lines, VBlank In at
    /// line 0x208 (520), Out at 0x15 (21).
    fn vga() -> SpgRegs {
        SpgRegs {
            hblank_int: 0x03450000,
            vblank_int: 0x00150208,
            control: 0x100,
            load: 0x020C0359,
            vblank: 0x00280208,
            fb_r_ctrl: 1 << 23,
            hblank: 0x007E_0345,
            width: 0x03F1_933F,
        }
    }

    #[test]
    fn the_remembered_status_matches_the_division() {
        let mut s = Spg::new(SpgRegs::RESET);
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut t = 0u64;
        for i in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Mostly small steps forward (polling), now and then a jump either way.
            t = match x % 64 {
                0 => t.saturating_sub(x >> 44),
                1 => t + (x >> 40),
                _ => t + (x >> 56),
            };
            if i == 50_000 {
                s.configure(vga(), t);
            }
            let direct = s.status_at(s.h_at(t) % s.g.frame).0;
            assert_eq!(s.status(t), direct, "t = {t}");
        }
    }

    #[test]
    fn vga_frame_rate_and_vblank_lines() {
        let mut s = Spg::new(SpgRegs::RESET);
        s.configure(vga(), 0);
        // One line = 858 / 27 MHz = 31.78 us = 6339.67 CPU cycles.
        let frame = (CPU_HZ as f64 * 858.0 * 525.0 / 27e6).round() as u64;
        // HBlank 0x345 clocks into line 0; then Out at 21, In at 520.
        assert_eq!(s.advance(0), 0);
        let t_hb0 = s.next_event();
        assert_eq!(s.advance(t_hb0), HBLANK);
        let t_out = s.next_event();
        assert_eq!(s.advance(t_out - 1), 0);
        assert_eq!(s.advance(t_out), VBLANK_OUT);
        assert_eq!(s.status(t_out) & 0x3FF, 21);
        let t_in = s.next_event();
        assert_eq!(s.advance(t_in), VBLANK_IN);
        // Line 520: below vbstart (0x208 = 520 itself is the first blanked), hsync low.
        assert_eq!(s.status(t_in), 520 | 1 << 13);
        // A whole frame later, 0x345 clocks into line 0.
        let t_hb = s.next_event();
        assert_eq!(s.advance(t_hb), HBLANK);
        let at = frame as f64 + 0x345 as f64 * CPU_HZ as f64 / 27e6;
        assert!((t_hb as f64 - at).abs() <= 1.0, "{t_hb} vs {at}");
        assert_eq!(t_hb - t_hb0, frame);
        assert_eq!(s.status(t_hb) & 0x7FF, 0);
    }

    #[test]
    fn interlace_halves_the_count_and_flips_the_field() {
        let mut r = vga();
        r.control |= 1 << 4;
        r.fb_r_ctrl = 0; // 13.5 MHz
        let s = Spg::new(r);
        // 858 clocks at 13.5 MHz / 2 per count = 63.56 us / 2.
        let half_line = CPU_HZ as f64 * 858.0 / 13.5e6 / 2.0;
        let t = (half_line * 525.0 * 1.5) as u64;
        assert_eq!(s.status(t) & (1 << 10), 1 << 10, "second field");
    }

    #[test]
    fn hblank_every_line_and_reconfigure_mid_frame() {
        let mut r = vga();
        r.hblank_int = 0x345 << 16 | 2 << 12;
        let mut s = Spg::new(r);
        let a = s.next_event();
        assert_eq!(s.advance(a), HBLANK);
        let b = s.next_event();
        assert!((6339..=6341).contains(&(b - a)));
        // switching to the reset timing at b keeps the position in the frame
        s.configure(SpgRegs::RESET, b);
        assert_eq!(s.line_at(b), 1);
    }
}
