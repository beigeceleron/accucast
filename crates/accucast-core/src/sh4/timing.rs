//! The SH-4's timing: when each instruction issues, as measured on the console
//! (`docs/sh4-timing.md`, `hil/tests/timing_suite`).
//!
//! This is the reference timing model, which the fast core is held to: it follows the
//! interpreter one instruction at a time and is written to be read, not to be fast.
//!
//! The pipeline issues up to two instructions a cycle. [`Pipeline`] keeps
//! - the cycle of the last issue, and whether that cycle can still take a second
//!   instruction;
//! - for every register, the first cycle an instruction that reads it can issue in;
//! - the cycles the FPU's F1 stage and its divider are spoken for;
//! - what a taken branch does to the instructions after it.
//!
//! Each instruction is described by a [`Shape`]: its group (which decides what it can
//! issue beside), the issue cycles it takes, what it reads and writes and how late its
//! results are. [`shape`] gives that for an [`Op`]; everything else is the same few lines
//! for every instruction ([`Pipeline::issue`]).
//!
//! Time here is pipeline time: cycles in which the pipeline moved. What the bus holds it
//! for (a cache miss, an uncached read) is added on the side ([`Pipeline::now`] is the
//! sum), so a hold moves everything behind it together.
//!
//! The performance counters ([`Pmu`]) are the CPU's own and count what the pipeline
//! does, so they live here; the timed bus ([`Timed`]) takes their registers out of P4.

use super::decode::{Alu, FOp, ImmOp, Op, Sys, Un};
use super::{Bus, CacheOp, Cpu, expevt, fpscr};

/// What follows the interpreter. `()` is no timing at all.
pub trait Timer {
    /// Whether anything is timed (lets the untimed interpreter drop the calls).
    const ON: bool;
    /// The instruction at `at` is about to be fetched.
    fn fetch<B: Bus>(&mut self, bus: &mut B, at: u32);
    /// `op` (the opcode `w`) at `at` is about to execute.
    fn issue<B: Bus>(&mut self, cpu: &Cpu, bus: &mut B, w: u16, op: Op, at: u32);
    /// It has executed (its bus accesses are done).
    fn done<B: Bus>(&mut self, bus: &mut B);
    /// The instruction just issued goes to another address; `delayed` after its slot.
    fn taken(&mut self, delayed: bool);
    /// The branch at `at` was taken: what the fetch had already reached for beyond it.
    fn ahead<B: Bus>(&mut self, bus: &mut B, at: u32, delayed: bool);
    /// `op` (the opcode `w`) at `at` was skipped by the conditional branch before it.
    fn annul(&mut self, w: u16, op: Op, at: u32);
    /// The instruction just issued raised the exception with this EXPEVT code.
    fn exception(&mut self, code: u32);
    /// The instruction is about to make an operand access to `a` (`counted` unless it is
    /// a cache instruction's).
    fn access<B: Bus>(&mut self, bus: &mut B, counted: bool, a: u32);
    /// A read of one of the CPU's own registers in P4, if `a` is one.
    fn p4_read<B: Bus>(&mut self, bus: &mut B, a: u32) -> Option<u32>;
    /// A write of one of them; whether `a` was one.
    fn p4_write<B: Bus>(&mut self, bus: &mut B, a: u32, n: u32, v: u32) -> bool;
}

impl Timer for () {
    const ON: bool = false;
    #[inline(always)]
    fn fetch<B: Bus>(&mut self, _: &mut B, _: u32) {}
    #[inline(always)]
    fn issue<B: Bus>(&mut self, _: &Cpu, _: &mut B, _: u16, _: Op, _: u32) {}
    #[inline(always)]
    fn done<B: Bus>(&mut self, _: &mut B) {}
    #[inline(always)]
    fn taken(&mut self, _: bool) {}
    #[inline(always)]
    fn ahead<B: Bus>(&mut self, _: &mut B, _: u32, _: bool) {}
    #[inline(always)]
    fn annul(&mut self, _: u16, _: Op, _: u32) {}
    #[inline(always)]
    fn exception(&mut self, _: u32) {}
    #[inline(always)]
    fn access<B: Bus>(&mut self, _: &mut B, _: bool, _: u32) {}
    #[inline(always)]
    fn p4_read<B: Bus>(&mut self, _: &mut B, _: u32) -> Option<u32> {
        None
    }
    #[inline(always)]
    fn p4_write<B: Bus>(&mut self, _: &mut B, _: u32, _: u32, _: u32) -> bool {
        false
    }
}

/// The bus as a timed interpreter sees it: `bus`, with the CPU's own P4 registers (the
/// performance counters) answered by the timer.
pub struct Timed<'a, B: Bus, T: Timer> {
    pub bus: &'a mut B,
    pub clk: &'a mut T,
}

impl<B: Bus, T: Timer> Timed<'_, B, T> {
    #[inline(always)]
    fn rd(&mut self, a: u32) -> Option<u32> {
        if !T::ON {
            return None;
        }
        if a < 0xFF00_0000 {
            self.clk.access(self.bus, true, a);
            return None;
        }
        let v = self.clk.p4_read(self.bus, a);
        if let Some(v) = v {
            self.bus.note_load(a, v);
        }
        v
    }
    #[inline(always)]
    fn wr(&mut self, a: u32, n: u32, v: u32) -> bool {
        if !T::ON {
            return false;
        }
        if a < 0xFF00_0000 {
            self.clk.access(self.bus, true, a);
            return false;
        }
        self.clk.p4_write(self.bus, a, n, v)
    }
}

impl<B: Bus, T: Timer> Bus for Timed<'_, B, T> {
    #[inline(always)]
    fn read8(&mut self, a: u32) -> u8 {
        match self.rd(a) {
            Some(v) => v as u8,
            None => self.bus.read8(a),
        }
    }
    #[inline(always)]
    fn read16(&mut self, a: u32) -> u16 {
        match self.rd(a) {
            Some(v) => v as u16,
            None => self.bus.read16(a),
        }
    }
    #[inline(always)]
    fn read32(&mut self, a: u32) -> u32 {
        match self.rd(a) {
            Some(v) => v,
            None => self.bus.read32(a),
        }
    }
    #[inline(always)]
    fn write8(&mut self, a: u32, v: u8) {
        if !self.wr(a, 1, v as u32) {
            self.bus.write8(a, v)
        }
    }
    #[inline(always)]
    fn write16(&mut self, a: u32, v: u16) {
        if !self.wr(a, 2, v as u32) {
            self.bus.write16(a, v)
        }
    }
    #[inline(always)]
    fn write32(&mut self, a: u32, v: u32) {
        if !self.wr(a, 4, v) {
            self.bus.write32(a, v)
        }
    }
    #[inline(always)]
    fn read64(&mut self, a: u32) -> (u32, u32) {
        if T::ON {
            self.clk.access(self.bus, true, a);
        }
        self.bus.read64(a)
    }
    #[inline(always)]
    fn write64(&mut self, a: u32, v: (u32, u32)) {
        if T::ON {
            self.clk.access(self.bus, true, a);
        }
        self.bus.write64(a, v)
    }
    #[inline(always)]
    fn fetch(&mut self, a: u32) -> u16 {
        self.bus.fetch(a)
    }
    #[inline(always)]
    fn cache_op(&mut self, op: CacheOp, a: u32) {
        if T::ON {
            self.clk.access(self.bus, false, a);
        }
        self.bus.cache_op(op, a)
    }
    #[inline(always)]
    fn mmu_on(&self) -> bool {
        self.bus.mmu_on()
    }
    fn mmu_check(&mut self, a: u32, access: super::mmu::Access, md: bool) -> Result<(), super::mmu::Fault> {
        self.bus.mmu_check(a, access, md)
    }
    fn fault_page(&mut self, a: u32) {
        self.bus.fault_page(a)
    }
    fn ldtlb(&mut self) {
        self.bus.ldtlb()
    }
}

/// What the bus tells the performance counters ([`Bus::perf`]): running totals.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusPerf {
    /// Cycles the pipeline was held for the instruction cache and for the operand side.
    pub hold_ic: u64,
    pub hold_oc: u64,
    /// Line fills of each cache, and the cycles they took.
    pub ic_miss: u64,
    pub oc_miss: u64,
    pub ic_fill: u64,
    pub oc_fill: u64,
    /// Operand accesses that went through the cache (reads, writes).
    pub oc_read: u64,
    pub oc_write: u64,
    pub oc_read_miss: u64,
    pub oc_write_miss: u64,
}

// ----- instruction shapes -------------------------------------------------------------

/// The manual's instruction groups: what can issue in the same cycle as what.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    MT,
    EX,
    BR,
    LS,
    FE,
    CO,
}

/// Two MT issue together; CO with nothing; any other two if their groups differ.
pub fn pairs(a: Group, b: Group) -> bool {
    match (a, b) {
        (Group::MT, Group::MT) => true,
        (Group::CO, _) | (_, Group::CO) => false,
        _ => a != b,
    }
}

/// Registers and other things an instruction waits for, as bit numbers of a `u64`.
pub mod res {
    pub const T: u8 = 16;
    pub const S: u8 = 17;
    pub const GBR: u8 = 18;
    pub const PR: u8 = 19;
    pub const MACH: u8 = 20;
    pub const MACL: u8 = 21;
    pub const FPUL: u8 = 22;
    /// FPSCR's control bits (what `LDS Rm,FPSCR` writes and every FPU operation reads).
    pub const FPC: u8 = 23;
    /// FPSCR's cause and flag bits (what FPU operations write and `STS FPSCR` reads).
    pub const FPS: u8 = 24;
    pub const SR: u8 = 25;
    pub const VBR: u8 = 26;
    pub const SSR: u8 = 27;
    pub const SPC: u8 = 28;
    pub const SGR: u8 = 29;
    pub const DBR: u8 = 30;
    pub const BANK: u8 = 31;
    /// The 32 floating-point registers, by where they are stored (not by name).
    pub const FP: u8 = 32;
    pub const COUNT: usize = 64;
    /// Waits for these count as waits for the FPU (PMCR mode 0x29); for the rest, as
    /// waits for a CPU register (0x28).
    pub const FPU: u64 = !0 << FP | 1 << MACH | 1 << MACL | 1 << FPUL | 1 << FPC | 1 << FPS;
}

const fn bit(r: u8) -> u64 {
    1 << r
}

/// A result: the registers, and how many cycles after issue an instruction that reads
/// them can issue.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Def {
    pub regs: u64,
    /// For a reader that takes the value forwarded.
    pub lat: u8,
    /// For a reader that takes it from the register file (`Shape::rf`).
    pub rf: u8,
    /// For a store's data (`Shape::st`).
    pub st: u8,
}

/// What a taken branch costs: the cycles from its issue to its target's.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    /// BT, BF with their /S forms; BRA, BRAF, JMP: counted as branches.
    Branch,
    /// BSR, BSRF, JSR, RTS: counted as subroutine calls, not as branches.
    Sub,
    /// A BT or BF over exactly one instruction: the instruction is annulled, nothing
    /// is redirected, and it is not counted as a branch.
    Skip,
    Rte,
    Trapa,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub group: Group,
    /// Issue cycles it takes; nothing else issues in them.
    pub slots: u8,
    /// Registers read, forwarded.
    pub ex: u64,
    /// Registers read from the register file: two cycles later than forwarded when an
    /// LS-group instruction wrote them.
    pub rf: u64,
    /// A store's data.
    pub st: u64,
    /// Read two stages late (`STS FPUL,Rn`).
    pub late: u64,
    pub defs: [Def; 4],
    /// An FPU operation: it needs the F1 stage the cycle after it issues.
    pub fe: bool,
    /// F1 cycles it locks against others, counted from its issue cycle (first, last).
    pub f1: Option<(u8, u8)>,
    /// Cycles after issue before the divider is free for another divide or root.
    pub f3: u8,
    /// The floating-point registers (and FPUL) among its results, and how many cycles
    /// after its issue another instruction that writes one of them can issue: a later
    /// write waits for an earlier operation's to be nearly through (`w_*` scenarios).
    pub writes: u64,
    pub wr: u8,
    pub kind: Kind,
    /// Cycles from a taken branch's issue to its target's.
    pub redirect: u8,
    /// It writes SR: what follows is fetched again and issues like a branch's target.
    pub refetch: bool,
}

impl Shape {
    const fn new(group: Group) -> Self {
        Self {
            group,
            slots: 1,
            ex: 0,
            rf: 0,
            st: 0,
            late: 0,
            defs: [Def { regs: 0, lat: 0, rf: 0, st: 0 }; 4],
            fe: matches!(group, Group::FE),
            f1: None,
            f3: 0,
            writes: 0,
            wr: 0,
            kind: Kind::Plain,
            redirect: 0,
            refetch: false,
        }
    }
    fn co(slots: u8) -> Self {
        Self { slots, ..Self::new(Group::CO) }
    }
    fn ex(mut self, regs: u64) -> Self {
        self.ex |= regs;
        self
    }
    fn def3(mut self, regs: u64, lat: u8, rf: u8, st: u8) -> Self {
        if regs != 0 {
            let i = self.defs.iter().position(|d| d.regs == 0).expect("at most four results");
            self.defs[i] = Def { regs, lat, rf, st };
        }
        self
    }
    fn def(self, regs: u64, lat: u8) -> Self {
        self.def3(regs, lat, lat, lat)
    }
    fn wr(mut self, n: u8) -> Self {
        self.wr = n;
        self
    }
    fn lock(mut self, first: u8, last: u8) -> Self {
        self.f1 = Some((first, last));
        self
    }
    fn branch(mut self, kind: Kind, redirect: u8) -> Self {
        self.kind = kind;
        self.redirect = redirect;
        self
    }
}

const fn r(n: u8) -> u64 {
    bit(n & 15)
}
const T: u64 = bit(res::T);

/// FRn (or with `x`, XFn) as FPSCR.FR has it: a bit of the 32 register cells.
fn fr(fpscr_: u32, n: u8, x: bool) -> u64 {
    let bank = (fpscr_ & fpscr::FR != 0) != x;
    bit(res::FP + ((bank as u8) << 4 | (n & 15)))
}
/// DRn: FRn and FRn+1, n even.
fn dr(f: u32, n: u8) -> u64 {
    fr(f, n & 14, false) | fr(f, n | 1, false)
}
/// The operand of an FMOV: FRn, or with FPSCR.SZ set DRn (n even) or XDn (n odd).
fn fmov_reg(f: u32, n: u8) -> u64 {
    if f & fpscr::SZ == 0 {
        fr(f, n, false)
    } else {
        fr(f, n & 14, n & 1 != 0) | fr(f, n | 1, n & 1 != 0)
    }
}

fn sys(reg: Sys) -> u64 {
    bit(match reg {
        Sys::Sr => res::SR,
        Sys::Gbr => res::GBR,
        Sys::Vbr => res::VBR,
        Sys::Ssr => res::SSR,
        Sys::Spc => res::SPC,
        Sys::Sgr => res::SGR,
        Sys::Dbr => res::DBR,
        Sys::Mach => res::MACH,
        Sys::Macl => res::MACL,
        Sys::Pr => res::PR,
        Sys::Fpul => res::FPUL,
        Sys::Fpscr => res::FPC,
        Sys::Bank(_) => res::BANK,
    })
}

/// The shape of `op` with FPSCR as it is (PR, SZ and FR change what the FPU opcodes are).
pub fn shape(op: Op, f: u32) -> Shape {
    let mut sh = shape_of(op, f);
    sh.writes = sh.defs.iter().fold(0, |a, d| a | d.regs) & (!0 << res::FP | bit(res::FPUL));
    sh
}

fn shape_of(op: Op, f: u32) -> Shape {
    use Group::*;
    let s = Shape::new;
    let r0 = r(0);
    let gbr = bit(res::GBR);
    let pr = bit(res::PR);
    let mac = bit(res::MACH) | bit(res::MACL);
    match op {
        Op::Nop | Op::BranchNop => s(MT),
        // An undefined opcode issues beside another instruction before it traps.
        Op::Illegal => s(MT),
        Op::PrivNop => s(CO),
        // Three cycles with nothing beside it (`hil/tests/itlb_timing` `ldtlb aN`).
        Op::Ldtlb => Shape::co(3),
        Op::Clrt | Op::Sett => s(MT).def(T, 1),
        Op::Div0u => s(EX).def(T, 1),
        // F1 is the multiplier's too: CLRMAC keeps FPU operations out for two cycles.
        Op::Clrmac => s(CO).def(mac, 3).lock(2, 3),
        // The manual gives these one cycle; the console three, the S bit being the wait.
        Op::Clrs | Op::Sets => s(CO).ex(bit(res::S)).def(bit(res::S), 3),
        Op::Sleep => Shape::co(4),
        Op::Mov { n, m } => s(MT).ex(r(m)).def(r(n), 0),
        Op::MovI { n, .. } => s(EX).def(r(n), 1),
        Op::MovA { .. } => s(EX).def(r0, 1),
        Op::Load { n, m, .. } => s(LS).ex(r(m)).def(r(n), 2),
        Op::LoadInc { n, m, .. } => s(LS).ex(r(m)).def(r(m), 1).def(r(n), 2),
        Op::LoadR0 { n, m, .. } => s(LS).ex(r(m) | r0).def(r(n), 2),
        Op::LoadDisp { n, m, .. } => s(LS).ex(r(m)).def(r(n), 2),
        Op::LoadGbr { .. } => s(LS).ex(gbr).def(r0, 2),
        Op::LoadPc { n, .. } => s(LS).def(r(n), 2),
        Op::Store { n, m, .. } | Op::StoreDisp { n, m, .. } => s(LS).ex(r(n) | r(m)),
        Op::StoreDec { n, m, .. } => s(LS).ex(r(n) | r(m)).def(r(n), 1),
        Op::StoreR0 { n, m, .. } => s(LS).ex(r(n) | r(m) | r0),
        Op::StoreGbr { .. } => s(LS).ex(gbr | r0),
        Op::Alu { op, n, m } => {
            let (rn, rm) = (r(n), r(m));
            match op {
                Alu::Add | Alu::Sub | Alu::And | Alu::Or | Alu::Xor | Alu::Xtrct => s(EX).ex(rn | rm).def(rn, 1),
                Alu::Not | Alu::Neg | Alu::ExtUB | Alu::ExtUW | Alu::ExtSB | Alu::ExtSW | Alu::SwapB | Alu::SwapW => {
                    s(EX).ex(rm).def(rn, 1)
                }
                Alu::Addc | Alu::Subc | Alu::Div1 => s(EX).ex(rn | rm | T).def(rn | T, 1),
                Alu::Negc => s(EX).ex(rm | T).def(rn | T, 1),
                Alu::Addv | Alu::Subv | Alu::AddEqT => s(EX).ex(rn | rm).def(rn | T, 1),
                Alu::Div0s => s(EX).ex(rn | rm).def(T, 1),
                Alu::SumBit1S => s(EX).ex(rn | rm).def(bit(res::S), 1),
                Alu::CmpEq | Alu::CmpHs | Alu::CmpGe | Alu::CmpHi | Alu::CmpGt | Alu::CmpStr | Alu::Tst => {
                    s(MT).ex(rn | rm).def(T, 1)
                }
                // The multiplier is the FPU's: it has F1 two cycles on.
                Alu::MulL | Alu::MulUW | Alu::MulSW => Shape::co(2).ex(rn | rm).def(bit(res::MACL), 4).lock(3, 4),
                Alu::DmulU | Alu::DmulS => Shape::co(2).ex(rn | rm).def(mac, 4).lock(3, 4),
            }
        }
        Op::AddI { n, .. } => s(EX).ex(r(n)).def(r(n), 1),
        Op::CmpEqI { .. } => s(MT).ex(r0).def(T, 1),
        Op::AluI { op: ImmOp::Tst, .. } => s(MT).ex(r0).def(T, 1),
        Op::AluI { .. } => s(EX).ex(r0).def(r0, 1),
        Op::AluGbr { op: ImmOp::Tst, .. } => Shape::co(3).ex(r0 | gbr).def(T, 3),
        Op::AluGbr { .. } => Shape::co(4).ex(r0 | gbr),
        Op::Un { op, n } => {
            let rn = r(n);
            match op {
                Un::CmpPz | Un::CmpPl => s(MT).ex(rn).def(T, 1),
                Un::Movt => s(EX).ex(T).def(rn, 1),
                Un::Rotcl | Un::Rotcr => s(EX).ex(rn | T).def(rn | T, 1),
                Un::Dt | Un::Shll | Un::Shlr | Un::Shal | Un::Shar | Un::Rotl | Un::Rotr => s(EX).ex(rn).def(rn | T, 1),
                Un::MsbT => s(EX).ex(rn).def(T, 1),
                Un::Shll2 | Un::Shlr2 | Un::Shll8 | Un::Shlr8 | Un::Shll16 | Un::Shlr16 => s(EX).ex(rn).def(rn, 1),
                Un::Tas => Shape::co(5).ex(rn).def(T, 5),
            }
        }
        Op::Shad { n, m } | Op::Shld { n, m } => s(EX).ex(r(n) | r(m)).def(r(n), 1),
        Op::MacL { n, m } | Op::MacW { n, m } => {
            Shape::co(2).ex(r(n) | r(m) | mac | bit(res::S)).def(r(n) | r(m), 2).def(mac, 4).lock(3, 4)
        }
        Op::Bt { disp } | Op::Bf { disp } => {
            if disp == 0 {
                s(BR).ex(T).branch(Kind::Skip, 0)
            } else {
                s(BR).ex(T).branch(Kind::Branch, 2)
            }
        }
        Op::BtS { .. } | Op::BfS { .. } => s(BR).ex(T).branch(Kind::Branch, 2),
        Op::Bra { .. } => s(BR).branch(Kind::Branch, 2),
        Op::Bsr { .. } => s(BR).def(pr, 3).branch(Kind::Sub, 2),
        Op::Braf { n } | Op::Jmp { n } => Shape::co(2).ex(r(n)).branch(Kind::Branch, 3),
        Op::Bsrf { n } | Op::Jsr { n } => Shape::co(2).ex(r(n)).def(pr, 3).branch(Kind::Sub, 3),
        Op::Rts => Shape::co(2).ex(pr).branch(Kind::Sub, 3),
        Op::Rte => Shape::co(5).ex(bit(res::SSR) | bit(res::SPC)).branch(Kind::Rte, 7),
        // The exception itself is [`Pipeline::exception`]'s.
        Op::Trapa { .. } => s(CO).branch(Kind::Trapa, 0),
        Op::LoadSys { reg, m } => {
            let rm = r(m);
            match reg {
                Sys::Fpul => s(LS).ex(rm).def3(bit(res::FPUL), 1, 3, 1),
                Sys::Fpscr => s(CO).ex(rm | bit(res::FPC)).def(bit(res::FPC) | bit(res::FPS), 4).lock(2, 4),
                Sys::Mach | Sys::Macl => s(CO).ex(rm).def(sys(reg), 3).lock(2, 3),
                Sys::Pr => Shape::co(2).ex(rm).def(pr, 3),
                // The manual says 4.
                Sys::Sr => Shape { refetch: true, ..Shape::co(5).ex(rm).def(bit(res::SR) | T | bit(res::S), 5) },
                Sys::Gbr => Shape::co(3).ex(rm).def(gbr, 3),
                _ => s(CO).ex(rm).def(sys(reg), 3),
            }
        }
        Op::LoadSysInc { reg, m } => {
            let rm = r(m);
            match reg {
                Sys::Fpul => s(CO).ex(rm).def(rm, 1).def3(bit(res::FPUL), 2, 3, 2),
                Sys::Fpscr => {
                    s(CO).ex(rm | bit(res::FPC)).def(rm, 1).def(bit(res::FPC) | bit(res::FPS), 4).lock(2, 4)
                }
                Sys::Mach | Sys::Macl => s(CO).ex(rm).def(rm, 1).def(sys(reg), 3).lock(2, 3),
                Sys::Pr => Shape::co(2).ex(rm).def(rm, 1).def(pr, 3),
                Sys::Sr => {
                    Shape { refetch: true, ..Shape::co(5).ex(rm).def(rm, 1).def(bit(res::SR) | T | bit(res::S), 5) }
                }
                Sys::Gbr => Shape::co(3).ex(rm).def(rm, 1).def(gbr, 3),
                _ => s(CO).ex(rm).def(rm, 1).def(sys(reg), 3),
            }
        }
        Op::StoreSys { reg, n } => {
            let rn = r(n);
            match reg {
                Sys::Fpul => Shape { late: bit(res::FPUL), ..s(LS).def(rn, 3) },
                Sys::Fpscr => s(CO).ex(bit(res::FPC) | bit(res::FPS)).def(rn, 3),
                Sys::Mach | Sys::Macl => s(CO).ex(sys(reg)).def(rn, 3),
                Sys::Pr => Shape::co(2).ex(pr).def(rn, 2),
                Sys::Sgr => Shape::co(3).ex(sys(reg)).def(rn, 3),
                Sys::Sr => Shape::co(2).ex(sys(reg) | T | bit(res::S)).def(rn, 2),
                _ => Shape::co(2).ex(sys(reg)).def(rn, 2),
            }
        }
        Op::StoreSysDec { reg, n } => {
            let rn = r(n);
            match reg {
                Sys::Fpul => s(CO).ex(rn | bit(res::FPUL)).def(rn, 1),
                Sys::Fpscr => s(CO).ex(rn | bit(res::FPC) | bit(res::FPS)).def(rn, 1),
                Sys::Mach | Sys::Macl => s(CO).ex(rn | sys(reg)).def(rn, 1),
                Sys::Sgr => Shape::co(3).ex(rn | sys(reg)).def(rn, 1),
                Sys::Pr => Shape::co(2).ex(rn | pr).def(rn, 1),
                Sys::Sr => Shape::co(2).ex(rn | sys(reg) | T | bit(res::S)).def(rn, 1),
                _ => Shape::co(2).ex(rn | sys(reg)).def(rn, 1),
            }
        }
        Op::Pref { n } | Op::Ocbi { n } | Op::Ocbp { n } | Op::Ocbwb { n } => s(LS).ex(r(n)),
        Op::Movca { n } => s(LS).ex(r(n) | r0),
        Op::Fpu { op, n, m } => fpu_shape(op, n, m, f),
    }
}

fn fpu_shape(op: FOp, n: u8, m: u8, f: u32) -> Shape {
    use Group::*;
    let s = Shape::new;
    let double = f & fpscr::PR != 0;
    let fpul = bit(res::FPUL);
    let fpc = bit(res::FPC);
    let fps = bit(res::FPS);
    let frn = fr(f, n, false);
    let frm = fr(f, m, false);
    // An LS-group result: forwarded at once (two cycles on for a load), in the register
    // file three cycles on.
    let ls_def = |sh: Shape, regs: u64, lat: u8| sh.def3(regs, lat, 3, lat);
    // The two halves of a double result: the low word (FRn+1) first, the high word a
    // cycle later; a store of either can issue when the low word's reader can.
    let ddef = |sh: Shape, n: u8, lat: u8| {
        sh.def3(fr(f, n & 14, false), lat + 1, lat + 1, lat).def(fr(f, n | 1, false), lat)
    };
    match op {
        // Moves and their kin are LS: they never touch F1.
        FOp::FmovRR => ls_def(s(LS).ex(fmov_reg(f, m)), fmov_reg(f, n), 0),
        FOp::FmovLoad => ls_def(s(LS).ex(r(m)), fmov_reg(f, n), 2),
        FOp::FmovLoadInc => ls_def(s(LS).ex(r(m)).def(r(m), 1), fmov_reg(f, n), 2),
        FOp::FmovLoadR0 => ls_def(s(LS).ex(r(m) | r(0)), fmov_reg(f, n), 2),
        FOp::FmovStore => Shape { st: fmov_reg(f, m), ..s(LS).ex(r(n)) },
        FOp::FmovStoreDec => Shape { st: fmov_reg(f, m), ..s(LS).ex(r(n)).def(r(n), 1) },
        FOp::FmovStoreR0 => Shape { st: fmov_reg(f, m), ..s(LS).ex(r(n) | r(0)) },
        FOp::Fsts => ls_def(s(LS).ex(fpul), frn, 0),
        FOp::Flds => ls_def(s(LS).ex(frm), fpul, 0),
        FOp::Fneg | FOp::Fabs => ls_def(s(LS).ex(frn), frn, 0),
        FOp::Fldi0 | FOp::Fldi1 => ls_def(s(LS), frn, 0),
        FOp::Frchg | FOp::Fschg => s(FE),
        _ if !double => match op {
            // Results three cycles on, two to a store.
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fimac => {
                s(FE).ex(frn | frm | fpc).def3(frn, 3, 3, 2).def(fps, 4).wr(1)
            }
            FOp::Fmac => s(FE).ex(frn | frm | fr(f, 0, false) | fpc).def3(frn, 3, 3, 2).def(fps, 4).wr(1),
            FOp::Float => s(FE).ex(fpul | fpc).def3(frn, 3, 3, 2).def(fps, 4).wr(1),
            FOp::Ftrc => s(FE).ex(frm | fpc).def(fpul, 3).def(fps, 4).wr(1),
            FOp::Fcnvsd => s(FE).ex(fpul | fpc).def(frn, 3).def(fps, 4).wr(1),
            FOp::Fcnvds => s(FE).ex(frm | fpc).def(fpul, 3).def(fps, 4).wr(1),
            FOp::FcmpEq | FOp::FcmpGt => s(FE).ex(frn | frm | fpc).def(T, 2).def(fps, 4),
            // The divider (F3) for ten cycles, then F1 for one to round.
            FOp::Fdiv => {
                Shape { f3: 10, ..s(FE).ex(frn | frm | fpc).def3(frn, 12, 12, 11).def(fps, 13).lock(10, 10).wr(11) }
            }
            FOp::Fsqrt => Shape { f3: 9, ..s(FE).ex(frn | fpc).def3(frn, 11, 11, 10).def(fps, 12).lock(9, 9).wr(10) },
            // The vector operations read from the register file (their F0 stage comes
            // before any forwarding) and hold F1 for longer.
            FOp::Fipr => {
                let (vn, vm) = (n & 3, m & 3);
                let v = |k: u8| (0..4).fold(0, |a, i| a | fr(f, k * 4 + i, false));
                Shape {
                    rf: v(vn) | v(vm),
                    ..s(FE).ex(fpc).def3(fr(f, vn * 4 + 3, false), 4, 4, 3).def(fps, 5).lock(2, 2).wr(2)
                }
            }
            FOp::Ftrv => {
                let b = (n & 3) * 4;
                let v = (0..4).fold(0, |a, i| a | fr(f, b + i, false));
                let xmtrx = (0..16).fold(0, |a, i| a | fr(f, i, true));
                Shape { rf: v | xmtrx, ..s(FE).ex(fpc) }
                    .def(fr(f, b, false) | fr(f, b + 1, false), 5)
                    .def3(fr(f, b + 2, false), 6, 6, 5)
                    .def3(fr(f, b + 3, false), 7, 7, 6)
                    .def(fps, 8)
                    .lock(2, 5)
                    .wr(5)
            }
            FOp::Fsca => s(FE)
                .ex(fpul | fpc)
                .def3(fr(f, n & 14, false), 6, 6, 5)
                .def3(fr(f, n | 1, false), 7, 7, 6)
                .lock(2, 5)
                .wr(5),
            FOp::Fsrra => Shape { rf: frn, ..s(FE).ex(fpc).def3(frn, 6, 6, 5).def(fps, 7).lock(2, 4).wr(4) },
            _ => s(FE),
        },
        // Double precision: operands from the register file, F1 held for the second pass.
        _ => {
            let (dn, dm) = (dr(f, n), dr(f, m));
            match op {
                FOp::Fadd | FOp::Fsub | FOp::Fmul => {
                    ddef(Shape { rf: dn | dm, ..s(FE).ex(fpc) }, n, 7).def(fps, 9).lock(1, 6).wr(6)
                }
                // FMAC, FIPR, FTRV, FSCA and FSRRA are not defined for doubles.
                FOp::Fmac | FOp::Fimac | FOp::Fipr | FOp::Ftrv | FOp::Fsca | FOp::Fsrra => s(FE).ex(fpc),
                FOp::Float | FOp::Fcnvsd => {
                    ddef(Shape { rf: fpul, ..s(FE).ex(fpc) }, n, 3).def(fps, 5).lock(1, 2).wr(2)
                }
                FOp::Ftrc | FOp::Fcnvds => {
                    Shape { rf: dm, ..s(FE).ex(fpc) }.def(fpul, 4).def(fps, 5).lock(1, 2).wr(2)
                }
                FOp::FcmpEq | FOp::FcmpGt => {
                    Shape { rf: dn | dm, fe: true, ..Shape::co(2).ex(fpc) }.def(T, 3).def(fps, 5).lock(1, 2)
                }
                FOp::Fdiv => {
                    Shape { rf: dn | dm, f3: 21, ..ddef(s(FE).ex(fpc), n, 24).def(fps, 26).lock(22, 24).wr(24) }
                }
                FOp::Fsqrt => {
                    Shape { rf: dn, f3: 20, ..ddef(s(FE).ex(fpc), n, 23).def(fps, 25).lock(21, 23).wr(23) }
                }
                _ => s(FE),
            }
        }
    }
}

// ----- the performance counters ---------------------------------------------------------

pub const PMCR1: u32 = 0xFF00_0084;
pub const PMCR2: u32 = 0xFF00_0088;
pub const PMCTR1H: u32 = 0xFF10_0004;
pub const PMCTR2L: u32 = 0xFF10_0010;

/// PMCR event modes (KOS's `dc/perfctr.h` has the full list).
pub mod mode {
    pub const OC_READ: usize = 0x01;
    pub const OC_WRITE: usize = 0x02;
    pub const OC_READ_MISS: usize = 0x04;
    pub const OC_WRITE_MISS: usize = 0x05;
    pub const IC_MISS: usize = 0x08;
    pub const OC_ACCESS: usize = 0x0E;
    pub const OC_MISS: usize = 0x0F;
    pub const BRANCH: usize = 0x10;
    pub const BRANCH_TAKEN: usize = 0x11;
    pub const SUBROUTINE: usize = 0x12;
    /// Issue cycles: a pair counts once.
    pub const ISSUE: usize = 0x13;
    pub const PAIR: usize = 0x14;
    pub const FPU_ISSUE: usize = 0x15;
    pub const INTERRUPT: usize = 0x16;
    pub const TRAPA: usize = 0x18;
    pub const IC_FILL: usize = 0x21;
    pub const OC_FILL: usize = 0x22;
    pub const TIME: usize = 0x23;
    pub const HOLD_IC: usize = 0x24;
    pub const HOLD_OC: usize = 0x25;
    pub const WAIT_BRANCH: usize = 0x27;
    pub const WAIT_REG: usize = 0x28;
    pub const WAIT_FPU: usize = 0x29;
}

/// The two performance counters. Each counts one event mode while PMCR's two enable
/// bits are set; mode 0x23 counts CPU cycles (12 a cycle with `PMCLK` set).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Pmu {
    pub pmcr: [u16; 2],
    /// The count when the counter last started, stopped or changed mode, and the event
    /// total at that moment.
    acc: [u64; 2],
    base: [u64; 2],
}

impl Default for Pmu {
    fn default() -> Self {
        Self { pmcr: [0; 2], acc: [0; 2], base: [0; 2] }
    }
}

impl Pmu {
    const RUN: u16 = 0xC000;
    const CLR: u16 = 0x2000;
    const PMCLK: u16 = 0x0100;

    fn running(&self, i: usize) -> bool {
        self.pmcr[i] & Self::RUN == Self::RUN
    }
}

// ----- the pipeline ---------------------------------------------------------------------

/// Why an instruction issued later than the pipeline alone would have let it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Reg,
    Fpu,
}

/// How much of a program's time its blocks decide on their own. A block runs from a
/// branch's target, or from the instruction after a branch, to the next branch and its
/// delay slot. Each is also put through a pipeline that starts empty, which is what a
/// translator could work out once for the block; the rest is the bus, exceptions, and
/// what one block leaves in the pipeline for the next.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default)]
pub struct BlockStats {
    pub blocks: u64,
    pub instructions: u64,
    /// The blocks' cycles from an empty pipeline, summed.
    pub fixed: u64,
    /// Blocks that ran with no exception, interrupt or sleep in them, how many of them
    /// took another number of cycles than that (bus holds apart), and the cycles more
    /// and fewer.
    pub compared: u64,
    pub differ: u64,
    pub more: u64,
    pub fewer: u64,
    /// Cycles from an exception or interrupt to its handler's first instruction.
    pub entry: u64,
    /// Cycles the bus held the pipeline for, and those of them that were
    /// instruction-cache misses.
    pub held: u64,
    pub fetch: u64,
    /// Cycles code with no cache was waited for.
    pub starved: u64,
    /// Cycles asleep.
    pub idle: u64,
    /// All the cycles there were.
    pub total: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct Shadow {
    pipe: Pipeline,
    stats: BlockStats,
    /// A block is under way; the real pipeline's cycle at its first issue.
    open: bool,
    start: u64,
    /// Something other than its instructions took time in it.
    broken: bool,
    /// The block ends before the next instruction (1) or after it (2).
    ending: u8,
}

/// The cycle a shadow block starts in.
const SHADOW_START: u64 = 64;

impl Shadow {
    fn close(&mut self, real: Option<u64>) {
        if !self.open {
            return;
        }
        self.open = false;
        let cost = self.pipe.next.max(self.pipe.redirect.unwrap_or(0)) - SHADOW_START;
        self.stats.blocks += 1;
        self.stats.fixed += cost;
        if let (Some(real), false) = (real, self.broken) {
            let took = real - self.start;
            self.stats.compared += 1;
            self.stats.differ += (took != cost) as u64;
            self.stats.more += took.saturating_sub(cost);
            self.stats.fewer += cost.saturating_sub(took);
        }
    }

    /// The instruction the real pipeline has just issued in its cycle `real`.
    fn feed(&mut self, real: u64, sh: &Shape, w: u16, at: u32) {
        if self.ending == 1 || !self.open {
            let target = self.open && self.pipe.redirect.is_some();
            self.close(Some(real));
            self.pipe.clear(SHADOW_START);
            if target {
                self.pipe.redirect = Some(SHADOW_START);
            }
            (self.open, self.start, self.broken, self.ending) = (true, real, false, 0);
        } else if self.ending == 2 {
            self.ending = 1;
        }
        let c = self.pipe.place(sh, at, true);
        self.pipe.last = *sh;
        self.pipe.results(sh, c);
        self.stats.instructions += 1;
        // A conditional branch ends its block whether it is taken or not.
        if w & 0xF900 == 0x8900 {
            self.ending = if w & 0x0400 != 0 { 2 } else { 1 };
        }
    }
}

/// Event totals still to be added to [`Pipeline::events`]: the fast core's generated code
/// counts, for a way out of a block that counts several events, how often the way's set
/// of events was taken (one count for all of them), and whoever reads a total adds the
/// sets' shares ([`Pipeline::event_totals`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct EventSets {
    /// Which table this is (0: none yet): code generated with one table's numbers runs
    /// only with that table, as long as it has those numbers.
    token: u64,
    sets: Vec<Vec<(u8, u64)>>,
    counts: Vec<u64>,
    #[serde(with = "crate::state::sorted_map")]
    index: std::collections::HashMap<Vec<(u8, u64)>, u32>,
}

impl EventSets {
    /// How many sets a table holds (its counts never move).
    const MAX: usize = 4096;

    /// The number of the set `events` (each a mode and how many), entered if it is new;
    /// `None` when the table is full.
    pub fn intern(&mut self, events: &[(u8, u64)]) -> Option<u32> {
        if let Some(&i) = self.index.get(events) {
            return Some(i);
        }
        if self.sets.len() == Self::MAX {
            return None;
        }
        if self.token == 0 {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            self.token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.counts = vec![0; Self::MAX];
        }
        let i = self.sets.len() as u32;
        self.sets.push(events.to_vec());
        self.index.insert(events.to_vec(), i);
        Some(i)
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn len(&self) -> usize {
        self.sets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    /// Where the sets' counts are (one `u64` each, in the order of their numbers).
    pub fn counts_ptr(&mut self) -> *mut u64 {
        self.counts.as_mut_ptr()
    }

    /// What the sets counted so far add to each mode's total.
    fn add_to(&self, totals: &mut [u64; 64]) {
        for (s, &c) in self.sets.iter().zip(&self.counts) {
            if c != 0 {
                for &(m, d) in s {
                    totals[m as usize] = totals[m as usize].wrapping_add(d.wrapping_mul(c));
                }
            }
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Pipeline {
    /// Block statistics, if they are being kept.
    shadow: Option<Box<Shadow>>,
    /// The cycle of the last issue.
    cyc: u64,
    /// The first cycle the next issue cycle can be: `cyc` plus the slots taken.
    next: u64,
    /// The group and address of an instruction that issued alone in `cyc` and can take
    /// a partner.
    open: Option<(Group, u32)>,
    /// Whether `cyc` is in the issue count yet (an annulled instruction is not).
    counted: bool,
    /// After a taken branch: the first cycle its target can issue in.
    redirect: Option<u64>,
    /// The next instruction is that branch's delay slot.
    slot: bool,
    /// The first cycle an instruction reading each register can issue: forwarded, from
    /// the register file, and as a store's data.
    #[serde(with = "crate::state::arr")]
    ready: [u64; res::COUNT],
    #[serde(with = "crate::state::arr")]
    filed: [u64; res::COUNT],
    #[serde(with = "crate::state::arr")]
    store: [u64; res::COUNT],
    /// The first cycle an instruction writing each register can issue.
    #[serde(with = "crate::state::arr")]
    write: [u64; res::COUNT],
    /// The registers whose entry in each of the four tables above has been set since the
    /// pipeline was last empty: every entry outside them is 0. So emptying the pipeline and
    /// looking for what is still on its way ([`Pipeline::carry_into`]) go over these alone.
    live: [u64; 4],
    /// Cycles F1 is locked (first, last), in no order.
    f1: [(u64, u64); 4],
    /// The first cycle another divide or root can issue.
    f3: u64,
    /// Cycles the bus has held the pipeline.
    held: u64,
    /// Bus waits [`Pipeline::issue_static`] has found (for a translator).
    static_held: u64,
    /// After an RTE: the first cycle a TRAPA or a faulting access can start its
    /// exception. An instruction issued before it that reaches for memory does so
    /// twice, two cycles apart (`e_trapa_ld4` and its kin): `replay` until one has.
    exc_ready: u64,
    replay: bool,
    /// The instruction that opened the last issue cycle waited for an operand, and the
    /// pending redirect is a branch's that issued beside it: its target, if it misses,
    /// reaches the issue [`TARGET_LATE`] cycles late (`hil/tests/fill_after_stall`).
    waited: bool,
    target_late: bool,
    /// The RTE just issued was made with SR.BL set (in a handler): a TRAPA or faulting
    /// access just after its return waits (`exc_ready`). One made with BL clear is not
    /// followed by that wait (`hil/tests/mmu_user`). From `issue` to `taken`.
    #[serde(skip)]
    rte_bl: bool,
    /// Instructions issued since the last whose access to one of the CPU's own registers
    /// (P4) held the pipeline, up to 255. A branch issued within [`EARLY_WINDOW`] of it was
    /// in the fetch queue while the pipeline was held, and has its target fetched early
    /// enough that a target at 2 modulo 4 that hits has the word after it in, and pairs
    /// (`fetch_early`; `hil/tests/fetch_hold`: after a read of MMUCR or a write of PTEH,
    /// with 0 to 2 instructions between; after a hit or an operand's wait (a load's use,
    /// the multiplier) the target issues alone; `fetch_map`, `fetch_queue`, `fetch_phase`:
    /// every call right after the performance counter's read). The console does the same
    /// after a miss in the operand cache or a load through P2 (`fetch_hold`); that is not
    /// modelled (generated code takes those holds inline).
    held_ago: u8,
    /// The access being made is to one of the CPU's own registers (from `p4_read` or
    /// `p4_write` to `done`).
    #[serde(skip)]
    p4_made: bool,
    /// From `taken` to the target's fetch, and from that to its issue (`place`).
    fetch_early: bool,
    #[serde(skip)]
    target_early: bool,
    /// The instruction issuing, for the class of an access it makes to a TLB or cache
    /// array ([`Bsc::array`](super::bsc::Bsc::array)): its address, whether it issued
    /// second in its cycle, the address of the one it issued with, and whether it is a
    /// branch's target issued alone.
    #[serde(skip)]
    array_issue: (u32, bool, u32, bool),
    /// An array access (at this address) issued first in its cycle: what issues next
    /// says its class.
    array_first: Option<u32>,
    /// An array access issued in this issue cycle with the other half of its word: what
    /// issues in the next cycle says its class (`array_seen`: one instruction has).
    array_pair: Option<u64>,
    array_seen: bool,
    /// The instruction issuing does so in a slow array access's window, and the branch
    /// taken last did: its target waits for the window's end.
    #[serde(skip)]
    array_in: bool,
    array_waits: bool,
    /// The fetch being made is a late target's ([`TARGET_LATE`]): its data reaches the
    /// issue this much later than the fill brings it in (from `fetch` to `issue`).
    #[serde(skip)]
    data_late: u64,
    /// The address being fetched.
    fetching: u32,
    /// When the instruction-cache fill last made has its whole line in.
    ifill_end: u64,
    /// The cycle the last instruction to make an operand access issued in, and
    /// whether as the second of two.
    mem_at: u64,
    mem_second: bool,
    /// The instruction last placed joined the one before it.
    second: bool,
    /// Cycles spent asleep with the clock stopped, and whether it is stopped now.
    asleep: u64,
    dozing: bool,
    /// Event totals by PMCR mode (the bus's own are in [`BusPerf`]), but for what `ev`
    /// still holds: [`Pipeline::event_totals`] has them whole.
    #[serde(with = "crate::state::arr")]
    pub events: [u64; 64],
    // (Folded into `events` before a save: [`Pipeline::fold_events`].)
    #[serde(skip)]
    pub ev: EventSets,
    pub pmu: Pmu,
    /// The shape of the instruction last issued.
    last: Shape,
    /// The cycles (bus holds included) the last eight instructions issued in, oldest
    /// first from `recent_at`.
    recent: [u64; 8],
    recent_at: usize,
    /// Where the fetch last started afresh, at a branch's target or after a miss: the
    /// cycle and the address of the word fetched then. It takes a word a cycle from there.
    fetch_from: (u64, u32),
    /// [`shape`] of every opcode met so far: by opcode, and for the FPU's (0xFnnn) by
    /// FPSCR's PR, SZ and FR as well. `slots` is 0 where nothing is known yet.
    shapes: Vec<Shape>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            shadow: None,
            cyc: 0,
            next: 0,
            open: None,
            counted: true,
            redirect: None,
            slot: false,
            ready: [0; res::COUNT],
            filed: [0; res::COUNT],
            store: [0; res::COUNT],
            write: [0; res::COUNT],
            live: [0; 4],
            f1: [(0, 0); 4],
            f3: 0,
            held: 0,
            static_held: 0,
            exc_ready: 0,
            replay: false,
            waited: false,
            target_late: false,
            data_late: 0,
            rte_bl: true,
            held_ago: u8::MAX,
            p4_made: false,
            fetch_early: false,
            target_early: false,
            array_issue: (0, false, 0, false),
            array_first: None,
            array_pair: None,
            array_seen: false,
            array_in: false,
            array_waits: false,
            fetching: 0,
            ifill_end: 0,
            mem_at: 0,
            mem_second: false,
            second: false,
            asleep: 0,
            dozing: false,
            events: [0; 64],
            ev: EventSets::default(),
            pmu: Pmu::default(),
            last: Shape::new(Group::MT),
            recent: [0; 8],
            recent_at: 0,
            fetch_from: (0, 0),
            shapes: vec![Shape { slots: 0, ..Shape::new(Group::MT) }; 0xF000 + 0x1000 * 8],
        }
    }

    /// Keep [`BlockStats`] from here on.
    pub fn track_blocks(&mut self) {
        let mut pipe = Pipeline::new();
        pipe.shapes = Vec::new();
        self.shadow = Some(Box::new(Shadow { pipe, stats: BlockStats::default(), open: false, start: 0, broken: false, ending: 0 }));
    }

    pub fn block_stats(&self) -> Option<BlockStats> {
        self.shadow.as_ref().map(|s| BlockStats { held: self.held, idle: self.asleep, total: self.now(), ..s.stats })
    }

    /// An empty pipeline whose next issue is in cycle `first`.
    fn clear(&mut self, first: u64) {
        (self.cyc, self.next, self.open, self.counted) = (first - 1, first, None, true);
        (self.redirect, self.slot, self.second, self.target_late) = (None, false, false, false);
        let live = std::mem::take(&mut self.live);
        for (table, m) in [&mut self.ready, &mut self.filed, &mut self.store, &mut self.write].into_iter().zip(live) {
            for r in Self::bits(m) {
                table[r] = 0;
            }
        }
        self.f1 = [(0, 0); 4];
        self.f3 = 0;
    }

    fn shape(&mut self, w: u16, op: Op, f: u32) -> Shape {
        let i = if w < 0xF000 { w as usize } else { 0xF000 + (w as usize & 0xFFF) * 8 + (f >> 19 & 7) as usize };
        if self.shapes[i].slots == 0 {
            self.shapes[i] = shape(op, f);
        }
        self.shapes[i]
    }

    /// The CPU cycle of the last issue: pipeline time plus what the bus held it for.
    pub fn now(&self) -> u64 {
        self.cyc + self.held
    }

    /// Let `n` cycles pass with nothing issued (the CPU asleep): its clock is stopped,
    /// so the performance counters do not count them, as time or as anything else.
    pub fn skip(&mut self, n: u64) {
        // The clock runs on for a few cycles after the SLEEP.
        let awake = if self.dozing { 0 } else { n.min(SLEEP_ENTRY) };
        self.dozing = true;
        self.asleep += n - awake;
        if let Some(s) = &mut self.shadow {
            s.broken = true;
        }
        self.cyc += n;
        self.next = self.next.max(self.cyc);
        self.open = None;
    }

    /// Whether the next instruction could be the second of the current issue cycle: an
    /// interrupt is not taken between the two of a pair, or between a branch and its
    /// slot.
    pub fn mid_pair(&mut self, cpu: &Cpu, w: u16, op: Op) -> bool {
        if self.slot {
            return true;
        }
        if self.redirect.is_some() {
            return false;
        }
        let sh = self.shape(w, op, cpu.fpscr);
        let (need, _) = self.need(&sh);
        self.joins(&sh, need)
    }

    /// An interrupt is accepted in place of the instruction `next` (its opcode, decoded),
    /// or with none wakes the CPU from SLEEP, which takes [`WAKE`] cycles more.
    pub fn interrupt(&mut self, cpu: &Cpu, next: Option<(u16, Op)>) {
        let mut c = self.next.max(self.redirect.unwrap_or(0));
        // The instructions that would have issued in the two cycles it takes to turn
        // the pipeline round are in the count of issue cycles all the same: two on a
        // sled of ADDs, one on one of two-cycle instructions, none where the next was
        // waiting for a divide (the probe's counts with the sled's index taken off).
        let squashed = match next {
            Some((w, op)) => {
                let sh = self.shape(w, op, cpu.fpscr);
                let (need, _) = self.need(&sh);
                if need > c + 1 {
                    0
                } else if need > c || sh.slots > 1 {
                    1
                } else {
                    2
                }
            }
            None => {
                self.dozing = false;
                c += WAKE;
                2
            }
        };
        // A load still on its way holds the entry up: the handler starts no sooner
        // than eleven cycles after it issued, or ten if it was the second of its cycle
        // (the probe's sleds of loads and of ADD, load pairs: 22 and 21 cycles to the
        // handler's third instruction where a sled of ADDs has 18).
        let first = (c + INTERRUPT_ENTRY).max(self.mem_at + INTERRUPT_AFTER_ACCESS - self.mem_second as u64);
        if let Some(s) = &mut self.shadow {
            s.close(None);
            s.stats.entry += first - self.next.min(first);
        }
        self.enter(first);
        self.events[mode::INTERRUPT] += 1;
        self.events[mode::ISSUE] += squashed;
    }

    /// Exception entry: the handler's first instruction issues in cycle `first`.
    fn enter(&mut self, first: u64) {
        (self.redirect, self.slot, self.target_late) = (None, false, false);
        // (A handler's first instruction comes after no access: the entry refetched.)
        (self.held_ago, self.fetch_early, self.p4_made) = (u8::MAX, false, false);
        self.array_waits = false;
        self.cyc = first - 1;
        self.next = first;
        self.open = None;
        self.counted = true;
        // SSR and SPC can be read two cycles in (an RTE or an STC before that waits).
        for r in [res::SSR, res::SPC, res::SGR] {
            self.ready[r as usize] = first + 2;
            self.live[0] |= 1 << r;
        }
    }

    fn bits(mut m: u64) -> impl Iterator<Item = usize> {
        std::iter::from_fn(move || {
            (m != 0).then(|| {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                i
            })
        })
    }

    /// The first cycle `sh` can issue in by what it reads and the FPU's stages, and
    /// which of the two kinds of wait that is.
    fn need(&self, sh: &Shape) -> (u64, Wait) {
        let (mut reg, mut fpu) = (0u64, 0u64);
        let mut see = |r: usize, at: u64| {
            if res::FPU >> r & 1 != 0 {
                fpu = fpu.max(at)
            } else {
                reg = reg.max(at)
            }
        };
        for r in Self::bits(sh.ex) {
            see(r, self.ready[r]);
        }
        for r in Self::bits(sh.rf) {
            see(r, self.filed[r]);
        }
        for r in Self::bits(sh.st) {
            see(r, self.store[r]);
        }
        for r in Self::bits(sh.late) {
            see(r, self.ready[r].saturating_sub(2));
        }
        if sh.f3 != 0 {
            fpu = fpu.max(self.f3);
        }
        for r in Self::bits(sh.writes) {
            fpu = fpu.max(self.write[r]);
        }
        if reg > fpu { (reg, Wait::Reg) } else { (fpu, Wait::Fpu) }
    }

    /// The first cycle from `c` on in which an FPU operation finds F1 free the cycle after.
    fn f1_free(&self, mut c: u64) -> u64 {
        loop {
            match self.f1.iter().find(|l| l.0 <= c + 1 && c + 1 <= l.1) {
                Some(l) => c = l.1,
                None => return c,
            }
        }
    }

    /// Whether `sh`, able to issue from `need` on, issues beside the instruction that
    /// has the current cycle to itself.
    fn joins(&self, sh: &Shape, need: u64) -> bool {
        match self.open {
            // An instruction at the end of a 1 KB page does not issue with the next.
            Some((g, at)) => {
                pairs(g, sh.group)
                    && need <= self.cyc
                    && at & 0x3FE != 0x3FE
                    && (!sh.fe || self.f1_free(self.cyc) == self.cyc)
            }
            None => false,
        }
    }

    /// Issue an instruction of this shape at `at`; `real` unless it is annulled.
    fn place(&mut self, sh: &Shape, at: u32, real: bool) -> u64 {
        // A branch's target waits for the redirect; its slot does not.
        let target = if self.slot {
            self.slot = false;
            None
        } else {
            self.redirect.take()
        };
        if target.is_some() {
            self.open = None;
            // Its fetch, late or not, has been made.
            self.target_late = false;
        }
        let (need, why) = if real { self.need(sh) } else { (0, Wait::Reg) };
        self.second = self.joins(sh, need);
        if self.second {
            self.open = None;
            if real {
                self.events[if self.counted { mode::PAIR } else { mode::ISSUE }] += 1;
                self.counted = true;
            }
            return self.cyc;
        }
        let from = self.next.max(target.unwrap_or(0));
        let mut c = from.max(need);
        let mut why = why;
        if sh.fe && real {
            let free = self.f1_free(c);
            if free != c {
                (c, why) = (free, Wait::Fpu);
            }
        }
        self.events[mode::WAIT_BRANCH] = self.events[mode::WAIT_BRANCH].wrapping_add(from - self.next);
        self.events[if why == Wait::Reg { mode::WAIT_REG } else { mode::WAIT_FPU }] += c - from;
        self.cyc = c;
        self.next = c + sh.slots as u64;
        self.waited = c > from;
        // A target at an address 2 modulo 4 issues alone: the word after it is not in yet,
        // unless the target was fetched early.
        let alone = target.is_some() && at & 2 != 0 && !std::mem::take(&mut self.target_early);
        self.open = (sh.slots == 1 && sh.group != Group::CO && !alone).then_some((sh.group, at));
        self.counted = real;
        if real {
            self.events[mode::ISSUE] += 1;
        }
        c
    }

    fn count(&self, i: usize, bus: &BusPerf) -> u64 {
        self.pmu.acc[i] + if self.pmu.running(i) { self.total(i, bus).wrapping_sub(self.pmu.base[i]) } else { 0 }
    }

    /// Each counter's PMCR and count, as a read of it would find them (`bus` the caches'
    /// counts, [`super::Bus::perf`]).
    pub fn counter_values(&self, bus: &BusPerf) -> [(u16, u64); 2] {
        [0, 1].map(|i| (self.pmu.pmcr[i], self.count(i, bus)))
    }

    /// Whether a performance counter runs: only then is an event total read (a counter's
    /// count is its total since it started).
    pub fn counting(&self) -> bool {
        self.pmu.running(0) || self.pmu.running(1)
    }

    /// Move what the event sets have counted into [`Pipeline::events`], their counts
    /// back to 0: no total changes, and code counting into the sets goes on doing so. A
    /// save state then holds the totals alone, however they were counted.
    pub fn fold_events(&mut self) {
        self.ev.add_to(&mut self.events);
        self.ev.counts.iter_mut().for_each(|c| *c = 0);
    }

    /// Every mode's event total: `events` and what the sets counted ([`EventSets`]).
    pub fn event_totals(&self) -> [u64; 64] {
        let mut t = self.events;
        self.ev.add_to(&mut t);
        t
    }

    /// The running total of the event counter `i` is set to.
    fn total(&self, i: usize, bus: &BusPerf) -> u64 {
        let m = (self.pmu.pmcr[i] & 0x3F) as usize;
        let event = |m: usize| self.event_totals()[m];
        match m {
            mode::TIME => (self.now() - self.asleep) * if self.pmu.pmcr[i] & Pmu::PMCLK != 0 { 12 } else { 1 },
            mode::HOLD_IC => bus.hold_ic + event(m),
            mode::HOLD_OC => bus.hold_oc + event(m),
            mode::IC_MISS => bus.ic_miss,
            mode::OC_MISS => bus.oc_miss,
            mode::IC_FILL => bus.ic_fill,
            mode::OC_FILL => bus.oc_fill,
            mode::OC_READ => bus.oc_read,
            mode::OC_WRITE => bus.oc_write,
            mode::OC_ACCESS => bus.oc_read + bus.oc_write + event(m),
            mode::OC_READ_MISS => bus.oc_read_miss,
            mode::OC_WRITE_MISS => bus.oc_write_miss,
            _ => event(m),
        }
    }
}

/// Cycles from the instruction an interrupt replaces to the handler's first.
const INTERRUPT_ENTRY: u64 = 6;
const INTERRUPT_AFTER_ACCESS: u64 = 11;
/// Cycles more from an interrupt to its handler when it wakes the CPU from SLEEP, and
/// cycles from a SLEEP to the clock stopping. Between the two the cycle counter stands
/// still: a SLEEP and its wake-up read as 44 cycles however long the sleep (the probe's
/// `mode=1` lines; the console's figure wanders from 40 to 60 in fours from one run to
/// the next, and the count its handler reads from the timer by one, so these are its
/// usual ones).
const WAKE: u64 = 16;
const SLEEP_ENTRY: u64 = 12;
/// Cycles an access to one of the CPU's own P4 registers holds the pipeline, as any
/// on-chip register does.
const P4_HOLD: u64 = 2;
/// The fetch runs ahead of the issue by this many instructions when the pipeline issues
/// slower than two a cycle (it fetches two a cycle), so an instruction-cache miss costs
/// less than the fill takes: 14 cycles at two instructions a cycle, 10 at one, none
/// below one in three (the cold runs of the timing suite).
pub const FETCH_QUEUE: usize = 5;
/// A taken branch turns the fetch this many cycles after it issues: a word the fetch
/// has reached by then is fetched ([`Timer::ahead`]; `hil/tests/fill_target`).
pub const AHEAD_TURN: u64 = 1;

impl Pipeline {
    /// What an instruction of shape `sh` issued in cycle `c` leaves for those behind it.
    fn results(&mut self, sh: &Shape, c: u64) {
        for d in sh.defs.iter().filter(|d| d.regs != 0) {
            self.live[0] |= d.regs;
            self.live[1] |= d.regs;
            self.live[2] |= d.regs;
            for r in Self::bits(d.regs) {
                // A slow result lands after an instruction behind it has written the
                // same register: readers wait for every write under way, not the last
                // one issued (`q_ld_mov_add`, `q_mull_mov`, `w_float_fldi_fmov`).
                self.ready[r] = self.ready[r].max(c + d.lat as u64);
                self.filed[r] = self.filed[r].max(c + d.rf as u64);
                self.store[r] = self.store[r].max(c + d.st as u64);
            }
        }
        if sh.wr != 0 {
            self.live[3] |= sh.writes;
            for r in Self::bits(sh.writes) {
                self.write[r] = self.write[r].max(c + sh.wr as u64);
            }
        }
        if let Some((a, b)) = sh.f1 {
            // In place of the lock that ends first: one long past if there is one, never
            // a live lock while a spent one is kept (a divide's rounding pass outlasts
            // the short locks issued after it). Which slot holds which does not matter
            // to `f1_free`, so a state rebuilt from its live locks ([`Carry`]) times
            // alike.
            let i = (0..4).min_by_key(|&i| self.f1[i].1).unwrap();
            self.f1[i] = (c + a as u64, c + b as u64);
        }
        if sh.f3 != 0 {
            self.f3 = c + sh.f3 as u64;
        }
        if sh.refetch {
            (self.redirect, self.slot) = (Some(self.next), false);
        }
    }
}

// ----- for a translator --------------------------------------------------------------

/// What the pipeline holds that bears on the instructions still to come, counted from
/// the cycle of the last issue: what one block leaves for the next. Times already past
/// are dropped (they hold nothing up), so two states that would time every later
/// instruction alike are equal. Bus state is not in it: the bus model keeps its own.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Carry {
    /// `next` past the last issue cycle.
    next: u8,
    /// The group of an instruction that has its cycle to itself and can take a
    /// partner, and whether it is the last of a 1 KB page (then it cannot).
    open: Option<(Group, bool)>,
    /// After a taken branch: the redirect, and whether the next instruction is its slot.
    redirect: Option<u8>,
    slot: bool,
    counted: bool,
    /// Register results still on their way: (resource, table, cycles), table 0 for
    /// forwarded, 1 from the register file, 2 a store's data, 3 the next write.
    regs: Vec<(u8, u8, u8)>,
    /// F1 locks still to come, and the divider.
    f1: Vec<(u8, u8)>,
    f3: u8,
    /// The last operand access, up to the [`INTERRUPT_AFTER_ACCESS`] cycles that can
    /// still matter, and whether it was the second of its cycle.
    mem: u8,
    mem_second: bool,
    /// After an RTE: when the two cycles after its return are over ([`Timer::access`]).
    exc: Option<u8>,
    /// Whether an access before then is still to be made twice (no access since the RTE).
    /// A TRAPA or faulting access waits for `exc` either way ([`Timer::exception`]).
    replay: bool,
    /// The last issue cycle's first instruction waited for an operand; the pending
    /// branch target, if it misses, reaches the issue [`TARGET_LATE`] cycles late.
    waited: bool,
    target_late: bool,
}

impl Carry {
    /// Whether the last instruction issued has its cycle to itself and can take the next
    /// one in memory as its partner.
    pub fn open(&self) -> bool {
        self.open.is_some() && self.redirect.is_none()
    }

    /// This state with `other`'s last operand access: for a translator that counted an
    /// access the pipeline does not (one to the CPU's own registers, at 0xFF000000 and
    /// up), and has timed the block again without it.
    pub fn with_access_of(&self, other: &Carry) -> Carry {
        Carry { mem: other.mem, mem_second: other.mem_second, ..self.clone() }
    }

    /// If the next instruction is not a branch's target: the cycle, after the last issue,
    /// it would issue in with nothing holding it, which its fetch is counted back from
    /// ([`Timer::fetch`]).
    pub fn fetch_due(&self) -> u8 {
        if self.open.is_some() { 0 } else { self.next }
    }

    /// If the next instruction is a branch's target (not a delay slot): the cycle, after
    /// the last issue, its fetch is due ([`Timer::fetch`] starts the fetch afresh there,
    /// a cycle before).
    pub fn target_due(&self) -> Option<u8> {
        match self.redirect {
            Some(r) if !self.slot => Some(r.max(self.next)),
            _ => None,
        }
    }

    /// The same state with the target's fetch due later (the instruction cache was busy
    /// with a fill: [`Timer::fetch`]), `due` cycles after the last issue.
    /// Whether the pending target's fetch starts [`TARGET_LATE`] cycles after
    /// [`Carry::target_due`]'s cycle before.
    pub fn target_late(&self) -> bool {
        self.target_late
    }

    pub fn with_target_due(&self, due: u8) -> Carry {
        Carry { redirect: Some(due), ..self.clone() }
    }
}

/// A taken branch that issues as the second of a pair whose first waited for an operand
/// (a load's use, `STS MACL`'s, `TST` of a loaded value), its target not in the
/// instruction cache: the line is filled as any target's, but the target reaches the
/// issue this many cycles after its word is in (two after the line is), and the fetch
/// runs on from it then (`hil/tests/fill_after_stall`: `MOV.L; ADD R3,R1; BT` 36 cycles
/// against 32 with no wait; `hil/tests/fill_target`: with the next line cold as well,
/// the line after is filled as soon as with no wait, and a target late in its line
/// costs no more than with none; `hil/tests/fetch_early`: a load at the target).
pub const TARGET_LATE: u64 = 8;
/// How many instructions after one whose access held the pipeline a branch has its target
/// fetched early (`Pipeline::held_ago`; `hil/tests/fetch_hold`: with 0 to 2 instructions
/// between, so the branch the third after at the latest).
pub const EARLY_WINDOW: u8 = 3;

/// When a branch target due at `due` is fetched, with the last line the instruction cache
/// filled all in by `ifill_end`: while a line is being filled the cache answers for no
/// other, and the target is looked up again when it is in, hit or miss (`j_far2`), due
/// four cycles after. A target due the cycle before that, its line to be filled, starts
/// its fill then (`j_pre6`), while one that is in the cache (`hit`) waits all the same
/// (`hil/tests/fetch_early`: an RTS a cycle later after a cold body returns later, not
/// sooner; a lookup two cycles later fits as well).
#[inline]
pub fn target_due(due: u64, ifill_end: u64, hit: bool) -> u64 {
    if due < ifill_end + 3 + hit as u64 { ifill_end + 4 } else { due }
}

/// The cycle a pipeline restored from a [`Carry`] last issued in.
pub const CARRY_BASE: u64 = 1 << 20;

/// What the instruction fetch keeps from one instruction to the next, beside a
/// [`Carry`]: it matters only when the instruction cache misses, or just after it has.
/// Times are the pipeline's (bus holds included).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FetchState {
    /// The cycles the last eight instructions issued in, oldest first.
    pub recent: [u64; 8],
    /// Where the fetch last started afresh: the cycle, and the word it fetched then.
    pub from: (u64, u32),
    /// When the last instruction-cache fill has its whole line in.
    pub ifill_end: u64,
}

impl Pipeline {
    /// The state the next instructions issue from ([`Carry`]).
    pub fn carry(&self) -> Carry {
        let mut k = Carry::default();
        self.carry_into(&mut k);
        k
    }

    /// [`Pipeline::carry`] into `k`, reusing its storage (for a translator that looks the
    /// state up after every step it hands to the interpreter).
    pub fn carry_into(&self, k: &mut Carry) {
        let c = self.cyc;
        let rel = |t: u64| t.saturating_sub(c).min(255) as u8;
        k.regs.clear();
        for (kind, table) in [&self.ready, &self.filed, &self.store, &self.write].into_iter().enumerate() {
            // Only an entry set since the pipeline was empty can be after `c`.
            for r in Self::bits(self.live[kind]) {
                if table[r] > c {
                    k.regs.push((r as u8, kind as u8, rel(table[r])));
                }
            }
        }
        k.f1.clear();
        k.f1.extend(self.f1.iter().filter(|l| l.1 > c).map(|l| (rel(l.0), rel(l.1))));
        k.f1.sort_unstable();
        k.f1.dedup();
        // The last access as cycles before the last issue (none that can still matter: 0),
        // the same at any clock: at a clock under INTERRUPT_AFTER_ACCESS too, so that a
        // state taken there times a block alike when it is put back elsewhere.
        let since = c.saturating_sub(self.mem_at);
        let recent = since <= INTERRUPT_AFTER_ACCESS;
        k.next = rel(self.next);
        k.open = self.open.map(|(g, at)| (g, at & 0x3FE == 0x3FE));
        k.redirect = self.redirect.map(rel);
        k.slot = self.slot;
        k.counted = self.counted;
        k.f3 = rel(self.f3);
        k.mem = if recent { (INTERRUPT_AFTER_ACCESS - since) as u8 } else { 0 };
        k.mem_second = self.mem_second && recent;
        k.exc = (self.exc_ready > c).then(|| rel(self.exc_ready));
        k.replay = self.replay && self.exc_ready > c;
        k.waited = self.waited && self.open.is_some();
        k.target_late = self.target_late && self.redirect.is_some();
    }

    /// Put the pipeline in state `k`, its last issue in cycle [`Pipeline::cycle`]'s
    /// `CARRY_BASE`; nothing is held by the bus.
    pub fn set_carry(&mut self, k: &Carry) {
        self.set_carry_at(k, CARRY_BASE, 0);
    }

    /// Put the pipeline in state `k` with its last issue in cycle `cyc` and `held` cycles
    /// of bus holds behind it (for a translator handing the clock back to the
    /// interpreter). Event totals, the counters, sleep and the fetch's state are kept.
    pub fn set_carry_at(&mut self, k: &Carry, cyc: u64, held: u64) {
        let c = cyc;
        self.clear(c + 1);
        self.held = held;
        self.cyc = c;
        self.next = c + k.next as u64;
        self.open = k.open.map(|(g, end)| (g, if end { 0x3FE } else { 0 }));
        self.redirect = k.redirect.map(|r| c + r as u64);
        self.slot = k.slot;
        self.counted = k.counted;
        for &(r, table, t) in &k.regs {
            let tab = match table {
                0 => &mut self.ready,
                1 => &mut self.filed,
                2 => &mut self.store,
                _ => &mut self.write,
            };
            tab[r as usize] = c + t as u64;
            self.live[table.min(3) as usize] |= 1 << r;
        }
        for (i, &(a, b)) in k.f1.iter().enumerate().take(4) {
            self.f1[i] = (c + a as u64, c + b as u64);
        }
        self.f3 = c + k.f3 as u64;
        self.mem_at = (c + k.mem as u64).saturating_sub(INTERRUPT_AFTER_ACCESS);
        self.mem_second = k.mem_second;
        self.replay = k.replay;
        self.exc_ready = c + k.exc.unwrap_or(0) as u64;
        self.waited = k.waited;
        self.target_late = k.target_late;
        self.static_held = 0;
    }

    /// What [`Pipeline::issue_static`] has had the bus wait since the last call: the
    /// access after an RTE that comes too soon ([`Timer::access`]).
    pub fn take_static_held(&mut self) -> u64 {
        std::mem::take(&mut self.static_held)
    }

    /// The fetch's own state ([`FetchState`]).
    pub fn fetch_state(&self) -> FetchState {
        let mut recent = [0; 8];
        for (i, r) in recent.iter_mut().enumerate() {
            *r = self.recent[(self.recent_at + i) % 8];
        }
        FetchState { recent, from: self.fetch_from, ifill_end: self.ifill_end }
    }

    pub fn set_fetch_state(&mut self, f: &FetchState) {
        (self.recent, self.recent_at) = (f.recent, 0);
        (self.fetch_from, self.ifill_end) = (f.from, f.ifill_end);
    }

    /// A branch target's fetch is to be made early, or a branch may still come within
    /// [`EARLY_WINDOW`] of an access that held: a block core leaves both to the
    /// interpreter.
    pub fn early_pending(&self) -> bool {
        self.fetch_early || self.held_ago < EARLY_WINDOW
    }

    /// A block core ran an instruction at `at` that made an access to a TLB or cache
    /// array and did not issue second in its cycle: the next issue says its class.
    pub fn array_first(&mut self, at: u32) {
        self.array_first = Some(at);
    }

    /// The instruction a block core ran last was held by its access: what comes within
    /// [`EARLY_WINDOW`] is the interpreter's ([`Pipeline::early_pending`]).
    pub fn held_by_access(&mut self) {
        self.held_ago = 0;
    }

    /// Pipeline time: the cycle of the last issue, bus holds not counted.
    pub fn cycle(&self) -> u64 {
        self.cyc
    }

    /// Cycles the bus has held the pipeline for.
    pub fn held(&self) -> u64 {
        self.held
    }

    /// Issue `op` (the opcode `w`, at `at`, with FPSCR `fpscr`) as [`Timer::issue`] and
    /// [`Timer::done`] would with every fetch and access a hit and no exception: its
    /// issue cycle. `access` if it makes an operand access (`counted` unless its first is
    /// a cache instruction's: PREF, OCBI, OCBP, OCBWB, MOVCA.L, TAS.B).
    pub fn issue_static(&mut self, w: u16, op: Op, fpscr: u32, at: u32, access: bool, counted: bool) -> u64 {
        let sh = self.shape(w, op, fpscr);
        let c = self.place(&sh, at, true);
        if access {
            (self.mem_at, self.mem_second) = (c, self.open.is_none() && sh.slots == 1 && self.second);
            if self.replay {
                self.replay = false;
                if c < self.exc_ready {
                    self.static_held += 2;
                    self.events[mode::OC_ACCESS] += counted as u64;
                }
            }
        }
        self.last = sh;
        self.results(&sh, c);
        // What `done` counts.
        match sh.kind {
            Kind::Branch => self.events[mode::BRANCH] += 1,
            Kind::Sub => self.events[mode::SUBROUTINE] += 1,
            Kind::Trapa => self.events[mode::TRAPA] += 1,
            _ => {}
        }
        if sh.group == Group::FE {
            self.events[mode::FPU_ISSUE] += 1;
        }
        c
    }

    /// For a translator answering the performance counters: the pipeline's clock as the
    /// program has it now (`now` CPU cycles, none asleep), for [`Timer::p4_read`] and
    /// [`Timer::p4_write`] with event totals put in [`Pipeline::events`].
    pub fn set_clock(&mut self, now: u64) {
        (self.cyc, self.held, self.asleep) = (now, 0, 0);
    }

    /// When the next instruction's fetch is due, bus holds not counted ([`Timer::fetch`]):
    /// at a branch's target, when the redirect lets it issue; otherwise when it could
    /// issue if nothing held it back.
    pub fn due_static(&self) -> u64 {
        match self.redirect {
            Some(t) if !self.slot => self.next.max(t),
            _ => {
                if self.open.is_some() {
                    self.cyc
                } else {
                    self.next
                }
            }
        }
    }

    /// Issue `op` and have it raise an exception: issued, with no results ([`Timer::issue`],
    /// then [`Timer::exception`] in place of [`Timer::done`]). Its issue cycle.
    pub fn issue_static_fault(&mut self, w: u16, op: Op, fpscr: u32, at: u32) -> u64 {
        let sh = self.shape(w, op, fpscr);
        let c = self.place(&sh, at, true);
        self.last = sh;
        c
    }

    /// The instruction just issued by [`Pipeline::issue_static`] was a branch, taken.
    pub fn taken_static(&mut self, delayed: bool) {
        if self.last.kind == Kind::Skip {
            return;
        }
        if self.last.kind == Kind::Branch {
            self.events[mode::BRANCH_TAKEN] += 1;
        }
        if self.last.kind == Kind::Rte {
            self.events[mode::ISSUE] += 1;
            self.exc_ready = self.cyc + self.last.redirect as u64 + 2;
            self.replay = true;
        }
        self.redirect = Some(self.cyc + self.last.redirect as u64);
        self.slot = delayed;
        self.target_late = self.second && self.waited;
    }

    /// The instruction after a BT or BF that skipped it ([`Timer::annul`]).
    pub fn annul_static(&mut self, w: u16, op: Op, at: u32) {
        let sh = self.shape(w, op, 0);
        self.place(&sh, at, false);
    }

    /// For a translator: the instruction this pipeline issued last made an operand access
    /// on another timer, which put on the bus any wait it had ([`Timer::access`]), and then
    /// raised an exception. What the access leaves in the pipeline, as `access` leaves it.
    pub fn access_made(&mut self, counted: bool) {
        (self.mem_at, self.mem_second) = (self.cyc, self.open.is_none() && self.last.slots == 1 && self.second);
        if self.replay {
            self.replay = false;
            if self.cyc < self.exc_ready {
                self.events[mode::OC_ACCESS] += counted as u64;
            }
        }
    }

    /// Whether block statistics are kept ([`Pipeline::track_blocks`]): a translator then
    /// leaves the program to the interpreter, which feeds them.
    pub fn tracks_blocks(&self) -> bool {
        self.shadow.is_some()
    }

    /// For a translator answering an access to the performance counters ([`Timer::p4_read`],
    /// [`Timer::p4_write`] with `write` its size and value) made by the instruction this
    /// pipeline issued last, with the events since its block began in [`Pipeline::events`]
    /// and `held` the bus holds by then. `real` is the machine's pipeline as the block
    /// found it: its event totals, counters and sleep. Its counters are updated, and the
    /// events the access counts added to it. Returns the value read (or `Some` if the write
    /// was to a counter), and the cycles the access holds the pipeline for.
    pub fn answer_counters<B: Bus>(&mut self, real: &mut Pipeline, held: u64, bus: &mut B, a: u32, write: Option<(u32, u32)>) -> (Option<u32>, u64) {
        self.held = held;
        self.asleep = real.asleep;
        for (e, r) in self.events.iter_mut().zip(real.event_totals().iter()) {
            *e = e.wrapping_add(*r);
        }
        self.pmu = real.pmu.clone();
        let (h0, e0) = (self.held, self.events[mode::HOLD_OC]);
        let v = match write {
            None => self.p4_read(bus, a),
            Some((n, v)) => self.p4_write(bus, a, n, v).then_some(0),
        };
        real.pmu = self.pmu.clone();
        real.events[mode::HOLD_OC] += self.events[mode::HOLD_OC] - e0;
        (v, self.held - h0)
    }

    /// [`Pipeline::answer_counters`] for a read by an instruction that issues at `now`
    /// (the bus's holds in it), called on the machine's pipeline, where the clock is all
    /// the answer needs: a control register, or a counter that is stopped or counts time.
    /// `None`, with nothing done, for a counter of anything else (its events since the
    /// block began are the translator's to find).
    pub fn answer_time<B: Bus>(&mut self, now: u64, bus: &mut B, a: u32) -> Option<(u32, u64)> {
        let reg = a & !3;
        let timed = |i: usize| (self.pmu.pmcr[i] & 0x3F) as usize == mode::TIME;
        let counter = reg.wrapping_sub(PMCTR1H) as usize / 8;
        if !matches!(reg, PMCR1 | PMCR2) && self.pmu.running(counter) && !timed(counter) {
            return None;
        }
        let wait = bus.index_wait(a).saturating_sub(3) + P4_HOLD;
        self.events[mode::HOLD_OC] += wait;
        let v = if matches!(reg, PMCR1 | PMCR2) {
            self.pmu.pmcr[((reg - PMCR1) / 4) as usize] as u32
        } else {
            let mut c = self.pmu.acc[counter];
            if self.pmu.running(counter) {
                let k = if self.pmu.pmcr[counter] & Pmu::PMCLK != 0 { 12 } else { 1 };
                c += ((now + wait - self.asleep) * k).wrapping_sub(self.pmu.base[counter]);
            }
            let c = c & ((1 << 48) - 1);
            if (reg - PMCTR1H) % 8 == 0 { (c >> 32) as u32 } else { c as u32 }
        };
        Some((v >> (8 * (a & 3)), wait))
    }
}

impl Timer for Pipeline {
    const ON: bool = true;

    fn fetch<B: Bus>(&mut self, bus: &mut B, at: u32) {
        // When the instruction is due to issue, if nothing holds it back, and when its
        // fetch began: what an instruction-cache miss costs is counted from there.
        let (began, due, target) = match self.redirect {
            // A branch's target is fetched the cycle before it can issue.
            Some(t) if !self.slot => {
                let mut due = self.next.max(t) + self.held;
                // While a line is being filled the cache answers for no other: the
                // target is looked up again when it is in, hit or miss (`j_far2`).
                let later = target_due(due, self.ifill_end, bus.fetch_hits(at));
                if later > due {
                    // Counted as a wait for the instruction cache, not for the branch.
                    let wait = later - due;
                    self.events[mode::HOLD_IC] += wait;
                    self.events[mode::WAIT_BRANCH] = self.events[mode::WAIT_BRANCH].wrapping_sub(wait);
                    due = later;
                    self.redirect = Some(due - self.held);
                }
                self.data_late = if std::mem::take(&mut self.target_late) { TARGET_LATE } else { 0 };
                // (A target the cache misses has the word after it when the fill brings it.)
                self.target_early = std::mem::take(&mut self.fetch_early) && bus.fetch_hits(at);
                self.fetch_from = (due.saturating_sub(1), at & !3);
                (due.saturating_sub(1), due, true)
            }
            _ => {
                let due = if self.open.is_some() { self.cyc } else { self.next } + self.held;
                // As early as the word could be reached from where the fetch started,
                // and as there was room: when the instruction five before this issued.
                let words = (at.wrapping_sub(self.fetch_from.1) / 4) as u64;
                let reach = self.fetch_from.0 + words.min(1 << 20);
                let room = self.recent[(self.recent_at + 8 - FETCH_QUEUE) % 8] + 1;
                (reach.max(room).min(due.saturating_sub(1)), due, false)
            }
        };
        self.fetching = at;
        bus.set_fetch(began, due, target);
    }

    fn issue<B: Bus>(&mut self, cpu: &Cpu, bus: &mut B, w: u16, op: Op, at: u32) {
        let sh = self.shape(w, op, cpu.fpscr);
        if op == Op::Rte {
            self.rte_bl = cpu.sr & super::sr::BL != 0;
        }
        // What the fetch waited for: the bus says when the instruction's word was in,
        // and it issues the cycle after at the earliest.
        let data_late = std::mem::take(&mut self.data_late);
        self.held_ago = self.held_ago.saturating_add(1);
        self.held += bus.array_deferred(self.now());
        let (with, was_target, early) = (self.open.map_or(0, |o| o.1), self.redirect.is_some() && !self.slot, self.target_early);
        match bus.take_fetched() {
            // Code with no cache comes a word at a time, and what is already in goes
            // on: an instruction cannot share a cycle with one that issued before it
            // was there (a branch whose slot is in the next word: `u_loop2`).
            Some((data, true)) => {
                let ready = (data + 1).saturating_sub(self.held);
                if ready > self.cyc {
                    self.open = None;
                    if let Some(s) = &mut self.shadow {
                        s.stats.starved += ready.saturating_sub(self.next);
                        s.broken = true;
                    }
                    self.next = self.next.max(ready);
                }
                self.fetch_from = (data, at & !3);
                self.place(&sh, at, true);
            }
            // An instruction-cache miss holds everything.
            Some((data, false)) => {
                self.place(&sh, at, true);
                let late = (data + 1 + data_late).saturating_sub(self.now());
                self.held += late;
                // (The line is in when the fill brings it, a late target or not.)
                self.ifill_end = data + super::bsc::FILL_REST;
                if let Some(s) = &mut self.shadow {
                    s.stats.fetch += late;
                }
                self.fetch_from = (data + data_late, at & !3);
            }
            None => {
                self.place(&sh, at, true);
            }
        }
        // The target of a branch taken in a slow array access's window issues at the
        // window's end (`Bsc::array`).
        let waits = was_target && std::mem::take(&mut self.array_waits);
        self.held += bus.array_target(self.now(), waits);
        self.array_in = bus.array_branch(self.now());
        self.held += bus.take_hold() as u64;
        // The class of an array access by how it issued (`fetch_queue`, `fetch_map`,
        // `fetch_phase`, `array_align`, `mmu_detail`): slow alone in its cycle, or with
        // the other half of its 32-bit word when the cycle after follows at once with no
        // load or store in it; fast with an instruction of another word.
        if let Some(pair) = self.array_pair.take() {
            let (next, access) = (self.cyc == pair + 1, sh.group == Group::LS);
            if std::mem::take(&mut self.array_seen) {
                bus.array_class(!(next && self.second && access));
            } else if !next || access {
                bus.array_class(false);
            } else {
                (self.array_pair, self.array_seen) = (Some(pair), true);
            }
        }
        if let Some(first) = self.array_first.take() {
            if !self.second {
                bus.array_class(true);
            } else if at & !3 != first & !3 {
                bus.array_class(false);
            } else {
                self.array_pair = Some(self.cyc);
            }
        }
        self.array_issue = (at, self.second, with, was_target && at & 2 != 0 && !early);
        if let Some(s) = &mut self.shadow {
            s.feed(self.cyc, &sh, w, at);
        }
        self.recent[self.recent_at] = self.now();
        self.recent_at = (self.recent_at + 1) % 8;
        self.last = sh;
        bus.set_time(self.now());
    }

    fn done<B: Bus>(&mut self, bus: &mut B) {
        let h = bus.take_hold() as u64;
        self.held += h;
        if std::mem::take(&mut self.p4_made) && h > 0 {
            self.held_ago = 0;
        }
        if bus.array_made() {
            let (at, second, with, alone) = self.array_issue;
            if second {
                bus.array_class(at & !3 == with & !3);
            } else if alone {
                bus.array_class(true);
            } else {
                self.array_first = Some(at);
            }
        }
        // Its results, now that it has not raised an exception: one that does leaves
        // nothing behind it.
        let (sh, c) = (self.last, self.cyc);
        self.results(&sh, c);
        match sh.kind {
            Kind::Branch => self.events[mode::BRANCH] += 1,
            Kind::Sub => self.events[mode::SUBROUTINE] += 1,
            Kind::Trapa => self.events[mode::TRAPA] += 1,
            _ => {}
        }
        if sh.group == Group::FE {
            self.events[mode::FPU_ISSUE] += 1;
        }
    }

    fn taken(&mut self, delayed: bool) {
        if self.last.kind == Kind::Skip {
            return;
        }
        self.array_waits = self.array_in;
        if let Some(s) = &mut self.shadow {
            s.pipe.redirect = Some(s.pipe.cyc + self.last.redirect as u64);
            s.pipe.slot = delayed;
            s.ending = if delayed { 2 } else { 1 };
        }
        if self.last.kind == Kind::Branch {
            self.events[mode::BRANCH_TAKEN] += 1;
        }
        if self.last.kind == Kind::Rte {
            // RTE's five cycles count as two issues. A TRAPA or a faulting access
            // within two cycles of the return waits them out, after a handler's.
            self.events[mode::ISSUE] += 1;
            if self.rte_bl {
                self.exc_ready = self.cyc + self.last.redirect as u64 + 2;
                self.replay = true;
            }
        }
        self.redirect = Some(self.cyc + self.last.redirect as u64);
        self.slot = delayed;
        self.target_late = self.second && self.waited;
        self.fetch_early = self.held_ago <= EARLY_WINDOW;
    }

    fn ahead<B: Bus>(&mut self, bus: &mut B, at: u32, delayed: bool) {
        // The fetch runs two words past the branch's own before the branch turns it.
        // If that is in the next line and the line is not in the cache, it is filled,
        // for nothing, and the target waits for it (`j_at24`, `j_pre12`). A delay slot
        // in the next line fetches it in its own right. From a word earlier it gets there
        // when it can be that far ahead by the cycle after the branch issues: when the
        // fetch has reached the line, and there is room for it, the instruction
        // FETCH_QUEUE before the line's first having issued (`hil/tests/fill_target`:
        // straight after a fill, with the fetch not held back by the issue).
        if at & 0x1F < 20 || self.last.kind == Kind::Skip || (delayed && at & 0x1F == 30) {
            return;
        }
        let line = (at & !0x1F).wrapping_add(0x20);
        let words = (line.wrapping_sub(self.fetch_from.1) / 4) as u64;
        let reach = self.fetch_from.0 + words.min(1 << 20);
        let room = if at & 0x1F >= 24 {
            self.recent[(self.recent_at + 8 - FETCH_QUEUE) % 8] + 1
        } else {
            // The line's first instruction is m after the branch: room for it once the
            // one FETCH_QUEUE before it has issued (one past a delay slot: by the turn).
            // And the fetch must have got to the line by the cycle after the branch.
            let m = (line.wrapping_sub(at) / 2) as usize;
            let room = if m <= FETCH_QUEUE {
                self.recent[(self.recent_at + 8 - 1 - (FETCH_QUEUE - m)) % 8] + 1
            } else if delayed && m == FETCH_QUEUE + 1 {
                self.now() + AHEAD_TURN
            } else {
                return;
            };
            if reach > self.now() + AHEAD_TURN {
                return;
            }
            room
        };
        bus.set_fetch(reach.max(room), 0, false);
        if let Some(data) = bus.fetch_ahead(line) {
            self.ifill_end = data + super::bsc::FILL_REST;
        }
    }

    fn annul(&mut self, w: u16, op: Op, at: u32) {
        let sh = self.shape(w, op, 0);
        self.place(&sh, at, false);
        if let Some(s) = &mut self.shadow {
            s.pipe.place(&sh, at, false);
        }
    }

    fn exception(&mut self, code: u32) {
        // From the faulting instruction's issue to the handler's first: five cycles.
        // TRAPA and the address errors take two more, some of them counted as waits
        // for the bus, and wait for the two cycles after an RTE's return to pass.
        let c = self.cyc;
        let (entry, bus, after_rte, issues) = match code {
            expevt::TRAPA => (7, 1, true, 2),
            expevt::ADDR_ERR_READ | expevt::ADDR_ERR_WRITE => (7, 2, true, 1),
            _ => (5, 0, false, 1),
        };
        let start = if after_rte { c.max(self.exc_ready) } else { c };
        self.replay = false;
        self.events[mode::HOLD_OC] += start - c + bus;
        if code != expevt::TRAPA && after_rte {
            // The access that faults is counted, and again when it had to wait.
            self.events[mode::OC_ACCESS] += 1 + (start > c) as u64;
        }
        self.events[mode::ISSUE] += issues;
        if code == expevt::TRAPA {
            self.events[mode::TRAPA] += 1;
        }
        if let Some(s) = &mut self.shadow {
            s.close(None);
            s.stats.entry += start + entry - c;
        }
        self.enter(start + entry);
    }

    fn access<B: Bus>(&mut self, bus: &mut B, counted: bool, _: u32) {
        (self.mem_at, self.mem_second) = (self.cyc, self.open.is_none() && self.last.slots == 1 && self.second);
        if self.replay {
            self.replay = false;
            if self.cyc < self.exc_ready {
                bus.delay(2);
                self.events[mode::OC_ACCESS] += counted as u64;
            }
        }
    }

    fn p4_read<B: Bus>(&mut self, bus: &mut B, a: u32) -> Option<u32> {
        self.p4_made = true;
        if matches!(a & !3, PMCR1 | PMCR2 | PMCTR1H..=PMCTR2L) {
            // (The counter is read three cycles before a wait for a line fill is over.)
            let wait = bus.index_wait(a).saturating_sub(3) + P4_HOLD;
            self.held += wait;
            self.held_ago = 0;
            self.events[mode::HOLD_OC] += wait;
        }
        match a & !3 {
            PMCR1 | PMCR2 => Some((self.pmu.pmcr[((a - PMCR1) / 4) as usize] as u32) >> (8 * (a & 3))),
            w @ PMCTR1H..=PMCTR2L => {
                let (i, high) = (((w - PMCTR1H) / 8) as usize, (w - PMCTR1H) % 8 == 0);
                let c = self.count(i, &bus.perf()) & ((1 << 48) - 1);
                Some((if high { (c >> 32) as u32 } else { c as u32 }) >> (8 * (a & 3)))
            }
            _ => None,
        }
    }

    fn p4_write<B: Bus>(&mut self, bus: &mut B, a: u32, n: u32, v: u32) -> bool {
        self.p4_made = true;
        if matches!(a & !3, PMCR1 | PMCR2 | PMCTR1H..=PMCTR2L) {
            // (The counter is read three cycles before a wait for a line fill is over.)
            let wait = bus.index_wait(a).saturating_sub(3) + P4_HOLD;
            self.held += wait;
            self.held_ago = 0;
            self.events[mode::HOLD_OC] += wait;
        }
        match a & !3 {
            w @ (PMCR1 | PMCR2) => {
                let i = ((w - PMCR1) / 4) as usize;
                let sh = 8 * (a & 3);
                let mask = if n == 4 { u32::MAX } else { ((1u32 << (8 * n)) - 1) << sh };
                let v = ((self.pmu.pmcr[i] as u32 & !mask) | (v << sh & mask)) as u16;
                let perf = bus.perf();
                self.pmu.acc[i] = self.count(i, &perf);
                if v & Pmu::CLR != 0 {
                    self.pmu.acc[i] = 0;
                }
                self.pmu.pmcr[i] = v & !Pmu::CLR;
                self.pmu.base[i] = self.total(i, &perf);
                true
            }
            PMCTR1H..=PMCTR2L => true,
            _ => false,
        }
    }
}

