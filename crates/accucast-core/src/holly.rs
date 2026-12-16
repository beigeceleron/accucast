//! Holly's interrupt controller (Sega manual section 2.7 and 8.4.1): the
//! status registers `SB_ISTNRM`/`SB_ISTEXT`/`SB_ISTERR`, the nine level mask
//! registers `SB_IML{2,4,6}{NRM,EXT,ERR}`, and the DMA trigger masks
//! `SB_PDT*` and `SB_G2DT*` (stored only: the DMAs' hardware triggers are not modelled).
//!
//! Devices call [`Intc::raise_normal`], [`Intc::raise_error`] and
//! [`Intc::set_external`]; the CPU side asks [`Intc::pending`] which
//! `INTEVT` code, if any, is on the IRL lines for a given `SR.IMASK`.
//!
//! Behaviour taken from the manual:
//! - writing 1 to a bit of `ISTNRM` or `ISTERR` clears it; `ISTEXT` is read
//!   only (its bits follow the device); writes to `ISTNRM` bits 30 and 31 do nothing;
//! - `ISTNRM` bit 30 reads as "any `ISTEXT` bit set", bit 31 as "any `ISTERR` bit set";
//! - an interrupt reaches the SH-4 at level L when `status & IMLL` is non-zero for
//!   that type; level 6 beats 4 beats 2.
//!
//! Assumed (unchecked on hardware): the two summary bits do not themselves
//! raise interrupts even if a mask register has them set; level 6/4/2 map to
//! `INTEVT` 0x320/0x360/0x3A0 and to SH-4 priority 6/4/2 (the KallistiOS
//! names `IRQ9/IRQ11/IRQ13` are the IRL codes 15 - level); a read-back of a
//! mask register returns every bit written.

/// Register offsets from `0x005F_6900`.
pub const BASE: u32 = 0x005F_6900;
pub const ISTNRM: u32 = 0x00;
pub const ISTEXT: u32 = 0x04;
pub const ISTERR: u32 = 0x08;
pub const IML2NRM: u32 = 0x10;
pub const IML4NRM: u32 = 0x20;
pub const IML6NRM: u32 = 0x30;
pub const PDTNRM: u32 = 0x40;
pub const PDTEXT: u32 = 0x44;
pub const G2DTNRM: u32 = 0x50;
pub const G2DTEXT: u32 = 0x54;
/// One past the last register this block owns.
pub const END: u32 = 0x58;

/// Normal-interrupt bit numbers the manual pins down (examples and the DMA
/// chapters). Other bits work the same way but have no name here yet.
pub mod nrm {
    pub const RENDER_DONE_VIDEO: u32 = 0;
    pub const RENDER_DONE_ISP: u32 = 1;
    pub const RENDER_DONE_TSP: u32 = 2;
    pub const VBLANK_IN: u32 = 3;
    pub const VBLANK_OUT: u32 = 4;
    pub const HBLANK_IN: u32 = 5;
    pub const TA_OPAQUE_LIST_DONE: u32 = 7;
    // Bits 8-10 and 21 are from KallistiOS's ASIC event numbers, not from the manual's text.
    pub const TA_OPAQUE_MODVOL_DONE: u32 = 8;
    pub const TA_TRANS_LIST_DONE: u32 = 9;
    pub const TA_TRANS_MODVOL_DONE: u32 = 10;
    pub const TA_PUNCH_THROUGH_DONE: u32 = 21;
    pub const PVR_DMA_END: u32 = 11;
    pub const MAPLE_DMA_END: u32 = 12;
    pub const MAPLE_VBLANK_OVER: u32 = 13;
    pub const G1_DMA_END: u32 = 14;
    /// G2 DMA channel 0's end (the AICA's); channels 1-3 follow (16-18).
    pub const G2_AICA_DMA_END: u32 = 15;
    pub const G2_EXT1_DMA_END: u32 = 16;
    pub const CH2_DMA_END: u32 = 19;
    pub const SORT_DMA_END: u32 = 20;
    /// Reads as the OR of `ISTEXT`.
    pub const EXT_SUMMARY: u32 = 30;
    /// Reads as the OR of `ISTERR`.
    pub const ERR_SUMMARY: u32 = 31;
}

/// External interrupt bits (`ISTEXT`).
/// Error bits.
pub mod err {
    /// PVR-DMA: a start address outside the areas it may use ([`crate::pvr_dma`]).
    pub const PVR_DMA_ILLEGAL_ADDRESS: u32 = 6;
    /// PVR-DMA: a copy ran past the end of `SB_PDAPRO`'s RAM range.
    pub const PVR_DMA_OVERRUN: u32 = 7;
    /// G2: an SH-4 access timed out (`SB_G2TRTO`).
    pub const G2_CPU_TIMEOUT: u32 = 27;
}

pub mod ext {
    pub const GDROM: u32 = 0;
    pub const AICA: u32 = 1;
    pub const MODEM: u32 = 2;
    pub const EXPANSION: u32 = 3;
}

const SUMMARY_MASK: u32 = 0xC000_0000;

/// SH-4 priority level and `INTEVT` code for the three Holly levels, high to low.
pub const LEVELS: [(u32, u32); 3] = [(6, 0x320), (4, 0x360), (2, 0x3A0)];

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Intc {
    /// Latched normal interrupts (bits 30 and 31 are derived, never stored).
    nrm: u32,
    err: u32,
    /// Device-driven level inputs.
    ext: u32,
    /// `iml[level index][0 = NRM, 1 = EXT, 2 = ERR]`, level index 0 = 2, 1 = 4, 2 = 6.
    iml: [[u32; 3]; 3],
    pdt: [u32; 2],
    g2dt: [u32; 2],
    /// Which level indices are asserted, kept up to date by every change above so that
    /// [`Intc::pending`], asked before every instruction, is a lookup.
    active: u8,
}

impl Intc {
    pub fn new() -> Self {
        Self::default()
    }

    /// A normal interrupt source fires (sets its `ISTNRM` bit).
    pub fn raise_normal(&mut self, bit: u32) {
        debug_assert!(bit < 30);
        self.nrm |= 1 << bit;
        self.update();
    }

    pub fn raise_error(&mut self, bit: u32) {
        self.err |= 1 << bit;
        self.update();
    }

    /// Drive an external interrupt line; it stays set until the device drops it.
    pub fn set_external(&mut self, bit: u32, level: bool) {
        if level {
            self.ext |= 1 << bit;
        } else {
            self.ext &= !(1 << bit);
        }
        self.update();
    }

    /// Whether external interrupt `bit` is enabled at any level (it could reach the CPU).
    pub fn ext_enabled(&self, bit: u32) -> bool {
        (self.iml[0][1] | self.iml[1][1] | self.iml[2][1]) & (1 << bit) != 0
    }

    /// Whether the register at `off` is one of the level masks.
    pub fn is_mask(off: u32) -> bool {
        Self::mask_slot(off & !3).is_some()
    }

    /// `SB_ISTNRM` as software reads it.
    pub fn istnrm(&self) -> u32 {
        let mut v = self.nrm & !SUMMARY_MASK;
        if self.ext != 0 {
            v |= 1 << nrm::EXT_SUMMARY;
        }
        if self.err != 0 {
            v |= 1 << nrm::ERR_SUMMARY;
        }
        v
    }

    fn mask_slot(off: u32) -> Option<(usize, usize)> {
        // IML2/4/6 at 0x10/0x20/0x30, three registers each.
        let level = match off >> 4 {
            1 => 0,
            2 => 1,
            3 => 2,
            _ => return None,
        };
        (off & 0xF < 0xC && off & 3 == 0).then_some((level, (off as usize & 0xF) / 4))
    }

    /// Read the register at byte offset `off` from `0x005F_6900`.
    pub fn read(&self, off: u32) -> u32 {
        match off {
            ISTNRM => self.istnrm(),
            ISTEXT => self.ext,
            ISTERR => self.err,
            PDTNRM => self.pdt[0],
            PDTEXT => self.pdt[1],
            G2DTNRM => self.g2dt[0],
            G2DTEXT => self.g2dt[1],
            _ => match Self::mask_slot(off) {
                Some((l, t)) => self.iml[l][t],
                None => 0,
            },
        }
    }

    /// Write the register at byte offset `off` (32-bit access).
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            ISTNRM => self.nrm &= !(v & !SUMMARY_MASK),
            ISTEXT => {}
            ISTERR => self.err &= !v,
            PDTNRM => self.pdt[0] = v,
            PDTEXT => self.pdt[1] = v,
            G2DTNRM => self.g2dt[0] = v,
            G2DTEXT => self.g2dt[1] = v,
            _ => {
                if let Some((l, t)) = Self::mask_slot(off) {
                    self.iml[l][t] = v;
                }
            }
        }
        self.update();
    }

    fn update(&mut self) {
        self.active = (0..3).filter(|&l| self.level_active(l)).fold(0, |a, l| a | 1 << l);
    }

    /// Is level index `l` (0 = 2, 1 = 4, 2 = 6) asserted?
    fn level_active(&self, l: usize) -> bool {
        let m = &self.iml[l];
        (self.nrm & !SUMMARY_MASK & m[0]) != 0 || (self.ext & m[1]) != 0 || (self.err & m[2]) != 0
    }

    /// The interrupt on the IRL lines: `(INTEVT code)` of the highest asserted
    /// level whose priority exceeds `imask` (SR.IMASK), if any.
    pub fn pending(&self, imask: u32) -> Option<u32> {
        if self.active == 0 {
            return None;
        }
        LEVELS
            .iter()
            .find(|&&(prio, _)| prio > imask && self.active & (1 << (prio / 2 - 1)) != 0)
            .map(|&(_, code)| code)
    }

    /// Whether any DMA trigger select bit matches an asserted normal/external interrupt.
    pub fn pvr_dma_triggered(&self) -> bool {
        (self.nrm & self.pdt[0]) != 0 || (self.ext & self.pdt[1]) != 0
    }

    pub fn g2_dma_triggered(&self) -> bool {
        (self.nrm & self.g2dt[0]) != 0 || (self.ext & self.g2dt[1]) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_example_cancel_by_writing_one() {
        let mut i = Intc::new();
        i.raise_normal(nrm::VBLANK_OUT);
        i.raise_normal(nrm::HBLANK_IN);
        assert_eq!(i.read(ISTNRM), 0x30);
        i.write(ISTNRM, 0x20);
        assert_eq!(i.read(ISTNRM), 0x10);
    }

    #[test]
    fn manual_example_error_summary() {
        let mut i = Intc::new();
        i.raise_error(8); // MIAINT
        assert_eq!(i.read(ISTNRM), 0x8000_0000);
        assert_eq!(i.read(ISTERR), 0x100);
        i.write(ISTERR, 0xFFFF_FFFF);
        assert_eq!((i.read(ISTERR), i.read(ISTNRM)), (0, 0));
    }

    #[test]
    fn external_is_read_only_and_follows_the_device() {
        let mut i = Intc::new();
        i.set_external(ext::GDROM, true);
        i.set_external(ext::MODEM, true);
        assert_eq!(i.read(ISTEXT), 5);
        assert_eq!(i.read(ISTNRM), 1 << 30);
        i.write(ISTEXT, 0);
        i.write(ISTNRM, 0xFFFF_FFFF); // summary bits ignore writes
        assert_eq!(i.read(ISTEXT), 5);
        i.set_external(ext::GDROM, false);
        i.set_external(ext::MODEM, false);
        assert_eq!(i.read(ISTEXT), 0);
    }

    #[test]
    fn levels_and_priorities() {
        let mut i = Intc::new();
        i.raise_normal(nrm::CH2_DMA_END);
        assert_eq!(i.pending(0), None, "masked everywhere");
        i.write(IML2NRM, 1 << nrm::CH2_DMA_END);
        assert_eq!(i.pending(0), Some(0x3A0));
        assert_eq!(i.pending(2), None, "level 2 needs IMASK < 2");
        i.write(IML4NRM, 1 << nrm::CH2_DMA_END);
        assert_eq!(i.pending(3), Some(0x360));
        i.write(IML6NRM, 1 << nrm::CH2_DMA_END);
        assert_eq!(i.pending(3), Some(0x320));
        assert_eq!(i.pending(6), None);
        i.write(ISTNRM, 1 << nrm::CH2_DMA_END);
        assert_eq!(i.pending(0), None, "cancelled");
        assert_eq!(i.read(IML6NRM), 1 << nrm::CH2_DMA_END);
    }

    #[test]
    fn external_and_error_masks_are_separate() {
        let mut i = Intc::new();
        i.set_external(ext::AICA, true);
        i.write(IML4NRM, 0xFFFF_FFFF); // normal mask does not enable externals
        assert_eq!(i.pending(0), None);
        i.write(0x24, 1 << ext::AICA); // IML4EXT
        assert_eq!(i.pending(0), Some(0x360));
        i.raise_error(12);
        i.write(0x38, 1 << 12); // IML6ERR
        assert_eq!(i.pending(0), Some(0x320));
    }

    #[test]
    fn dma_trigger_masks() {
        let mut i = Intc::new();
        i.write(PDTNRM, 1 << nrm::MAPLE_VBLANK_OVER);
        assert!(!i.pvr_dma_triggered());
        i.raise_normal(nrm::MAPLE_VBLANK_OVER);
        assert!(i.pvr_dma_triggered() && !i.g2_dma_triggered());
        i.set_external(ext::AICA, true);
        i.write(G2DTEXT, 1 << ext::AICA);
        assert!(i.g2_dma_triggered());
    }
}
