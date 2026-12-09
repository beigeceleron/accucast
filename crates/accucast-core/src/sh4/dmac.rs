//! The SH-4's DMA controller (SH7750 manual section 14), as measured on the console by
//! `hil/tests/dma_suite` (2026-11-29; results in `hil/hw/dma_suite.txt`).
//!
//! | Address | Register |
//! |---|---|
//! | `0xFFA0_0000 + 0x10 n` | `SAR`n: source (physical) |
//! | `0xFFA0_0004 + 0x10 n` | `DAR`n: destination (physical) |
//! | `0xFFA0_0008 + 0x10 n` | `DMATCR`n: transfer count, in units |
//! | `0xFFA0_000C + 0x10 n` | `CHCR`n: channel control |
//! | `0xFFA0_0040` | `DMAOR`: operation (DME, NMIF, AE, DDT, priority) |
//!
//! This holds the registers and decides what a channel does; [`super::onchip::OnChip`]
//! moves the data, since it owns the memory. Measured behaviour:
//!
//! - An auto-request channel (`CHCR.RS` 4-6) runs when `CHCR.DE` and `DMAOR.DME` are
//!   set and `TE`, `DMAOR.AE` and `NMIF` clear: `DMATCR` units of `CHCR.TS` (8, 1, 2, 4
//!   or 32 bytes), `SAR`/`DAR` fixed, incremented or decremented by a unit per unit
//!   (`SM`/`DM` 0, 1, 2). At the end `DMATCR` = 0 and `TE` is set; the rest of `CHCR`
//!   keeps what was written.
//! - `TE` (and `DMAOR.AE`, `NMIF`) clear only when 0 is written after a read saw 1: KOS's
//!   interrupt handler writes `CHCR = 0` without reading and `TE` stays set.
//! - A source or destination not aligned to the unit sets `DMAOR.AE` and moves nothing
//!   (`DMATCR` and `TE` unchanged).
//! - Channel 2 in external-request mode (`RS` 2) is Holly's CH2-DMA: `SB_C2DST` asks for
//!   `SB_C2DLEN` bytes from `SAR2` to `SB_C2DSTAT`; at the end `SAR2` has advanced, the
//!   count is 0 and `TE` is set (Holly's side is in [`crate::memmap`]).
//!
//! The transfer-end interrupt (DMTE0-3) is asserted while `TE` and `CHCR.IE` are both set,
//! the address error interrupt (DMAE) while `AE` is.
//!
//! How long a transfer takes is [`super::onchip::OnChip`]'s (`hil/tests/ta_dma_time`): the
//! data moves when the transfer starts, and [`Dmac::end`] sets `TE` when its time is up;
//! the channel does not start again in between. Not modelled: the other request sources (SCI, SCIF, TMU2, the
//! external pins of channels 0 and 1), cycle-steal versus burst, the priority order
//! (transfers do not overlap), `DMATCR = 0` meaning 2^24 units, and `NMIF` (no NMI).

pub const BASE: u32 = 0xFFA0_0000;
pub const DMAOR: u32 = 0xFFA0_0040;
pub const END: u32 = 0xFFA0_0043;

pub mod chcr {
    pub const DE: u32 = 1 << 0;
    pub const TE: u32 = 1 << 1;
    pub const IE: u32 = 1 << 2;
}

pub mod dmaor {
    pub const DME: u32 = 1 << 0;
    pub const NMIF: u32 = 1 << 1;
    pub const AE: u32 = 1 << 2;
    pub const DDT: u32 = 1 << 15;
}

/// INTEVT of each channel's transfer-end interrupt, and of the address error.
pub const DMTE: [u32; 4] = [0x640, 0x660, 0x680, 0x6A0];
pub const DMAE: u32 = 0x6C0;

/// Holly's request for a CH2-DMA: `len` bytes to `dest` (`SB_C2DSTAT`, `SB_C2DLEN`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ch2Request {
    pub dest: u32,
    pub len: u32,
}

/// One unit of a transfer, as the channel decides it: move `size` bytes from `src` to `dst`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    pub src: u32,
    pub dst: u32,
    pub size: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Dmac {
    pub sar: [u32; 4],
    pub dar: [u32; 4],
    pub tcr: [u32; 4],
    pub chcr: [u32; 4],
    pub dmaor: u32,
    /// A read since the last write saw TE set (so writing 0 clears it).
    te_seen: [bool; 4],
    /// The same for DMAOR's AE and NMIF.
    flags_seen: u32,
    /// A transfer is under way on the channel ([`Dmac::end`] ends it).
    running: [bool; 4],
}

impl Dmac {
    pub fn new() -> Self {
        Self::default()
    }

    /// The registers as the console's boot ROM and dcload-ip leave them (dma_suite's
    /// first lines after a reset): DDT mode, priority CH2-0-1-3, DME; channel 2 set up
    /// for KOS's PVR DMA but off; channel 0 holding the ROM's last GD-ROM transfer.
    pub fn at_boot() -> Self {
        Self {
            sar: [0x0C04_7300, 0, 0xACD9_E540, 0],
            dar: [0x0C05_B4E0, 0, 0, 0],
            tcr: [0; 4],
            chcr: [0x0008_53C3, 0x5440, 0x12C0, 0x5440],
            dmaor: 0x8201,
            ..Self::default()
        }
    }

    /// Bytes per unit for `CHCR.TS`.
    pub fn unit_size(chcr: u32) -> u32 {
        match (chcr >> 4) & 7 {
            0 => 8,
            1 => 1,
            2 => 2,
            3 => 4,
            _ => 32,
        }
    }

    fn request(&self, ch: usize) -> u32 {
        (self.chcr[ch] >> 8) & 0xF
    }

    /// Whether channel `ch` may transfer now (enabled, not ended, no error).
    fn enabled(&self, ch: usize) -> bool {
        let c = self.chcr[ch];
        self.dmaor & (dmaor::DME | dmaor::AE | dmaor::NMIF) == dmaor::DME && c & (chcr::DE | chcr::TE) == chcr::DE
    }

    /// An auto-request channel that is ready to run.
    pub fn auto_ready(&self, ch: usize) -> bool {
        !self.running[ch] && self.enabled(ch) && matches!(self.request(ch), 4..=6)
    }

    /// Channel 2 ready for Holly's external request.
    pub fn ch2_ready(&self) -> bool {
        !self.running[2] && self.enabled(2) && matches!(self.request(2), 0 | 2 | 3)
    }

    fn step(addr: u32, mode: u32, size: u32) -> u32 {
        match mode {
            1 => addr.wrapping_add(size),
            2 => addr.wrapping_sub(size),
            _ => addr,
        }
    }

    /// The units an auto-request transfer on `ch` moves, or `None` (and AE set) if its
    /// addresses are not aligned to the unit. The channel is running until [`Dmac::end`].
    pub fn run_auto(&mut self, ch: usize) -> Option<Vec<Unit>> {
        let c = self.chcr[ch];
        let size = Self::unit_size(c);
        let (sm, dm) = ((c >> 12) & 3, (c >> 14) & 3);
        if (self.sar[ch] | self.dar[ch]) % size != 0 {
            self.dmaor |= dmaor::AE;
            return None;
        }
        let mut units = Vec::with_capacity(self.tcr[ch] as usize);
        for _ in 0..self.tcr[ch] & 0x00FF_FFFF {
            units.push(Unit { src: self.sar[ch] & 0x1FFF_FFFF, dst: self.dar[ch] & 0x1FFF_FFFF, size });
            self.sar[ch] = Self::step(self.sar[ch], sm, size);
            self.dar[ch] = Self::step(self.dar[ch], dm, size);
        }
        self.tcr[ch] = 0;
        self.running[ch] = true;
        Some(units)
    }

    /// The transfer on `ch` is over: `TE` if the count is done.
    pub fn end(&mut self, ch: usize) {
        self.running[ch] = false;
        if self.tcr[ch] == 0 {
            self.chcr[ch] |= chcr::TE;
        }
    }

    /// Holly's CH2-DMA: `len` bytes from SAR2 (the destination is Holly's). Returns the
    /// physical source address and the bytes it may move (at most the count left).
    pub fn run_ch2(&mut self, len: u32) -> (u32, u32) {
        let c = self.chcr[2];
        let size = Self::unit_size(c);
        let n = len.min(self.tcr[2].saturating_mul(size));
        let src = self.sar[2] & 0x1FFF_FFFF;
        self.sar[2] = self.sar[2].wrapping_add(n);
        self.tcr[2] -= n / size;
        self.running[2] = true;
        (src, n)
    }

    /// The interrupts the controller asserts: (INTEVT, asserted).
    pub fn irqs(&self) -> [(u32, bool); 5] {
        let te = |ch: usize| self.chcr[ch] & (chcr::TE | chcr::IE) == chcr::TE | chcr::IE;
        [(DMTE[0], te(0)), (DMTE[1], te(1)), (DMTE[2], te(2)), (DMTE[3], te(3)), (DMAE, self.dmaor & dmaor::AE != 0)]
    }

    /// Read the register at word offset `off` from [`BASE`].
    pub fn read(&mut self, off: u32) -> u32 {
        if off == 0x40 {
            self.flags_seen = self.dmaor & (dmaor::AE | dmaor::NMIF);
            return self.dmaor;
        }
        let (ch, r) = ((off / 0x10) as usize, off % 0x10);
        if ch > 3 {
            return 0;
        }
        match r {
            0x0 => self.sar[ch],
            0x4 => self.dar[ch],
            0x8 => self.tcr[ch],
            _ => {
                self.te_seen[ch] = self.chcr[ch] & chcr::TE != 0;
                self.chcr[ch]
            }
        }
    }

    /// Write the bytes `mask` selects of the register at word offset `off`.
    pub fn write(&mut self, off: u32, v: u32, mask: u32) {
        let merge = |old: u32| (old & !mask) | (v & mask);
        if off == 0x40 {
            let sticky = dmaor::AE | dmaor::NMIF;
            let new = merge(self.dmaor);
            // AE/NMIF: kept unless written 0 after being read as 1; never set by a write.
            let kept = self.dmaor & sticky & !(self.flags_seen & !new);
            self.dmaor = (new & !sticky) | kept;
            self.flags_seen = 0;
            return;
        }
        let (ch, r) = ((off / 0x10) as usize, off % 0x10);
        if ch > 3 {
            return;
        }
        match r {
            0x0 => self.sar[ch] = merge(self.sar[ch]),
            0x4 => self.dar[ch] = merge(self.dar[ch]),
            0x8 => self.tcr[ch] = merge(self.tcr[ch]) & 0x00FF_FFFF,
            _ => {
                let new = merge(self.chcr[ch]);
                let te = self.chcr[ch] & chcr::TE != 0 && !(self.te_seen[ch] && new & chcr::TE == 0);
                self.chcr[ch] = (new & !chcr::TE) | if te { chcr::TE } else { 0 };
                self.te_seen[ch] = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(chcr: u32, sar: u32, dar: u32, tcr: u32) -> Dmac {
        let mut d = Dmac::at_boot();
        d.write(0x10 + 0x0, sar, !0);
        d.write(0x10 + 0x4, dar, !0);
        d.write(0x10 + 0x8, tcr, !0);
        d.write(0x10 + 0xC, chcr, !0);
        d
    }

    #[test]
    fn auto_transfer_steps_the_addresses_and_ends() {
        // dma_suite auto_inc_dec: 32-byte units, source incrementing, destination decrementing.
        let mut d = channel(0x9441, 0x0CC1_0080, 0x0CC2_00A0, 2);
        assert!(d.auto_ready(1));
        let u = d.run_auto(1).unwrap();
        assert!(!d.auto_ready(1), "running");
        d.end(1);
        assert_eq!(u, vec![
            Unit { src: 0x0CC1_0080, dst: 0x0CC2_00A0, size: 32 },
            Unit { src: 0x0CC1_00A0, dst: 0x0CC2_0080, size: 32 },
        ]);
        assert_eq!((d.sar[1], d.dar[1], d.tcr[1], d.chcr[1]), (0x0CC1_00C0, 0x0CC2_0060, 0, 0x9443));
        assert!(!d.auto_ready(1), "ended");
    }

    #[test]
    fn te_clears_only_after_being_read() {
        let mut d = channel(0x5441, 0x0CC1_0080, 0x0CC2_0080, 2);
        d.run_auto(1);
        d.end(1);
        d.write(0x1C, 0, !0);
        assert_eq!(d.read(0x1C), chcr::TE, "blind write: TE stays (dma_suite te_clear)");
        d.write(0x1C, 0, !0);
        assert_eq!(d.read(0x1C), 0, "after reading 1");
    }

    #[test]
    fn misaligned_unit_sets_ae_and_moves_nothing() {
        let mut d = channel(0x5441, 0x0CC1_0084, 0x0CC2_0080, 2);
        assert_eq!(d.run_auto(1), None);
        assert_eq!((d.tcr[1], d.chcr[1], d.dmaor), (2, 0x5441, 0x8205));
        assert!(!d.auto_ready(1));
        assert!(d.irqs()[4].1, "DMAE");
        let v = d.read(0x40);
        d.write(0x40, v & !dmaor::AE, !0);
        assert_eq!(d.dmaor, 0x8201);
    }

    #[test]
    fn transfer_end_interrupt_follows_te_and_ie() {
        let mut d = channel(0x5445, 0x0CC1_0080, 0x0CC2_0080, 1);
        d.run_auto(1);
        assert!(!d.irqs()[1].1, "not before the end");
        d.end(1);
        assert!(d.irqs()[1].1);
        d.write(0x1C, 0, !0); // KOS's handler: CHCR = 0, unread
        assert!(!d.irqs()[1].1, "IE cleared: deasserted although TE stays");
        assert_eq!(d.chcr[1], chcr::TE);
    }

    #[test]
    fn ch2_counts_down_and_ends() {
        let mut d = Dmac::at_boot();
        d.write(0x2C, 0, !0);
        d.write(0x20, 0x0CC1_0080, !0);
        d.write(0x28, 8, !0);
        d.write(0x2C, 0x12C1, !0);
        assert!(d.ch2_ready());
        assert_eq!(d.run_ch2(256), (0x0CC1_0080, 256));
        d.end(2);
        assert_eq!((d.sar[2], d.tcr[2], d.chcr[2]), (0x0CC1_0180, 0, 0x12C3));
    }
}
