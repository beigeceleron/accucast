//! SH-4 (SH7750) CPU core: decoder and interpreter.
//!
//! Scope of this first cut: the full integer instruction
//! set, delay slots, register banking, the exception entry sequence, and a
//! straightforward FPU. The instruction and operand caches ([`cache`]) are a
//! separate [`cache::CacheBus`] that wraps physical memory. Not yet modelled:
//! the MMU and TLB, and any timing
//! (the core counts retired instructions in [`Cpu::insns`], not cycles; cycle
//! costs are to be measured on hardware, see `docs/sh4-core.md`).
//!
//! Memory goes through the [`Bus`] trait, so the same core can sit behind the
//! Holly memory map, a flat test RAM, or a cache model.
//!
//! The module needs `std` for the FPU's `sqrt`/`sin`/`cos`.

pub mod bsc;
pub mod cache;
mod decode;
pub mod dmac;
mod exec;
pub mod fast;
mod fpu;
pub use fpu::fsrra_reference;
#[cfg(target_arch = "x86_64")]
mod host_fp;
pub mod intc;
pub mod mmu;
pub mod onchip;
pub mod refresh;
pub mod scif;
pub mod timing;
pub mod tmu;
pub mod wdt;

#[cfg(test)]
mod tests;

pub use decode::{Alu, FOp, ImmOp, Op, Sys, Sz, Un, alias, decode, decode_cached, defined};

/// SR bit masks.
pub mod sr {
    pub const T: u32 = 1 << 0;
    pub const S: u32 = 1 << 1;
    pub const IMASK_SHIFT: u32 = 4;
    pub const Q: u32 = 1 << 8;
    pub const M: u32 = 1 << 9;
    pub const FD: u32 = 1 << 15;
    pub const BL: u32 = 1 << 28;
    pub const RB: u32 = 1 << 29;
    pub const MD: u32 = 1 << 30;
    /// Bits that exist in SR; the rest read as zero.
    pub const MASK: u32 = 0x700083F3;
}

/// FPSCR bit fields.
pub mod fpscr {
    /// RM bit 0: round to zero (the only other mode; RM = 00 rounds to nearest).
    pub const RM: u32 = 1;
    /// The exception enables (V, Z, O, U, I).
    pub const ENABLES: u32 = 0x1F << 7;
    pub const DN: u32 = 1 << 18;
    pub const PR: u32 = 1 << 19;
    pub const SZ: u32 = 1 << 20;
    pub const FR: u32 = 1 << 21;
    pub const MASK: u32 = 0x003FFFFF;
}

/// How the CPU sees memory. Addresses are the 32-bit virtual addresses the
/// program uses; mapping (P0-P4, mirrors, MMIO, caches) is the implementer's
/// job. The core checks alignment itself and raises address errors, so
/// implementations only see aligned accesses.
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
    fn write8(&mut self, addr: u32, v: u8);
    fn write16(&mut self, addr: u32, v: u16);
    fn write32(&mut self, addr: u32, v: u32);
    /// The two words of a 64-bit FMOV at `addr` and `addr + 4`: one access to a cache or
    /// a timed bus.
    fn read64(&mut self, addr: u32) -> (u32, u32) {
        (self.read32(addr), self.read32(addr.wrapping_add(4)))
    }
    fn write64(&mut self, addr: u32, v: (u32, u32)) {
        self.write32(addr, v.0);
        self.write32(addr.wrapping_add(4), v.1);
    }
    /// Instruction fetch. A cache model overrides this to use the I-cache.
    fn fetch(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }
    /// `PREF`, `OCBI`, `OCBP`, `OCBWB` (and `MOVCA.L`, which also writes):
    /// hooks for the operand-cache and Store Queue models.
    fn cache_op(&mut self, _op: CacheOp, _addr: u32) {}
    /// Timing ([`timing`]): the CPU cycle the instruction about to execute issued in.
    /// A bus that models access times counts from it.
    fn set_time(&mut self, _now: u64) {}
    /// Timing: the fetch about to be made began in cycle `start`, for an instruction that
    /// could issue in cycle `due`; `target` if a taken branch leads to it.
    fn set_fetch(&mut self, _start: u64, _due: u64, _target: bool) {}
    /// Timing: the operand access about to be made comes `n` cycles later.
    fn delay(&mut self, _n: u32) {}
    /// Timing: how long an access to the on-chip register at `a` waits for a line fill
    /// (`Bsc::index_wait`).
    fn index_wait(&mut self, _a: u32) -> u64 {
        0
    }
    /// Timing: the fetch reached the line at `a` and no instruction of it will run. If
    /// the instruction cache had to fill it, the cycle its first data was in.
    fn fetch_ahead(&mut self, _a: u32) -> Option<u64> {
        None
    }
    /// Timing: whether the instruction just run made an access to a TLB or cache array
    /// whose class is to be said ([`bsc::Bsc::array`]).
    fn array_made(&mut self) -> bool {
        false
    }
    /// Timing: the class of that access.
    fn array_class(&mut self, _slow: bool) {}
    /// Timing: the hold a slow array access makes on the instruction issuing at `now`.
    fn array_deferred(&mut self, _now: u64) -> u64 {
        0
    }
    /// Timing: whether the target of a branch issuing at `now` waits for a slow array
    /// access's window.
    fn array_branch(&self, _now: u64) -> bool {
        false
    }
    /// Timing: an instruction issues at `now`, the target of such a branch if `waits`:
    /// how long it is held.
    fn array_target(&mut self, _now: u64, _waits: bool) -> u64 {
        0
    }
    /// Timing: whether an array access is to be classed or a slow one's window is open.
    fn array_busy(&self, _now: u64) -> bool {
        false
    }
    /// Timing: whether a fetch from `a` finds its line in the instruction cache (or
    /// fills none).
    fn fetch_hits(&mut self, _a: u32) -> bool {
        true
    }
    /// Timing: if that fetch had to wait for the bus, the cycle its data was in, and
    /// whether the code is fetched with no cache.
    fn take_fetched(&mut self) -> Option<(u64, bool)> {
        None
    }
    /// Timing: the cycles the accesses since the last call held the pipeline for.
    fn take_hold(&mut self) -> u32 {
        0
    }
    /// Timing: the bus's running totals for the performance counters.
    fn perf(&self) -> timing::BusPerf {
        timing::BusPerf::default()
    }
    /// A load the CPU answered itself (its performance counters), with the value: for a
    /// bus that keeps a record of what the program read.
    fn note_load(&mut self, _addr: u32, _v: u32) {}
    /// Address translation is on ([`mmu`]): the CPU then asks ([`Bus::mmu_check`]) before
    /// each access to an address that is translated.
    #[inline(always)]
    fn mmu_on(&self) -> bool {
        false
    }
    /// What the MMU says to an access to `a` in privileged mode or not (`md`): nothing,
    /// and the access that follows goes to the page found, or the exception.
    fn mmu_check(&mut self, _a: u32, _access: mmu::Access, _md: bool) -> Result<(), mmu::Fault> {
        Ok(())
    }
    /// `LDTLB`.
    fn ldtlb(&mut self) {}
    /// An address error at `a`: its page number goes to PTEH, as a TLB exception's does
    /// (measured, `hil/tests/mmu_timing` "X odd_*").
    fn fault_page(&mut self, _a: u32) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheOp {
    Pref,
    Ocbi,
    Ocbp,
    Ocbwb,
    Movca,
    /// `TAS.B`, before its read and write: the two are one locked bus operation.
    Tas,
}

/// EXPEVT codes of the exceptions the core raises itself.
pub mod expevt {
    pub const TLB_MISS_READ: u32 = 0x040;
    pub const TLB_MISS_WRITE: u32 = 0x060;
    pub const INITIAL_PAGE_WRITE: u32 = 0x080;
    pub const TLB_PROT_READ: u32 = 0x0A0;
    pub const TLB_PROT_WRITE: u32 = 0x0C0;
    pub const TLB_MULTIPLE_HIT: u32 = 0x140;
    pub const ADDR_ERR_READ: u32 = 0x0E0;
    pub const ADDR_ERR_WRITE: u32 = 0x100;
    pub const FPU_EXC: u32 = 0x120;
    pub const TRAPA: u32 = 0x160;
    pub const ILLEGAL: u32 = 0x180;
    pub const SLOT_ILLEGAL: u32 = 0x1A0;
    pub const FPU_DISABLED: u32 = 0x800;
    pub const SLOT_FPU_DISABLED: u32 = 0x820;
}

/// An exception in flight inside the interpreter.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Exc {
    pub code: u32,
    pub tea: Option<u32>,
    /// Save the address of the next instruction in SPC (TRAPA) instead of the faulting one.
    pub resume_next: bool,
    /// The handler's offset from VBR (`0x400` for a TLB miss), or a reset (a TLB multiple
    /// hit).
    pub vec: u32,
    pub reset: bool,
}

impl Exc {
    pub(crate) fn new(code: u32) -> Self {
        Self {
            code,
            tea: None,
            resume_next: false,
            vec: 0x100,
            reset: false,
        }
    }
    pub(crate) fn addr(code: u32, tea: u32) -> Self {
        Self {
            code,
            tea: Some(tea),
            resume_next: false,
            vec: 0x100,
            reset: false,
        }
    }
}

/// Architectural state of one SH-4 core.
///
/// In this order (`repr(C)`): what a translator's generated code touches most comes
/// first, so that it can reach it with short displacements.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[repr(C)]
pub struct Cpu {
    /// Use [`Cpu::set_sr`] to write: it swaps the register banks.
    pub sr: u32,
    pub pr: u32,
    pub macl: u32,
    pub gbr: u32,
    pub mach: u32,
    pub fpscr: u32,
    pub fpul: u32,
    /// R0-R15 of the bank SR.RB selects (R0-R7 swap with `r_bank` when RB changes).
    pub r: [u32; 16],
    /// `FR0-15` and `XF0-15` as raw bits; FPSCR.FR says which array is which.
    pub fp: [[u32; 16]; 2],
    /// R0-R7 of the other bank (`R0_BANK`..`R7_BANK`).
    pub r_bank: [u32; 8],
    pub pc: u32,
    pub vbr: u32,
    pub ssr: u32,
    pub spc: u32,
    pub sgr: u32,
    pub dbr: u32,
    /// Exception registers that live in the memory-mapped control block on the
    /// real chip (`TRA`, `EXPEVT`, `TEA`); the MMIO layer should forward to these.
    pub tra: u32,
    pub expevt: u32,
    /// Interrupt event code of the last interrupt taken (`INTEVT`, 0xFF000028).
    pub intevt: u32,
    pub tea: u32,
    /// Instructions retired (a branch and its delay slot count as two).
    pub insns: u64,
    pub sleeping: bool,
    /// Raise privilege, FPU-disabled and alignment exceptions (default). Clear it
    /// to run functional test suites (such as SingleStepTests/sh4) that assume a
    /// core which never checks them.
    pub faults: bool,
    /// Set when an arithmetic FPU operation saw a denormal operand or produced a
    /// denormal result while FPSCR.DN = 0 (the hardware raises an FPU error
    /// exception there; the core computes on). Cleared by the caller.
    pub fp_denormal: core::cell::Cell<bool>,
    /// Manual resets taken (a general exception while SR.BL = 1), and the
    /// EXPEVT code of the exception that caused the last one.
    pub manual_resets: u32,
    pub reset_cause: u32,
    /// An EXPEVT code to watch for (a debugger's), and the last exception raised with
    /// it: the address saved for it and its TEA (0 if it has none).
    pub watch_exc: Option<u32>,
    pub watch_hit: Option<(u32, u32)>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// Power-on reset state: privileged, banked registers on, interrupts
    /// blocked, PC at the P2 reset vector.
    pub fn new() -> Self {
        Self {
            r: [0; 16],
            r_bank: [0; 8],
            pc: 0xA000_0000,
            pr: 0,
            gbr: 0,
            vbr: 0,
            ssr: 0,
            spc: 0,
            sgr: 0,
            dbr: 0,
            mach: 0,
            macl: 0,
            sr: sr::MD | sr::RB | sr::BL | (0xF << sr::IMASK_SHIFT),
            fpscr: 0x0004_0001,
            fpul: 0,
            fp: [[0; 16]; 2],
            tra: 0,
            expevt: 0,
            intevt: 0,
            tea: 0,
            insns: 0,
            sleeping: false,
            faults: true,
            fp_denormal: core::cell::Cell::new(false),
            manual_resets: 0,
            reset_cause: 0,
            watch_exc: None,
            watch_hit: None,
        }
    }

    pub fn t(&self) -> bool {
        self.sr & sr::T != 0
    }

    pub fn set_t(&mut self, v: bool) {
        self.sr = (self.sr & !sr::T) | v as u32;
    }

    pub fn imask(&self) -> u32 {
        (self.sr >> sr::IMASK_SHIFT) & 15
    }

    /// Write SR, swapping R0-R7 with their banked copies when RB changes.
    pub fn set_sr(&mut self, v: u32) {
        let v = v & sr::MASK;
        // Bank 1 is in use only in privileged mode: user mode always sees bank 0,
        // whatever SR.RB says (QEMU and Reicast agree).
        let bank1 = |s: u32| s & (sr::MD | sr::RB) == sr::MD | sr::RB;
        if bank1(self.sr) != bank1(v) {
            for i in 0..8 {
                core::mem::swap(&mut self.r[i], &mut self.r_bank[i]);
            }
        }
        self.sr = v;
    }

    /// Accept an interrupt with the given INTEVT code. The interrupt
    /// controller decides priority against [`Cpu::imask`]; this only refuses
    /// while SR.BL is set. Returns whether the interrupt was taken.
    pub fn enter_interrupt(&mut self, code: u32) -> bool {
        if self.sr & sr::BL != 0 {
            return false;
        }
        self.sleeping = false;
        self.enter(self.pc, None, 0x600);
        self.intevt = code;
        true
    }

    /// Between instructions: take the interrupt `intc` (and the IRL pins, as
    /// `(priority, INTEVT)`) offers, if its priority exceeds `SR.IMASK` and `SR.BL`
    /// is clear. Returns whether one was taken. A sleeping core wakes only for an
    /// interrupt it would take.
    pub fn poll_interrupt(&mut self, intc: &intc::Intc, irl: Option<(u32, u32)>) -> bool {
        match intc.poll(self.imask(), irl) {
            Some((_, code)) => self.enter_interrupt(code),
            None => false,
        }
    }

    /// Exception entry: save PC/SR/R15, enter privileged blocked mode on bank 1,
    /// and jump to VBR + `vec`.
    fn enter(&mut self, save_pc: u32, code: Option<u32>, vec: u32) {
        self.spc = save_pc;
        self.ssr = self.sr;
        self.sgr = self.r[15];
        if let Some(code) = code {
            self.expevt = code;
        }
        self.set_sr(self.sr | sr::MD | sr::RB | sr::BL);
        self.pc = self.vbr.wrapping_add(vec);
    }

    /// Execute one instruction (with its delay slot, if it has one).
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        self.step_inline(bus)
    }

    /// [`Cpu::step`], always inlined: for the one loop a caller spends its time in (the
    /// whole interpreter is in it, so not for every call).
    #[inline(always)]
    pub fn step_inline<B: Bus>(&mut self, bus: &mut B) {
        self.step_timed(bus, &mut ())
    }

    /// [`Cpu::step_inline`] with `clk` told when each instruction issues
    /// ([`timing::Pipeline`]); the bus then hears the time of each access.
    #[inline(always)]
    pub fn step_timed<B: Bus, T: timing::Timer>(&mut self, bus: &mut B, clk: &mut T) {
        if self.sleeping {
            return;
        }
        let pc = self.pc;
        if let Err((exc, at)) = self.step_inner(bus, clk, pc) {
            if T::ON {
                clk.exception(exc.code);
            }
            if let (expevt::ADDR_ERR_READ | expevt::ADDR_ERR_WRITE, Some(tea)) = (exc.code, exc.tea) {
                bus.fault_page(tea);
            }
            self.raise(exc, pc, at);
        }
    }

    /// Take the exception `exc` raised by the step at `pc`, with `at` the address to
    /// save (a delayed branch's own address when its slot faulted).
    #[cold]
    #[inline(never)]
    fn raise(&mut self, exc: Exc, pc: u32, at: u32) {
        if let Some(tea) = exc.tea {
            self.tea = tea;
        }
        if self.watch_exc == Some(exc.code) {
            self.watch_hit = Some((at, exc.tea.unwrap_or(0)));
        }
        let save = if exc.resume_next {
            pc.wrapping_add(2)
        } else {
            at
        };
        if exc.reset {
            // (The reset's own code in EXPEVT, not a manual reset's.)
            self.manual_reset(exc.code);
            self.expevt = exc.code;
        } else if self.sr & sr::BL != 0 {
            self.manual_reset(exc.code);
        } else {
            self.enter(save, Some(exc.code), exc.vec);
        }
    }

    /// A general exception while SR.BL = 1 is not handled: the CPU takes a
    /// manual reset instead (SH-4 hardware manual, exception handling: "if a
    /// general exception occurs while BL = 1 ... a manual reset"), EXPEVT =
    /// 0x020, PC = 0xA0000000, SR, VBR and FPSCR as after power-on. On a
    /// Dreamcast that restarts the boot ROM, which drops dcload: from the
    /// host the console has hung. The on-chip modules' reset is the
    /// caller's (`Machine` stops instead).
    fn manual_reset(&mut self, cause: u32) {
        self.manual_resets += 1;
        self.reset_cause = cause;
        self.expevt = 0x020;
        self.set_sr(sr::MD | sr::RB | sr::BL | (0xF << sr::IMASK_SHIFT));
        self.vbr = 0;
        self.fpscr = 0x0004_0001;
        self.pc = 0xA000_0000;
        self.sleeping = false;
    }

    /// Run until at least `n` instructions have retired (or the core sleeps).
    pub fn run<B: Bus>(&mut self, bus: &mut B, n: u64) {
        let end = self.insns + n;
        while self.insns < end && !self.sleeping {
            self.step_inline(bus);
        }
    }
}
