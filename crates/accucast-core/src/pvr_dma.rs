//! Holly's PVR-DMA: copies between system RAM and the PVR side (texture memory by the 64-
//! or 32-bit path, or the PVR's registers and palette), registers `SB_PDSTAP` to `SB_PDST`
//! at `0x005F_7C00`, `SB_PDAPRO` at `0x005F_7C80` and the counters at `0x005F_7CF0`. Not
//! KallistiOS's "PVR DMA", which is CH2-DMA on the SH-4's channel 2 ([`crate::sh4::dmac`]).
//!
//! What is here, all as measured by `hil/tests/pvr_dma` on the HIL console (three runs,
//! 2026-12-15; the Sega System Architecture manual, section 8.4.1.5, for the rest):
//! - a copy starts on a write of 1 to `SB_PDST` with `SB_PDEN` 1 and the software trigger
//!   (`SB_PDTSEL` 0); written with `SB_PDEN` 0 it does nothing. The five set-up registers
//!   are taken at the start: writing them during a copy changes nothing in it.
//! - it takes [`UP`] or [`DOWN`]: a fixed part and so much a 32-byte block, the same by
//!   either texture path and for the palette, from 32 B to 128 KB within about 1%.
//! - `SB_PDST` reads 1 until the end; then it reads 0 and `ISTNRM` bit 11 rises (in the
//!   same cycle as far as the probe can tell); `SB_PDEN` stays 1.
//! - `SB_PDSTAPD`, `SB_PDSTARD` and `SB_PDLEND` count the blocks moved (at the end: both
//!   start addresses plus the length, and 0 left).
//! - writing 0 to `SB_PDEN` stops a copy once the block in flight is done (about one block's
//!   time later): what moved stays, the counters show it, and no end bit is raised.
//! - `SB_PDAPRO` sets the RAM range a copy may use, in megabytes: a write without the
//!   security code `0x6702` in the top half changes nothing, and after a reset the range is
//!   empty (the manual's defaults, top `0x7F` and bottom 0), so a program must set it.
//! - a start address outside the PVR areas, or a RAM address outside that range, sets
//!   `ISTERR` bit 6 when written, and the start is refused (nothing moves, `SB_PDST` stays 0).
//!   A copy that runs past the range's end moves what is inside it, then stops with
//!   `ISTERR` bit 7 and no end bit, the counters where it stopped.
//! - each CPU access to the PVR side while a copy runs makes it later, and a read takes the
//!   CPU longer too ([`slow`]): a read of texture memory, of a PVR register or of these
//!   registers, and a write to texture memory. Accesses to RAM and to the system block's
//!   other registers cost it about a cycle or less, and are not counted. `SB_PDAPRO` reads 0.
//! - the copy does not depend on the SH-4's DMAC being on (`DMAOR` 0: it still ran).
//!
//! Not modelled yet: the hardware trigger (`SB_PDTSEL` 1, `SB_PDTNRM` and `SB_PDTEXT`), the
//! SH-4's DMAC channel 0 registers the copy changes on the console (`SAR0` or `DAR0` follows
//! the RAM side, `CHCR0`'s RS field the direction), the counters' one-block lead of the RAM
//! side over the PVR side while a copy runs, the display's share of texture memory (copies
//! during the visible lines run about 2% slower than in the vertical blank), the cost of the
//! CPU's 32-byte line and store-queue accesses to the PVR side (counted as their eight
//! words), of the other DMA channels' and of TA FIFO writes during a copy (not measured), the
//! CPU's extra time for a write to a PVR register during a copy, and where the data is during
//! a copy (it moves at the end, or at an abort or overrun).

use serde::{Deserialize, Serialize};

pub const BASE: u32 = 0x005F_7C00;
pub const STAP: u32 = BASE;
pub const STAR: u32 = BASE + 0x04;
pub const LEN: u32 = BASE + 0x08;
pub const DIR: u32 = BASE + 0x0C;
pub const TSEL: u32 = BASE + 0x10;
pub const EN: u32 = BASE + 0x14;
pub const ST: u32 = BASE + 0x18;
pub const APRO: u32 = BASE + 0x80;
pub const STAPD: u32 = BASE + 0xF0;
pub const STARD: u32 = BASE + 0xF4;
pub const LEND: u32 = BASE + 0xF8;
/// The register block, for the accesses that slow a copy.
pub const BLOCK: std::ops::Range<u32> = BASE..BASE + 0x100;
/// The PVR's registers and palette RAM.
pub const PVR_REGS: std::ops::Range<u32> = 0x005F_8000..0x005F_A000;

/// A copy's time: `fixed` cycles and `per_100` hundredths of a cycle a 32-byte block, from
/// the start write to the first read of `SB_PDST` as 0 (`hil/tests/pvr_dma`'s `st`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub fixed: u64,
    pub per_100: u64,
}

/// System RAM to the PVR side: 210.8 cycles a block (30.3 MB/s).
pub const UP: Rate = Rate { fixed: 64, per_100: 21080 };
/// The PVR side to system RAM: 163.4 cycles a block (39.1 MB/s).
pub const DOWN: Rate = Rate { fixed: 160, per_100: 16337 };

/// What one CPU access to the PVR side while a copy runs costs: cycles added to the copy,
/// and to the CPU's read, for a copy up (index 0) and down (1). From `hil/tests/pvr_dma`:
/// the copy's share from its `I` lines and its polled times, the CPU's from the same lines'
/// cycles a read against the `R` lines' with no copy running. The spread between kinds of
/// address and between runs is about 10%.
pub mod slow {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Cost {
        pub copy: u64,
        pub cpu: u64,
    }
    /// A read of texture memory (the copy: 72-81 by either path, either direction).
    pub const VRAM_READ: [Cost; 2] = [Cost { copy: 76, cpu: 45 }, Cost { copy: 76, cpu: 57 }];
    /// A write to texture memory (15-19; the CPU's write waits to start: back-to-back writes
    /// go one per 59.5 cycles up and 67 down, against 25 with no copy).
    pub const VRAM_WRITE: [Cost; 2] = [Cost { copy: 17, cpu: 35 }, Cost { copy: 17, cpu: 42 }];
    /// A read of a PVR register or palette RAM (41-52).
    pub const PVR_REG_READ: [Cost; 2] = [Cost { copy: 45, cpu: 30 }, Cost { copy: 45, cpu: 25 }];
    /// A read of one of these registers, as a loop waiting on `SB_PDST` makes (25-27 each;
    /// such a loop goes round in 92.9 cycles up and 79.6 down, against 60.2 with no copy).
    pub const PD_READ: [Cost; 2] = [Cost { copy: 26, cpu: 33 }, Cost { copy: 26, cpu: 20 }];
}

/// A copy in progress.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Copy {
    /// The cycle of the start write.
    pub start: u64,
    /// From the PVR side to RAM (`SB_PDDIR` 1).
    pub to_ram: bool,
    /// The start addresses as written (`SB_PDSTAP`, `SB_PDSTAR`), and the length in bytes.
    pub pvr: u32,
    pub ram: u32,
    pub len: u32,
    /// The blocks it moves: all of them, or those before the RAM range's end, or (after an
    /// abort) those done by then.
    pub blocks: u32,
    /// How it ends: it ran past the RAM range ([`End::Overrun`]), was stopped, or neither.
    pub end: End,
    /// Cycles the CPU's accesses to the PVR side have added ([`slow`]).
    pub delay: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// All of it: `ISTNRM` bit 11.
    Done,
    /// It reached the end of the RAM range: `ISTERR` bit 7.
    Overrun,
    /// `SB_PDEN` was written 0: nothing raised.
    Aborted,
}

impl Copy {
    fn rate(&self) -> Rate {
        if self.to_ram { DOWN } else { UP }
    }

    /// The cycle by which `k` blocks have moved.
    pub fn after(&self, k: u32) -> u64 {
        let r = self.rate();
        self.start + r.fixed + (k as u64 * r.per_100).div_ceil(100) + self.delay
    }

    /// The cycle it ends.
    pub fn ends(&self) -> u64 {
        self.after(self.blocks)
    }

    /// The blocks moved by cycle `now`.
    pub fn moved(&self, now: u64) -> u32 {
        let r = self.rate();
        let t = now.saturating_sub(self.start + r.fixed + self.delay);
        ((t * 100 / r.per_100) as u32).min(self.blocks)
    }
}

/// The channel: the copy in progress and `SB_PDAPRO`'s range.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PvrDma {
    pub copy: Option<Copy>,
    /// `SB_PDAPRO`'s top and bottom fields (A26-A20 of the first and last megabyte).
    pub top: u32,
    pub bottom: u32,
}

impl Default for PvrDma {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a start was refused: `ISTERR` bit 6.
#[derive(Debug, PartialEq, Eq)]
pub struct Illegal;

impl PvrDma {
    /// After a reset: no copy, and an empty RAM range (top `0x7F`, bottom 0).
    pub fn new() -> Self {
        Self { copy: None, top: 0x7F, bottom: 0 }
    }

    /// A write to `SB_PDAPRO`: only with the security code.
    pub fn write_apro(&mut self, v: u32) {
        if v >> 16 == 0x6702 {
            self.top = (v >> 8) & 0x7F;
            self.bottom = v & 0x7F;
        }
    }

    /// The first and last byte of the RAM range (A28-A27 taken as 01).
    fn range(&self) -> (u32, u32) {
        (0x0800_0000 | self.top << 20, 0x0800_0000 | self.bottom << 20 | 0xF_FFFF)
    }

    /// Whether a copy may start with its RAM side at `a`.
    pub fn ram_ok(&self, a: u32) -> bool {
        let (lo, hi) = self.range();
        (lo..=hi).contains(&(a & 0x1FFF_FFE0))
    }

    /// Whether `a` is in one of the PVR areas a copy may use (the manual's list).
    pub fn pvr_ok(a: u32) -> bool {
        let a = a & 0x1FFF_FFE0;
        matches!(a, 0x005F_8000..=0x005F_9FE0 | 0x025F_8000..=0x025F_9FE0)
            || matches!(a >> 24, 0x04..=0x07) && a & 0x00FF_FFFF <= 0x007F_FFE0
    }

    /// The address the PVR side's `a` is at for the CPU: the image areas (`0x025F_8000`,
    /// `0x06`, `0x07`) are the others again.
    pub fn pvr_phys(a: u32) -> u32 {
        let a = a & 0x1FFF_FFE0;
        match a >> 24 {
            0x02 | 0x06 | 0x07 => a - 0x0200_0000,
            _ => a,
        }
    }

    /// Start a copy at cycle `now` with the set-up registers' values. A length of 0 is
    /// 16 MB. Refused if either start address is not one a copy may use.
    pub fn start(&mut self, now: u64, stap: u32, star: u32, len: u32, dir: u32) -> Result<(), Illegal> {
        if !Self::pvr_ok(stap) || !self.ram_ok(star) {
            return Err(Illegal);
        }
        let len = match len & 0x00FF_FFE0 {
            0 => 0x0100_0000,
            n => n,
        };
        let ram = star & 0x1FFF_FFE0;
        let (_, hi) = self.range();
        let room = (hi + 1 - ram) / 32;
        let blocks = len / 32;
        let end = if room < blocks { End::Overrun } else { End::Done };
        self.copy = Some(Copy { start: now, to_ram: dir & 1 != 0, pvr: stap & 0x1FFF_FFE0, ram, len, blocks: blocks.min(room), end, delay: 0 });
        Ok(())
    }

    /// `SB_PDEN` written 0 at `now`: the copy stops once the block in flight is done.
    pub fn abort(&mut self, now: u64) {
        if let Some(c) = &mut self.copy
            && c.end != End::Aborted
        {
            c.blocks = (c.moved(now) + 1).min(c.blocks);
            c.end = End::Aborted;
        }
    }

    /// A CPU access to the PVR side at cycle `at`, of a kind that costs `cost` ([`slow`]):
    /// what it adds to the CPU's access, 0 if no copy is running then.
    pub fn slow(&mut self, at: u64, cost: [slow::Cost; 2]) -> u64 {
        match &mut self.copy {
            Some(c) if at < c.ends() => {
                let k = cost[c.to_ram as usize];
                c.delay += k.copy;
                k.cpu
            }
            _ => 0,
        }
    }

    /// How long a CPU access of a kind that costs `cost` waits to start at cycle `at`: the
    /// CPU's share, without making the copy later ([`PvrDma::slow`] does that).
    pub fn wait(&self, at: u64, cost: [slow::Cost; 2]) -> u64 {
        match self.copy {
            Some(c) if at < c.ends() => cost[c.to_ram as usize].cpu,
            _ => 0,
        }
    }

    /// Whether a copy is still running at cycle `at`.
    pub fn busy(&self, at: u64) -> bool {
        self.copy.is_some_and(|c| at < c.ends())
    }

    /// `SB_PDSTAPD`, `SB_PDSTARD` and `SB_PDLEND` with `k` blocks of `c` moved.
    pub fn counters(c: &Copy, k: u32) -> [u32; 3] {
        let n = 32 * k;
        [c.pvr + n, c.ram + n, c.len - n]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> PvrDma {
        let mut d = PvrDma::new();
        d.write_apro(0x6702_007F);
        d
    }

    /// The console's times (`hil/tests/pvr_dma`, `st`, the mean of three runs by both
    /// paths): within 1.5% from 1 KB up, and 12% for one block (the runs spread 10% there).
    #[test]
    fn copies_take_the_measured_time() {
        let mut d = open();
        for (dir, len, cycles) in [(0, 32u32, 265u64), (0, 1024, 6859), (0, 32768, 216048), (0, 131072, 863607), (1, 32, 306), (1, 1024, 5388), (1, 32768, 167514), (1, 131072, 669177)] {
            d.start(1000, 0x0460_0000, 0x0CC1_0000, len, dir).unwrap();
            let t = d.copy.unwrap().ends() - 1000;
            let within = if len == 32 { 0.12 } else { 0.015 };
            assert!((t as f64 / cycles as f64 - 1.0).abs() < within, "{dir} {len}: {t} against {cycles}");
        }
    }

    #[test]
    fn the_ram_range_needs_the_security_code_and_starts_empty() {
        let mut d = PvrDma::new();
        assert!(!d.ram_ok(0x0C00_0000) && !d.ram_ok(0x0FFF_FFE0), "empty after a reset");
        d.write_apro(0x0000_4C4C);
        assert!(!d.ram_ok(0x0CC1_0000), "no code: unchanged");
        d.write_apro(0x6702_4C4C);
        assert!(d.ram_ok(0x0CC0_0000) && d.ram_ok(0x0CCF_FFE0) && !d.ram_ok(0x0CD0_0000) && !d.ram_ok(0x0CBF_FFE0));
        assert_eq!(d.start(0, 0x0460_0000, 0x0C00_0000, 32, 0), Err(Illegal));
        assert_eq!(d.copy, None);
    }

    #[test]
    fn only_the_pvr_areas_are_legal() {
        for a in [0x005F_9000, 0x025F_8000, 0x0400_0000, 0x047F_FFE0, 0x0500_0000, 0x0600_0000, 0x077F_FFE0] {
            assert!(PvrDma::pvr_ok(a), "{a:08x}");
        }
        for a in [0x0800_0000, 0x0C80_0000, 0x0480_0000, 0x005F_7C00, 0x005F_A000] {
            assert!(!PvrDma::pvr_ok(a), "{a:08x}");
        }
        assert_eq!(PvrDma::pvr_phys(0x0660_0000), 0x0460_0000);
        assert_eq!(PvrDma::pvr_phys(0x025F_9000), 0x005F_9000);
    }

    /// As the probe's `overrun` case: 2 KB from 1 KB before the range's end.
    #[test]
    fn a_copy_past_the_range_moves_what_fits() {
        let mut d = PvrDma::new();
        d.write_apro(0x6702_4C4C);
        d.start(0, 0x0460_0000, 0x0CCF_FC00, 2048, 0).unwrap();
        let c = d.copy.unwrap();
        assert_eq!((c.blocks, c.end), (32, End::Overrun));
        assert_eq!(PvrDma::counters(&c, c.blocks), [0x0460_0400, 0x0CD0_0000, 0x400]);
        d.start(0, 0x0460_0000, 0x0CCF_FFE0, 32, 0).unwrap();
        assert_eq!(d.copy.unwrap().end, End::Done, "the last block of the range is in it");
    }

    /// A length of 0 is 16 MB (the manual).
    #[test]
    fn a_length_of_0_is_16_mb() {
        let mut d = open();
        d.start(0, 0x0400_0000, 0x0C00_0000, 0, 1).unwrap();
        assert_eq!((d.copy.unwrap().len, d.copy.unwrap().blocks), (0x0100_0000, 0x8_0000));
    }

    #[test]
    fn an_abort_finishes_the_block_in_flight() {
        let mut d = open();
        d.start(0, 0x0460_0000, 0x0CC1_0000, 32768, 0).unwrap();
        let c = d.copy.unwrap();
        let at = c.after(512) + 10;
        d.abort(at);
        let a = d.copy.unwrap();
        assert_eq!((a.blocks, a.end), (513, End::Aborted));
        assert!(a.ends() > at && a.ends() - at < 211);
    }

    #[test]
    fn accesses_to_the_pvr_side_make_it_later() {
        let mut d = open();
        d.start(0, 0x0460_0000, 0x0CC1_0000, 1024, 1).unwrap();
        let before = d.copy.unwrap().ends();
        assert_eq!(d.slow(10, slow::VRAM_READ), slow::VRAM_READ[1].cpu);
        d.slow(10, slow::PD_READ);
        let added = slow::VRAM_READ[1].copy + slow::PD_READ[1].copy;
        assert_eq!(d.copy.unwrap().ends(), before + added);
        assert_eq!((d.copy.unwrap().moved(before + added - 1), d.copy.unwrap().moved(before + added)), (31, 32), "and the blocks moved by then");
        assert_eq!(d.slow(before + added, slow::VRAM_READ), 0, "once it has ended, nothing");
    }
}
