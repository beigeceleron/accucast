//! What bus accesses cost: the SH-4's bus state controller as the Dreamcast's boot ROM
//! sets it up, measured on the console (`docs/sh4-timing.md`, "Memory and the bus").
//!
//! [`Bsc`] is told of every access the caches do not answer at once and says how long
//! the pipeline is held for it ([`Bsc::hold`], which the timing model collects after each
//! instruction). It keeps what the cost depends on:
//! - the bus clock, half the CPU's: an access starts on an even cycle;
//! - when the external bus is next free. A read holds the pipeline until its data is
//!   back; a write only until it is under way, but the next access waits for it;
//! - the row each of the four SDRAM banks has open (address bits 23:22 choose the bank,
//!   21:11 the row): an access to another row of the bank costs a precharge and an
//!   activate more;
//! - the refresh timer, which takes the bus every `RTCOR` x 16 bus cycles and closes the
//!   rows;
//! - the operand-cache line being filled: its words arrive a pair every two cycles from
//!   the one that missed, and an access to one not yet there waits;
//! - the windows a DMA transfer has the bus in ([`Bsc::dma_begin`]): an access waits for
//!   the one under way, one access goes in between two, and the DMA waits for it.
//!
//! All times are CPU cycles.

use super::timing::BusPerf;

/// Which cache an access is for: the pipeline's hold is counted separately.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Instruction,
    Operand,
}

/// What missed the operand cache.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    Load,
    Store,
    /// PREF: the fill goes on behind the pipeline.
    Pref,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Bsc {
    /// The cycle the instruction now executing issued in.
    pub now: u64,
    /// Cycles the pipeline has been held since the timing model last asked.
    pub hold: u32,
    pub perf: BusPerf,
    /// The first cycle the external bus is free.
    busy: u64,
    /// The row each SDRAM bank has open.
    rows: [Option<u32>; 4],
    /// The next refresh.
    refresh: u64,
    /// The operand-cache line last filled and the cycle its first pair of words came.
    line: u32,
    first: u64,
    /// The word (0 to 7) that missed: the fill starts at its pair and wraps.
    word: u32,
    /// The first cycle the line can be used at all: later than its words' arrival when
    /// the fill put a dirty line out, whose write-back keeps the cache until then.
    usable: u64,
    /// The first cycle from which no access waits for that fill: until then the cache's
    /// quick path must ask ([`Bsc::settled`]).
    settle: u64,
    /// The cycle that fill is complete: until then every store waits, whatever its line,
    /// and so does an on-chip register's access whose address has the line's place in the
    /// cache (`hil/tests/miss_tails`). Never later than `settle`.
    gate: u64,
    /// The same for a store that misses (later, behind a dirty victim's write-back).
    miss_gate: u64,
    /// The same for an on-chip register at the line's place in the cache.
    index_gate: u64,
    /// The first cycle the next cache instruction finds the cache free after an OCBP or
    /// OCBWB of a line that was there and clean ([`Bsc::cache_op`]).
    op_busy: u64,
    /// The cycle each store queue's last flush is over.
    sq_done: [u64; 2],
    /// The cycle the last write to a peripheral's register left the write buffer.
    posted: u64,
    /// The windows a DMA transfer has the bus in, in order ([`Bsc::dma_begin`]).
    dma: std::collections::VecDeque<(u64, u64)>,
    /// After that access, how long the bus takes to go back to the DMA; `None`: the
    /// windows are the destination's, and stay where they are.
    dma_turn: Option<u64>,
    /// An access went in before the first window: the next waits for it to be over.
    dma_used: bool,
    /// Cycles the DMA has been put back by accesses, not yet told to the DMA's owner.
    pub dma_shift: u64,
    /// A TAS.B is under way: its read and write are one bus operation, already paid.
    pub locked: bool,
    /// When the fetch now being made began, and when its instruction is due to issue.
    pub fetch: (u64, u64),
    /// The cycle the data of a fetch that went to the bus was in, until the timing
    /// model takes it.
    pub fetched: Option<u64>,
    /// When the instruction-cache fill last begun has the whole line in.
    ifill_end: u64,
    /// The word of code last fetched without the cache (`u32::MAX`: none, the code is
    /// cached), and when its data was in.
    fetch_word: u32,
    fetch_data: u64,
    /// When its first instruction could issue.
    fetch_due: u64,
    /// The instruction in hand is the second of its word.
    fetch_second: bool,
    /// The two words after it, if read ahead: when their data was in.
    ahead: [Option<u64>; 2],
    /// The fetch now being made is of a taken branch's target.
    pub fetch_target: bool,
    /// A TLB or cache array access whose class (fast or slow) the pipeline has yet to
    /// say ([`Bsc::array_class`]): the cycle it started in.
    array_pending: Option<u64>,
    /// The instruction now running made the access in `array_pending`.
    #[serde(skip)]
    array_new: bool,
    /// The last slow array access: the cycle from which its hold is made, the end of
    /// its window, and the hold still to make ([`Bsc::array`]).
    array_at: u64,
    array_end: u64,
    array_hold: u64,
    /// The fetch now being made waited this long for an ITLB refill (0 or
    /// [`ITLB_REFILL`]): an instruction-cache fill for it starts that much later.
    #[serde(skip)]
    refill: u64,
}

impl Default for Bsc {
    fn default() -> Self {
        Self::new()
    }
}

/// An ITLB miss that the UTLB answers: the fetch waits this long while the entry is
/// copied (`hil/tests/itlb_timing` rings of five to eight pages, one jump to each, against
/// four: 1,020 misses add 7,140 cycles).
pub const ITLB_REFILL: u64 = 7;
/// A data access refused by the UTLB's protection or dirty bit raises its exception this
/// much later than an address error (`hil/tests/mmu_detail`).
pub const TLB_REFUSED: u64 = 4;
/// A fetch refused by the ITLB's protection (user mode, a privileged page) raises its
/// exception this much later than the model's other fetch faults would
/// (`hil/tests/mmu_user` `fetch_kernel`).
pub const FETCH_REFUSED: u64 = 3;
/// An access to a TLB or cache array ([`Bsc::array`]): the pipeline goes on this many
/// cycles after it started (three more than a load from RAM).
const ARRAY_FAST: u64 = 5;
/// One made while a slow one's window is open holds the pipeline for this long only.
const ARRAY_ABSORBED: u64 = 3;
/// A slow one holds the pipeline again from this many cycles after it started, for
/// [`ARRAY_SLOW`] cycles (to an even cycle), and its window ends [`ARRAY_WINDOW`] cycles
/// after it started (on an even cycle).
const ARRAY_DEFER: u64 = 8;
const ARRAY_SLOW: u64 = 10;
const ARRAY_WINDOW: u64 = 28;
/// A branch taken this many cycles or more after a slow access started, in its window,
/// has its target issue at the window's end.
const ARRAY_BRANCH: u64 = 6;
/// An access in the last cycles of a slow one's window is not absorbed: it waits for
/// the window's end and is classed anew.
const ARRAY_LAST: u64 = 4;

/// Cycles between refreshes: RTCOR (0x5E) counts of CKIO / 16, two CPU cycles to a
/// bus cycle.
const REFRESH_EVERY: u64 = 0x5E * 16 * 2;
/// Cycles a refresh has the bus.
const REFRESH_TAKES: u64 = 16;
/// From the start of a RAM read to its data, and what opening another row adds.
const READ: u64 = 14;
const READ_ROW: u64 = 10;
/// How long a RAM write has the bus: one word, a line, and what another row adds.
const WRITE: u64 = 10;
const WRITE_LINE: u64 = 12;
const WRITE_ROW: u64 = 8;
/// A write holds the pipeline this long once the bus has taken it.
const WRITE_HOLD: u64 = 2;
/// What a store that misses holds the pipeline for, without and with a dirty victim, and
/// when a fill is complete for the stores that wait for it, from its first data: after a
/// load's miss, a store's, and each with a dirty victim (`hil/tests/miss_tails`; a store's
/// dirty victim at + 16, not miss_tails' + 15, from `timing_suite`'s `q_stmiss_st4` to
/// `st8`, which only that fits).
const STORE_MISS: u64 = 2;
const STORE_MISS_VICTIM: u64 = 8;
const GATE_LOAD: u64 = 8;
const GATE_STORE: u64 = 8;
const GATE_LOAD_VICTIM: u64 = 16;
const GATE_STORE_VICTIM: u64 = 16;
const MISS_GATE_STORE_VICTIM: u64 = 17;
const USABLE_STORE_VICTIM: u64 = 14;
const GATE_INDEX_LOAD: u64 = 7;
const GATE_INDEX_STORE: u64 = 7;
/// A line goes into its cache as four pairs of words: the cycles from the first to the last.
pub const FILL_REST: u64 = 6;
/// How long before the end of a peripheral register's read cycle the register is
/// sampled (from the cycle the timing suite's interrupt handler reads TCNT1 a count on).
const PERIPHERAL_SAMPLE: u64 = 4;

/// What a device other than RAM costs: cycles to a read's data, and for a write the
/// pipeline's hold and how long the bus is busy. Holly's buses run on their own clocks,
/// so the console's figures are averages (the comments give them).
#[derive(serde::Serialize, serde::Deserialize)]
struct Device {
    read: u64,
    write_hold: u64,
    write_busy: u64,
    /// For a cacheable device whose line transfers were measured: cycles from a line
    /// fill's start to its data, and how long a line written back has the bus.
    line: Option<(u64, u64)>,
    /// Reads of a word start on a multiple of so many cycles.
    edge: u64,
}

/// The cost of an access of `n` bytes (a line is 32) to physical `p`.
fn device(p: u32, n: usize) -> Option<Device> {
    let d = |read, write_hold, write_busy| Some(Device { read, write_hold, write_busy, line: None, edge: 1 });
    // The Broadband Adapter on G2's expansion area (hil/tests/bba_probe and bba_time, 64
    // accesses in a row): the 16-bit bus takes a 32-bit access as two, 24 cycles more. Writes
    // wait in a queue (crate::bba::Posted), so the CPU's bus is soon free. An access starts on
    // a G2 clock edge (`Device::edge`): loops of different lengths take the same multiple of 8.
    let bba = |narrow: u64, wide: u64| Some(Device {
        read: if n >= 4 { wide } else { narrow },
        write_hold: 8,
        write_busy: 12,
        // Through the cache: a line fill every 325 cycles with the loop's own.
        line: Some((316, 12)),
        edge: 8,
    });
    match p >> 24 {
        0x0C..=0x0F => None, // system RAM: the SDRAM model
        0x01 => match p {
            0x0100_1400..=0x0100_15FF => bba(121, 145), // GAPS bridge registers
            0x0100_1600..=0x0100_17FF => bba(185, 209), // PCI configuration, RTL8139 registers
            _ => bba(153, 177),                         // packet memory (0x0184_0000) and the rest
        },
        0x00 => match p {
            0x0000_0000..=0x001F_FFFF => d(204, 8, 24),  // boot ROM: 205.1 a read
            0x0020_0000..=0x003F_FFFF => d(172, 8, 24),  // flash: 172.7
            // The GD-ROM drive's registers and data port on G1 (hil/tests/gd_time `bus`, the
            // HIL console's GDemu, 256 in a row): 108.4 cycles a read, byte or word, where
            // Holly's own registers measure 20.3 in the same loop; back-to-back byte writes
            // one per 72.6. G1's PIO timing (SB_G1GDRC/GDWC) is the boot ROM's.
            0x005F_7000..=0x005F_70FF => d(105, 11, 69),
            // G1's control registers (SB_GDST): 60.4 a read in the same loop.
            0x005F_7400..=0x005F_74FF => d(57, 11, 12),
            // PVR-DMA's registers (hil/tests/pvr_dma `R`, 256 in a row, no copy running):
            // 60.2 cycles a read in the same loop as G1's 60.3, back-to-back writes one per
            // 25.2. While a copy runs a read takes longer (crate::pvr_dma::slow).
            0x005F_7C00..=0x005F_7CFF => d(57, 11, 24),
            0x005F_6000..=0x005F_7FFF => d(17, 11, 12),  // Holly's system bus: 18.1, a write 12.1
            0x005F_8000..=0x005F_9FFF => d(75, 8, 24),   // PVR registers: 76.4, a write 24
            _ => d(249, 8, 24),                           // G2 (AICA, RTC, modem): 250
        },
        0x04 | 0x06 => d(97, 8, 24), // texture memory, 64-bit path: 96.6 to 98.5
        0x05 | 0x07 => d(92, 8, 24), // texture memory, 32-bit path: 93.2, a write 24
        0x10..=0x13 => d(92, 8, 24), // the TA's inputs: not measured
        _ => d(17, 11, 12),
    }
}

fn even(t: u64) -> u64 {
    t + (t & 1)
}

impl Bsc {
    pub fn new() -> Self {
        Self {
            now: 0,
            hold: 0,
            perf: BusPerf::default(),
            busy: 0,
            rows: [None; 4],
            refresh: REFRESH_EVERY,
            line: u32::MAX,
            first: 0,
            word: 0,
            usable: 0,
            settle: 0,
            gate: 0,
            miss_gate: 0,
            index_gate: 0,
            op_busy: 0,
            sq_done: [0; 2],
            posted: 0,
            dma: std::collections::VecDeque::new(),
            dma_turn: None,
            dma_used: false,
            dma_shift: 0,
            locked: false,
            fetch: (0, 0),
            fetched: None,
            ifill_end: 0,
            fetch_word: u32::MAX,
            fetch_data: 0,
            fetch_due: 0,
            fetch_second: false,
            ahead: [None; 2],
            fetch_target: false,
            array_pending: None,
            array_new: false,
            array_at: 0,
            array_end: 0,
            array_hold: 0,
            refill: 0,
        }
    }

    /// The cycle an access the current instruction makes now reaches the bus: its MA
    /// stage, two cycles after issue, and after whatever has held it so far.
    fn at(&self) -> u64 {
        self.now + 2 + self.hold as u64
    }

    /// The instruction's time moves on: nothing is locked any more.
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
        self.locked = false;
        self.refill = 0;
    }

    /// Whether nothing an access could wait for is in flight: the cache answers a hit
    /// at once.
    #[inline(always)]
    pub fn settled(&self) -> bool {
        self.settle <= self.now
    }

    /// Whether nothing an access in cycle `t` could wait for is still in flight.
    #[inline(always)]
    pub fn settled_at(&self, t: u64) -> bool {
        self.settle <= t
    }

    /// The cycle a flush of store queue `q` is over: a store to the queue before it, two
    /// cycles on, waits ([`Bsc::sq_store`]).
    #[inline(always)]
    pub fn sq_done(&self, q: usize) -> u64 {
        self.sq_done[q]
    }

    /// Where those two cycles are (for generated code that reads them).
    pub fn sq_done_ptr(&self) -> *const u64 {
        self.sq_done.as_ptr()
    }

    /// For generated code, which has [`Bsc::settle_ptr`]: where the line last filled and the
    /// cycle its first pair came are from there, in bytes ([`Bsc::hit`]'s other questions).
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(crate) const LINE_FROM_SETTLE: i32 = std::mem::offset_of!(Bsc, line) as i32 - std::mem::offset_of!(Bsc, settle) as i32;
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(crate) const FIRST_FROM_SETTLE: i32 = std::mem::offset_of!(Bsc, first) as i32 - std::mem::offset_of!(Bsc, settle) as i32;
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(crate) const WORD_FROM_SETTLE: i32 = std::mem::offset_of!(Bsc, word) as i32 - std::mem::offset_of!(Bsc, settle) as i32;
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(crate) const USABLE_FROM_SETTLE: i32 = std::mem::offset_of!(Bsc, usable) as i32 - std::mem::offset_of!(Bsc, settle) as i32;
    /// The operand side's count of cycles held (what [`Bsc::hit`]'s wait adds to).
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))] // (Until the AArch64 backend inlines loads and stores.)
    pub(crate) const HOLD_OC_FROM_SETTLE: i32 =
        (std::mem::offset_of!(Bsc, perf) + std::mem::offset_of!(BusPerf, hold_oc)) as i32 - std::mem::offset_of!(Bsc, settle) as i32;

    /// The cycle from which an access that hits waits for nothing whatever the line
    /// ([`Bsc::hit`]: an access's time on the bus is two cycles after its issue).
    pub(crate) fn hit_free_from(&self) -> u64 {
        self.settle.saturating_sub(2)
    }

    /// Where the cycle is from which nothing is in flight ([`Bsc::settled_at`]).
    pub fn settle_ptr(&self) -> *const u64 {
        &self.settle
    }

    /// Where the line being filled and the cycle its first data came are: what a hit
    /// during the fill looks at ([`Bsc::hit`]), for a translator that tests it itself.
    pub fn fill_line_ptr(&self) -> *const u32 {
        &self.line
    }
    pub fn fill_first_ptr(&self) -> *const u64 {
        &self.first
    }

    fn held(&mut self, side: Side, n: u64) {
        self.hold += n as u32;
        match side {
            Side::Instruction => self.perf.hold_ic += n,
            Side::Operand => self.perf.hold_oc += n,
        }
    }

    /// Start the RAM refresh timer `phase` cycles on (mod its period): the first refresh
    /// comes that much sooner. On the console the timer runs from power-on, so where it
    /// stands when a program starts is something no program sees; 0 is the model's.
    pub fn set_refresh_phase(&mut self, phase: u64) {
        self.refresh = REFRESH_EVERY - phase % REFRESH_EVERY;
    }

    /// Hold the pipeline until cycle `until`.
    fn hold_until(&mut self, side: Side, until: u64) {
        let t = self.at();
        if until > t {
            self.held(side, until - t);
        }
    }

    /// The first cycle from `t` on that the bus is free for an access to RAM (`ram`) or
    /// to a device, after any refresh due by then. A refresh leaves the rows closed. It
    /// waits for a RAM access in progress and then keeps RAM for a while; an access to a
    /// device goes on beside it (the console loses 4 to 8 cycles to some of them, which
    /// is not modelled).
    fn free(&mut self, t: u64, ram: bool) -> u64 {
        self.read_ahead(t);
        self.free_now(t, ram)
    }

    fn free_now(&mut self, t: u64, ram: bool) -> u64 {
        while self.refresh <= t.max(self.busy) {
            if ram {
                self.busy = self.refresh.max(self.busy) + REFRESH_TAKES;
            }
            self.rows = [None; 4];
            self.refresh += REFRESH_EVERY;
        }
        let t = t.max(self.busy);
        if self.dma.is_empty() {
            t
        } else {
            self.dma_wait(t)
        }
    }

    /// A DMA transfer has the bus in these windows (CPU cycles, in order), and after an
    /// access the CPU makes between two of them it is back `turn` cycles after that
    /// access is over (`hil/tests/ta_dma_time`, the `cont` cases), or (`None`) when its
    /// next window is due.
    pub fn dma_begin(&mut self, windows: impl IntoIterator<Item = (u64, u64)>, turn: Option<u64>) {
        self.dma.extend(windows);
        self.dma_turn = turn;
    }

    /// The first cycle from `t` an access may have the bus beside the DMA: not inside a
    /// window, and only one access between two windows. An access that goes in puts the
    /// windows after it back by what it overruns ([`Bsc::dma_shift`] counts it).
    #[cold]
    fn dma_wait(&mut self, mut t: u64) -> u64 {
        if std::mem::take(&mut self.dma_used) {
            if let Some(&(s, _)) = self.dma.front() {
                let d = self.dma_turn.map_or(0, |turn| (self.busy + turn).saturating_sub(s));
                if d > 0 {
                    for w in &mut self.dma {
                        w.0 += d;
                        w.1 += d;
                    }
                    self.dma_shift += d;
                }
                // The DMA has the bus back: wait for its next window to be over.
                t = t.max(self.dma[0].1);
            }
        }
        while let Some(&(s, e)) = self.dma.front() {
            if e <= t {
                self.dma.pop_front();
            } else if s < t {
                t = e;
            } else {
                self.dma_used = true;
                break;
            }
        }
        t
    }

    /// The same, on the bus clock: where an access to RAM starts.
    fn start(&mut self, t: u64) -> u64 {
        even(self.free(t, true))
    }

    /// Open the row `p` is in; whether it was another (or none).
    fn row(&mut self, p: u32) -> bool {
        let bank = (p >> 22 & 3) as usize;
        let row = p >> 11 & 0x7FF;
        let change = self.rows[bank] != Some(row);
        self.rows[bank] = Some(row);
        change
    }

    /// Start a read of physical `p` now, or at `not_before` if that is later; the cycle
    /// it starts and the cycle its data is back.
    fn read_at(&mut self, p: u32, n: usize, not_before: u64) -> (u64, u64) {
        let t = self.at().max(not_before);
        let (s, data) = match device(p, n) {
            Some(d) => {
                let s = self.free(t, false);
                let s = if n == 32 { s } else { s.next_multiple_of(d.edge) };
                (s, s + if n == 32 { d.line.map_or(d.read, |l| l.0) } else { d.read })
            }
            None => {
                let s = self.start(t);
                (s, s + READ + if self.row(p) { READ_ROW } else { 0 })
            }
        };
        self.busy = data;
        (s, data)
    }

    /// A read of the word at physical `p`: the pipeline waits for it.
    pub fn read(&mut self, side: Side, p: u32, n: usize) {
        if self.locked {
            return;
        }
        self.read_from(side, p, n, 0);
    }

    /// The read just started was held `extra` cycles longer by its device: its data, and
    /// the bus, come that much later.
    pub fn read_held(&mut self, side: Side, extra: u64) {
        if self.locked {
            return;
        }
        self.busy += extra;
        let b = self.busy;
        self.hold_until(side, b);
    }

    /// The cycle an access the current instruction makes would reach the bus: what a
    /// device asked by [`crate::sh4::cache::PhysMem::bus_ready`] is told.
    pub fn access_at(&self) -> u64 {
        self.at()
    }

    /// [`Bsc::read`], not starting before `not_before` (a device holding the access): the
    /// cycle it starts.
    pub fn read_from(&mut self, side: Side, p: u32, n: usize, not_before: u64) -> u64 {
        if self.locked {
            return self.at();
        }
        let (s, data) = self.read_at(p, n, not_before);
        self.hold_until(side, data);
        s
    }

    /// A write of a word to physical `p`. The pipeline goes on once the write is under
    /// way; the bus is busy for longer.
    pub fn write(&mut self, p: u32, n: usize) {
        self.write_from(p, n, 0);
    }

    /// [`Bsc::write`], not starting before `not_before` (a device holding the access): the
    /// cycle it starts.
    pub fn write_from(&mut self, p: u32, n: usize, not_before: u64) -> u64 {
        if self.locked {
            return self.at();
        }
        let t = self.at().max(not_before);
        match device(p, n) {
            Some(d) => {
                let s = self.free(t, false);
                self.busy = s + d.write_busy;
                self.hold_until(Side::Operand, s + d.write_hold);
                s
            }
            None => {
                let s = self.start(t);
                self.busy = s + WRITE + if self.row(p) { WRITE_ROW } else { 0 };
                self.hold_until(Side::Operand, s + WRITE_HOLD);
                s
            }
        }
    }

    /// A dirty line written back to physical `p` by OCBWB or OCBP (`hold` 0) or as
    /// MOVCA.L's victim (`hold` 2): the pipeline waits for the bus to take it and no
    /// longer.
    pub fn write_back(&mut self, p: u32, hold: u64) {
        self.write_back_from(p, hold, 0);
    }

    /// [`Bsc::write_back`], not starting before `not_before` (a device holding the line):
    /// the cycle it starts.
    pub fn write_back_from(&mut self, p: u32, hold: u64, not_before: u64) -> u64 {
        let t = self.at().max(not_before);
        if let Some((_, busy)) = device(p, 32).and_then(|d| d.line) {
            let s = self.free(t, false);
            self.busy = s + busy;
            self.hold_until(Side::Operand, s + hold);
            return s;
        }
        // The pipeline does not wait for the bus clock, only for the bus.
        let s = self.free(t, true);
        self.busy = even(s) + WRITE_LINE + if self.row(p) { WRITE_ROW } else { 0 };
        self.hold_until(Side::Operand, s + hold);
        s
    }

    /// The operand-cache line at physical `base` is filled for an access to its word
    /// `word` (0 to 7); `victim` is the dirty line it replaces, which goes back to
    /// memory behind it.
    pub fn fill(&mut self, why: Miss, base: u32, word: u32, victim: Option<u32>) {
        if self.locked {
            self.perf.oc_miss += 1;
            return;
        }
        // A store that misses waits, as any store does, for the fill before it.
        if why == Miss::Store {
            self.hold_until(Side::Operand, self.miss_gate);
        }
        let t = self.at();
        let (start, data) = self.read_at(base, 32, 0);
        (self.line, self.first, self.word) = (base, data, word);
        // The last pair is in six cycles after the first, usable three after that.
        (self.usable, self.settle) = (data, data + 9);
        let mut gate = data + if why == Miss::Store { GATE_STORE } else { GATE_LOAD };
        // The victim's write-back follows the last pair; its row is left open. Until it
        // has the victim out of the cache the new line cannot be touched again.
        if let Some(v) = victim {
            self.busy = data + 6 + WRITE_LINE;
            self.row(v);
            (self.usable, self.settle) = (data + 16, data + 16);
            gate = data + GATE_LOAD_VICTIM;
            if why == Miss::Store {
                // Behind a store's miss the line is there sooner, for a load and for a
                // store; only the next store to miss waits for the write-back's start.
                (self.usable, gate) = (data + USABLE_STORE_VICTIM, data + GATE_STORE_VICTIM);
            }
        }
        self.gate = gate;
        self.miss_gate = if why == Miss::Store && victim.is_some() { data + MISS_GATE_STORE_VICTIM } else { gate };
        self.index_gate = data + if why == Miss::Store { GATE_INDEX_STORE } else { GATE_INDEX_LOAD };
        self.settle = self.settle.max(self.miss_gate);
        // A load waits for its data; the victim's write-back is the bus's time, not the
        // pipeline's. A store goes on at once: what it costs is what later stores wait
        // (`hil/tests/miss_tails`).
        let until = match (why, victim.is_some()) {
            (Miss::Load, _) => data,
            (Miss::Store, false) => t + STORE_MISS,
            (Miss::Store, true) => t + STORE_MISS_VICTIM,
            (Miss::Pref, _) => start + WRITE_HOLD,
        };
        self.hold_until(Side::Operand, until);
        self.perf.oc_miss += 1;
        self.perf.oc_fill += self.at().min(data + 6) - t.min(data + 6);
    }

    /// An access to word `word` of the operand-cache line at `base`, which is in the
    /// cache: it waits if the line is still filling and that word is not in yet. Any
    /// access the cycle after a fill's first pair waits one cycle.
    pub fn hit(&mut self, base: u32, word: u32, store: bool) {
        let t = self.at();
        if self.settle <= t {
            return;
        }
        if store {
            // A store waits for the whole fill, whatever line it is for, and for no word
            // of it beyond that.
            self.hold_until(Side::Operand, self.gate);
            return;
        }
        if self.line == base {
            // Pairs come in order from the one that missed, wrapping within the line:
            // the first is usable two cycles after it came, the others three.
            let k = (((word >> 1) + 4 - (self.word >> 1)) & 3) as u64;
            let there = self.first + 2 * k + if k == 0 { 2 } else { 3 };
            self.hold_until(Side::Operand, there.max(self.usable));
        } else if t == self.first + 1 {
            self.held(Side::Operand, 1);
        }
    }

    /// A cache instruction (OCBI, OCBP, OCBWB) on the line at `base`, or `None` if the
    /// line is not in the cache: it waits for a fill of that line to finish, and for the
    /// cache to be free of the last one ([`Bsc::cache_op_busy`]), then holds the
    /// pipeline `own` cycles.
    pub fn cache_op(&mut self, base: Option<u32>, own: u64) {
        self.hold_until(Side::Operand, self.op_busy);
        if let Some(b) = base {
            if self.line == b {
                // One that reaches the cache just as the last pair of words goes in
                // loses two cycles more (`c_ld_add8_ocbi` against its neighbours).
                if self.at() == self.first + 7 {
                    self.held(Side::Operand, 2);
                }
                self.hold_until(Side::Operand, self.first + 8);
            }
        }
        self.held(Side::Operand, own);
    }

    /// After an OCBP or OCBWB of a line that is there and clean: the pipeline goes on, but
    /// the next cache instruction finds the cache busy for a cycle. Back to back they take
    /// two cycles each, alone or paired with a NOP (`timing_suite` `s_ocbwb`, `sn_ocbwb`,
    /// `ns_ocbwb`); one a turn of `ocbwb; add; dt; bf` costs nothing more (4.2 cycles a turn,
    /// `hil/tests/mmu_timing` "M off hit").
    pub fn cache_op_busy(&mut self) {
        self.op_busy = self.at() + 2;
    }

    /// The instruction cache line at physical `base` is filled. The fetch began ahead
    /// of the instruction's issue, so the pipeline loses less than the fill takes: the
    /// timing model works that out from when the data was in. The rest of the line
    /// goes into the cache over [`FILL_REST`] cycles more, and the cache answers for no
    /// other line until it is in: a fetch that came for one meanwhile starts over the cycle
    /// after, which puts its own fill four cycles behind this one's end (the `j_*`
    /// probes: lines that evict each other fill 34 cycles apart across rows, 24 within
    /// one, and a jump late enough to find the fill just over gets its own two sooner).
    ///
    /// `wanted` is false for a line the fetch only ran on into behind a taken branch:
    /// nothing waits for its data, only for the cache.
    pub fn fetch_fill(&mut self, base: u32, wanted: bool) {
        let refill = std::mem::take(&mut self.refill);
        if refill != 0 {
            self.hold -= refill as u32;
            self.perf.hold_ic -= refill;
            self.fetch.0 += refill;
        }
        let mut began = self.fetch.0;
        if began < self.ifill_end + 2 {
            began = self.ifill_end + 3;
        }
        let s = self.start(began);
        let data = s + READ + if self.row(base) { READ_ROW } else { 0 };
        // The bus is free once the first data is in, as after an operand-cache fill
        // (`m_ld_walk`: fills 16 cycles apart); it is the cache that is not.
        self.busy = data;
        self.ifill_end = data + FILL_REST;
        self.fetched = Some(data);
        if wanted {
            self.perf.hold_ic += data - self.fetch.0;
        }
        self.perf.ic_miss += 1;
        self.perf.ic_fill += data - s;
    }

    /// An instruction fetched from physical `p` with no cache (code in P2, or with the
    /// instruction cache off). Every 32-bit word of code is a read, 16 cycles after the
    /// one before, and the word after the one in use is read ahead (`u_*` scenarios: 8.06
    /// cycles an instruction whatever it is, a divide's twelve included). A taken branch
    /// throws away what was read ahead and reads its target, even when that is the
    /// very word thrown away; if it was decided before the read ahead began, the
    /// target is read in its place (32.26 a `BRA` at either alignment).
    pub fn fetch_uncached(&mut self, p: u32) {
        let w = p & !3;
        let target = std::mem::take(&mut self.fetch_target);
        if w == self.fetch_word && !target {
            self.fetch_second = p & 2 != 0;
            return;
        }
        let (began, due) = self.fetch;
        let running = self.fetch_word != u32::MAX;
        let data = if running && !target && w == self.fetch_word.wrapping_add(4) {
            match self.ahead[0].take() {
                Some(data) => {
                    self.ahead[0] = self.ahead[1].take();
                    data
                }
                None => self.fetch_read(w, (self.fetch_data + 2).max(self.fetch_due + 1)),
            }
        } else {
            let mut from = began;
            if running {
                // What was read ahead, or was being read by then, is thrown away.
                while let Some((i, next)) = self.ahead_next() {
                    if next > began {
                        break;
                    }
                    self.ahead[i] = Some(self.fetch_read(self.fetch_word.wrapping_add(4 * (i as u32 + 1)), next));
                }
                if let Some(data) = self.ahead[1].or(self.ahead[0]) {
                    from = from.max(data + 2);
                }
                self.ahead = [None; 2];
            }
            self.fetch_read(w, from)
        };
        self.perf.hold_ic += (data + 1).saturating_sub(due);
        (self.fetch_word, self.fetch_data, self.fetch_due) = (w, data, due.max(data + 1));
        self.fetch_second = p & 2 != 0;
        self.fetched = Some(data);
    }

    /// The next word to read ahead and the first cycle its read can start, if there is
    /// room for it. The word after the one in use is read two cycles after that one
    /// came, and not before its own first instruction issued; the word after that,
    /// once the last instruction of the one in use has issued (`u_ld_st_stack`: the
    /// read fits between a load and the store waiting for its data).
    fn ahead_next(&self) -> Option<(usize, u64)> {
        match self.ahead {
            [None, _] => Some((0, (self.fetch_data + 2).max(self.fetch_due + 1))),
            [Some(data), None] if self.fetch_second => Some((1, (data + 2).max(self.now))),
            _ => None,
        }
    }

    /// One word of code read from `from` on; the cycle its data is in.
    fn fetch_read(&mut self, p: u32, from: u64) -> u64 {
        let data = match device(p, 4) {
            Some(d) => self.free_now(from, false) + d.read,
            None => even(self.free_now(from, true)) + READ + if self.row(p) { READ_ROW } else { 0 },
        };
        self.busy = data;
        data
    }

    /// Before an operand access takes the bus at `t`: the reads ahead of uncached code
    /// that go first. One that has been waiting since an earlier instruction does;
    /// one that the instruction making the access set off itself, by issuing, only if
    /// the bus was free for it before the access got there.
    fn read_ahead(&mut self, t: u64) {
        if self.fetch_word == u32::MAX {
            return;
        }
        while let Some((i, next)) = self.ahead_next() {
            let first = if i == 0 { next <= t } else { even(next.max(self.busy)) < t };
            if !first {
                break;
            }
            self.ahead[i] = Some(self.fetch_read(self.fetch_word.wrapping_add(4 * (i as u32 + 1)), next));
        }
    }

    /// Whether the code in hand is fetched with no cache.
    pub fn uncached(&self) -> bool {
        self.fetch_word != u32::MAX
    }

    /// Code is being fetched through the instruction cache: nothing is read ahead.
    #[inline(always)]
    pub fn fetch_cached(&mut self) {
        self.fetch_word = u32::MAX;
        self.ahead = [None; 2];
    }

    /// TAS.B: a locked read and write on the bus, whether or not the byte is cached.
    pub fn tas(&mut self, p: u32) {
        let t = self.at();
        let s = self.start(t);
        let row = if device(p, 32).is_none() && self.row(p) { READ_ROW } else { 0 };
        self.busy = s + 30 + row;
        self.hold_until(Side::Operand, s + 24 + row);
        self.locked = true;
    }

    /// A store to store queue `q`: it waits for a flush of that queue to be over (the
    /// other queue's does not hold it: `m_sq_st_same` against `m_sq_st_other`).
    pub fn sq_store(&mut self, q: usize) {
        self.hold_until(Side::Operand, self.sq_done[q] + 2);
    }

    /// Store queue `q` flushed to physical `p`: like any write the burst holds the
    /// pipeline only until it is under way (24 ADDs behind a flush cost 2 cycles more
    /// than alone), and the bus for twelve cycles.
    pub fn sq_flush(&mut self, q: usize, p: u32) {
        self.sq_flush_from(q, p, 0);
    }

    /// [`Bsc::sq_flush`], not starting before `not_before` (a device holding the burst):
    /// the cycle it starts.
    pub fn sq_flush_from(&mut self, q: usize, p: u32, not_before: u64) -> u64 {
        let t = self.at().max(not_before);
        let s = self.start(t);
        let row = if device(p, 32).is_none() && self.row(p) { WRITE_ROW } else { 0 };
        self.busy = s + WRITE_LINE + row;
        self.sq_done[q] = self.busy;
        // The pipeline does not wait for the bus clock, only for the bus.
        self.hold_until(Side::Operand, if s > t + 1 { s } else { t } + WRITE_HOLD);
        s
    }

    /// An access to an on-chip register in P4: `bytes` wide, a write or a read. What it
    /// costs goes by the module (the `q_ld_*` and `q_st_*` scenarios):
    /// - the CPU's own (cache and MMU control, the break controller, the performance
    ///   counters): two cycles, either way;
    /// - the bus controller's and the DMA controller's, on the bus clock: a read starts
    ///   on an even cycle and holds the pipeline for seven;
    /// - the rest (clock, RTC, interrupt controller, timers, serial ports) on the
    ///   peripheral clock, a quarter of the CPU's. A read starts on a peripheral clock
    ///   edge and takes three of its cycles (four for 32 bits). A write is put down in
    ///   two CPU cycles and goes out behind the pipeline, from an edge, for two
    ///   peripheral cycles (three for 32 bits); the next write waits until it has
    ///   started, and any other access to a bus until it is over.
    ///
    /// Returns the cycle a peripheral's register is read or written in.
    pub fn onchip(&mut self, a: u32, bytes: usize, write: bool) -> u64 {
        // A register whose address has the place in the cache of a line that is filling
        // waits for the fill as a store does.
        let wait = self.index_wait(a);
        self.held(Side::Operand, wait);
        // The cycle the instruction issued in, or the one it was held to.
        let t = self.at() - 2;
        let long = bytes == 4;
        match a >> 16 & 0xFF {
            0x80..=0xBF => {
                let s = even(self.free(t + 1, false));
                if write {
                    self.busy = s + 4;
                    self.hold_until(Side::Operand, s + 3);
                } else {
                    self.busy = s + 6;
                    self.hold_until(Side::Operand, s + 8);
                }
                s
            }
            0xC0..=0xEF if write => {
                // Into the write buffer, once the write before it has left it.
                // Three cycles after the buffer is free the pipeline goes on; the write
                // leaves on the first peripheral clock edge from its memory-access stage.
                let d = t.max(self.posted);
                let s = ((d + 2).max(self.busy) + 3) & !3;
                self.hold_until(Side::Operand, d + 4);
                self.posted = s;
                self.busy = s + if long { 12 } else { 8 };
                // The register changes two peripheral cycles after the write's own.
                self.busy + 8
            }
            0xC0..=0xEF => {
                let s = (self.free(t, false) + 3) & !3;
                let n = if long { 16 } else { 12 };
                self.busy = s + n;
                self.hold_until(Side::Operand, s + n + 2);
                s + n - PERIPHERAL_SAMPLE
            }
            // A write to PTEH takes a cycle more than the other MMU registers
            // (`itlb_timing` `st pteh`).
            _ if write && a == super::mmu::PTEH => {
                self.held(Side::Operand, 3);
                t + 3
            }
            _ => {
                self.held(Side::Operand, 2);
                t + 2
            }
        }
    }

    /// A load from or store to a TLB array or a cache array (P4 `0xF000_0000` to
    /// `0xF7FF_FFFF`). On the console such an access is fast or slow by how it issues
    /// ([`Pipeline`](super::timing::Pipeline) says which: `Bsc::array_class`):
    /// - fast: the pipeline goes on [`ARRAY_FAST`] cycles after it started, and that is
    ///   all;
    /// - slow: the same, then the pipeline is held again from [`ARRAY_DEFER`] cycles
    ///   after it started for [`ARRAY_SLOW`] cycles, to an even cycle (`array_deferred`),
    ///   and until [`ARRAY_WINDOW`] cycles after it started (an even cycle: its window)
    ///   - the target of a branch taken [`ARRAY_BRANCH`] cycles or more after it issues
    ///     no sooner (`array_branch`, `array_target`), with the hold not yet made taken
    ///     in; an array access that is such a target starts its own window there (28
    ///     cycles a turn in loops, `hil/tests/itlb_timing`, `mmu_detail` `loop`);
    ///   - another array access is absorbed: it holds the pipeline [`ARRAY_ABSORBED`]
    ///     cycles and has no window of its own (`mmu_detail` `pair`; 14 cycles a turn in
    ///     loops whose branch is taken early), unless it comes in the window's last
    ///     [`ARRAY_LAST`] cycles: then it waits for the end and is classed anew.
    ///   Loads from RAM and reads of the CPU's registers do not wait (`mmu_detail`
    ///   `then ram`, `then mmucr`).
    ///
    /// From `hil/tests/fetch_queue`, `fetch_map`, `fetch_phase`, `array_align`,
    /// `mmu_detail` and `itlb_timing`, a repeat at a time (the console's second and third
    /// repeats of a line differ with the bus clock's phase). Not modelled: a second
    /// access 18 to 28 instructions on costs up to 4 cycles more or less on the console.
    pub fn array(&mut self) {
        let t = self.at() - 2;
        let open = t < self.array_end;
        if open && (t >= self.array_at || self.array_hold > 0) && t + ARRAY_LAST < self.array_end {
            self.hold_until(Side::Operand, t + ARRAY_ABSORBED);
            return;
        }
        // In the window's last cycles it starts at the window's end.
        let s = if open && t >= self.array_at { self.array_end } else { t };
        self.hold_until(Side::Operand, s + ARRAY_FAST);
        (self.array_pending, self.array_new) = (Some(s), true);
    }

    /// Whether the instruction just run made an array access whose class is to be said.
    pub fn array_made(&mut self) -> bool {
        std::mem::take(&mut self.array_new)
    }

    /// The class of the array access not yet classed.
    pub fn array_class(&mut self, slow: bool) {
        if let Some(s) = self.array_pending.take() {
            if slow {
                (self.array_at, self.array_end, self.array_hold) = (s + ARRAY_DEFER, even(s + ARRAY_WINDOW), ARRAY_SLOW);
            }
        }
    }

    /// The hold a slow array access makes on the instruction issuing at `now`.
    pub fn array_deferred(&mut self, now: u64) -> u64 {
        if self.array_hold > 0 && now >= self.array_at {
            even(now + std::mem::take(&mut self.array_hold)) - now
        } else {
            0
        }
    }

    /// Whether the target of a branch issuing at `now` waits for a slow access's window.
    pub fn array_branch(&self, now: u64) -> bool {
        now + (ARRAY_DEFER - ARRAY_BRANCH) >= self.array_at && now < self.array_end
    }

    /// An instruction issues at `now`, the target of a branch that waits for the window
    /// if `waits`: how long it is held.
    pub fn array_target(&mut self, now: u64, waits: bool) -> u64 {
        let w = if waits { self.array_end.saturating_sub(now) } else { 0 };
        if w > 0 {
            self.array_hold = 0;
        }
        w
    }

    /// Whether an array access is still to be classed or a slow one's window is open:
    /// the pipeline's own model is needed until then.
    pub fn array_busy(&self, now: u64) -> bool {
        self.array_pending.is_some() || self.array_hold > 0 || now < self.array_end
    }

    /// A data access the UTLB refused: the exception comes [`TLB_REFUSED`] cycles later.
    pub fn tlb_refused(&mut self) {
        self.held(Side::Operand, TLB_REFUSED);
    }

    /// A fetch the ITLB refused: the exception comes [`FETCH_REFUSED`] cycles later.
    pub fn fetch_refused(&mut self) {
        self.held(Side::Instruction, FETCH_REFUSED);
    }

    /// An ITLB miss the UTLB answered: the fetch waits for the entry to be copied. When
    /// the fetch then misses the instruction cache, the fill starts that much later
    /// ([`Bsc::fetch_fill`]) in place of the hold: the two add (`itlb_timing` `lap4 ..
    /// both`, one miss of each to a jump).
    pub fn itlb_refill(&mut self) {
        self.refill = ITLB_REFILL;
        self.held(Side::Instruction, ITLB_REFILL);
    }

    /// A store that is not a hit in the operand cache: it waits for a fill to be complete
    /// as one that hits does.
    pub fn store_wait(&mut self) {
        self.hold_until(Side::Operand, self.gate);
    }

    /// How long an access to the on-chip register at `a` waits for a fill: its address
    /// has the place in the cache of the line that is filling (measured with the
    /// performance counter and CCR against line 0, `hil/tests/miss_tails`).
    pub fn index_wait(&self, a: u32) -> u64 {
        if (a ^ self.line) & 0x3FE0 == 0 { self.index_gate.saturating_sub(self.at()) } else { 0 }
    }

    /// Cycles an instruction takes that the cache answers, but not at once.
    pub fn internal(&mut self, n: u64) {
        self.held(Side::Operand, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PVR-DMA's registers read as G1's control registers do, and take writes as the PVR's
    /// (hil/tests/pvr_dma `R`); the system block's others stay as they were.
    #[test]
    fn pvr_dma_registers_cost_what_the_console_measured() {
        let at = |p| device(p, 4).map(|d| (d.read, d.write_busy)).unwrap();
        assert_eq!(at(0x005F_7C18), (57, 24));
        assert_eq!(at(0x005F_7CF8), (57, 24));
        assert_eq!(at(0x005F_7418), (57, 12));
        assert_eq!((at(0x005F_6900), at(0x005F_7D00)), ((17, 12), (17, 12)));
    }
}
