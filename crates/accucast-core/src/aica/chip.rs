//! The chip's state, owned by the `aica` thread ([`super`]): sound RAM, the register
//! block as the SH-4 sees it, the sample clock, the three timers, the two interrupt
//! pending registers, the sound CPU ([`super::arm7`]) and the 64 slots ([`super::slot`]).
//! The DSP (`aica::dsp`, measured on the console) runs after the slots each sample; the mixer
//! comes in the plan's later step.
//!
//! # The register block, as measured (`hil/tests/aica_regs`, `hil/hw/aica_regs.txt`)
//!
//! Every register is 16 bits at a 32-bit address; a 32-bit read has 0 in its upper half.
//! What a 32-bit write of `0xFFFF` reads back as:
//!
//! | Offset | Kept | Notes |
//! |---|---|---|
//! | slot `+0x00` | `0x47FF` | KYONB and bits 10-0; KYONEX (bit 15) acts and reads 0 |
//! | slot `+0x04`-`+0x0C`, `+0x18`, `+0x1C`, `+0x24`, `+0x28` | `0xFFFF` | undocumented bits too |
//! | slot `+0x10` / `+0x14` / `+0x20` | `0xFFDF` / `0x7FFF` / `0x00FF` | |
//! | slot `+0x2C`-`+0x3C` / `+0x40`, `+0x44` | `0x1FFF` / `0x1F1F` | FLV0-4; FAR.. |
//! | slot `+0x48`-`+0x7C` | none | read 0 |
//! | `0x2000`-`0x2044` | `0xFFFF` | EFSDL/EFPAN and more |
//! | `0x2800` | none | reads `0x0010` (VER 1); MVOL, MN, M8, D8 write-only |
//! | `0x2804`, `0x280C`, `0x2880`, `0x2884`, `0x2890`-`0x2898`, `0x28A8`-`0x28B0` | none | write-only (RBL/RBP; AFSEL, MSLC, MOBUF; DMA addresses; timers; SCILV) |
//! | `0x2808` | none | reads `0x0900`: both MIDI FIFOs empty |
//! | `0x2810` / `0x2814` | none | the monitor (EG, SGC, LP / CA): `0x7FFF` and 0 with no slot sounding |
//! | `0x2888` | none | bit 15 reads DGATE inverted |
//! | `0x288C` | DDIR (bit 15) | DLG write-only; DEXE (bit 0) starts the AICA's own DMA and reads 1 while it runs |
//! | `0x289C` SCIEB, `0x28B4` MCIEB | `0x07FF` | |
//! | `0x28A0` SCIPD, `0x28B8` MCIPD | | pending bits; a write sets bit 5 only; SCIRE/MCIRE (`0x28A4`/`0x28BC`) clear |
//! | `0x2818`-`0x287C`, `0x28C0`-`0x2BFC`, `0x2C04`-`0x2FFC` | none | read 0 (`0x2D00`, `0x2D04` are the sound CPU's) |
//! | `0x2C00` | bit 0 (ARMRST) | bits 9-8 (VREG) kept too, as KOS's video code expects; not measured |
//! | `0x3000`-`0x31FC` COEF / `0x3200`-`0x32FC` MADRS | `0xFFF8` / `0xFFFF` | `0x3300`-`0x33FC`: none |
//! | `0x3400`-`0x3BFC` MPRO | `0xFFFF` | `0x3C00`-`0x3FFC` is `0x3400`-`0x37FC` again (`hil/tests/aica_bus`) |
//! | `0x4000`-`0x43FC` TEMP | `0x00FF` / `0xFFFF` | low / high word of each entry |
//! | `0x4400`-`0x44FC` MEMS | `0x00FF` / `0xFFFF` | the low word is held and stored with the next write of the high word (the manual; the console read 0 after writing only the low word) |
//! | `0x4500`-`0x457C` MIXS | `0x000F` / `0xFFFF` | written by the slots every sample: 0 with none sounding |
//! | `0x4580`-`0x45BC` EFREG / `0x45C0`-`0x45FC` | `0xFFFF` / none | EXTS (CD audio in) reads 0 |
//!
//! Not measured, kept as plain 16-bit storage: `0x2048`-`0x27FC` and `0x4600`-`0x7FFC`.
//!
//! The SH-4's 8- and 16-bit writes (which the manual forbids) are bus garbage on the
//! console and differ from run to run (`hil/tests/aica_bus`); the deterministic part is
//! kept: a 16-bit write at `+0` or `+2` sets the register, a byte at `+0` or `+1` its low
//! byte, at `+2` or `+3` nothing. Into sound RAM they go where they are addressed.
//!
//! # Time
//!
//! The chip counts samples: one every [`SAMPLE_Q32`] / 2^32 SH-4 cycles, the console's
//! own ratio (`hil/tests/aica_regs`: 4523.41 over 88 timer A periods, so 44,103.9 Hz at
//! the CPU's 199.5 MHz). Each sample sets pending bit 10 in SCIPD and MCIPD and clears
//! MIXS; each timer counts every 2^TxCTL samples and sets bit 6, 7 or 8 when it passes
//! from `0xFF` to 0. The three share one prescaler, a count of samples from power-on that
//! nothing restarts (`hil/tests/aica_timer`: not a write to the timer, its overflow, ARMRST
//! or `0x2800`; timer B re-armed 1-10 samples after timer A's overflow kept A's grid, and a
//! write is counted at the next multiple, not 2^TxCTL on): a timer counts at the sample
//! numbers that are multiples of 2^TxCTL. Where the console's count stood when a program
//! began is not observable; here it is [`Chip::power_on`], 0 unless set.
//!
//! # The AICA's own DMA (`hil/tests/aica_dma`)
//!
//! Writing DEXE starts it ([`DMA_START`] clocks on): DLG words between sound RAM at DMEA
//! (wrapping at 2 MB) and the register block at DRGA. To the registers each word's low 16
//! bits go in as a write would put them (COEF keeps `0xFFF8`); to sound RAM each register's
//! 16 bits go into both halves of the word; with DGATE the destination gets zeros instead.
//! DLG 0 moves nothing. A word takes [`DMA_WORD`] clocks in one of the sample's 64 slots of
//! that length, the first of which is never the DMA's (a 64-word DMA always loses one slot's
//! time, a 1-word one varies only with the write's own phase); [`DMA_TAIL`] clocks after the
//! last word starts, DEXE reads 0 and SCIPD and MCIPD get bit 4.
//!
//! While it runs an SH-4 register read is served in those first slots, one 16-bit half a
//! sample (a 32-bit read takes two samples), and a sound RAM read when the last word is
//! over ([`Chip::read_wait`]); writes are not held. G2's TR timeout (`SB_G2TRTO`, 0x271
//! as the boot ROM leaves it: about 5130 cycles) cuts off a half that waits longer.
//!
//! Not modelled: a DMA from registers that drive only some bits (or none) reads the rest as
//! the register bus last had them (0x2800 gave `0x8011`, write-only ones the value before);
//! here they read as the SH-4 reads them. An SH-4 read of COEF while the DMA writes COEF read
//! `0xFFF8`. A DMA that reaches the end of the register block, the sound CPU's accesses while
//! one runs, and a second DEXE while one runs (ignored here) are not measured.
//!
//! # The sound CPU
//!
//! It runs while ARMRST (`0x2C00` bit 0) is 0, which only the SH-4 can write (the
//! manual); clearing it starts the CPU at address 0 ([`Arm7::reset`]) [`ARM_RELEASE`] clocks later. Held in reset at
//! power-on here (the boot ROM sets it before any use; the power-on value is not
//! measured). Its clock is the audio block's, 512 a sample (the manual: 22.5792 MHz
//! from the GD-ROM's 33.8688 MHz), so it keeps step with the console's sample clock; the
//! core's cycles an instruction are not measured yet. An instruction that begins at the
//! same SH-4 cycle as an SH-4 access goes after it.
//!
//! Its interrupt line is FIQ, a level (`hil/tests/arm_fiq_pulse`: still up 2048 clocks on,
//! and taken again without anything done; `arm_fiq_ack`, `arm_irq`): up while SCIPD &
//! SCIEB has a bit set and the line is not acknowledged. Reading L (`0x802D00`, the sound
//! CPU's alone) acknowledges it -- taking the FIQ does not, nor reading SCIPD -- and writing
//! 1 to M (`0x802D04`) ends that: the line is up again at once if any request is there, old
//! or new; turning SCIEB off and on does not. L is the highest level among the requests,
//! each bit's in SCILV0-2 (bits 7-10 share bit 7's), and keeps its value while there are
//! none or they are all at level 0; it reads 0 again after a release from reset. Not
//! settled: a read of L straight after an M write saw the write acted in `arm_irq` (steps
//! 7, 11) and not in `arm_wlat` (b), whose stores differ only in the instruction before.
//!
//! The sound CPU's writes to the register block act a little after its store
//! (`hil/tests/arm_wlat`: a read of L by the very next instruction came before an M write
//! acted in 4 tries of 4, before an SCIPD write in 1 of 4; with one NOP between, after both):
//! here at the store's first clock + 28 for M and + 24 for the rest, where the next
//! instruction's read falls at + 24.
//!
//! What it sees (`hil/tests/arm_fuzz`, the `B` lines): the low 24 address bits; sound RAM
//! at `0x000000`-`0x7FFFFF` (2 MB, mirrored); the register block at `0x800000`, as the
//! SH-4 sees it (`0x802800` reads `0x0010`, `0x802808` `0x0900`); the RTC at `0x810000`
//! (its high half read `0x90AF`); 0 above (`0xA03F00`, `0xFFFFE8`).
//!
//! Sound RAM is shared by the sample's 128 windows of 4 clocks (`hil/tests/arm_contend`,
//! `aica_starve`): slot n's wave fetch books the even window 2n in a sample it reads sound
//! RAM (PCM every sample, ADPCM every second: a byte each two nibbles), and the DSP's odd
//! step s with MRD or MWT books window s; the sound CPU's memory cycles (instruction
//! fetches, loads, stores, register accesses alike) take the free ones. With every window
//! booked (64 slots and 64 DSP accesses) the sound CPU stops dead, and so does the
//! console: an SH-4 read of sound RAM then never returns (`aica_starve`: register reads
//! and writes still went through). APPROXIMATE: a memory cycle waits for the next free
//! window and takes 8 clocks; once a sample, with anything booked, a cycle covering clock
//! [`STALL_AT`] waits [`STALL`] clocks first (twice with half the windows booked). Against
//! the console: `arm_contend`'s 66 costs within 0.16 clocks an instruction on average, 0.96
//! at worst (LDM of 8 words); `aica_starve`'s empty loop with 64 slots and 8-56 DSP
//! accesses within 8% up to 32 and 25% slow at 56 (the console then gets about 6 of the 8
//! free windows). An SH-4 read of sound RAM when this sample and the last were booked
//! whole is never served ([`Chip::read_starved`]): G2's TR timeout does not end it
//! (`hil/tests/g2_starve`: timeout 0xFF, its error interrupt masked, interrupts off), and
//! the machine stops locked up (`Stop::LockedUp`). Not measured: where in its slot time a
//! slot's fetch falls (taken as window 2n), pitches above 1, the AICA's DMA, and how long
//! an SH-4 read waits for a window short of that (`g2_starve`'s one read with half the
//! windows booked took 294 cycles, 41 more than here).

use super::arm7::{Arm7, ArmBus};
use super::slot::Slots;

/// Sound RAM on a retail console: 2 MB, mirrored through the 8 MB window.
pub const RAM_SIZE: usize = 2 << 20;
/// The register block.
pub const REG_SIZE: usize = 0x8000;
/// SH-4 cycles per sample, in 32-bit fixed point.
pub const SAMPLE_Q32: u128 = 19_427_900_423_062;
/// Sound CPU clocks per sample.
pub const ARM_PER_SAMPLE: u128 = 512;
/// Clocks from ARMRST cleared to the sound CPU's first fetch (`hil/tests/aica_line`: the
/// time from the SH-4's write to an interrupt the CPU raises after k NOPs, less the rest
/// of the path as modelled and the SH-4 write's own excess as `aica_line`'s fall shows it).
pub const ARM_RELEASE: u64 = 16;

/// The AICA's own DMA (`hil/tests/aica_dma`): clocks from the start (the `0x288C` write
/// with DEXE acting) to its first word, per word, and from the last word's start to the end
/// (DEXE 0, pending bit 4). Each sample's first [`DMA_WORD`] clocks are not the DMA's: a
/// word that would run into them waits until they are over, and an SH-4 read of a register
/// is served in them, one 16-bit half a sample.
pub const DMA_START: u64 = 4;
pub const DMA_WORD: u64 = 8;
pub const DMA_TAIL: u64 = 9;

/// The SH-4 cycle the sound CPU's clock `k` falls in.
pub fn arm_time(k: u64) -> u64 {
    ((k as u128 * SAMPLE_Q32 / ARM_PER_SAMPLE) >> 32) as u64
}

/// The first sound CPU clock at SH-4 cycle `t` or after.
fn arm_clock_at(t: u64) -> u64 {
    let mut k = (((t as u128) << 32) * ARM_PER_SAMPLE / SAMPLE_Q32) as u64;
    while k > 0 && arm_time(k - 1) >= t {
        k -= 1;
    }
    while arm_time(k) < t {
        k += 1;
    }
    k
}

/// Which of the chip's address spaces an offset is in.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// The register block (offset `& 0x7FFF`).
    Reg,
    /// Sound RAM (offset wraps at [`RAM_SIZE`]).
    Ram,
}

/// Pending bits shared by SCIPD and MCIPD.
pub mod pending {
    pub const DMA_END: u16 = 1 << 4;
    pub const SCPU: u16 = 1 << 5;
    pub const TIMER_A: u16 = 1 << 6;
    pub const MIDI_OUT: u16 = 1 << 9;
    pub const SAMPLE: u16 = 1 << 10;
}

/// What storage a register word has.
#[derive(serde::Serialize, serde::Deserialize)]
enum Kind {
    /// Storage keeping these bits.
    Store(u16),
    /// The same storage as another offset.
    Alias(u32),
    /// Common registers with behaviour of their own.
    Common,
    /// Nothing: reads 0, writes are dropped.
    None,
}

fn kind(off: u32) -> Kind {
    match off {
        0x0000..=0x1FFF => match off & 0x7F {
            0x00 => Kind::Store(0x47FF),
            0x10 => Kind::Store(0xFFDF),
            0x14 => Kind::Store(0x7FFF),
            0x20 => Kind::Store(0x00FF),
            0x2C..=0x3C => Kind::Store(0x1FFF),
            0x40 | 0x44 => Kind::Store(0x1F1F),
            0x48..=0x7F => Kind::None,
            _ => Kind::Store(0xFFFF),
        },
        0x2000..=0x27FF => Kind::Store(0xFFFF),
        0x2800..=0x2FFF => Kind::Common,
        0x3000..=0x31FF => Kind::Store(0xFFF8),
        0x3200..=0x32FF => Kind::Store(0xFFFF),
        0x3300..=0x33FF => Kind::None,
        0x3400..=0x3BFF => Kind::Store(0xFFFF),
        0x3C00..=0x3FFF => Kind::Alias(off - 0x800),
        0x4000..=0x44FF => Kind::Store(if off & 4 != 0 { 0xFFFF } else { 0x00FF }),
        0x4500..=0x457F => Kind::Store(if off & 4 != 0 { 0xFFFF } else { 0x000F }),
        0x4580..=0x45BF => Kind::Store(0xFFFF),
        0x45C0..=0x45FF => Kind::None,
        _ => Kind::Store(0xFFFF),
    }
}

/// When a read the DMA holds is served ([`Chip::read_wait`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadWait {
    /// SH-4 cycles its first and last 16-bit halves are served at.
    pub first: u64,
    pub last: u64,
    /// How many halves waited for the DMA's last word to finish.
    pub at_end: u8,
}

/// A DMA in progress.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
struct Dma {
    /// The audio clock of its next step: a word, or with none left, the end.
    clock: u64,
    /// The sound RAM and register offsets of the next word, and the words left.
    mea: u32,
    rga: u32,
    left: u32,
    /// DDIR: registers to sound RAM; DGATE: zeros instead of the source.
    to_ram: bool,
    gate: bool,
}

impl Dma {
    /// Where a word due at `clock` goes: the next of the sample's 64 word slots of
    /// [`DMA_WORD`] clocks, the first of which is not the DMA's.
    fn word_at(clock: u64) -> u64 {
        let c = clock.next_multiple_of(DMA_WORD);
        if c.is_multiple_of(ARM_PER_SAMPLE as u64) { c + DMA_WORD } else { c }
    }

    /// The audio clock its last word starts at (or, with none left, its end), with nothing
    /// else changing it.
    fn last_word(&self) -> u64 {
        let mut c = self.clock;
        let mut last = c;
        for _ in 0..self.left {
            c = Dma::word_at(c);
            last = c;
            c += DMA_WORD;
        }
        last
    }

    /// The audio clock it ends at.
    fn end(&self) -> u64 {
        if self.left == 0 { self.clock } else { self.last_word() + DMA_TAIL }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
struct Timer {
    /// TxCTL: counts every 2^ctl samples.
    ctl: u8,
    count: u8,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Chip {
    #[serde(with = "crate::state::bytes")]
    pub ram: Vec<u8>,
    /// Register words as stored, one per 32-bit address (offset / 4).
    regs: Vec<u16>,
    /// What was last written to each common register (`0x2800`-`0x2FFC`), readable or not.
    common: Vec<u16>,
    timers: [Timer; 3],
    /// A write to a MEMS entry's low word, waiting for its high word.
    mems_low: u16,
    scipd: u16,
    mcipd: u16,
    /// The CPU cycle the chip has been brought to.
    now: u64,
    /// Samples begun by `now` (sample n begins at cycle `n * SAMPLE_Q32 >> 32`).
    samples: u64,
    /// Where the console's count of samples stood when this machine's time began: the
    /// timers' prescaler and the envelopes' even-sample steps go by `power_on + samples`.
    /// On the console it is how long the chip had been running before the program, which
    /// no program sees; 0 unless a test tries others (`tests/aica_suites.rs`).
    pub power_on: u64,
    /// The sound CPU; out of its place only while it runs (it is its own bus's user).
    pub arm: Option<Box<Arm7>>,
    /// Things the program asked for that are not modelled: what, the cycle it first came
    /// and how many times. Diagnostics.
    #[serde(with = "crate::state::static_keys")]
    pub refused: std::collections::BTreeMap<&'static str, (u64, u64)>,
    /// The 64 slots ([`super::slot`]).
    pub dsp: Box<super::dsp::Dsp>,
    pub slots: Box<Slots>,
    /// The sound CPU's writes to the register block not yet acted on: (the audio clock
    /// they act at, offset, size, value), and the clock the instruction running began at.
    deferred: std::collections::VecDeque<(u64, u32, u8, u32)>,
    step_start: u64,
    /// The interrupt line to the SH-4 (MCIPD & MCIEB), and its changes not yet collected:
    /// (the SH-4 cycle it changed at, its new level).
    line: bool,
    line_log: Vec<(u64, bool)>,
    /// The sound CPU's interrupt line, whether L has been read since M, and L.
    fiq: bool,
    acked: bool,
    level: u8,
    /// When the sound CPU was let out of reset, the first 64 times. Diagnostics.
    pub arm_starts: Vec<u64>,
    /// The AICA's own DMA, while one runs.
    dma: Option<Dma>,
    /// This sample's booked sound RAM windows (bit w: clocks 4w to 4w + 3 of the sample),
    /// which the sound CPU's memory cycles wait out ([`ArmBus::mem_cycle`]).
    booked: u128,
    /// The previous sample's.
    booked_before: u128,
    /// The DAC's samples (left, right), kept while something records them ([`Chip::mix`]).
    #[serde(skip)]
    pub audio: Option<Vec<[i16; 2]>>,
}

impl Default for Chip {
    fn default() -> Self {
        Self::new()
    }
}

/// The cycle sample `n` begins at.
pub fn sample_start(n: u64) -> u64 {
    ((n as u128 * SAMPLE_Q32) >> 32) as u64
}

impl Chip {
    pub fn new() -> Self {
        let mut common = vec![0; 0x200];
        common[0x400 / 4] = 1; // ARMRST: held in reset
        Chip {
            ram: vec![0; RAM_SIZE],
            regs: vec![0; REG_SIZE / 4],
            common,
            timers: [Timer::default(); 3],
            mems_low: 0,
            scipd: 0,
            mcipd: 0,
            now: 0,
            samples: 0,
            power_on: 0,
            arm: Some(Box::new(Arm7::new())),
            refused: Default::default(),
            slots: Box::default(),
            dsp: Box::default(),
            arm_starts: Vec::new(),
            line: false,
            line_log: Vec::new(),
            deferred: Default::default(),
            step_start: 0,
            fiq: false,
            acked: false,
            level: 0,
            dma: None,
            booked: 0,
            booked_before: 0,
            audio: None,
        }
    }

    /// Whether the sound CPU is held in reset.
    pub fn arm_held(&self) -> bool {
        self.common[0x400 / 4] & 1 != 0
    }

    /// Run the sound CPU through every clock before SH-4 cycle `end`.
    fn run_arm(&mut self, end: u64) {
        if self.arm_held() {
            self.arm_flush(u64::MAX);
            return;
        }
        let Some(mut arm) = self.arm.take() else { return };
        while arm_time(arm.cycles) < end {
            self.now = self.now.max(arm_time(arm.cycles));
            self.step_start = arm.cycles;
            self.arm_flush(arm.cycles);
            // Every sound RAM window of the sample booked: the CPU cannot fetch, and does not
            // move (hil/tests/aica_starve).
            if self.booked == u128::MAX {
                arm.cycles = (arm.cycles / ARM_PER_SAMPLE as u64 + 1) * ARM_PER_SAMPLE as u64;
                continue;
            }
            if self.fiq {
                arm.fiq(self);
            }
            arm.step(self);
        }
        self.arm = Some(arm);
    }

    /// The CPU cycle the chip has reached.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// Samples begun so far.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Bring the chip to CPU cycle `t` (an earlier `t` leaves it where it is).
    pub fn run_until(&mut self, t: u64) {
        if t <= self.now {
            return;
        }
        loop {
            let sample = sample_start(self.samples + 1);
            let dma = self.dma.map_or(u64::MAX, |d| arm_time(d.clock));
            let next = sample.min(dma);
            self.run_arm(next.min(t));
            if next > t {
                break;
            }
            self.now = next;
            if dma < sample {
                self.dma_step();
            } else {
                self.samples += 1;
                self.sample();
            }
        }
        self.now = t;
    }

    /// The DMA's next step, due now: a word, or the end.
    fn dma_step(&mut self) {
        let Some(mut d) = self.dma else { return };
        if d.left == 0 {
            self.dma = None;
            self.scipd |= pending::DMA_END;
            self.mcipd |= pending::DMA_END;
            self.arm_interrupt();
            self.sh4_line();
            return;
        }
        let at = Dma::word_at(d.clock);
        if at != d.clock {
            d.clock = at;
            self.dma = Some(d);
            return;
        }
        let r = d.mea as usize;
        if d.to_ram {
            let v = if d.gate { 0 } else { self.reg(d.rga) as u32 * 0x1_0001 };
            self.ram[r..r + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            let v = if d.gate { 0 } else { u16::from_le_bytes([self.ram[r], self.ram[r + 1]]) };
            self.set_reg(d.rga, v);
        }
        d.mea = (d.mea + 4) & (RAM_SIZE as u32 - 1);
        d.rga = (d.rga + 4) & (REG_SIZE as u32 - 4);
        d.left -= 1;
        d.clock = if d.left == 0 { at + DMA_TAIL } else { at + DMA_WORD };
        // A word written into 0x288C could have ended it (not measured): only if it is still there.
        if self.dma.is_some() {
            self.dma = Some(d);
        }
    }

    /// When an SH-4 read at the chip's time must wait for a DMA in progress: the SH-4
    /// cycles its first and last 16-bit halves are served at, and how many of them wait
    /// for the DMA's last word to finish. A register read's halves take the samples' first
    /// clocks, one each, while there are words to come; a sound RAM read waits for the last
    /// word. `None` with no DMA, or one whose words are done.
    /// Whether an SH-4 read of sound RAM now is never served: every window of this sample
    /// and the last booked (`hil/tests/g2_starve`: with 64 slots playing and the DSP on all
    /// its odd steps the read never returned, G2's TR timeout at 0xFF and its error
    /// interrupt masked; the console locked up). Two samples, so that a load that books
    /// every window only in some samples (ADPCM's every other) does not count.
    pub fn read_starved(&self, space: Space) -> bool {
        space == Space::Ram && self.booked == u128::MAX && self.booked_before == u128::MAX
    }

    pub fn read_wait(&self, space: Space, size: u8) -> Option<ReadWait> {
        let d = self.dma?;
        if d.left == 0 {
            return None;
        }
        let done = arm_time(d.last_word() + DMA_WORD);
        let halves = if size == 4 { 2 } else { 1 };
        if space == Space::Ram {
            return Some(ReadWait { first: done, last: done, at_end: halves });
        }
        let k = ARM_PER_SAMPLE as u64;
        let mut slot = arm_clock_at(self.now).next_multiple_of(k);
        let mut w = ReadWait { first: 0, last: 0, at_end: 0 };
        for h in 0..halves {
            let t = arm_time(slot);
            let t = if t < done { t } else { w.at_end += 1; done };
            if h == 0 {
                w.first = t;
            }
            w.last = t;
            slot += k;
        }
        Some(w)
    }

    /// The interrupt line to the sound CPU and L, after SCIPD, SCIEB or SCILV changed or L
    /// was read or M written.
    fn arm_interrupt(&mut self) {
        let req = self.scipd & self.common[0x9C / 4] & 0x7FF;
        let level = |bit: u32| {
            let bit = bit.min(7);
            (0..3).map(|r| ((self.common[(0xA8 + 4 * r) / 4] >> bit & 1) as u8) << r).sum::<u8>()
        };
        // Requests at level 0 leave L as it was (arm_irq step 17).
        let top = (0..11).filter(|b| req >> b & 1 != 0).map(level).max().unwrap_or(0);
        if top != 0 {
            self.level = top;
        }
        self.fiq = req != 0 && !self.acked;
    }

    /// A sample begins.
    fn sample(&mut self) {
        let n = self.power_on + self.samples;
        let mut bits = pending::SAMPLE;
        for (i, tm) in self.timers.iter_mut().enumerate() {
            if n & ((1 << tm.ctl) - 1) == 0 {
                tm.count = tm.count.wrapping_add(1);
                if tm.count == 0 {
                    bits |= pending::TIMER_A << i;
                }
            }
        }
        self.scipd |= bits;
        self.mcipd |= bits;
        self.arm_interrupt();
        self.sh4_line();
        // The slots' step; MIXS shows the last one's sums.
        let mut refused = Vec::new();
        let mixs = self.slots.edge(n, &self.regs, &self.ram, &mut refused);
        for what in refused {
            self.refuse(what);
        }
        for (e, v) in mixs.iter().enumerate() {
            self.regs[(0x4500 / 4) + 2 * e] = (v & 0xF) as u16;
            self.regs[(0x4504 / 4) + 2 * e] = (v >> 4) as u16;
        }
        // The DSP's 128 steps, the slots' fetches landing in its ring-read latch.
        for (f, sl) in self.dsp.fetches.iter_mut().zip(self.slots.slot.iter()) {
            *f = sl.fetched;
        }
        self.dsp.sample(&mut self.regs, self.common[0x04 / 4], &mut self.ram);
        // The sample's sound RAM windows: slot n's the even window 2n when it read, the
        // DSP's odd step s's window s when it has MRD or MWT.
        let mut booked = 0u128;
        for (n, sl) in self.slots.slot.iter().enumerate() {
            if sl.bus {
                booked |= 1 << (2 * n);
            }
        }
        for s in (1..128).step_by(2) {
            if self.regs[(0x3408 + 16 * s) / 4] & 0x6000 != 0 {
                booked |= 1 << s;
            }
        }
        self.booked_before = std::mem::replace(&mut self.booked, booked);
        if self.audio.is_some() {
            let out = self.mix();
            if let Some(a) = &mut self.audio {
                a.push(out);
            }
        }
    }

    /// The sample to the DAC: NOT MEASURED, the manual's mixer (`refs/docs/aica_e`, "Mixer"):
    /// the slots' direct outputs (DISDL, DIPAN), the 16 EFREG outputs and the 2 CD inputs
    /// (EXTS) through EFSDL and EFPAN (`0x2000` + 4i: bits 11-8, 4-0), MONO (`0x2800` bit
    /// 15) ignoring the pans, MVOL (bits 3-0) on the sum, which is cut to 16 bits (its
    /// 20-bit units >> 4, saturated). The levels' steps are taken as IMXL's (measured);
    /// the order of the sums and where they saturate are guesses for the line-in tests.
    pub fn mix(&self) -> [i16; 2] {
        use super::slot::{pan, send};
        let ctl = self.common[0];
        let mono = ctl & 0x8000 != 0;
        let mut lr = if mono { [self.slots.direct_mono; 2] } else { self.slots.direct };
        for i in 0..18 {
            let w = self.regs[(0x2000 + 4 * i) / 4];
            let src = if i < 16 { self.regs[(0x4580 + 4 * i) / 4] } else { self.regs[(0x45C0 + 4 * (i - 16)) / 4] };
            let d = send((src as i16 as i32) << 4, w >> 8 & 0xF);
            let (l, r) = if mono { (d, d) } else { pan(d, w & 0x1F) };
            lr[0] += l;
            lr[1] += r;
        }
        lr.map(|v| (send(v, ctl & 0xF) >> 4).clamp(-0x8000, 0x7FFF) as i16)
    }

    /// Note something asked for that is not modelled.
    fn refuse(&mut self, what: &'static str) {
        let now = self.now;
        self.refused.entry(what).or_insert((now, 0)).1 += 1;
    }

    /// The slot MSLC selects and how far into the current sample the chip is.
    fn monitored(&self) -> (usize, u64) {
        let s = (self.common[0x0C / 4] >> 8 & 0x3F) as usize;
        let k = ARM_PER_SAMPLE as u64;
        let into = arm_clock_at(self.now).saturating_sub(arm_clock_at(sample_start(self.samples)));
        (s, into.min(k - 1))
    }

    fn common_read(&self, off: u32) -> u16 {
        match off {
            0x2800 => 0x0010,
            0x2808 => 0x0900,
            0x2810 => {
                if self.common[0x0C / 4] & 0x4000 != 0 {
                    // AFSET: the filter's envelope instead (not modelled).
                    return 0x7FFF;
                }
                let (s, into) = self.monitored();
                self.slots.monitor(s, into).1
            }
            0x2814 => {
                let (s, into) = self.monitored();
                self.slots.monitor(s, into).0
            }
            0x2888 => !self.common[0x88 / 4] & 0x8000,
            0x288C => self.common[0x8C / 4] & 0x8000 | self.dma.is_some() as u16,
            0x289C => self.common[0x9C / 4] & 0x07FF,
            0x28A0 => self.scipd,
            0x28B4 => self.common[0xB4 / 4] & 0x07FF,
            0x28B8 => self.mcipd,
            0x2C00 => self.common[0x400 / 4] & 0x0301,
            _ => 0,
        }
    }

    fn common_write(&mut self, off: u32, v: u16) {
        let i = ((off - 0x2800) / 4) as usize;
        match off {
            0x280C => {
                // MOBUF: the byte goes out of the MIDI port and its FIFO is empty again.
                self.scipd |= pending::MIDI_OUT;
                self.mcipd |= pending::MIDI_OUT;
            }
            0x288C if v & 1 != 0 && self.dma.is_none() => {
                // DMEA[22:16] in 0x2880 bits 15-9, [15:2] in 0x2884; DRGA and DGATE in 0x2888.
                let mea = (self.common[0x80 / 4] as u32 >> 9 & 0x7F) << 16 | (self.common[0x84 / 4] as u32 & 0xFFFC);
                let rga = self.common[0x88 / 4];
                self.dma = Some(Dma {
                    clock: arm_clock_at(self.now) + DMA_START,
                    mea: mea & (RAM_SIZE as u32 - 1),
                    rga: rga as u32 & 0x7FFC,
                    left: (v as u32 & 0x7FFC) >> 2,
                    to_ram: v & 0x8000 != 0,
                    gate: rga & 0x8000 != 0,
                });
            }
            0x2890 | 0x2894 | 0x2898 => {
                let t = &mut self.timers[((off - 0x2890) / 4) as usize];
                (t.ctl, t.count) = ((v >> 8 & 7) as u8, v as u8);
            }
            0x28A0 => self.scipd |= v & pending::SCPU,
            0x28A4 => self.scipd &= !v,
            0x289C | 0x28A8 | 0x28AC | 0x28B0 => {
                self.common[i] = v;
                self.arm_interrupt();
            }
            0x28B8 => self.mcipd |= v & pending::SCPU,
            0x28BC => self.mcipd &= !v,
            0x2C00 if v & 1 == 0 && self.arm_held() => {
                // Out of reset: the CPU starts from address 0, ARM_RELEASE clocks on.
                let k = arm_clock_at(self.now + 1) + ARM_RELEASE;
                if self.arm_starts.len() < 64 {
                    self.arm_starts.push(self.now);
                }
                if let Some(arm) = self.arm.as_mut() {
                    arm.reset();
                    arm.cycles = k;
                }
                // L reads 0 again and nothing is acknowledged (arm_irq's second run).
                self.level = 0;
                self.acked = false;
                self.arm_interrupt();
            }
            _ => {}
        }
        self.common[i] = v;
        if matches!(off, 0x28A0 | 0x28A4) {
            self.arm_interrupt();
        }
        self.sh4_line();
    }

    /// The line to the SH-4 after MCIPD or MCIEB may have changed: a change is logged at
    /// the chip's time.
    fn sh4_line(&mut self) {
        let up = self.mcipd & self.common[0xB4 / 4] & 0x7FF != 0;
        if up != self.line {
            self.line = up;
            self.line_log.push((self.now, up));
        }
    }

    /// The line to the SH-4's changes since the last call: (SH-4 cycle, level).
    pub fn take_line_changes(&mut self) -> Vec<(u64, bool)> {
        std::mem::take(&mut self.line_log)
    }

    /// The first SH-4 cycle after [`Chip::now`] at which the line to the SH-4 could change
    /// with nothing more from the SH-4: the next sample or timer overflow that would raise
    /// it, never while it is up, and now (not known) while the sound CPU runs.
    pub fn line_bound(&self) -> u64 {
        if !self.arm_held() {
            return self.now;
        }
        if self.line {
            return u64::MAX;
        }
        let enabled = self.common[0xB4 / 4] & 0x7FF & !self.mcipd;
        let mut t = u64::MAX;
        if let Some(d) = self.dma
            && enabled & pending::DMA_END != 0
        {
            t = t.min(arm_time(d.end()));
        }
        if enabled & pending::SAMPLE != 0 {
            t = t.min(sample_start(self.samples + 1));
        }
        for (i, tm) in self.timers.iter().enumerate() {
            if enabled & (pending::TIMER_A << i) != 0 {
                // It counts at sample numbers that are multiples of 2^ctl; 256 - count
                // more counts overflow it.
                let step = 1u64 << tm.ctl;
                let first = ((self.power_on + self.samples) / step + 1) * step - self.power_on;
                t = t.min(sample_start(first + (255 - tm.count as u64) * step));
            }
        }
        t
    }

    /// Where a sound CPU address goes: sound RAM, a register offset, the RTC, nothing.
    fn arm_place(a: u32) -> ArmPlace {
        let a = a & 0xFF_FFFF;
        match a {
            0..=0x7F_FFFF => ArmPlace::Ram(a & (RAM_SIZE as u32 - 1)),
            0x80_0000..=0x80_FFFF => ArmPlace::Reg(a & 0x7FFF),
            0x81_0000..=0x81_FFFF => ArmPlace::Rtc,
            _ => ArmPlace::None,
        }
    }

    /// The 16-bit register at `off` (any byte of its word).
    pub fn reg(&self, off: u32) -> u16 {
        let off = off & 0x7FFC;
        match kind(off) {
            Kind::Store(_) => self.regs[(off / 4) as usize],
            Kind::Alias(o) => self.regs[(o / 4) as usize],
            Kind::Common => self.common_read(off),
            Kind::None => 0,
        }
    }

    /// The SH-4 writes the 16-bit register at `off`.
    pub fn set_reg(&mut self, off: u32, v: u16) {
        let off = off & 0x7FFC;
        if (0x4400..0x4500).contains(&off) {
            if off & 4 == 0 {
                self.mems_low = v & 0xFF;
            } else {
                self.regs[(off / 4) as usize] = v;
                self.regs[(off / 4 - 1) as usize] = self.mems_low;
            }
            return;
        }
        let (w, mask) = match kind(off) {
            Kind::Store(m) => (off, m),
            Kind::Alias(o) => (o, 0xFFFF),
            Kind::Common => return self.common_write(off, v),
            Kind::None => return,
        };
        self.regs[(w / 4) as usize] = v & mask;
        // KYONEX: keys every slot on or off as its KYONB says (no slot sounds yet).
        if off < 0x2000 && off & 0x7F == 0 && v & 0x8000 != 0 {
            self.key_execute();
        }
    }

    fn key_execute(&mut self) {
        self.slots.key_execute(&self.regs);
    }

    /// After a read of `off`: reading the monitor's EG word clears the slot's LP.
    fn after_read(&mut self, off: u32) {
        if off & 0x7FFC == 0x2810 && self.common[0x0C / 4] & 0x4000 == 0 {
            let (s, _) = self.monitored();
            self.slots.read_lp(s);
        }
    }

    /// An SH-4 read of `size` bytes (1, 2 or 4), little-endian.
    pub fn read(&mut self, space: Space, off: u32, size: u8) -> u32 {
        match space {
            Space::Ram => (0..size as usize).fold(0, |v, i| v | (self.ram[(off as usize + i) & (RAM_SIZE - 1)] as u32) << (8 * i)),
            Space::Reg => {
                let word = self.reg(off) as u32;
                self.after_read(off);
                let lane = off & 3;
                let mask = if size == 4 { u32::MAX } else { (1 << (8 * size as u32)) - 1 };
                (word >> (8 * lane)) & mask
            }
        }
    }

    /// An SH-4 write of `size` bytes (1, 2 or 4).
    pub fn write(&mut self, space: Space, off: u32, size: u8, v: u32) {
        match space {
            Space::Ram => {
                for i in 0..size as usize {
                    self.ram[(off as usize + i) & (RAM_SIZE - 1)] = (v >> (8 * i)) as u8;
                }
            }
            Space::Reg => match (size, off & 3) {
                (4, _) | (2, _) => self.set_reg(off, v as u16),
                (1, 0 | 1) => {
                    let old = self.reg(off);
                    self.set_reg(off, (old & 0xFF00) | (v & 0xFF) as u16);
                }
                _ => {}
            },
        }
    }

    pub fn read_ram(&self, off: u32, len: u32) -> Vec<u8> {
        (0..len as usize).map(|i| self.ram[(off as usize + i) & (RAM_SIZE - 1)]).collect()
    }

    pub fn write_ram(&mut self, off: u32, data: &[u8]) {
        for (i, &x) in data.iter().enumerate() {
            self.ram[(off as usize + i) & (RAM_SIZE - 1)] = x;
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
enum ArmPlace {
    Ram(u32),
    Reg(u32),
    Rtc,
    None,
}

/// The sound CPU's bus.
impl ArmBus for Chip {
    fn read32(&mut self, a: u32) -> u32 {
        match Chip::arm_place(a) {
            ArmPlace::Ram(o) => {
                let o = (o & !3) as usize;
                u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap())
            }
            ArmPlace::Reg(o) => self.arm_reg_read(o) as u32,
            ArmPlace::Rtc => {
                self.refuse("sound CPU read of the RTC");
                0
            }
            ArmPlace::None => 0,
        }
    }

    fn read8(&mut self, a: u32) -> u8 {
        match Chip::arm_place(a) {
            ArmPlace::Ram(o) => self.ram[o as usize],
            ArmPlace::Reg(o) => (self.arm_reg_read(o) >> (8 * (o & 1))) as u8 * (o & 2 == 0) as u8,
            ArmPlace::Rtc => {
                self.refuse("sound CPU read of the RTC");
                0
            }
            ArmPlace::None => 0,
        }
    }

    fn write32(&mut self, a: u32, v: u32) {
        match Chip::arm_place(a) {
            ArmPlace::Ram(o) => {
                let o = (o & !3) as usize;
                self.ram[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
            ArmPlace::Reg(o) => self.arm_reg_write(o, 4, v),
            ArmPlace::Rtc => self.refuse("sound CPU write to the RTC"),
            ArmPlace::None => {}
        }
    }

    fn write8(&mut self, a: u32, v: u8) {
        match Chip::arm_place(a) {
            ArmPlace::Ram(o) => self.ram[o as usize] = v,
            ArmPlace::Reg(o) => self.arm_reg_write(o, 1, v as u32),
            ArmPlace::Rtc => self.refuse("sound CPU write to the RTC"),
            ArmPlace::None => {}
        }
    }

    /// APPROXIMATE (`hil/tests/arm_contend`, `aica_starve`; module docs): a memory cycle
    /// waits for a free window; once a sample, a cycle that would cover clock 112 waits
    /// [`STALL`] clocks first (twice that with half the windows or more booked).
    fn mem_cycle(&mut self, clock: u64) -> u64 {
        let booked = self.booked;
        if booked == 0 {
            return clock;
        }
        let mut t = clock;
        let ph = t % ARM_PER_SAMPLE as u64;
        if ph <= STALL_AT && STALL_AT < ph + 8 {
            t += if booked.count_ones() >= 64 { 2 * STALL } else { STALL };
        }
        // A whole sample booked never reaches here (`run_arm` does not step), so a free
        // window comes within a sample.
        while booked >> ((t % ARM_PER_SAMPLE as u64) / 4) & 1 != 0 {
            t = (t / 4 + 1) * 4;
        }
        t
    }
}

/// The sound CPU's once-a-sample stall when sound RAM is in use, clocks, and the clock of
/// the sample it covers (fitted: `hil/tests/arm_contend`).
const STALL: u64 = 8;
const STALL_AT: u64 = 112;

impl Chip {
    /// Act on the sound CPU's register writes due by audio clock `clock`.
    fn arm_flush(&mut self, clock: u64) {
        while let Some(&(due, off, size, v)) = self.deferred.front() {
            if due > clock {
                break;
            }
            self.deferred.pop_front();
            self.now = self.now.max(arm_time(due));
            self.arm_reg_act(off, size, v);
        }
    }

    /// A sound CPU read of the register block (its data cycle follows the fetch): as the
    /// SH-4's, and L, which acknowledges the interrupt line.
    fn arm_reg_read(&mut self, off: u32) -> u16 {
        self.arm_flush(self.step_start + 8);
        match off & 0x7FFC {
            0x2D00 => {
                self.acked = true;
                self.fiq = false;
                self.level as u16
            }
            _ => {
                let v = self.reg(off);
                self.after_read(off);
                v
            }
        }
    }

    /// A sound CPU write to the register block: as the SH-4's but for byte writes, which
    /// go to the byte they address (`hil/tests/arm_strb`), and ARMRST, which the sound CPU
    /// cannot write (the manual).
    fn arm_reg_write(&mut self, off: u32, size: u8, v: u32) {
        let due = self.step_start + if off & 0x7FFC == 0x2D04 { 28 } else { 24 };
        self.deferred.push_back((due, off, size, v));
    }

    fn arm_reg_act(&mut self, off: u32, size: u8, v: u32) {
        match off & 0x7FFC {
            0x2C00 => return self.refuse("sound CPU write to ARMRST"),
            0x2D04 => {
                if v & 1 != 0 && off & 3 == 0 {
                    self.acked = false;
                    self.arm_interrupt();
                }
                return;
            }
            _ => {}
        }
        // A byte store reaches the byte it addresses, the other kept; at bytes 2 and 3
        // nothing (hil/tests/arm_strb). The SH-4's byte writes are another matter (above).
        // What is kept is the register as written, not as read: Sega's driver (AM2
        // AICAsoundDrv 1.70, Crazy Taxi) sets MVOL with a byte store to 0x2800 and then
        // stores 0 to 0x2801, and the console keeps its sound; merging with the read value
        // (MVOL reads 0) silenced it. The registers a write acts on (SCIPD, SCIRE, MCIPD,
        // MCIRE) get 0 in the other byte, so a store never repeats an earlier one's
        // request. NOT MEASURED: arm_strb only stored to registers that read back as written.
        if size == 1 {
            let o = off & 0x7FFC;
            let old = match kind(o) {
                Kind::Common => match o {
                    0x28A0 | 0x28A4 | 0x28B8 | 0x28BC => 0,
                    _ => self.common.get(((o - 0x2800) / 4) as usize).copied().unwrap_or(0),
                },
                _ => self.reg(off),
            };
            let v = match off & 3 {
                0 => (old & 0xFF00) | (v & 0xFF) as u16,
                1 => (old & 0x00FF) | ((v & 0xFF) as u16) << 8,
                _ => return,
            };
            return self.write(Space::Reg, off & !3, 2, v as u32);
        }
        self.write(Space::Reg, off, size, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(c: &mut Chip, off: u32, v: u32) -> u32 {
        c.write(Space::Reg, off, 4, v);
        c.read(Space::Reg, off, 4)
    }

    #[test]
    fn registers_keep_what_the_console_keeps() {
        let mut c = Chip::new();
        for (off, kept) in [
            (0x1F80, 0x07FF), (0x1F90, 0xFFDF), (0x1F94, 0x7FFF), (0x1F98, 0xFFFF), (0x1FA0, 0x00FF), (0x1FAC, 0x1FFF),
            (0x1FC0, 0x1F1F), (0x1FC8, 0), (0x2044, 0xFFFF), (0x2800, 0x0010), (0x2804, 0), (0x2808, 0x0900),
            (0x2890, 0), (0x289C, 0x07FF), (0x28A8, 0), (0x28B4, 0x07FF), (0x2D00, 0), (0x3000, 0xFFF8),
            (0x3300, 0), (0x3400, 0xFFFF), (0x4000, 0x00FF), (0x4004, 0xFFFF), (0x4580, 0xFFFF), (0x45C0, 0),
        ] {
            // Channel word 0 without KYONB (the probe kept it clear).
            let v = if off == 0x1F80 { 0xBFFF } else { 0xFFFF_FFFF };
            assert_eq!(w(&mut c, off, v), kept, "{off:04x}");
            assert_eq!(w(&mut c, off, 0), if off == 0x2800 { 0x10 } else if off == 0x2808 { 0x900 } else { 0 }, "{off:04x} zero");
        }
        assert_eq!(w(&mut c, 0x1F80, 0x4000), 0x4000, "KYONB reads back");
        assert_eq!(w(&mut c, 0x2888, 0xFFFF), 0, "DGATE reads inverted");
        assert_eq!(w(&mut c, 0x2888, 0), 0x8000);
        assert_eq!(w(&mut c, 0x288C, 0xFFFE), 0x8000, "DDIR reads back, DLG does not");
        assert_eq!(w(&mut c, 0x4400, 0xFF), 0, "a MEMS low word waits for its high word");
        assert_eq!(w(&mut c, 0x4404, 0x1234), 0x1234);
        assert_eq!(c.read(Space::Reg, 0x4400, 4), 0xFF);
        c.write(Space::Reg, 0x3C00, 4, 0x5678);
        assert_eq!(c.read(Space::Reg, 0x3400, 4), 0x5678, "0x3C00 is 0x3400 again");
    }

    #[test]
    fn dsp_ring_read_reaches_mems_through_the_chip() {
        let mut c = Chip::new();
        c.write(Space::Reg, 0x2804, 4, 0x200);
        c.write(Space::Reg, 0x3200, 4, 0);
        c.write(Space::Reg, 0x3418, 4, 0xA000);
        c.write(Space::Reg, 0x3454, 4, 0x0040);
        c.write_ram(0x100000, &0x1000u16.to_le_bytes());
        c.run_until(sample_start(5));
        let m = c.read(Space::Reg, 0x4404, 4) << 8 | c.read(Space::Reg, 0x4400, 4) & 0xFF;
        assert_eq!(m, 0x100000);
    }

    #[test]
    fn sub_word_register_writes() {
        let mut c = Chip::new();
        let a = 0x1F80 + 0x24;
        for (size, lane, v, want) in [(2u8, 0u32, 0x0BCD, 0x0BCD), (2, 2, 0x0BCD, 0x0BCD), (1, 0, 0xA5, 0x11A5), (1, 1, 0xA5, 0x11A5), (1, 2, 0xA5, 0x1122), (1, 3, 0xA5, 0x1122)] {
            c.write(Space::Reg, a, 4, 0x1122);
            c.write(Space::Reg, a + lane, size, v);
            assert_eq!(c.read(Space::Reg, a, 4), want, "{size} bytes at +{lane}");
        }
    }

    #[test]
    fn the_sound_cpu_runs_out_of_reset() {
        let mut c = Chip::new();
        // MOV r0,#1; loop: ADD r1,r1,r0; STR r1,[r2,#0x100]; B loop (r1, r2 are 0).
        for (i, w) in [0xE3A0_0001u32, 0xE081_1000, 0xE582_1100, 0xEAFF_FFFC].iter().enumerate() {
            c.write(Space::Ram, 4 * i as u32, 4, *w);
        }
        c.run_until(sample_start(4));
        assert_eq!(c.read(Space::Ram, 0x100, 4), 0, "held in reset");
        c.write(Space::Reg, 0x2C00, 4, 0);
        let t0 = c.now();
        c.run_until(t0 + sample_start(1));
        // One sample of clocks: 512; 8 for the MOV, then 48 a count (ADD 8, STR 16, B 24).
        let n = c.read(Space::Ram, 0x100, 4);
        assert!((10..=11).contains(&n), "{n} counts in a sample");
        c.write(Space::Reg, 0x2C00, 4, 1);
        c.run_until(t0 + sample_start(2));
        assert_eq!(c.read(Space::Ram, 0x100, 4), n, "held again");
        // The registers at 0x800000.
        assert_eq!(ArmBus::read32(&mut c, 0x80_2800), 0x10);
        assert_eq!(ArmBus::read32(&mut c, 0xFF60_0100), n, "RAM mirrored, the top byte ignored");
        assert_eq!(ArmBus::read32(&mut c, 0xA0_3F00), 0);
    }

    #[test]
    fn timer_a_interrupts_the_sound_cpu() {
        let mut c = Chip::new();
        // 0: B 0x100 ... 0x1C: B 0x200 (FIQ). 0x100: MRS r0,CPSR; BIC r0,r0,#0x40; MSR CPSR,r0;
        // B . -- 0x200: LDR r1,=0x802D00 (at 0x300); LDR r2,[r1]; STR r2,[r3,#0x400]!;
        // MOV r2,#0x40; STR r2,[r1,#-0x45C] (SCIRE, 0x8028A4); MOV r2,#1; STR r2,[r1,#4] (M);
        // SUBS pc,lr,#4
        let prog: &[(u32, u32)] = &[
            (0x00, 0xEA00_003E), (0x1C, 0xEA00_0077), (0x100, 0xE10F_0000), (0x104, 0xE3C0_0040),
            (0x108, 0xE129_F000), (0x10C, 0xEAFF_FFFE), (0x200, 0xE59F_10F8), (0x204, 0xE591_2000),
            (0x208, 0xE5A3_2400), (0x20C, 0xE3A0_2040), (0x210, 0xE501_245C), (0x214, 0xE3A0_2001),
            (0x218, 0xE581_2004), (0x21C, 0xE25E_F004), (0x300, 0x0080_2D00),
        ];
        for &(a, w) in prog {
            c.write(Space::Ram, a, 4, w);
        }
        c.set_reg(0x28A4, 0x7FF);
        c.set_reg(0x289C, pending::TIMER_A); // SCIEB
        c.set_reg(0x28A8, 0x40); // timer A at level 1 | 4 = 5
        c.set_reg(0x28B0, 0x40);
        c.set_reg(0x2890, 0x00FE); // timer A: every sample, overflows in 2
        c.set_reg(0x2C00, 0);
        c.run_until(c.now() + sample_start(5));
        // One interrupt, at the overflow; the handler stored L at 0x400.
        assert_eq!(c.read(Space::Ram, 0x400, 4), 5);
        assert_eq!(c.read(Space::Ram, 0x800, 4), 0, "one interrupt only");
        assert_eq!(c.reg(0x28A0) & pending::TIMER_A, 0, "the handler cleared it");
    }

    /// The DMA's words, their 8-clock slots (the first of each sample not theirs), the end
    /// and what reads see meanwhile.
    #[test]
    fn the_dma_moves_words_in_its_slots() {
        let mut c = Chip::new();
        for i in 0..80u32 {
            c.write(Space::Ram, 0x1000 + 4 * i, 4, 0xC000_5A00 + i);
        }
        let start = |c: &mut Chip, dir: u16, n: u16| {
            c.set_reg(0x2880, 0);
            c.set_reg(0x2884, 0x1000);
            c.set_reg(0x2888, 0x3200);
            c.set_reg(0x288C, dir << 15 | n << 2 | 1);
        };
        // At a sample's start: 0 words is over DMA_START clocks on.
        c.run_until(sample_start(10));
        start(&mut c, 0, 0);
        assert_eq!(c.reg(0x288C) & 1, 1, "DEXE reads 1 while it runs");
        let k0 = arm_clock_at(c.now());
        c.run_until(arm_time(k0 + DMA_START));
        assert_eq!(c.reg(0x288C) & 1, 0);
        assert_eq!(c.reg(0x28B8) & pending::DMA_END, pending::DMA_END);
        // 64 words from a sample's start: slots 1-63, then slot 1 of the next sample (clock
        // 520); a sound RAM read is served when it is over.
        c.set_reg(0x28BC, 0x7FF);
        c.run_until(sample_start(20));
        start(&mut c, 0, 64);
        let k0 = arm_clock_at(c.now());
        assert_eq!(k0 % 512, 0);
        assert_eq!(c.read_wait(Space::Ram, 4), Some(ReadWait { first: arm_time(k0 + 528), last: arm_time(k0 + 528), at_end: 2 }));
        let w = c.read_wait(Space::Reg, 4).unwrap();
        assert_eq!((w.first, w.last, w.at_end), (arm_time(k0), arm_time(k0 + 512), 0));
        c.run_until(arm_time(k0 + 520 + DMA_TAIL) - 1);
        assert_eq!(c.reg(0x288C) & 1, 1);
        c.run_until(arm_time(k0 + 520 + DMA_TAIL));
        assert_eq!(c.reg(0x288C) & 1, 0);
        assert_eq!((c.reg(0x3200), c.reg(0x32FC)), (0x5A00, 0x5A3F));
        // Registers to sound RAM: the 16 bits in both halves.
        start(&mut c, 1, 2);
        c.run_until(c.now() + sample_start(1));
        assert_eq!(c.read(Space::Ram, 0x1000, 4), 0x5A00_5A00);
    }

    #[test]
    fn sound_ram_windows_wait() {
        let mut c = Chip::default();
        assert_eq!(c.mem_cycle(1000), 1000, "nothing booked: at once");
        // 64 slots: the even windows. A cycle wanted in one waits for the odd window after.
        c.booked = (0..64).fold(0u128, |b, n| b | 1 << (2 * n));
        assert_eq!(c.mem_cycle(512 + 8), 512 + 12);
        assert_eq!(c.mem_cycle(512 + 12), 512 + 12);
        // The stall: a cycle covering clock 112 of the sample waits 16 (half booked) first.
        assert_eq!(c.mem_cycle(512 + 108), 512 + 108 + 16);
        // A few booked: 8 clocks.
        c.booked = 1;
        assert_eq!(c.mem_cycle(512 + 106), 512 + 114);
        assert_eq!(c.mem_cycle(512), 512 + 4, "window 0 booked");
    }

    #[test]
    fn arm_clocks_round_trip() {
        for t in [0u64, 1, 8, 9, 4523, 4524, 1_000_000_007] {
            let k = arm_clock_at(t);
            assert!(arm_time(k) >= t && (k == 0 || arm_time(k - 1) < t), "{t}");
        }
    }

    #[test]
    fn samples_and_timers() {
        let mut c = Chip::new();
        assert_eq!(sample_start(88 * 256), (88.0 * 256.0 * 4523.410560344828f64) as u64);
        c.set_reg(0x28BC, 0x7FF);
        c.run_until(sample_start(1) - 1);
        assert_eq!(c.reg(0x28B8), 0);
        c.run_until(sample_start(1));
        assert_eq!(c.reg(0x28B8), pending::SAMPLE);
        c.set_reg(0x28BC, 0x7FF);
        c.set_reg(0x2890, 0x00FE); // timer A, every sample, two to go
        c.run_until(sample_start(2));
        assert_eq!(c.reg(0x28A0) & pending::TIMER_A, 0);
        c.run_until(sample_start(3));
        assert_eq!(c.reg(0x28A0) & pending::TIMER_A, pending::TIMER_A);
        c.set_reg(0x28A4, pending::TIMER_A);
        assert_eq!(c.reg(0x28A0) & pending::TIMER_A, 0, "SCIRE clears SCIPD");
        assert_ne!(c.reg(0x28B8) & pending::TIMER_A, 0, "and not MCIPD");
        c.set_reg(0x28B8, 0x7FF);
        assert_eq!(c.reg(0x28B8) & pending::SCPU, pending::SCPU, "a write sets bit 5 only");
    }
}
