//! The SH-4's timer unit (SH7750 manual section 12): three 32-bit down
//! counters clocked from the peripheral clock Pφ through a prescaler.
//!
//! | Offset from `0xFFD8_0000` | Register | Size |
//! |---|---|---|
//! | `0x00` | `TOCR` | 8 |
//! | `0x04` | `TSTR` (bit n starts channel n) | 8 |
//! | `0x08 + 0xC n` | `TCOR`n (reload value) | 32 |
//! | `0x0C + 0xC n` | `TCNT`n | 32 |
//! | `0x10 + 0xC n` | `TCR`n | 16 |
//! | `0x2C` | `TCPR2` (input capture) | 32 |
//!
//! A started channel counts down once every 4, 16, 64, 256 or 1024 Pφ cycles
//! (`TCR.TPSC` 0-4). The prescaler runs free: starting a channel does not restart it, and
//! the start takes a while to reach the counter, so the first count comes
//! 18 to 33 CPU cycles after the write to `TSTR` at Pφ/4 (measured: the timing suite's
//! interrupt probe, where the cycle the interrupt lands on moves with the cycle the
//! timer was started on, modulo 16). The count after 0 reloads `TCOR` and sets `TCR.UNF`.
//! With `TCR.UNIE` set, UNF holds the channel's interrupt (TUNI0-2, INTEVT
//! `0x400`/`0x420`/`0x440`) asserted until software writes UNF back to 0.
//! Writing 1 to UNF leaves it as it is. Writing `TCNT` while its channel runs does
//! nothing (measured on the console); stop the channel first, as KOS does.
//!
//! Not modelled: the RTC and external clocks (TPSC 6 and 7, and reserved 5;
//! a channel set to them does not count), input capture (`TCR2.ICPE`, `TCPR2`,
//! TICPI2), and `TOCR`. On the console all of this is unused by KOS.
//!
//! Time is CPU cycles. The Dreamcast's Pφ is the CPU clock / 4 (49.875 MHz).
//! The counters are brought up to date lazily, on access and when the
//! machine reaches [`Tmu::next_underflow`].

/// INTEVT of each channel's underflow interrupt.
pub const TUNI: [u32; 3] = [0x400, 0x420, 0x440];
pub const BASE: u32 = 0xFFD8_0000;
pub const END: u32 = 0xFFD8_002F;
/// CPU cycles per Pφ cycle.
pub const PCLK_DIV: u64 = 4;

// A write reaches the timer unit 16 CPU cycles after its bus cycle began
// (`super::bsc::Bsc::onchip`). A prescaler edge in that very cycle counts for a
// channel the write starts, and goes by the old setting for one whose `TCR` it changes
// (the interrupt probe at Pφ/16 and Pφ/64, whose handler puts `TCR1` back to Pφ/4 and
// then reads one count, not two).

pub mod tcr {
    pub const TPSC: u16 = 0x7;
    pub const UNIE: u16 = 1 << 5;
    pub const UNF: u16 = 1 << 8;
    /// The bits that exist: ICPF, UNF, ICPE, UNIE, CKEG, TPSC.
    pub const MASK: u16 = 0x3FF;
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Tmu {
    pub tocr: u8,
    pub tstr: u8,
    pub tcor: [u32; 3],
    pub tcnt: [u32; 3],
    pub tcr: [u16; 3],
    pub tcpr2: u32,
    /// The CPU cycle each channel's interrupt request went up (UNF with UNIE).
    since: [u64; 3],
    /// The CPU cycle the counters are up to date with.
    now: u64,
}

impl Tmu {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pφ cycles per count of channel `i`, or `None` if it is stopped or on a
    /// clock that is not modelled.
    fn divider(&self, i: usize) -> Option<u64> {
        if self.tstr & (1 << i) == 0 {
            return None;
        }
        match self.tcr[i] & tcr::TPSC {
            p @ 0..=4 => Some(4 << (2 * p)),
            _ => None,
        }
    }

    /// Bring the counters up to CPU cycle `now`.
    pub fn sync(&mut self, now: u64) {
        if now <= self.now {
            return;
        }
        let before = self.now;
        self.now = now;
        for i in 0..3 {
            let Some(div) = self.divider(i) else { continue };
            // The prescaler's periods are fixed in time: a count at every multiple.
            let period = div * PCLK_DIV;
            let from = before;
            let counts = now / period - from / period;
            if counts == 0 {
                continue;
            }
            let cnt = self.tcnt[i] as u64;
            if counts <= cnt {
                self.tcnt[i] = (cnt - counts) as u32;
            } else {
                // cnt+1 counts reach the first reload; every tcor+1 after that is another.
                let after = (counts - cnt - 1) % (self.tcor[i] as u64 + 1);
                self.tcnt[i] = (self.tcor[i] as u64 - after) as u32;
                if !self.irq(i) {
                    self.since[i] = (from / period + cnt + 1) * period;
                }
                self.tcr[i] |= tcr::UNF;
            }
        }
    }

    /// Whether channel `i` is asserting its interrupt.
    pub fn irq(&self, i: usize) -> bool {
        self.tcr[i] & (tcr::UNF | tcr::UNIE) == tcr::UNF | tcr::UNIE
    }

    /// The CPU cycle channel `i`'s interrupt request went up, if it is up.
    pub fn irq_since(&self, i: usize) -> Option<u64> {
        self.irq(i).then_some(self.since[i])
    }

    /// The CPU cycle at which the next interrupt will be asserted, counted from
    /// the last [`Tmu::sync`]. `None` if no running channel with UNIE set can
    /// raise one (or one is already asserted).
    pub fn next_underflow(&self) -> Option<u64> {
        (0..3)
            .filter(|&i| self.tcr[i] & tcr::UNIE != 0 && !self.irq(i))
            .filter_map(|i| {
                let period = self.divider(i)? * PCLK_DIV;
                Some((self.now / period + self.tcnt[i] as u64 + 1) * period)
            })
            .min()
    }

    /// Read the register at offset `off` (word aligned) as a 32-bit word.
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x00 => self.tocr as u32,
            0x04 => self.tstr as u32,
            0x2C => self.tcpr2,
            0x08..=0x2B => {
                let (i, r) = (((off - 8) / 12) as usize, (off - 8) % 12);
                match r {
                    0 => self.tcor[i],
                    4 => self.tcnt[i],
                    _ => self.tcr[i] as u32,
                }
            }
            _ => 0,
        }
    }

    /// Write the bytes `mask` selects of the register at `off` (word aligned).
    pub fn write(&mut self, off: u32, v: u32, mask: u32) {
        let merge = |old: u32| (old & !mask) | (v & mask);
        match off {
            0x00 => self.tocr = merge(self.tocr as u32) as u8 & 1,
            0x04 => {
                let started = merge(self.tstr as u32) as u8 & 7 & !self.tstr;
                self.tstr = merge(self.tstr as u32) as u8 & 7;
                for i in 0..3 {
                    // A prescaler edge in the cycle the start arrives in counts.
                    let edge = self.divider(i).is_some_and(|div| self.now % (div * PCLK_DIV) == 0);
                    if started & 1 << i != 0 && edge {
                        if self.tcnt[i] == 0 {
                            let was = self.irq(i);
                            self.tcnt[i] = self.tcor[i];
                            self.tcr[i] |= tcr::UNF;
                            if self.irq(i) && !was {
                                self.since[i] = self.now;
                            }
                        } else {
                            self.tcnt[i] -= 1;
                        }
                    }
                }
            }
            0x2C => {} // read-only
            0x08..=0x2B => {
                let (i, r) = (((off - 8) / 12) as usize, (off - 8) % 12);
                match r {
                    0 => self.tcor[i] = merge(self.tcor[i]),
                    // Measured: a TCNT write while the channel counts is ignored (TMU2 at
                    // Pφ/4 counted on through it, and a watchdog kicked every 3 ms still
                    // fired on time; hil/tests/exc_suite TMU_WRITE_TEST, 2026-11-29).
                    // Stopped, the write takes.
                    4 if self.tstr & (1 << i) != 0 => {}
                    4 => self.tcnt[i] = merge(self.tcnt[i]),
                    _ => {
                        let old = self.tcr[i];
                        let mut new = merge(old as u32) as u16 & tcr::MASK;
                        // UNF (and ICPF) can only be cleared.
                        let flags = tcr::UNF | 1 << 9;
                        new = (new & !flags) | (new & old & flags);
                        let was = self.irq(i);
                        self.tcr[i] = new;
                        if self.irq(i) && !was {
                            self.since[i] = self.now;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Channel 0 started in cycle 1, which is no edge of any prescaler.
    fn started(tcor: u32, tcnt: u32, tcr: u16) -> Tmu {
        let mut t = Tmu::new();
        t.sync(1);
        t.write(0x08, tcor, !0);
        t.write(0x0C, tcnt, !0);
        t.write(0x10, tcr as u32, 0xFFFF);
        t.write(0x04, 1, 0xFF);
        t
    }

    #[test]
    fn counts_every_four_pclk_and_reloads_after_zero() {
        let mut t = started(9, 2, 0);
        // TPSC 0: one count per 4 Pφ = 16 CPU cycles.
        t.sync(15);
        assert_eq!(t.tcnt[0], 2);
        t.sync(16);
        assert_eq!(t.tcnt[0], 1);
        t.sync(48);
        assert_eq!((t.tcnt[0], t.tcr[0] & tcr::UNF), (9, tcr::UNF), "0 -> reload on the third count");
        // 25 more counts: 9..0 (9 counts) then reload and 15 more: 10 per period.
        t.sync(48 + 25 * 16);
        assert_eq!(t.tcnt[0], 4);
    }

    #[test]
    fn the_prescaler_runs_free_and_an_edge_at_the_start_counts() {
        let mut t = Tmu::new();
        t.write(0x08, 9, !0);
        t.write(0x0C, 5, !0);
        t.sync(32);
        t.write(0x04, 1, 0xFF);
        assert_eq!(t.tcnt[0], 4, "started on an edge: that edge counts");
        let mut t = Tmu::new();
        t.write(0x08, 9, !0);
        t.write(0x0C, 5, !0);
        t.sync(45);
        t.write(0x04, 1, 0xFF);
        t.sync(47);
        assert_eq!(t.tcnt[0], 5);
        t.sync(48);
        assert_eq!(t.tcnt[0], 4, "the first count is at the next multiple of 16, three cycles on");
    }

    #[test]
    fn prescaler_and_stopped_channels() {
        let mut t = started(100, 100, 2); // Pφ/64
        t.sync(64 * 4 * 3);
        assert_eq!(t.tcnt[0], 97);
        t.write(0x04, 0, 0xFF);
        t.sync(1 << 20);
        assert_eq!(t.tcnt[0], 97);
        let mut r = started(5, 5, 6); // RTC clock: not modelled, does not count
        r.sync(1 << 20);
        assert_eq!(r.tcnt[0], 5);
    }

    #[test]
    fn unf_is_only_cleared_and_unie_makes_the_interrupt() {
        let mut t = started(3, 0, tcr::UNIE);
        assert_eq!(t.next_underflow(), Some(16));
        t.sync(16);
        assert!(t.irq(0));
        assert_eq!(t.next_underflow(), None, "already asserted");
        // Writing 1 to UNF keeps it; KOS's `TCR &= ~UNF` clears it.
        t.write(0x10, (tcr::UNIE | tcr::UNF) as u32, 0xFFFF);
        assert!(t.irq(0));
        t.write(0x10, tcr::UNIE as u32, 0xFFFF);
        assert!(!t.irq(0));
        t.write(0x10, (tcr::UNIE | tcr::UNF) as u32, 0xFFFF);
        assert!(!t.irq(0), "1 cannot set UNF");
        // the next underflow: 3,2,1,0 then reload = 4 counts = 64 cycles after 16
        assert_eq!(t.next_underflow(), Some(80));
    }

    #[test]
    fn next_underflow_is_exact() {
        let mut t = started(1000, 37, 1 | tcr::UNIE); // Pφ/16
        t.sync(1234);
        let at = t.next_underflow().unwrap();
        let mut u = t.clone();
        u.sync(at - 1);
        assert_eq!(u.tcr[0] & tcr::UNF, 0);
        u.sync(at);
        assert_ne!(u.tcr[0] & tcr::UNF, 0);
    }

    #[test]
    fn tcnt_writes_only_take_while_stopped() {
        let mut t = started(0xFF_FFFF, 0x80_0000, 0);
        t.sync(16 * 2);
        t.write(0x0C, 0xFF_FFFF, !0);
        assert_eq!(t.tcnt[0], 0x7F_FFFE, "running: the write is ignored");
        t.write(0x04, 0, 0xFF);
        t.write(0x0C, 0x12_3456, !0);
        assert_eq!(t.tcnt[0], 0x12_3456, "stopped: it takes");
    }

    #[test]
    fn register_layout() {
        let mut t = Tmu::new();
        t.write(0x20, 0x1234_5678, !0); // TCOR2
        t.write(0x28, 0xFFFF, 0xFFFF); // TCR2: UNF/ICPF cannot be set
        assert_eq!(t.read(0x20), 0x1234_5678);
        assert_eq!(t.read(0x28), 0xFF);
        assert_eq!(t.tcr[2], 0xFF);
    }
}
