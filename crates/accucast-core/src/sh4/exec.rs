//! Integer and control-flow execution.

use super::mmu::{Access, Fault, Mmu};
use super::decode::{Alu, ImmOp, Op, Sys, Sz, Un, decode_cached};
use super::timing::{Timed, Timer};
use super::{Bus, CacheOp, Cpu, Exc, expevt, sr};

/// What an executed instruction does to the PC: go on, jump, or run the delay slot and
/// then jump (RTE also restores SR from SSR before the slot). One word, the target in the
/// high half, so that it stays in a register: as an enum the compiler kept it in memory,
/// written a byte at a time and read back whole.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
pub(super) struct Flow(u64);

impl Flow {
    const NEXT: Flow = Flow(0);
    const DELAYED: u64 = 2;
    const RTE: u64 = 4;
    fn jump(target: u32) -> Flow {
        Flow(1 | (target as u64) << 32)
    }
    fn delayed(target: u32, rte: bool) -> Flow {
        Flow(Self::DELAYED | if rte { Self::RTE } else { 0 } | (target as u64) << 32)
    }
    fn target(self) -> u32 {
        (self.0 >> 32) as u32
    }
    /// For the fast core: what the instruction does to the PC: `None` to go on, else
    /// (target, delayed, RTE).
    pub(super) fn redirect(self) -> Option<(u32, bool, bool)> {
        (self.0 != Flow::NEXT.0).then(|| (self.target(), self.0 & Flow::DELAYED != 0, self.0 & Flow::RTE != 0))
    }
}

fn sext(sz: Sz, v: u32) -> u32 {
    match sz {
        Sz::B => v as u8 as i8 as i32 as u32,
        Sz::W => v as u16 as i16 as i32 as u32,
        Sz::L => v,
    }
}

fn bytes(sz: Sz) -> u32 {
    match sz {
        Sz::B => 1,
        Sz::W => 2,
        Sz::L => 4,
    }
}

impl Cpu {
    /// One instruction and, after a delayed branch, its delay slot. Both go through the
    /// one `exec` below, inlined: its result is then a jump to the right arm here, not a
    /// value handed back through memory (which cost a store-forwarding stall on every
    /// instruction).
    #[inline(always)]
    pub(super) fn step_inner<B: Bus, T: Timer>(&mut self, bus: &mut B, clk: &mut T, pc: u32) -> Result<(), (Exc, u32)> {
        // The instruction being run, and once a delayed branch has run (`at` is then its
        // slot) where it goes and whether it was RTE.
        let mut at = pc;
        let (mut slot, mut target, mut rte) = (false, 0, false);
        loop {
            // Exceptions in the slot save the branch's address, and the slot-specific
            // codes replace the general ones.
            let fail = move |mut e: Exc| {
                if slot {
                    e.code = match e.code {
                        expevt::ILLEGAL => expevt::SLOT_ILLEGAL,
                        expevt::FPU_DISABLED => expevt::SLOT_FPU_DISABLED,
                        c => c,
                    };
                }
                (e, pc)
            };
            if self.faults && at & 1 != 0 {
                return Err(fail(Exc::addr(expevt::ADDR_ERR_READ, at)));
            }
            self.user_check(at, false).map_err(fail)?;
            self.xlat(bus, at, Access::Fetch).map_err(fail)?;
            self.insns += 1;
            if T::ON {
                clk.fetch(bus, at);
            }
            let w = bus.fetch(at);
            let op = decode_cached(w);
            if slot {
                // LDC to SR is slot illegal too (sc_i_slot_ldc on the console).
                let ldc_sr = matches!(op, Op::LoadSys { reg: Sys::Sr, .. } | Op::LoadSysInc { reg: Sys::Sr, .. });
                if op.is_branch() || (self.faults && ldc_sr) {
                    return Err(fail(Exc::new(expevt::ILLEGAL)));
                }
                // RTE's slot already runs with SSR in SR, register bank included
                // (sc_rte_sr, sc_rte_rb on the console).
                if rte {
                    self.set_sr(self.ssr);
                }
            }
            if T::ON {
                clk.issue(self, bus, w, op, at);
            }
            let flow = self.exec(&mut Timed { bus, clk }, op, at).map_err(fail)?;
            if T::ON {
                clk.done(bus);
            }
            if slot {
                self.pc = target;
            } else if flow.0 == Flow::NEXT.0 {
                self.pc = at.wrapping_add(2);
            } else if flow.0 & Flow::DELAYED == 0 {
                if T::ON {
                    clk.taken(false);
                    clk.ahead(bus, at, false);
                    // A BT or BF over one instruction: that instruction is fetched and
                    // issued, and annulled.
                    if flow.target() == at.wrapping_add(4) {
                        let skipped = bus.fetch(at.wrapping_add(2));
                        clk.annul(skipped, decode_cached(skipped), at.wrapping_add(2));
                    }
                }
                self.pc = flow.target();
            } else {
                if T::ON {
                    clk.taken(true);
                    clk.ahead(bus, at, true);
                }
                (slot, target, rte) = (true, flow.target(), flow.0 & Flow::RTE != 0);
                at = at.wrapping_add(2);
                continue;
            }
            return Ok(());
        }
    }

    /// A not-taken BT/S or BF/S still decodes the next instruction as a delay slot:
    /// measured on the console, a branch or PC-relative load there raises the slot
    /// illegal exception even though the branch falls through.
    fn not_taken_slot_check<B: Bus>(&self, bus: &mut B, pc: u32) -> Result<(), Exc> {
        if self.faults && decode_cached(bus.fetch(pc.wrapping_add(2))).is_branch() {
            return Err(Exc::new(expevt::SLOT_ILLEGAL));
        }
        Ok(())
    }

    fn priv_check(&self) -> Result<(), Exc> {
        if self.faults && self.sr & sr::MD == 0 { Err(Exc::new(expevt::ILLEGAL)) } else { Ok(()) }
    }

    /// User mode may only touch the U0 area (below 0x80000000) and the store queue area
    /// (0xE0000000-0xE3FFFFFF, while MMUCR.SQMD is clear); anything else is an address
    /// error, read or write by the access (measured on the console, 2026-11-25).
    #[inline(always)]
    pub(super) fn user_check(&self, a: u32, write: bool) -> Result<(), Exc> {
        // Privileged mode is one test; the rest is out of the interpreter's way.
        if self.sr & sr::MD != 0 { Ok(()) } else { self.user_check_slow(a, write) }
    }

    #[inline(never)]
    fn user_check_slow(&self, a: u32, write: bool) -> Result<(), Exc> {
        if self.faults && self.sr & sr::MD == 0 && a >= 0x8000_0000 && !(0xE000_0000..0xE400_0000).contains(&a) {
            return Err(Exc::addr(if write { expevt::ADDR_ERR_WRITE } else { expevt::ADDR_ERR_READ }, a));
        }
        Ok(())
    }

    /// Ask the MMU about an access to `a`: the exception it has for it, if any.
    #[cold]
    #[inline(never)]
    pub(super) fn mmu<B: Bus>(&self, bus: &mut B, a: u32, access: Access) -> Result<(), Exc> {
        bus.mmu_check(a, access, self.sr & sr::MD != 0).map_err(|f| {
            let write = access == Access::Write;
            let (code, vec, reset) = match f {
                Fault::Miss => (if write { expevt::TLB_MISS_WRITE } else { expevt::TLB_MISS_READ }, 0x400, false),
                Fault::Protection => (if write { expevt::TLB_PROT_WRITE } else { expevt::TLB_PROT_READ }, 0x100, false),
                Fault::InitialWrite => (expevt::INITIAL_PAGE_WRITE, 0x100, false),
                Fault::Multiple => (expevt::TLB_MULTIPLE_HIT, 0, true),
            };
            Exc { code, tea: Some(a), resume_next: false, vec, reset }
        })
    }

    /// With address translation on, an access to `a` if that is an address that is
    /// translated: after the address errors, as the manual orders the exceptions.
    #[inline(always)]
    pub(super) fn xlat<B: Bus>(&self, bus: &mut B, a: u32, access: Access) -> Result<(), Exc> {
        if bus.mmu_on() && Mmu::area(a) { self.mmu(bus, a, access) } else { Ok(()) }
    }

    #[inline(always)]
    fn rd<B: Bus>(&self, bus: &mut B, sz: Sz, a: u32) -> Result<u32, Exc> {
        self.user_check(a, false)?;
        if self.faults && a & (bytes(sz) - 1) != 0 {
            return Err(Exc::addr(expevt::ADDR_ERR_READ, a));
        }
        self.xlat(bus, a, Access::Read)?;
        Ok(match sz {
            Sz::B => bus.read8(a) as u32,
            Sz::W => bus.read16(a) as u32,
            Sz::L => bus.read32(a),
        })
    }

    #[inline(always)]
    fn wr<B: Bus>(&self, bus: &mut B, sz: Sz, a: u32, v: u32) -> Result<(), Exc> {
        self.user_check(a, true)?;
        if self.faults && a & (bytes(sz) - 1) != 0 {
            return Err(Exc::addr(expevt::ADDR_ERR_WRITE, a));
        }
        self.xlat(bus, a, Access::Write)?;
        match sz {
            Sz::B => bus.write8(a, v as u8),
            Sz::W => bus.write16(a, v as u16),
            Sz::L => bus.write32(a, v),
        }
        Ok(())
    }

    fn sys_get(&self, reg: Sys) -> u32 {
        match reg {
            Sys::Sr => self.sr,
            Sys::Gbr => self.gbr,
            Sys::Vbr => self.vbr,
            Sys::Ssr => self.ssr,
            Sys::Spc => self.spc,
            Sys::Sgr => self.sgr,
            Sys::Dbr => self.dbr,
            Sys::Mach => self.mach,
            Sys::Macl => self.macl,
            Sys::Pr => self.pr,
            Sys::Fpul => self.fpul,
            Sys::Fpscr => self.fpscr,
            Sys::Bank(i) => self.r_bank[i as usize],
        }
    }

    fn sys_set(&mut self, reg: Sys, v: u32) {
        match reg {
            Sys::Sr => self.set_sr(v),
            Sys::Gbr => self.gbr = v,
            Sys::Vbr => self.vbr = v,
            Sys::Ssr => self.ssr = v,
            Sys::Spc => self.spc = v,
            Sys::Sgr => self.sgr = v,
            Sys::Dbr => self.dbr = v,
            Sys::Mach => self.mach = v,
            Sys::Macl => self.macl = v,
            Sys::Pr => self.pr = v,
            Sys::Fpul => self.fpul = v,
            Sys::Fpscr => self.fpscr = v & super::fpscr::MASK,
            Sys::Bank(i) => self.r_bank[i as usize] = v,
        }
    }

    /// FPU-touching system registers need SR.FD clear.
    fn sys_fpu_check(&self, reg: Sys) -> Result<(), Exc> {
        if self.faults && matches!(reg, Sys::Fpul | Sys::Fpscr) && self.sr & sr::FD != 0 {
            return Err(Exc::new(expevt::FPU_DISABLED));
        }
        Ok(())
    }

    fn sys_priv_check(&self, reg: Sys) -> Result<(), Exc> {
        if reg.privileged() { self.priv_check() } else { Ok(()) }
    }

    #[inline(always)]
    pub(super) fn exec<B: Bus>(&mut self, bus: &mut B, op: Op, pc: u32) -> Result<Flow, Exc> {
        // The decoder only makes register numbers below 16; the mask spares the bounds checks.
        let nn = |n: u8| (n & 15) as usize;
        // PC-relative operands count from the instruction's own address + 4.
        let pc4 = pc.wrapping_add(4);
        match op {
            Op::Illegal => return Err(Exc::new(expevt::ILLEGAL)),
            Op::Nop | Op::BranchNop => {}
            Op::PrivNop => self.priv_check()?,
            Op::Clrt => self.set_t(false),
            Op::Sett => self.set_t(true),
            Op::Clrmac => {
                self.mach = 0;
                self.macl = 0;
            }
            Op::Clrs => self.sr &= !sr::S,
            Op::Sets => self.sr |= sr::S,
            Op::Div0u => self.sr &= !(sr::M | sr::Q | sr::T),
            Op::Sleep => {
                self.priv_check()?;
                self.sleeping = true;
            }
            Op::Ldtlb => {
                self.priv_check()?;
                bus.ldtlb()
            }
            Op::Mov { n, m } => self.r[nn(n)] = self.r[nn(m)],
            Op::MovI { n, imm } => self.r[nn(n)] = imm as u32,
            Op::Load { sz, n, m } => {
                let v = self.rd(bus, sz, self.r[nn(m)])?;
                self.r[nn(n)] = sext(sz, v);
            }
            Op::LoadInc { sz, n, m } => {
                let v = sext(sz, self.rd(bus, sz, self.r[nn(m)])?);
                // With n == m the loaded value wins over the increment.
                if n != m {
                    self.r[nn(m)] = self.r[nn(m)].wrapping_add(bytes(sz));
                }
                self.r[nn(n)] = v;
            }
            Op::Store { sz, n, m } => self.wr(bus, sz, self.r[nn(n)], self.r[nn(m)])?,
            Op::StoreDec { sz, n, m } => {
                let a = self.r[nn(n)].wrapping_sub(bytes(sz));
                // The stored value is Rm before the decrement even when m == n.
                self.wr(bus, sz, a, self.r[nn(m)])?;
                self.r[nn(n)] = a;
            }
            Op::LoadR0 { sz, n, m } => {
                let a = self.r[0].wrapping_add(self.r[nn(m)]);
                self.r[nn(n)] = sext(sz, self.rd(bus, sz, a)?);
            }
            Op::StoreR0 { sz, n, m } => {
                let a = self.r[0].wrapping_add(self.r[nn(n)]);
                self.wr(bus, sz, a, self.r[nn(m)])?;
            }
            Op::LoadDisp { sz, n, m, disp } => {
                let a = self.r[nn(m)].wrapping_add(disp);
                self.r[nn(n)] = sext(sz, self.rd(bus, sz, a)?);
            }
            Op::StoreDisp { sz, n, m, disp } => {
                let a = self.r[nn(n)].wrapping_add(disp);
                self.wr(bus, sz, a, self.r[nn(m)])?;
            }
            Op::LoadGbr { sz, disp } => {
                self.r[0] = sext(sz, self.rd(bus, sz, self.gbr.wrapping_add(disp))?);
            }
            Op::StoreGbr { sz, disp } => self.wr(bus, sz, self.gbr.wrapping_add(disp), self.r[0])?,
            Op::LoadPc { sz, n, disp } => {
                let base = if sz == Sz::L { pc4 & !3 } else { pc4 };
                self.r[nn(n)] = sext(sz, self.rd(bus, sz, base.wrapping_add(disp))?);
            }
            Op::MovA { disp } => self.r[0] = (pc4 & !3).wrapping_add(disp),
            Op::Alu { op, n, m } => self.alu(op, nn(n), nn(m)),
            Op::AddI { n, imm } => self.r[nn(n)] = self.r[nn(n)].wrapping_add(imm as u32),
            Op::CmpEqI { imm } => self.set_t(self.r[0] == imm as u32),
            Op::AluI { op, imm } => {
                let (r0, i) = (self.r[0], imm as u32);
                match op {
                    ImmOp::And => self.r[0] = r0 & i,
                    ImmOp::Or => self.r[0] = r0 | i,
                    ImmOp::Xor => self.r[0] = r0 ^ i,
                    ImmOp::Tst => self.set_t(r0 & i == 0),
                }
            }
            Op::AluGbr { op, imm } => {
                let a = self.r[0].wrapping_add(self.gbr);
                let v = self.rd(bus, Sz::B, a)?;
                let i = imm as u32;
                match op {
                    ImmOp::Tst => self.set_t(v & i == 0),
                    ImmOp::And => self.wr(bus, Sz::B, a, v & i)?,
                    ImmOp::Or => self.wr(bus, Sz::B, a, v | i)?,
                    ImmOp::Xor => self.wr(bus, Sz::B, a, v ^ i)?,
                }
            }
            Op::Un { op, n } => self.unary(bus, op, nn(n))?,
            Op::Shad { n, m } => {
                let (v, s) = (self.r[nn(n)] as i32, self.r[nn(m)] as i32);
                self.r[nn(n)] = if s >= 0 {
                    (v << (s & 31)) as u32
                } else if s & 31 == 0 {
                    (v >> 31) as u32
                } else {
                    (v >> (32 - (s & 31))) as u32
                };
            }
            Op::Shld { n, m } => {
                let (v, s) = (self.r[nn(n)], self.r[nn(m)] as i32);
                self.r[nn(n)] = if s >= 0 {
                    v << (s & 31)
                } else if s & 31 == 0 {
                    0
                } else {
                    v >> (32 - (s & 31))
                };
            }
            Op::MacL { n, m } => {
                // Rn is read and incremented before Rm, so MAC.L @Rn+,@Rn+ multiplies two
                // consecutive words (measured on the console).
                let a = self.rd(bus, Sz::L, self.r[nn(n)])? as i32 as i64;
                self.r[nn(n)] = self.r[nn(n)].wrapping_add(4);
                let b = self.rd(bus, Sz::L, self.r[nn(m)])? as i32 as i64;
                self.r[nn(m)] = self.r[nn(m)].wrapping_add(4);
                let mac = ((self.mach as u64) << 32 | self.macl as u64) as i64;
                // With S set the sum saturates to 48 bits from the true value; the
                // 64-bit wrap-around must not flip its sign first (measured).
                let prod = a.wrapping_mul(b);
                let res = if self.sr & sr::S != 0 {
                    mac.saturating_add(prod).clamp(-0x8000_0000_0000, 0x7FFF_FFFF_FFFF)
                } else {
                    mac.wrapping_add(prod)
                };
                self.mach = (res >> 32) as u32;
                self.macl = res as u32;
            }
            Op::MacW { n, m } => {
                let a = self.rd(bus, Sz::W, self.r[nn(n)])? as u16 as i16 as i64;
                self.r[nn(n)] = self.r[nn(n)].wrapping_add(2);
                let b = self.rd(bus, Sz::W, self.r[nn(m)])? as u16 as i16 as i64;
                self.r[nn(m)] = self.r[nn(m)].wrapping_add(2);
                if self.sr & sr::S == 0 {
                    let mac = ((self.mach as u64) << 32 | self.macl as u64) as i64;
                    let res = mac.wrapping_add(a * b);
                    self.mach = (res >> 32) as u32;
                    self.macl = res as u32;
                } else {
                    let res = self.macl as i32 as i64 + a * b;
                    // Saturation leaves MACH = 1, not the old MACH with bit 0 set (measured).
                    if res > i32::MAX as i64 {
                        self.mach = 1;
                        self.macl = i32::MAX as u32;
                    } else if res < i32::MIN as i64 {
                        self.mach = 1;
                        self.macl = i32::MIN as u32;
                    } else {
                        self.macl = res as u32;
                    }
                }
            }
            Op::Bt { disp } => {
                if self.t() {
                    return Ok(Flow::jump(pc4.wrapping_add(disp as u32)));
                }
            }
            Op::Bf { disp } => {
                if !self.t() {
                    return Ok(Flow::jump(pc4.wrapping_add(disp as u32)));
                }
            }
            Op::BtS { disp } => {
                if self.t() {
                    return Ok(Flow::delayed(pc4.wrapping_add(disp as u32), false));
                }
                self.not_taken_slot_check(bus, pc)?;
            }
            Op::BfS { disp } => {
                if !self.t() {
                    return Ok(Flow::delayed(pc4.wrapping_add(disp as u32), false));
                }
                self.not_taken_slot_check(bus, pc)?;
            }
            Op::Bra { disp } => {
                return Ok(Flow::delayed(pc4.wrapping_add(disp as u32), false));
            }
            Op::Bsr { disp } => {
                self.pr = pc4;
                return Ok(Flow::delayed(pc4.wrapping_add(disp as u32), false));
            }
            Op::Braf { n } => {
                return Ok(Flow::delayed(pc4.wrapping_add(self.r[nn(n)]), false));
            }
            Op::Bsrf { n } => {
                self.pr = pc4;
                return Ok(Flow::delayed(pc4.wrapping_add(self.r[nn(n)]), false));
            }
            Op::Jmp { n } => return Ok(Flow::delayed(self.r[nn(n)], false)),
            Op::Jsr { n } => {
                self.pr = pc4;
                return Ok(Flow::delayed(self.r[nn(n)], false));
            }
            Op::Rts => return Ok(Flow::delayed(self.pr, false)),
            Op::Rte => {
                self.priv_check()?;
                return Ok(Flow::delayed(self.spc, true));
            }
            Op::Trapa { imm } => {
                self.tra = (imm as u32) << 2;
                return Err(Exc { resume_next: true, ..Exc::new(expevt::TRAPA) });
            }
            Op::LoadSys { reg, m } => {
                self.sys_priv_check(reg)?;
                self.sys_fpu_check(reg)?;
                let v = self.r[nn(m)];
                self.sys_set(reg, v);
            }
            Op::StoreSys { reg, n } => {
                self.sys_priv_check(reg)?;
                self.sys_fpu_check(reg)?;
                self.r[nn(n)] = self.sys_get(reg);
            }
            Op::LoadSysInc { reg, m } => {
                self.sys_priv_check(reg)?;
                self.sys_fpu_check(reg)?;
                let v = self.rd(bus, Sz::L, self.r[nn(m)])?;
                self.r[nn(m)] = self.r[nn(m)].wrapping_add(4);
                self.sys_set(reg, v);
            }
            Op::StoreSysDec { reg, n } => {
                self.sys_priv_check(reg)?;
                self.sys_fpu_check(reg)?;
                let a = self.r[nn(n)].wrapping_sub(4);
                self.wr(bus, Sz::L, a, self.sys_get(reg))?;
                self.r[nn(n)] = a;
            }
            Op::Pref { n } => {
                let a = self.r[nn(n)];
                self.user_check(a, false)?;
                // (With translation on, a store queue goes to the page its address has
                // in the UTLB: a write to it.)
                if bus.mmu_on() && super::cache::sq::contains(a) {
                    self.mmu(bus, a, Access::Write)?;
                } else if bus.mmu_on() && Mmu::area(a) && bus.mmu_check(a, Access::Probe, self.sr & sr::MD != 0).is_err() {
                    // No page: nothing is fetched and nothing raised.
                    return Ok(Flow::NEXT);
                }
                bus.cache_op(CacheOp::Pref, a)
            }
            Op::Ocbi { n } => {
                self.user_check(self.r[nn(n)], true)?;
                self.xlat(bus, self.r[nn(n)], Access::Write)?;
                bus.cache_op(CacheOp::Ocbi, self.r[nn(n)])
            }
            Op::Ocbp { n } => {
                // OCBP and OCBWB fault like loads, OCBI like a store (measured).
                self.user_check(self.r[nn(n)], false)?;
                self.xlat(bus, self.r[nn(n)], Access::Read)?;
                bus.cache_op(CacheOp::Ocbp, self.r[nn(n)])
            }
            Op::Ocbwb { n } => {
                self.user_check(self.r[nn(n)], false)?;
                self.xlat(bus, self.r[nn(n)], Access::Read)?;
                bus.cache_op(CacheOp::Ocbwb, self.r[nn(n)])
            }
            Op::Movca { n } => {
                let a = self.r[nn(n)];
                self.user_check(a, true)?;
                if self.faults && a & 3 != 0 {
                    return Err(Exc::addr(expevt::ADDR_ERR_WRITE, a));
                }
                self.xlat(bus, a, Access::Write)?;
                bus.cache_op(CacheOp::Movca, a);
                bus.write32(a, self.r[0]);
            }
            Op::Fpu { op, n, m } => self.exec_fpu(bus, op, n, m)?,
        }
        Ok(Flow::NEXT)
    }

    fn alu(&mut self, op: Alu, n: usize, m: usize) {
        let (a, b) = (self.r[n], self.r[m]);
        let t = self.t() as u32;
        match op {
            Alu::Add => self.r[n] = a.wrapping_add(b),
            Alu::Addc => {
                let s = a.wrapping_add(b);
                let r = s.wrapping_add(t);
                self.r[n] = r;
                self.set_t(a > s || s > r);
            }
            Alu::Addv => {
                let (r, o) = (a as i32).overflowing_add(b as i32);
                self.r[n] = r as u32;
                self.set_t(o);
            }
            Alu::Sub => self.r[n] = a.wrapping_sub(b),
            Alu::Subc => {
                let s = a.wrapping_sub(b);
                let r = s.wrapping_sub(t);
                self.r[n] = r;
                self.set_t(a < s || s < r);
            }
            Alu::Subv => {
                let (r, o) = (a as i32).overflowing_sub(b as i32);
                self.r[n] = r as u32;
                self.set_t(o);
            }
            Alu::And => self.r[n] = a & b,
            Alu::Or => self.r[n] = a | b,
            Alu::Xor => self.r[n] = a ^ b,
            Alu::Not => self.r[n] = !b,
            Alu::Neg => self.r[n] = 0u32.wrapping_sub(b),
            Alu::Negc => {
                let s = 0u32.wrapping_sub(b);
                let r = s.wrapping_sub(t);
                self.r[n] = r;
                self.set_t(s != 0 || r > s);
            }
            Alu::ExtUB => self.r[n] = b as u8 as u32,
            Alu::ExtUW => self.r[n] = b as u16 as u32,
            Alu::ExtSB => self.r[n] = b as u8 as i8 as i32 as u32,
            Alu::ExtSW => self.r[n] = b as u16 as i16 as i32 as u32,
            Alu::SwapB => self.r[n] = (b & 0xFFFF_0000) | ((b & 0xFF) << 8) | ((b >> 8) & 0xFF),
            Alu::SwapW => self.r[n] = b.rotate_left(16),
            Alu::Xtrct => self.r[n] = (b << 16) | (a >> 16),
            Alu::CmpEq => self.set_t(a == b),
            Alu::AddEqT => {
                self.set_t(a == b);
                self.r[n] = a.wrapping_add(b);
            }
            Alu::SumBit1S => self.sr = (self.sr & !sr::S) | (a.wrapping_add(b) & 2),
            Alu::CmpHs => self.set_t(a >= b),
            Alu::CmpGe => self.set_t(a as i32 >= b as i32),
            Alu::CmpHi => self.set_t(a > b),
            Alu::CmpGt => self.set_t(a as i32 > b as i32),
            Alu::CmpStr => {
                let x = a ^ b;
                self.set_t(x & 0xFF == 0 || x & 0xFF00 == 0 || x & 0xFF_0000 == 0 || x >> 24 == 0);
            }
            Alu::Tst => self.set_t(a & b == 0),
            Alu::Div0s => {
                let (q, mm) = (a >> 31 != 0, b >> 31 != 0);
                self.sr = (self.sr & !(sr::Q | sr::M)) | if q { sr::Q } else { 0 } | if mm { sr::M } else { 0 };
                self.set_t(q != mm);
            }
            Alu::Div1 => self.div1(n, m),
            Alu::MulL => self.macl = a.wrapping_mul(b),
            Alu::MulUW => self.macl = (a as u16 as u32) * (b as u16 as u32),
            Alu::MulSW => self.macl = ((a as u16 as i16 as i32) * (b as u16 as i16 as i32)) as u32,
            Alu::DmulU => {
                let p = a as u64 * b as u64;
                self.mach = (p >> 32) as u32;
                self.macl = p as u32;
            }
            Alu::DmulS => {
                let p = (a as i32 as i64 * b as i32 as i64) as u64;
                self.mach = (p >> 32) as u32;
                self.macl = p as u32;
            }
        }
    }

    /// One step of non-restoring division, as the SH-4 software manual
    /// specifies it: the divisor is subtracted when the old Q equals M and
    /// added otherwise, and the new Q follows the carry out of that step.
    fn div1(&mut self, n: usize, m: usize) {
        let old_q = self.sr & sr::Q != 0;
        let mflag = self.sr & sr::M != 0;
        let top = self.r[n] >> 31 != 0;
        let shifted = (self.r[n] << 1) | self.t() as u32;
        // Rm is the value before the shift even when n == m. The manual's pseudocode, the
        // GNU simulator and Reicast read it after, but the console does not (measured).
        let rm = self.r[m];
        let (r, carry) = if old_q == mflag {
            let r = shifted.wrapping_sub(rm);
            (r, r > shifted)
        } else {
            let r = shifted.wrapping_add(rm);
            (r, r < shifted)
        };
        self.r[n] = r;
        let q = carry ^ top ^ mflag;
        self.sr = (self.sr & !sr::Q) | if q { sr::Q } else { 0 };
        self.set_t(q == mflag);
    }

    fn unary<B: Bus>(&mut self, bus: &mut B, op: Un, n: usize) -> Result<(), Exc> {
        let v = self.r[n];
        let t = self.t();
        match op {
            Un::Dt => {
                self.r[n] = v.wrapping_sub(1);
                self.set_t(self.r[n] == 0);
            }
            Un::Shll | Un::Shal => {
                self.set_t(v >> 31 != 0);
                self.r[n] = v << 1;
            }
            Un::Shlr => {
                self.set_t(v & 1 != 0);
                self.r[n] = v >> 1;
            }
            Un::Shar => {
                self.set_t(v & 1 != 0);
                self.r[n] = ((v as i32) >> 1) as u32;
            }
            Un::Rotl => {
                self.set_t(v >> 31 != 0);
                self.r[n] = v.rotate_left(1);
            }
            Un::MsbT => self.set_t(v >> 31 != 0),
            Un::Rotr => {
                self.set_t(v & 1 != 0);
                self.r[n] = v.rotate_right(1);
            }
            Un::Rotcl => {
                self.set_t(v >> 31 != 0);
                self.r[n] = (v << 1) | t as u32;
            }
            Un::Rotcr => {
                self.set_t(v & 1 != 0);
                self.r[n] = (v >> 1) | ((t as u32) << 31);
            }
            Un::Shll2 => self.r[n] = v << 2,
            Un::Shlr2 => self.r[n] = v >> 2,
            Un::Shll8 => self.r[n] = v << 8,
            Un::Shlr8 => self.r[n] = v >> 8,
            Un::Shll16 => self.r[n] = v << 16,
            Un::Shlr16 => self.r[n] = v >> 16,
            Un::CmpPz => self.set_t(v as i32 >= 0),
            Un::CmpPl => self.set_t(v as i32 > 0),
            Un::Movt => self.r[n] = t as u32,
            Un::Tas => {
                self.user_check(v, false)?;
                self.xlat(bus, v, Access::Write)?;
                bus.cache_op(CacheOp::Tas, v);
                let b = self.rd(bus, Sz::B, v)?;
                self.set_t(b == 0);
                self.wr(bus, Sz::B, v, b | 0x80)?;
            }
        }
        Ok(())
    }
}
