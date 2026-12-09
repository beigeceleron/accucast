//! The watchdog timer (WDT): `WTCNT` and `WTCSR`, as measured on the console as an interval
//! timer (`hil/tests/wdt`, `hil/hw/wdt.txt`, 2026-12-05).
//!
//! * A divider runs all the time at the CPU clock; `WTCSR.CKS` selects one of its outputs
//!   (period 32 << CKS cycles). `WTCNT` counts when the selected output, gated by `TME`,
//!   rises: at each rise of the output while the counter runs, and once more when a write
//!   to `WTCSR` makes the gated output rise by itself: starting the counter, or changing
//!   the divider, while the output selected afterwards is high. (So the first count after
//!   a start comes anywhere up to half a period later, or at once with the next after up
//!   to a whole one.) Stopping never counts; the count is kept while stopped; writing the
//!   same `WTCSR` again does nothing; `WTCNT` can be written while it counts.
//! * Access: the registers read as bytes at their own address (as words, as long words and
//!   at the next byte they read 0). Only a word write with the key in its high byte is
//!   taken (5A for `WTCNT`, A5 for `WTCSR`); a byte or long-word write, or another key,
//!   changes nothing. All eight bits of `WTCSR` are plain storage for a write, the two
//!   overflow flags too (a flag can be set by hand, running or not).
//! * With `WT/IT` clear an overflow sets `IOVF` and the counter goes on from 0. The
//!   interval interrupt (INTEVT 0x560, priority `IPRB` 15:12) is requested while `IOVF` is
//!   set, however it came to be set and whatever `WT/IT` is: a level.
//!
//! Not measured: where the divider is at power-on ([`PHASE`]: nothing a program can set or
//! read it by was found; a write to `WTCNT` does not restart it); watchdog mode, which
//! resets the console (here: `WOVF` is set and [`Wdt::reset`] says which reset the manual
//! gives, for the machine to stop at); the divider's use for the wait after standby.

pub const WTCNT: u32 = 0xFFC0_0008;
pub const WTCSR: u32 = 0xFFC0_000C;
/// The interval interrupt's INTEVT code.
pub const ITI: u32 = 0x560;

pub mod csr {
    pub const TME: u8 = 0x80;
    pub const WTIT: u8 = 0x40;
    pub const RSTS: u8 = 0x20;
    pub const WOVF: u8 = 0x10;
    pub const IOVF: u8 = 0x08;
    pub const CKS: u8 = 0x07;
}

/// What the divider holds at CPU cycle 0. Not measured (see the module's text).
const PHASE: u64 = 0;
/// From the write that makes the gated output rise to its count being there to read.
/// Not settled: with the probe run here, 2 to 8 cycles give the console's lines for a
/// change of divider ("W glitch_cks"), and no value gives all of those for a start ("W
/// glitch": the console still reads the old count where this core has the read 28 cycles
/// after the write, yet the new one where it has it 16 after). Either the count waits for
/// a clock of the divider's, or this core's time for that code is off (an instruction
/// cache fill beside an on-chip access is the candidate).
pub const WRITE_COUNT_DELAY: u64 = 8;
/// From `IOVF` being set to the request reaching the CPU: the TMU's, which puts the
/// probe's handler within 20 cycles of the console's ("W irq at": 4460-4518 here,
/// 4482-4530 there, the spread being where the count falls in the probe's polling).
pub const IRQ_DELAY: u64 = 2;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Wdt {
    cnt: u8,
    csr: u8,
    /// The cycle up to which the divider's rises have been counted.
    at: u64,
    /// A count a write made, and the cycle it is there from.
    extra: Option<u64>,
    /// Since when `IOVF` has been set.
    iovf_at: u64,
    /// The watchdog overflowed: `Some(true)` for a manual reset (`RSTS` set),
    /// `Some(false)` for a power-on reset.
    pub reset: Option<bool>,
}

impl Wdt {
    fn half(csr: u8) -> u64 {
        16 << (csr & csr::CKS)
    }

    /// Whether the selected output, gated by `TME`, is high at cycle `t`.
    fn high(csr: u8, t: u64) -> bool {
        csr & csr::TME != 0 && (t + PHASE) & Self::half(csr) != 0
    }

    /// The number of rises of the selected output in `(from, to]`.
    fn rises(csr: u8, from: u64, to: u64) -> u64 {
        let (h, d) = (Self::half(csr), 2 * Self::half(csr));
        (to + PHASE + h) / d - (from + PHASE + h) / d
    }

    /// The cycle of the `k`th rise after `from` (`k` from 1).
    fn rise(csr: u8, from: u64, k: u64) -> u64 {
        let (h, d) = (Self::half(csr), 2 * Self::half(csr));
        from + d - (from + PHASE + h) % d + (k - 1) * d
    }

    /// `n` counts, the one that overflows (if one does) at cycle `t(i)` for the `i`th.
    fn count(&mut self, n: u64, t: impl Fn(u64) -> u64) {
        let left = 256 - self.cnt as u64;
        if n >= left {
            let when = t(left);
            if self.csr & csr::WTIT != 0 {
                self.csr |= csr::WOVF;
                self.reset.get_or_insert(self.csr & csr::RSTS != 0);
            } else if self.csr & csr::IOVF == 0 {
                self.csr |= csr::IOVF;
                self.iovf_at = when;
            }
        }
        self.cnt = self.cnt.wrapping_add(n as u8);
    }

    fn run_to(&mut self, to: u64) {
        if self.csr & csr::TME != 0 && to > self.at {
            let (csr, from) = (self.csr, self.at);
            self.count(Self::rises(csr, from, to), |i| Self::rise(csr, from, i));
        }
        self.at = self.at.max(to);
    }

    /// Bring the counter up to cycle `now`.
    pub fn sync(&mut self, now: u64) {
        if let Some(e) = self.extra.filter(|&e| e <= now) {
            self.run_to(e);
            self.extra = None;
            self.count(1, |_| e);
        }
        self.run_to(now);
    }

    /// The cycle of the next thing the rest of the machine has to see: the interrupt
    /// request becoming due, or the overflow that sets `IOVF` or resets.
    pub fn next_event(&self, now: u64) -> Option<u64> {
        let irq = (self.csr & csr::IOVF != 0 && self.iovf_at + IRQ_DELAY > now).then_some(self.iovf_at + IRQ_DELAY);
        let flag = if self.csr & csr::WTIT != 0 { csr::WOVF } else { csr::IOVF };
        let delay = if self.csr & csr::WTIT != 0 { 0 } else { IRQ_DELAY };
        let left = 256 - self.cnt as u64;
        let over = if self.csr & flag != 0 {
            None
        } else if self.csr & csr::TME == 0 {
            self.extra.filter(|_| left == 1)
        } else {
            match self.extra {
                Some(e) => {
                    let before = Self::rises(self.csr, self.at, e.max(self.at));
                    if before >= left {
                        Some(Self::rise(self.csr, self.at, left))
                    } else if before + 1 == left {
                        Some(e)
                    } else {
                        Some(Self::rise(self.csr, self.at, left - 1))
                    }
                }
                None => Some(Self::rise(self.csr, self.at, left)),
            }
        };
        match (irq, over.map(|t| t + delay)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether the interval interrupt is requested at cycle `now` (after [`Wdt::sync`]).
    pub fn irq(&self, now: u64) -> bool {
        self.csr & csr::IOVF != 0 && self.iovf_at + IRQ_DELAY <= now
    }

    /// A read of `n` bytes at `a` (in either register's word), at cycle `now`.
    pub fn read(&mut self, a: u32, n: u32, now: u64) -> u32 {
        self.sync(now);
        match (a, n) {
            (WTCNT, 1) => self.cnt as u32,
            (WTCSR, 1) => self.csr as u32,
            _ => 0,
        }
    }

    /// A write of `n` bytes at `a`, at cycle `now`.
    pub fn write(&mut self, a: u32, n: u32, v: u32, now: u64) {
        self.sync(now);
        match (a, n, v >> 8 & 0xFF) {
            (WTCNT, 2, 0x5A) => self.cnt = v as u8,
            (WTCSR, 2, 0xA5) => {
                let (old, new) = (self.csr, v as u8);
                if !Self::high(old, now) && Self::high(new, now) {
                    self.extra.get_or_insert(now + WRITE_COUNT_DELAY);
                }
                if new & csr::IOVF != 0 && old & csr::IOVF == 0 {
                    self.iovf_at = now;
                }
                self.csr = new;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &mut Wdt, a: u32, v: u32, now: u64) {
        t.write(a, 2, v, now)
    }

    #[test]
    fn access_as_measured() {
        // "W reg" lines of hil/hw/wdt.txt.
        let mut t = Wdt::default();
        w(&mut t, WTCNT, 0x5A37, 0);
        assert_eq!(t.read(WTCNT, 1, 0), 0x37);
        for (n, v) in [(2, 0xA555), (2, 0x0066), (1, 0x99), (4, 0x5A12), (4, 0x5A00_5A13)] {
            t.write(WTCNT, n, v, 0);
            assert_eq!(t.read(WTCNT, 1, 0), 0x37, "{n} bytes {v:x}");
        }
        t.write(WTCNT + 1, 1, 0x5A, 0);
        assert_eq!((t.read(WTCNT, 2, 0), t.read(WTCNT, 4, 0), t.read(WTCNT + 1, 1, 0)), (0, 0, 0));
        w(&mut t, WTCSR, 0xA57F, 0);
        assert_eq!(t.read(WTCSR, 1, 0), 0x7F);
        w(&mut t, WTCSR, 0xA518, 0);
        assert_eq!(t.read(WTCSR, 1, 0), 0x18);
        w(&mut t, WTCSR, 0xA507, 0);
        for (n, v) in [(2, 0x5A05), (2, 0x0003), (1, 0x02), (4, 0xA501)] {
            t.write(WTCSR, n, v, 0);
            assert_eq!(t.read(WTCSR, 1, 0), 0x07, "{n} bytes {v:x}");
        }
        assert_eq!((t.read(WTCSR, 2, 0), t.read(WTCSR, 4, 0), t.read(WTCNT, 1, 0)), (0, 0, 0x37));
    }

    #[test]
    fn counts_on_the_rises_of_a_divider_that_never_stops() {
        // 1/4096: the output rises at 2048, 6144, ... whenever the counter was started.
        for start in [0, 1000, 2047] {
            let mut t = Wdt::default();
            w(&mut t, WTCSR, 0xA587, start);
            assert_eq!(t.read(WTCNT, 1, 2047), 0);
            assert_eq!(t.read(WTCNT, 1, 2048), 1);
            assert_eq!(t.read(WTCNT, 1, 6143), 1);
            assert_eq!(t.read(WTCNT, 1, 6144), 2);
            // IOVF at the 256th count, and the counter goes on.
            let over = 2048 + 255 * 4096;
            assert_eq!(t.next_event(6144), Some(over + IRQ_DELAY));
            assert_eq!(t.read(WTCSR, 1, over - 1), 0x87);
            assert_eq!(t.read(WTCSR, 1, over), 0x8F);
            assert!(!t.irq(over) && t.irq(over + IRQ_DELAY));
            assert_eq!(t.read(WTCNT, 1, over + 4096), 1);
        }
    }

    #[test]
    fn a_write_that_makes_the_gated_output_rise_counts() {
        // "W phase" lines: just after a count the 1/4096 output is high for 2048 cycles.
        // Stopped and started: a count while it is high, none while it is low; the same
        // value written again, the flag written, or stopping: none.
        for (at, counts) in [(150, 1), (1150, 1), (2200, 0), (3250, 0)] {
            for (op, n) in [(3, counts), (1, 0), (5, 0), (6, 0)] {
                let mut t = Wdt::default();
                w(&mut t, WTCNT, 0x5A11, 0);
                w(&mut t, WTCSR, 0xA587, 0);
                let now = 2048 + at;
                assert_eq!(t.read(WTCNT, 1, now), 0x12);
                match op {
                    3 => {
                        w(&mut t, WTCSR, 0xA507, now);
                        w(&mut t, WTCSR, 0xA587, now + 4);
                    }
                    1 => w(&mut t, WTCSR, 0xA587, now),
                    5 => w(&mut t, WTCSR, 0xA58F, now),
                    _ => w(&mut t, WTCSR, 0xA507, now),
                }
                assert_eq!(t.read(WTCNT, 1, now + 100), 0x12 + n, "op {op} at {at}");
            }
            // To 1/2048, whose output is low, high, low, high over the four quarters: a
            // count only where the old output is low and the new one high.
            let mut t = Wdt::default();
            w(&mut t, WTCNT, 0x5A11, 0);
            w(&mut t, WTCSR, 0xA587, 0);
            let now = 2048 + at;
            w(&mut t, WTCSR, 0xA586, now);
            assert_eq!(t.read(WTCNT, 1, now + 100), 0x12 + (at == 3250) as u32, "divider at {at}");
        }
    }

    #[test]
    fn the_count_is_kept_while_stopped_and_can_be_written_while_running() {
        let mut t = Wdt::default();
        w(&mut t, WTCSR, 0xA583, 0);
        assert_eq!(t.read(WTCNT, 1, 128 + 4 * 256), 5);
        w(&mut t, WTCSR, 0xA503, 128 + 4 * 256 + 10);
        assert_eq!(t.read(WTCNT, 1, 1_000_000), 5);
        // "W wr_f0": F0 written while it counts, the overflow sixteen counts on.
        let mut t = Wdt::default();
        w(&mut t, WTCSR, 0xA583, 0);
        w(&mut t, WTCNT, 0x5AF0, 300);
        assert_eq!(t.read(WTCNT, 1, 301), 0xF0);
        assert_eq!(t.next_event(301), Some(384 + 15 * 256 + IRQ_DELAY));
    }

    #[test]
    fn the_flag_is_storage_and_the_interrupt_its_level() {
        // "W iovf", "W irq level", "W irq wtit".
        let mut t = Wdt::default();
        w(&mut t, WTCSR, 0xA508, 100);
        assert!(!t.irq(100) && t.irq(100 + IRQ_DELAY));
        assert_eq!(t.next_event(100), Some(100 + IRQ_DELAY));
        assert_eq!(t.next_event(200), None);
        w(&mut t, WTCSR, 0xA500, 200);
        assert!(!t.irq(300));
        w(&mut t, WTCSR, 0xA548, 300);
        assert!(t.irq(310));
        // Running: written to 1 it stays, written to 0 it goes, and the next overflow is a
        // whole 256 counts after the last.
        let mut t = Wdt::default();
        w(&mut t, WTCNT, 0x5AFF, 0);
        w(&mut t, WTCSR, 0xA580, 0);
        assert_eq!(t.read(WTCSR, 1, 16), 0x88);
        w(&mut t, WTCSR, 0xA588, 20);
        assert_eq!(t.read(WTCSR, 1, 20), 0x88);
        w(&mut t, WTCSR, 0xA580, 30);
        assert_eq!(t.read(WTCSR, 1, 16 + 256 * 32 - 1), 0x80);
        assert_eq!(t.read(WTCSR, 1, 16 + 256 * 32), 0x88);
    }

    #[test]
    fn the_watchdog_overflowing_asks_for_a_reset() {
        let mut t = Wdt::default();
        w(&mut t, WTCNT, 0x5AFE, 0);
        w(&mut t, WTCSR, 0xA560, 0);
        w(&mut t, WTCSR, 0xA5E0, 0);
        assert_eq!(t.next_event(0), Some(48));
        t.sync(47);
        assert_eq!(t.reset, None);
        t.sync(48);
        assert_eq!(t.reset, Some(true));
        assert_eq!(t.read(WTCSR, 1, 48) as u8 & (csr::WOVF | csr::IOVF), csr::WOVF);
    }
}
