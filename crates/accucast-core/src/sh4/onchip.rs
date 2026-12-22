//! The SH-4's on-chip peripheral registers in P4 (`0xFF00_0000` up) that the
//! cache model does not own: the exception registers, the interrupt
//! controller's priority registers, and plain storage for the rest.
//!
//! [`OnChip`] wraps the physical memory behind [`super::cache::CacheBus`]:
//! P4 addresses arrive here with their full 32-bit address, everything else
//! goes on to the wrapped memory.
//!
//! - `TEA`, `TRA`, `EXPEVT`, `INTEVT` live in [`super::Cpu`]; the machine loop
//!   copies them into [`OnChip::cpu_regs`] before each step and back after one
//!   that wrote them ([`OnChip::take_cpu_writes`]).
//! - `IPRA`-`IPRC` are [`super::intc::Intc::ipr`].
//! - The timer unit is [`super::tmu::Tmu`]; its underflows raise the
//!   interrupt controller's TUNI0-2 sources.
//! - The performance counters (`PMCR1/2` at `0xFF00_0084/88`, `PMCTR1/2` at
//!   `0xFF10_0004-0xFF10_0013`) count only in elapsed-time mode (`0x23`, the
//!   one KOS uses for its nanosecond clock): one count per CPU cycle with
//!   `PMCLK` = 0, 12 with `PMCLK` = 1 (the manual's `T = C x B / 24` with a bus
//!   cycle of two CPU cycles; not checked). Other events do not count.
//! - The DMA controller is [`super::dmac::Dmac`]; this moves its data through the
//!   wrapped memory and runs Holly's CH2-DMA requests ([`PhysMem::take_dreq`]).
//! - Port A (`PCTRA` `0xFF80_002C`, `PDTRA` `0xFF80_0030`): `PDTRA` reads the pins as the
//!   Dreamcast board wires them ([`port_a_pins`]); the boot ROM tests pins 0 and 1 and
//!   halts if they do not answer as the console's do.
//! - The refresh timer (`RTCSR`, `RTCNT`, `RTCOR`, `RFCR`) is [`super::refresh::Refresh`];
//!   `FRQCR` holds its power-on value, `0E0A`, as on the console (which reads it as 0
//!   32 bits wide), and `PVR` the SH7091's version, `040205C1`.
//! - Every other register is a stored word with no behaviour (serial port,
//!   bus state controller, clock and power registers are not modelled yet). [`OnChip::touched`] counts the accesses to each, which
//!   shows what a program expects to work.
//!
//! Time is the CPU cycle count the machine loop gives [`OnChip::set_now`].

use super::cache::PhysMem;
use super::dmac::{self, Ch2Request, Dmac};
use super::intc::Intc;
use super::tmu::{self, Tmu};
use super::refresh::{self, Refresh};
use std::collections::{BTreeMap, HashMap};

pub const TEA: u32 = 0xFF00_000C;
pub const TRA: u32 = 0xFF00_0020;
pub const EXPEVT: u32 = 0xFF00_0024;
pub const INTEVT: u32 = 0xFF00_0028;
pub const ICR: u32 = 0xFFD0_0000;
pub const IPRA: u32 = 0xFFD0_0004;
pub const IPRB: u32 = 0xFFD0_0008;
pub const IPRC: u32 = 0xFFD0_000C;
pub const PMCR1: u32 = 0xFF00_0084;
pub const PMCR2: u32 = 0xFF00_0088;
pub const PMCTR1H: u32 = 0xFF10_0004;
pub const PMCTR2L: u32 = 0xFF10_0010;
/// The clock frequency control register.
pub const FRQCR: u32 = 0xFFC0_0000;
/// The processor version register, and what the console's SH7091 holds there
/// (`hil/tests/cpu_id`). The boot ROM tests its bit 7: with it clear it takes the chip for
/// another and rewrites `FRQCR` and the watchdog.
pub const PVR: u32 = 0xFF00_0030;
pub const PVR_SH7091: u32 = 0x0402_05C1;
pub const PCTRA: u32 = 0xFF80_002C;
pub const PDTRA: u32 = 0xFF80_0030;

/// The video cable, as the console reads it on port A pins 8 and 9.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cable {
    /// The cable on the console the captures ran on (`hil/tests/port_read`).
    #[default]
    Vga = 0,
    Rgb = 2,
    Composite = 3,
}

/// What `PDTRA` reads: port A's pins, given the port's setting (`PCTRA`: per pin `n`, bit
/// `2n` set makes it an output, bit `2n + 1` set turns its pull-up off), the data written
/// (`PDTRA`), and the cable. Measured on the console (`hil/tests/port_read`):
/// - an output pin reads what was written to it;
/// - pins 0 and 1 are wired together, with a pull-up on the board: undriven, both read 1;
///   with one an output, both read what it drives (with both outputs, each its own);
/// - pins 8 and 9 read the cable type;
/// - pins 5-7 as inputs with their pull-ups read 1, pins 10-15 read 0 (now and then one
///   of 10, 11, 13 or 14 read 1 there). Pins 2-4 are outputs under dcload and were not
///   read as inputs: taken to follow their pull-ups.
pub fn port_a_pins(pctra: u32, pdtra: u16, cable: Cable) -> u16 {
    let out = |n: u32| pctra >> (2 * n) & 1 != 0;
    let latch = |n: u32| pdtra >> n & 1;
    let mut v = 0u16;
    for n in 0..16 {
        let bit = if out(n) {
            latch(n)
        } else {
            match n {
                0 | 1 => {
                    let other = 1 - n;
                    if out(other) { latch(other) } else { 1 }
                }
                8 | 9 => (cable as u16) >> (n - 8) & 1,
                10..=15 => 0,
                _ => (pctra >> (2 * n + 1) & 1 == 0) as u16,
            }
        };
        v |= bit << n;
    }
    v
}

/// CPU cycles from a timer's underflow to the CPU seeing its interrupt request
/// (measured by the timing suite's interrupt probe: `docs/sh4-timing.md`,
/// "Interrupts").
pub const TMU_IRQ_DELAY: u64 = 2;

// How long DMA transfers take, in CPU cycles (`hil/tests/ta_dma_time`).
/// CH2-DMA: from the `SB_C2DST` write to the first line, a line, the lines in a group
/// and the bus's time between groups, and from the last line to the end.
const CH2_START: u64 = 19;
const CH2_LINE: u64 = 8;
const CH2_GROUP: usize = 8;
const CH2_GAP: u64 = 28;
const CH2_END: u64 = 13;
/// After a CPU access between two groups, the cycles until the next group may start: an
/// uncached RAM read puts CH2 back about 9 cycles, a Holly register read (17) not at all.
const CH2_TURN: u64 = 11;
/// An auto-request transfer: from the `CHCR` write to the first unit, a 32-byte unit
/// from RAM to RAM, a smaller unit (not measured), and from the last unit to `TE`.
const DMAC_START: u64 = 4;
const DMAC_UNIT_LINE: u64 = 46;
const DMAC_UNIT: u64 = 24;
const DMAC_END: u64 = 4;
const DMAC_TURN: u64 = 0;
/// The RAM refresh takes the bus from a transfer this often, for this long (as
/// [`super::bsc`]'s; counted from the transfer's start, the phase not known here).
const REFRESH_EVERY: u64 = 0x5E * 16 * 2;
const REFRESH_TAKES: u64 = 16;

/// The two performance counters.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
pub struct Pmu {
    pub pmcr: [u16; 2],
    /// The count at cycle `since[i]`.
    acc: [u64; 2],
    since: [u64; 2],
}

impl Pmu {
    const RUN: u16 = 0xC000;
    const CLR: u16 = 0x2000;
    const PMCLK: u16 = 0x0100;
    const ELAPSED_TIME: u16 = 0x23;

    fn rate(&self, i: usize) -> u64 {
        let c = self.pmcr[i];
        if c & Self::RUN != Self::RUN || c & 0x3F != Self::ELAPSED_TIME {
            0
        } else if c & Self::PMCLK != 0 {
            12
        } else {
            1
        }
    }

    /// The 48-bit count of counter `i` at CPU cycle `now`.
    pub fn count(&self, i: usize, now: u64) -> u64 {
        (self.acc[i] + now.saturating_sub(self.since[i]) * self.rate(i)) & ((1 << 48) - 1)
    }

    fn write_pmcr(&mut self, i: usize, v: u16, now: u64) {
        self.acc[i] = self.count(i, now);
        self.since[i] = now;
        if v & Self::CLR != 0 {
            self.acc[i] = 0;
        }
        self.pmcr[i] = v & !Self::CLR;
    }
}

/// The CPU's exception registers as the bus sees them.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuRegs {
    pub tea: u32,
    pub tra: u32,
    pub expevt: u32,
    pub intevt: u32,
}

/// Reads and writes of one register.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    pub reads: u64,
    pub writes: u64,
    pub last_write: u32,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct OnChip<M: PhysMem> {
    pub mem: M,
    pub intc: Intc,
    pub cpu_regs: CpuRegs,
    cpu_written: bool,
    pub tmu: Tmu,
    pub wdt: super::wdt::Wdt,
    pub pmu: Pmu,
    /// The bus state controller's refresh timer ([`super::refresh`]).
    pub refresh: Refresh,
    pub dmac: Dmac,
    /// The serial port with FIFOs ([`super::scif`]).
    pub scif: super::scif::Scif,
    /// A CH2-DMA request waiting for channel 2 to be enabled.
    ch2_pending: Option<Ch2Request>,
    /// The CH2-DMA under way: the cycle it ends, the request and the bytes it moved.
    ch2_run: Option<(u64, Ch2Request, u32)>,
    /// The auto-request transfer under way on each channel: the cycle it ends.
    auto_run: [Option<u64>; 4],
    /// The bus windows of a transfer just begun and the bus's turn time, for the bus
    /// model to take ([`PhysMem::take_dma`]).
    dma_new: Option<(Vec<(u64, u64)>, Option<u64>)>,
    /// The current CPU cycle.
    now: u64,
    /// Writes to the P4 registers ([`PhysMem::io_writes`]).
    p4_writes: u64,
    /// The cycle at which a timer will next raise an interrupt.
    deadline: u64,
    /// Every other register, by word address.
    #[serde(with = "crate::state::sorted_map")]
    regs: HashMap<u32, u32>,
    /// Accesses to registers without behaviour, by word address.
    pub touched: BTreeMap<u32, Touch>,
    /// The video cable plugged in ([`port_a_pins`]).
    pub cable: Cable,
}

impl<M: PhysMem> OnChip<M> {
    pub fn new(mem: M) -> Self {
        Self {
            mem,
            intc: Intc::new(),
            cpu_regs: CpuRegs::default(),
            cpu_written: false,
            tmu: Tmu::new(),
            wdt: super::wdt::Wdt::default(),
            pmu: Pmu::default(),
            refresh: Refresh::default(),
            dmac: Dmac::new(),
            scif: super::scif::Scif::new(),
            ch2_pending: None,
            ch2_run: None,
            auto_run: [None; 4],
            dma_new: None,
            now: 0,
            p4_writes: 0,
            deadline: u64::MAX,
            // FRQCR's power-on value in the Dreamcast's clock mode (the boot ROM leaves it).
            regs: HashMap::from([(FRQCR, 0x0E0A)]),
            touched: BTreeMap::new(),
            cable: Cable::default(),
        }
    }

    /// Advance the clock to CPU cycle `now`; brings the devices up to date
    /// when one of them has something to raise.
    #[inline(always)]
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
        if now >= self.deadline {
            self.update_devices();
        }
        self.mem.advance(now);
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// The CPU cycle at which a device will next raise an interrupt, if any
    /// will: where a sleeping CPU can skip to.
    pub fn next_event(&self) -> Option<u64> {
        let own = (self.deadline != u64::MAX).then_some(self.deadline);
        match (own, self.mem.next_event()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn update_devices(&mut self) {
        self.tmu.sync(self.now);
        self.deadline = self.tmu.next_underflow().map_or(u64::MAX, |t| t + TMU_IRQ_DELAY);
        self.wdt.sync(self.now);
        if self.wdt.irq(self.now) {
            self.intc.raise(super::wdt::ITI);
        } else {
            self.intc.clear(super::wdt::ITI);
        }
        if let Some(t) = self.wdt.next_event(self.now) {
            self.deadline = self.deadline.min(t);
        }
        self.dmac_end();
        for (i, &code) in tmu::TUNI.iter().enumerate() {
            // The request reaches the CPU some cycles after the underflow.
            match self.tmu.irq_since(i) {
                Some(t) if t + TMU_IRQ_DELAY <= self.now => self.intc.raise(code),
                Some(t) => {
                    self.intc.clear(code);
                    self.deadline = self.deadline.min(t + TMU_IRQ_DELAY);
                }
                None => self.intc.clear(code),
            }
        }
    }

    /// Run whatever the DMAC can run now: auto-request channels, and a CH2-DMA request
    /// from Holly once channel 2 is ready for it. The data moves now; the transfer has
    /// the bus in windows the bus model is given ([`PhysMem::take_dma`]) and ends, with
    /// `TE` and Holly's end, when its time is up ([`OnChip::dmac_end`]).
    fn dmac_run(&mut self) {
        for ch in 0..4 {
            if self.dmac.auto_ready(ch) {
                let burst = self.dmac.chcr[ch] & 1 << 7 != 0;
                if let Some(units) = self.dmac.run_auto(ch) {
                    let mut t = self.now + DMAC_START;
                    let mut refresh = t + REFRESH_EVERY;
                    let mut windows = Vec::with_capacity(if burst { 1 } else { units.len() });
                    for u in &units {
                        self.move_unit(u.src, u.dst, u.size);
                        if t >= refresh {
                            t += REFRESH_TAKES;
                            refresh += REFRESH_EVERY;
                        }
                        let e = t + if u.size == 32 { DMAC_UNIT_LINE } else { DMAC_UNIT };
                        if burst && !windows.is_empty() {
                            windows.last_mut().map(|w: &mut (u64, u64)| w.1 = e);
                        } else {
                            windows.push((t, e));
                        }
                        t = e;
                    }
                    self.auto_run[ch] = Some(t + DMAC_END);
                    self.give_bus(windows, Some(DMAC_TURN));
                } else {
                    self.dmac.end(ch);
                }
            }
        }
        if let Some(req) = self.ch2_pending {
            if self.dmac.ch2_ready() {
                self.ch2_pending = None;
                let (src, n) = self.dmac.run_ch2(req.len);
                let dst = req.dest & 0x1FFF_FFFF;
                // From RAM a line at a time (to the TA's polygon FIFO, the usual case, the
                // TA takes the words a line completes as it does a store queue's burst):
                // lines in groups, each line when the destination can take it.
                let ram = |a: u32, n: u32| a >= 0x0C00_0000 && a.checked_add(n).is_some_and(|e| e <= 0x1000_0000);
                const LINE: u32 = super::cache::LINE as u32;
                let lines = if (src | dst) % LINE == 0 && n > 0 && ram(src, n) { n / LINE * LINE } else { 0 };
                self.mem.ch2_lines(Some((self.now, n)));
                let mut t = self.now + CH2_START;
                let mut windows = Vec::new();
                let mut w0 = t;
                let mut stalled = false;
                for (i, off) in (0..lines).step_by(LINE as usize).enumerate() {
                    if i > 0 && i % CH2_GROUP == 0 {
                        windows.push((w0, t));
                        t += CH2_GAP;
                        w0 = t;
                    }
                    let s = self.mem.bus_ready(dst + off, LINE as usize, true, t);
                    if s > t {
                        stalled = true;
                        // The destination holds the line: the bus is the CPU's meanwhile.
                        if t > w0 {
                            windows.push((w0, t));
                        }
                        w0 = s;
                    }
                    self.mem.bus_start(s);
                    let d = self.mem.read_line(src + off);
                    self.mem.write_line(dst + off, &d);
                    t = s + CH2_LINE;
                }
                if t > w0 {
                    windows.push((w0, t));
                }
                let held = stalled;
                for off in (lines..n).step_by(4) {
                    let v = self.mem.read32(src + off);
                    self.mem.write32(dst + off, v);
                }
                self.mem.ch2_lines(None);
                self.ch2_run = Some((t + CH2_END, req, n));
                // Into a destination that held it (the TA's FIFO), the transfer goes at the
                // destination's pace, which the CPU's accesses do not change.
                self.give_bus(windows, (!held).then_some(CH2_TURN));
            }
        }
        self.dmac_irqs();
    }

    fn dmac_irqs(&mut self) {
        for (code, on) in self.dmac.irqs() {
            if on {
                self.intc.raise(code);
            } else {
                self.intc.clear(code);
            }
        }
    }

    fn give_bus(&mut self, windows: Vec<(u64, u64)>, turn: Option<u64>) {
        match &mut self.dma_new {
            Some((w, _)) => w.extend(windows),
            None => self.dma_new = Some((windows, turn)),
        }
        self.dma_deadline();
    }

    fn dma_deadline(&mut self) {
        let ends = self.ch2_run.map(|r| r.0).into_iter().chain(self.auto_run.iter().flatten().copied());
        if let Some(t) = ends.min() {
            self.deadline = self.deadline.min(t);
        }
    }

    /// End the transfers whose time is up.
    fn dmac_end(&mut self) {
        let mut ended = false;
        for ch in 0..4 {
            if self.auto_run[ch].is_some_and(|t| t <= self.now) {
                self.auto_run[ch] = None;
                self.dmac.end(ch);
                ended = true;
            }
        }
        if let Some((t, req, n)) = self.ch2_run {
            if t <= self.now {
                self.ch2_run = None;
                self.dmac.end(2);
                self.mem.dreq_done(req, n);
                ended = true;
            }
        }
        if ended {
            self.dmac_irqs();
            // A request may have waited for the channel.
            self.dmac_run();
        }
        self.dma_deadline();
    }

    fn move_unit(&mut self, src: u32, dst: u32, size: u32) {
        match size {
            1 => {
                let v = self.mem.read8(src);
                self.mem.write8(dst, v)
            }
            2 => {
                let v = self.mem.read16(src);
                self.mem.write16(dst, v)
            }
            _ => {
                for off in (0..size).step_by(4) {
                    let v = self.mem.read32(src + off);
                    self.mem.write32(dst + off, v);
                }
            }
        }
    }

    /// After a write to the Holly registers: a CH2-DMA request it started.
    fn check_dreq(&mut self, a: u32) {
        if (0x005F_6000..0x005F_A000).contains(&(a & 0x1FFF_FFFF)) {
            if let Some(req) = self.mem.take_dreq() {
                self.ch2_pending = Some(req);
                self.dmac_run();
            }
        }
    }

    /// The exception registers, if the program wrote any since the last call.
    pub fn take_cpu_writes(&mut self) -> Option<CpuRegs> {
        std::mem::take(&mut self.cpu_written).then_some(self.cpu_regs)
    }

    /// The stored value of a register without behaviour.
    pub fn reg(&self, a: u32) -> u32 {
        *self.regs.get(&(a & !3)).unwrap_or(&0)
    }

    fn read_word(&mut self, w: u32) -> u32 {
        match w {
            TEA => self.cpu_regs.tea,
            TRA => self.cpu_regs.tra,
            EXPEVT => self.cpu_regs.expevt,
            INTEVT => self.cpu_regs.intevt,
            IPRA | IPRB | IPRC => self.intc.ipr[((w - IPRA) / 4) as usize] as u32,
            tmu::BASE..=tmu::END => {
                self.tmu.sync(self.now);
                self.tmu.read(w - tmu::BASE)
            }
            PMCR1 | PMCR2 => self.pmu.pmcr[((w - PMCR1) / 4) as usize] as u32,
            dmac::BASE..=dmac::END => self.dmac.read(w - dmac::BASE),
            super::scif::BASE..=super::scif::END => self.scif.read(w - super::scif::BASE, self.now),
            PDTRA => port_a_pins(self.reg(PCTRA), self.reg(PDTRA) as u16, self.cable) as u32,
            PVR => PVR_SH7091,
            refresh::RTCSR..=refresh::RFCR => self.refresh.read(w, self.now),
            PMCTR1H..=PMCTR2L => {
                let (i, high) = (((w - PMCTR1H) / 8) as usize, (w - PMCTR1H) % 8 == 0);
                let c = self.pmu.count(i, self.now);
                if high { (c >> 32) as u32 } else { c as u32 }
            }
            _ => {
                self.touched.entry(w).or_default().reads += 1;
                self.reg(w)
            }
        }
    }

    /// Write `v` into the bytes `mask` selects of the word at `w`.
    fn write_word(&mut self, w: u32, v: u32, mask: u32) {
        let merge = |old: u32| (old & !mask) | (v & mask);
        match w {
            TEA | TRA | EXPEVT | INTEVT => {
                let r = match w {
                    TEA => &mut self.cpu_regs.tea,
                    TRA => &mut self.cpu_regs.tra,
                    EXPEVT => &mut self.cpu_regs.expevt,
                    _ => &mut self.cpu_regs.intevt,
                };
                *r = merge(*r);
                self.cpu_written = true;
            }
            IPRA | IPRB | IPRC => {
                let i = ((w - IPRA) / 4) as usize;
                self.intc.ipr[i] = merge(self.intc.ipr[i] as u32) as u16;
            }
            tmu::BASE..=tmu::END => {
                self.tmu.sync(self.now);
                self.tmu.write(w - tmu::BASE, v, mask);
                self.update_devices();
            }
            PMCR1 | PMCR2 => {
                let i = ((w - PMCR1) / 4) as usize;
                let v = merge(self.pmu.pmcr[i] as u32) as u16;
                self.pmu.write_pmcr(i, v, self.now);
            }
            PMCTR1H..=PMCTR2L | PVR => {}
            refresh::RTCSR..=refresh::RFCR => self.refresh.write(w, v, mask, self.now),
            dmac::BASE..=dmac::END => {
                self.dmac.write(w - dmac::BASE, v, mask);
                self.dmac_run();
            }
            super::scif::BASE..=super::scif::END => self.scif.write(w - super::scif::BASE, v, mask, self.now),
            _ => {
                let t = self.touched.entry(w).or_default();
                t.writes += 1;
                let new = merge(*self.regs.get(&w).unwrap_or(&0));
                t.last_write = new;
                self.regs.insert(w, new);
            }
        }
    }

    fn p4_read(&mut self, a: u32, n: u32) -> u32 {
        // FRQCR is a 16-bit register: the console reads it as 0 32 bits wide.
        if a == FRQCR && n == 4 {
            return 0;
        }
        let sh = 8 * (a & 3);
        let v = self.read_word(a & !3) >> sh;
        if matches!(a & !3, super::wdt::WTCNT | super::wdt::WTCSR) {
            return self.wdt.read(a, n, self.now);
        }
        if n == 4 { v } else { v & ((1 << (8 * n)) - 1) }
    }

    fn p4_write(&mut self, a: u32, n: u32, v: u32) {
        self.p4_writes += 1;
        let sh = 8 * (a & 3);
        let mask = if n == 4 { u32::MAX } else { ((1u32 << (8 * n)) - 1) << sh };
        self.write_word(a & !3, v << sh, mask);
        if matches!(a & !3, super::wdt::WTCNT | super::wdt::WTCSR) {
            self.wdt.write(a, n, v, self.now);
            self.update_devices();
        }
    }
}

fn is_p4(a: u32) -> bool {
    a >= 0xE000_0000
}

impl<M: PhysMem> PhysMem for OnChip<M> {
    fn take_dma(&mut self) -> Option<(Vec<(u64, u64)>, Option<u64>)> {
        self.dma_new.take()
    }
    fn dma_delay(&mut self, d: u64) {
        if let Some(r) = &mut self.ch2_run {
            r.0 += d;
        }
        for t in self.auto_run.iter_mut().flatten() {
            *t += d;
        }
    }
    fn read8(&mut self, a: u32) -> u8 {
        if is_p4(a) { self.p4_read(a, 1) as u8 } else { self.mem.read8(a) }
    }
    fn read16(&mut self, a: u32) -> u16 {
        if is_p4(a) { self.p4_read(a, 2) as u16 } else { self.mem.read16(a) }
    }
    fn read32(&mut self, a: u32) -> u32 {
        if is_p4(a) { self.p4_read(a, 4) } else { self.mem.read32(a) }
    }
    fn write8(&mut self, a: u32, v: u8) {
        if is_p4(a) { self.p4_write(a, 1, v as u32) } else { self.mem.write8(a, v) }
    }
    fn write16(&mut self, a: u32, v: u16) {
        if is_p4(a) { self.p4_write(a, 2, v as u32) } else { self.mem.write16(a, v) }
    }
    fn write32(&mut self, a: u32, v: u32) {
        if is_p4(a) {
            self.p4_write(a, 4, v)
        } else {
            self.mem.write32(a, v);
            self.check_dreq(a);
        }
    }
    fn bus_ready(&mut self, p: u32, n: usize, write: bool, at: u64) -> u64 {
        self.mem.bus_ready(p, n, write, at)
    }
    fn bus_start(&mut self, s: u64) {
        self.mem.bus_start(s)
    }
    fn ch2_lines(&mut self, start: Option<(u64, u32)>) {
        self.mem.ch2_lines(start)
    }
    fn read_held(&mut self) -> u64 {
        self.mem.read_held()
    }
    fn read_line(&mut self, a: u32) -> [u8; super::cache::LINE] {
        self.mem.read_line(a)
    }
    fn ram_store(&mut self, p: u32, n: usize, v: u32) -> bool {
        self.mem.ram_store(p, n, v)
    }
    fn ram_base(&self) -> *const u8 {
        self.mem.ram_base()
    }
    fn prefetch_line(&self, a: u32) {
        self.mem.prefetch_line(a)
    }
    fn write_line(&mut self, a: u32, d: &[u8; super::cache::LINE]) {
        self.mem.write_line(a, d)
    }
    fn irl(&self, imask: u32) -> Option<u32> {
        self.mem.irl(imask)
    }
    fn exchange_cpu_regs(&mut self, regs: &mut [u32; 4]) {
        if let Some(r) = self.take_cpu_writes() {
            *regs = [r.tea, r.tra, r.expevt, r.intevt];
        }
        self.cpu_regs = CpuRegs { tea: regs[0], tra: regs[1], expevt: regs[2], intevt: regs[3] };
    }
    fn pending(&self, imask: u32) -> bool {
        // As `Machine` polls: IRL code 0x200 + 0x20 * n is priority 15 - n.
        let irl = self.mem.irl(imask).map(|code| (15 - (code.wrapping_sub(0x200) / 0x20).min(15), code));
        self.intc.poll(imask, irl).is_some()
    }
    fn advance(&mut self, now: u64) {
        self.set_now(now)
    }
    fn next_event(&self) -> Option<u64> {
        OnChip::next_event(self)
    }
    fn io_writes(&self) -> u64 {
        self.p4_writes + self.mem.io_writes()
    }
    fn locked_up(&self) -> Option<&'static str> {
        self.mem.locked_up()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Null;
    impl PhysMem for Null {
        fn read8(&mut self, _: u32) -> u8 { 0 }
        fn read16(&mut self, _: u32) -> u16 { 0 }
        fn read32(&mut self, _: u32) -> u32 { 0 }
        fn write8(&mut self, _: u32, _: u8) {}
        fn write16(&mut self, _: u32, _: u16) {}
        fn write32(&mut self, _: u32, _: u32) {}
    }

    #[test]
    fn exception_registers_ipr_and_plain_storage() {
        let mut o = OnChip::new(Null);
        o.cpu_regs.expevt = 0x160;
        assert_eq!(o.read32(EXPEVT), 0x160);
        assert_eq!(o.take_cpu_writes(), None);
        o.write32(INTEVT, 0x420);
        assert_eq!(o.take_cpu_writes().map(|r| r.intevt), Some(0x420));
        o.write16(IPRA, 0x1234);
        assert_eq!(o.intc.ipr[0], 0x1234);
        assert_eq!(o.read16(IPRA), 0x1234);
        // a 16-bit register at an odd half of its word
        o.write16(0xFF80_0012, 0xBEEF);
        o.write8(0xFF80_0010, 0x55);
        assert_eq!(o.read32(0xFF80_0010), 0xBEEF_0055);
        assert_eq!(o.read16(0xFF80_0012), 0xBEEF);
        assert_eq!(o.touched[&0xFF80_0010].writes, 2);
    }

    #[test]
    fn exc_suite_watchdog_fires() {
        // exc_run's TMU2 set-up: stop, TCOR2 = TCNT2 = 0xFFFFFF, TCR2 = UNIE, IPRA |= 0xF0, start.
        let mut o = OnChip::new(Null);
        o.set_now(1);
        let tstr = o.read8(0xFFD8_0004);
        o.write8(0xFFD8_0004, tstr & 0xFB);
        o.write32(0xFFD8_0020, 0x00FF_FFFF);
        o.write32(0xFFD8_0024, 0x00FF_FFFF);
        o.write16(0xFFD8_0028, 0x20);
        let ipra = o.read16(0xFFD0_0004);
        o.write16(0xFFD0_0004, ipra | 0xF0);
        let tstr = o.read8(0xFFD8_0004);
        o.write8(0xFFD8_0004, tstr | 4);
        let t = o.next_event().expect("TMU2 scheduled");
        assert_eq!(t, 0x0100_0000 * 16 + TMU_IRQ_DELAY, "16 CPU cycles per count at Pphi/4");
        o.set_now(t);
        assert!(o.intc.is_pending(0x440));
        assert_eq!(o.intc.poll(14, None).map(|(_, c)| c), Some(0x440));
    }

    #[test]
    fn timer_underflow_raises_tuni0_and_sets_the_next_event() {
        let mut o = OnChip::new(Null);
        o.set_now(1);
        o.write32(0xFFD8_0008, 9); // TCOR0
        o.write32(0xFFD8_000C, 9); // TCNT0
        o.write16(0xFFD8_0010, tmu::tcr::UNIE);
        assert_eq!(o.next_event(), None, "not started");
        o.write8(0xFFD8_0004, 1);
        // The request reaches the CPU TMU_IRQ_DELAY cycles after the underflow.
        assert_eq!(o.next_event(), Some(160 + TMU_IRQ_DELAY));
        o.set_now(100);
        assert_eq!(o.read32(0xFFD8_000C), 3);
        o.set_now(160);
        assert!(!o.intc.is_pending(0x400));
        o.set_now(160 + TMU_IRQ_DELAY);
        assert!(o.intc.is_pending(0x400));
        // KOS's handler: TCR0 &= ~UNF
        let t = o.read16(0xFFD8_0010);
        o.write16(0xFFD8_0010, t & !tmu::tcr::UNF);
        assert!(!o.intc.is_pending(0x400));
        assert_eq!(o.next_event(), Some(320 + TMU_IRQ_DELAY));
    }

    #[test]
    fn perf_counter_elapsed_time() {
        let mut o = OnChip::new(Null);
        o.set_now(1000);
        o.write16(PMCR1, 0xC023);
        o.set_now(1000 + (5u64 << 32) + 7);
        assert_eq!((o.read32(PMCTR1H), o.read32(PMCTR1H + 4)), (5, 7));
        o.write16(PMCR1, 0x0023); // stop
        o.set_now(1 << 40);
        assert_eq!(o.read32(PMCTR1H), 5);
        o.write16(PMCR1, 0x2023); // clear
        assert_eq!(o.read32(PMCTR1H + 4), 0);
        assert_eq!(o.read16(PMCR1), 0x0023);
        o.write16(PMCR2, 0xC001); // another event: does not count
        o.set_now(1 << 41);
        assert_eq!(o.read32(PMCTR2L), 0);
    }

    /// Pins 0 and 1 for every port setting and value written, as the console read them
    /// (`hil/tests/port_read`: the low two bits, by PCTRA's low nibble, then the value written).
    #[test]
    fn port_a_matches_console() {
        let measured = b"3333030333330303003301230033012333330303333303030033012300330123";
        for c in 0..16u32 {
            for d in 0..4u16 {
                let want = (measured[(4 * c + d as u32) as usize] - b'0') as u16;
                assert_eq!(port_a_pins(0x000A_03F0 | c, 0x00E0 | d, Cable::Vga), 0x00E0 | want, "pctra {c:x} write {d}");
            }
        }
    }
}