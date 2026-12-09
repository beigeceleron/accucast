//! The AICA's sound CPU: an ARM7DI (architecture v3, 32-bit configuration), as an
//! interpreter.
//!
//! What it does is the ARMv3 architecture's, settled against the console where the
//! architecture leaves it open (`hil/tests/arm_fuzz`, `hil/hw/arm_fuzz.txt`: 6000 random
//! instructions, each from a random state, the registers, CPSR, exception and memory
//! after it; `crates/accucast-core/tests/arm_fuzz.rs` replays them on this core). The
//! comments mark what came from the console.
//!
//! Its memory is [`ArmBus`]; time is counted in [`Arm7::cycles`], in the audio block's
//! clocks (512 a sample). What an instruction takes, measured (`hil/tests/arm_timing`,
//! `hil/hw/arm_timing.txt`: 4096 loops of 16 copies, the slots and DSP idle, the SH-4 off
//! the bus; every result a whole number of clocks to within 0.2) fits the ARM7's S, N and
//! I cycles with S = N = 8 clocks and I = 4: data processing 8, with a register shift 12;
//! LDR 20 (S+N+I), STR 16 (2N), LDM of n registers 8n + 12, STM 8n + 8, SWP 24; a
//! branch, or any write to r15, 16 more (B, BL, ADD pc: 24; LDR pc: 36); MRS, MSR 8; an
//! instruction whose condition fails 8. MUL and MLA alike: 8 + 4 per four of the Booth
//! steps begun (Rs 1 or 7: 12, 0xFF: 16, 0xFFFF: 20, 0xFFFFFF or -1: 24). Data reads
//! take 0.04-0.15 clocks more on average (LDR 20.15, LDM of 8 76.33), and a register
//! shift or a one-step MUL 0.08; what steals them is not known and not modelled
//! (`crates/accucast-core/tests/arm_timing.rs` replays the probe). Not measured: exception entry (taken as a branch's),
//! FIQ entry (the same), the encodings outside the architecture.

/// Processor modes (CPSR bits 4-0).
pub mod mode {
    pub const USR: u32 = 0x10;
    pub const FIQ: u32 = 0x11;
    pub const IRQ: u32 = 0x12;
    pub const SVC: u32 = 0x13;
    pub const ABT: u32 = 0x17;
    pub const UND: u32 = 0x1B;
}

pub const N: u32 = 1 << 31;
pub const Z: u32 = 1 << 30;
pub const C: u32 = 1 << 29;
pub const V: u32 = 1 << 28;
pub const I: u32 = 1 << 7;
/// Audio clocks of the ARM7's memory cycles (sequential and non-sequential alike, when the
/// bus is free) and internal cycles.
const S_CYC: u64 = 8;
const I_CYC: u64 = 4;
pub const F: u32 = 1 << 6;

/// What the ARM sees of memory.
pub trait ArmBus {
    fn read32(&mut self, a: u32) -> u32;
    fn read8(&mut self, a: u32) -> u8;
    fn write32(&mut self, a: u32, v: u32);
    fn write8(&mut self, a: u32, v: u8);
    /// The clock at which a memory cycle (S or N) wanted at `clock` can start: the bus
    /// may be busy then (`aica::chip`'s sound RAM windows). By default at once.
    fn mem_cycle(&mut self, clock: u64) -> u64 {
        clock
    }
}

/// Which bank a mode's r13, r14 and SPSR are in (the FIQ bank also has r8-r12). The core
/// goes by mode bits 3-0 alone (`hil/tests/arm_fuzz`: the 26-bit modes 0x00-0x03 see the
/// user, FIQ, IRQ and SVC banks, 0x07 the abort bank, 0x0B the undefined bank), and
/// every other mode by MSR -- 0x04, 0x06, 0x08-0x0A, 0x0D, 0x15, 0x16, 0x19, 0x1A, 0x1E
/// were seen -- gets a bank of its own, whose r13 and r14 read 0.
pub fn bank(m: u32) -> usize {
    match m & 0xF {
        0x0 => 0,
        0x1 => 1,
        0x2 => 2,
        0x3 => 3,
        0x7 => 4,
        0xB => 5,
        _ => 6,
    }
}

/// The CPSR's bits the core keeps: the flags, I, F and the mode; bit 5 (Thumb's T, from
/// ARMv4) and bits 27-8 read 0.
const CPSR_BITS: u32 = 0xF000_00DF;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Arm7 {
    /// The registers as the current mode sees them; r15 is the address of the next
    /// instruction to fetch.
    pub r: [u32; 16],
    pub cpsr: u32,
    /// r8-r14 of each bank while it is not the current one (user, FIQ, IRQ, SVC, abort,
    /// undefined, the other modes'); only FIQ has its own r8-r12. Public for setting up
    /// what a previous program left (tests).
    pub banked: [[u32; 7]; 7],
    /// SPSR of each bank (the user bank's is unused).
    pub spsr: [u32; 7],
    pub cycles: u64,
    /// The instruction running wrote r15 (the pipeline refills: S + N more).
    flush: bool,
}

impl Default for Arm7 {
    fn default() -> Self {
        Self::new()
    }
}

/// Condition `c` against the flags in `cpsr`.
fn cond(c: u32, cpsr: u32) -> bool {
    let (n, z, cf, v) = (cpsr & N != 0, cpsr & Z != 0, cpsr & C != 0, cpsr & V != 0);
    match c {
        0 => z,
        1 => !z,
        2 => cf,
        3 => !cf,
        4 => n,
        5 => !n,
        6 => v,
        7 => !v,
        8 => cf && !z,
        9 => !cf || z,
        10 => n == v,
        11 => n != v,
        12 => !z && n == v,
        13 => z || n != v,
        14 => true,
        _ => false, // NV: never, on ARMv3
    }
}

impl Arm7 {
    /// The core as reset leaves it: SVC mode, IRQ and FIQ masked, at address 0.
    pub fn new() -> Self {
        let mut a = Arm7 { r: [0; 16], cpsr: mode::SVC | I | F, banked: [[0; 7]; 7], spsr: [0; 7], cycles: 0, flush: false };
        a.reset();
        a
    }

    /// The reset sequence: SVC mode, IRQ and FIQ masked, from address 0; SPSR_svc gets
    /// the CPSR the reset found, and the registers keep what they held (`hil/tests/arm_fuzz`,
    /// reset between tests).
    pub fn reset(&mut self) {
        let old = self.cpsr;
        self.set_mode(mode::SVC);
        self.spsr[bank(mode::SVC)] = old;
        self.cpsr = (self.cpsr & !0xFF) | I | F | mode::SVC;
        self.r[15] = 0;
    }

    fn mode(&self) -> u32 {
        self.cpsr & 0x1F
    }

    /// Switch the register banks to mode `m` (CPSR's mode bits are the caller's).
    fn set_mode(&mut self, m: u32) {
        let (from, to) = (bank(self.mode()), bank(m));
        if from == to {
            self.cpsr = (self.cpsr & !0x1F) | (m & 0x1F);
            return;
        }
        // Save r8-r14 into the old bank: r8-r12 go to the FIQ bank or the user bank.
        let fiq_from = from == 1;
        for i in 0..5 {
            self.banked[if fiq_from { 1 } else { 0 }][i] = self.r[8 + i];
        }
        self.banked[from][5] = self.r[13];
        self.banked[from][6] = self.r[14];
        let fiq_to = to == 1;
        for i in 0..5 {
            self.r[8 + i] = self.banked[if fiq_to { 1 } else { 0 }][i];
        }
        self.r[13] = self.banked[to][5];
        self.r[14] = self.banked[to][6];
        self.cpsr = (self.cpsr & !0x1F) | (m & 0x1F);
    }

    /// Write the CPSR (an MSR, or a return restoring SPSR).
    fn write_cpsr(&mut self, v: u32) {
        self.set_mode(v & 0x1F);
        self.cpsr = v & CPSR_BITS;
    }

    pub fn spsr(&self) -> u32 {
        self.spsr[bank(self.mode())]
    }

    fn set_spsr(&mut self, v: u32) {
        let b = bank(self.mode());
        if b != 0 {
            self.spsr[b] = v;
        }
    }

    /// The user bank's r8-r14 as an LDM/STM with the S bit sees them.
    fn user_reg(&self, i: usize) -> u32 {
        let b = bank(self.mode());
        match i {
            8..=12 if b == 1 => self.banked[0][i - 8],
            13 | 14 if b != 0 => self.banked[0][i - 8],
            _ => self.r[i],
        }
    }

    fn set_user_reg(&mut self, i: usize, v: u32) {
        let b = bank(self.mode());
        match i {
            8..=12 if b == 1 => self.banked[0][i - 8] = v,
            13 | 14 if b != 0 => self.banked[0][i - 8] = v,
            _ => self.r[i] = v,
        }
    }

    /// Take exception `vector` (its address) in mode `m`; `ret` goes in r14.
    fn exception(&mut self, vector: u32, m: u32, ret: u32) {
        let old = self.cpsr;
        self.set_mode(m);
        self.spsr[bank(m)] = old;
        self.cpsr |= I;
        if m == mode::FIQ {
            self.cpsr |= F;
        }
        self.r[14] = ret;
        self.r[15] = vector;
        self.flush = true;
    }

    /// Take a pending FIQ now, if FIQs are not masked.
    pub fn fiq(&mut self, bus: &mut impl ArmBus) -> bool {
        if self.cpsr & F != 0 {
            return false;
        }
        // r14_fiq is the next instruction's address + 4: SUBS pc, r14, #4 returns to it.
        let ret = self.r[15].wrapping_add(4);
        self.exception(0x1C, mode::FIQ, ret);
        // Taken between instructions: the refill, and a sequential cycle (not measured).
        self.flush = false;
        self.mem(bus, 3);
        true
    }

    /// `n` memory cycles (S or N, 8 clocks each), each starting when the bus lets it.
    fn mem(&mut self, bus: &mut impl ArmBus, n: u64) {
        for _ in 0..n {
            self.cycles = bus.mem_cycle(self.cycles) + S_CYC;
        }
    }

    /// The value of register `i` read as an operand by the instruction at `pc` (r15 reads
    /// as that address + 8, or + 12 where noted by the caller).
    fn reg(&self, i: u32, pc_plus: u32) -> u32 {
        if i == 15 { self.r[15].wrapping_add(pc_plus - 4) } else { self.r[i as usize] }
    }

    fn set_nz(&mut self, v: u32) {
        self.cpsr = (self.cpsr & !(N | Z)) | (v & N) | if v == 0 { Z } else { 0 };
    }

    /// The barrel shifter: `v` shifted as `typ` (0 LSL, 1 LSR, 2 ASR, 3 ROR) by `amt`;
    /// `imm` is whether the amount came from the instruction (where 0 means 32 for LSR
    /// and ASR, and RRX for ROR). The result and the carry out.
    fn shift(&self, v: u32, typ: u32, amt: u32, imm: bool) -> (u32, bool) {
        let c = self.cpsr & C != 0;
        match (typ, amt, imm) {
            (0, 0, _) => (v, c),
            (0, 1..=31, _) => (v << amt, v >> (32 - amt) & 1 != 0),
            (0, 32, _) => (0, v & 1 != 0),
            (0, _, _) => (0, false),
            (1, 0, false) => (v, c),
            (1, 0, true) | (1, 32, false) => (0, v >> 31 != 0),
            (1, 1..=31, _) => (v >> amt, v >> (amt - 1) & 1 != 0),
            (1, _, _) => (0, false),
            (2, 0, false) => (v, c),
            (2, 1..=31, _) => (((v as i32) >> amt) as u32, v >> (amt - 1) & 1 != 0),
            (2, _, _) => (((v as i32) >> 31) as u32, v >> 31 != 0),
            (3, 0, true) => ((v >> 1) | (c as u32) << 31, v & 1 != 0),
            (3, 0, false) => (v, c),
            (3, _, _) => {
                let a = amt & 31;
                if a == 0 { (v, v >> 31 != 0) } else { (v.rotate_right(a), v >> (a - 1) & 1 != 0) }
            }
            _ => unreachable!(),
        }
    }

    /// Run one instruction.
    pub fn step(&mut self, bus: &mut impl ArmBus) {
        let pc = self.r[15];
        self.mem(bus, 1);
        let op = bus.read32(pc & !3);
        self.r[15] = pc.wrapping_add(4);
        if !cond(op >> 28, self.cpsr) {
            return;
        }
        self.flush = false;
        self.execute(bus, op);
        if self.flush {
            self.mem(bus, 2);
        }
    }

    fn execute(&mut self, bus: &mut impl ArmBus, op: u32) {
        match op >> 25 & 7 {
            0 if op & 0x90 == 0x90 => self.multiply_space(bus, op),
            0 | 1 => self.data_processing(op),
            2 | 3 => {
                if op & (1 << 25) != 0 && op & 0x10 != 0 {
                    self.undefined()
                } else {
                    self.single_transfer(bus, op)
                }
            }
            4 => self.block_transfer(bus, op),
            5 => {
                let off = ((op << 8) as i32 >> 6) as u32;
                if op & (1 << 24) != 0 {
                    self.r[14] = self.r[15];
                }
                self.r[15] = self.r[15].wrapping_add(4).wrapping_add(off);
                self.flush = true;
            }
            6 => self.undefined(), // LDC, STC: no coprocessor answers
            _ => {
                if op & (1 << 24) != 0 {
                    let ret = self.r[15];
                    self.exception(0x08, mode::SVC, ret);
                } else {
                    self.undefined() // CDP, MCR, MRC
                }
            }
        }
    }

    fn undefined(&mut self) {
        let ret = self.r[15];
        self.exception(0x04, mode::UND, ret);
    }

    fn data_processing(&mut self, op: u32) {
        let opc = op >> 21 & 15;
        let s = op & (1 << 20) != 0;
        // TST, TEQ, CMP, CMN without S: the PSR transfers.
        if !s && (8..=11).contains(&opc) {
            return self.psr_transfer(op);
        }
        let reg_shift = op & (1 << 25) == 0 && op & 0x10 != 0;
        let plus = if reg_shift { 12 } else { 8 };
        if reg_shift {
            self.cycles += I_CYC;
        }
        let (b, sc) = self.operand2(op);
        let a = self.reg(op >> 16 & 15, plus);
        let c_in = self.cpsr & C != 0;
        let (res, arith) = match opc {
            0 | 8 => (a & b, None),
            1 | 9 => (a ^ b, None),
            2 | 10 => sub(a, b, true),
            3 => sub(b, a, true),
            4 | 11 => add(a, b, false),
            5 => add(a, b, c_in),
            6 => sub(a, b, c_in),
            7 => sub(b, a, c_in),
            12 => (a | b, None),
            13 => (b, None),
            14 => (a & !b, None),
            _ => (!b, None),
        };
        let rd = (op >> 12 & 15) as usize;
        if !(8..=11).contains(&opc) {
            if rd == 15 {
                self.r[15] = res;
                self.flush = true;
                if s {
                    let sp = self.spsr();
                    self.write_cpsr(sp);
                }
                return;
            }
            self.r[rd] = res;
        }
        if s {
            self.set_nz(res);
            match arith {
                Some((c, v)) => self.cpsr = (self.cpsr & !(C | V)) | if c { C } else { 0 } | if v { V } else { 0 },
                None => self.cpsr = (self.cpsr & !C) | if sc { C } else { 0 },
            }
        }
    }

    /// The second operand of a data-processing instruction (or an MSR) and the barrel
    /// shifter's carry out.
    fn operand2(&self, op: u32) -> (u32, bool) {
        if op & (1 << 25) != 0 {
            let rot = (op >> 8 & 15) * 2;
            let v = (op & 0xFF).rotate_right(rot);
            return (v, if rot == 0 { self.cpsr & C != 0 } else { v >> 31 != 0 });
        }
        let typ = op >> 5 & 3;
        if op & 0x10 != 0 {
            // Shifted by a register: r15 reads as the address + 12 as Rm, + 8 as Rs.
            let rm = self.reg(op & 15, 12);
            let amt = self.reg(op >> 8 & 15, 8) & 0xFF;
            self.shift(rm, typ, amt, false)
        } else {
            self.shift(self.reg(op & 15, 8), typ, op >> 7 & 31, true)
        }
    }

    fn psr_transfer(&mut self, op: u32) {
        let spsr = op & (1 << 22) != 0;
        if op & (1 << 21) == 0 {
            // MRS
            let v = if spsr { self.spsr() } else { self.cpsr };
            self.r[(op >> 12 & 15) as usize] = v;
            return;
        }
        // MSR: bit 16 picks the control bits, bit 19 the flags (ARMv3's "all" and "flg").
        // The value is the barrel shifter's operand, as for data processing: an
        // immediate, or Rm shifted by an immediate or by a register (BX's encoding,
        // 0x012FFF1x, is "Rm LSL r15" here and so writes the CPSR: hil/tests/arm_fuzz).
        let v = self.operand2(op).0;
        let mut mask = 0;
        if op & (1 << 19) != 0 {
            mask |= 0xF000_0000;
        }
        if op & (1 << 16) != 0 {
            mask |= 0xFF;
        }
        if spsr {
            let old = self.spsr();
            self.set_spsr((old & !mask) | (v & mask));
        } else {
            // User mode cannot change the control bits.
            if self.mode() == mode::USR {
                mask &= 0xF000_0000;
            }
            self.write_cpsr((self.cpsr & !mask) | (v & mask));
        }
    }

    /// Bits 7 and 4 set with bits 27-25 clear. The core looks at no more than that: bits
    /// 6-5 (ARMv4's halfword transfers) are ignored, bit 24 makes it SWP, and bit 23 or 22
    /// (ARMv3M's long multiplies among them) a multiply that leaves 0 in Rd and, with S,
    /// N and V clear, Z and C set (`hil/tests/arm_fuzz`).
    fn multiply_space(&mut self, bus: &mut impl ArmBus, op: u32) {
        if op & (1 << 24) != 0 {
            self.swap(bus, op)
        } else if op & (3 << 22) != 0 {
            self.cycles += I_CYC; // not measured
            let rd = (op >> 16 & 15) as usize;
            if rd != 15 {
                self.r[rd] = 0;
                if op & (1 << 20) != 0 {
                    self.cpsr = (self.cpsr & !(N | Z | C | V)) | Z | C;
                }
            } else if op & (1 << 20) != 0 {
                // With Rd r15: r15 is not written, and the flags are the SPSR's (the mode
                // stays: hil/tests/arm_fuzz, after an SPSR_svc holding the undefined mode).
                let sp = self.spsr();
                self.cpsr = (self.cpsr & !0xF000_0000) | (sp & 0xF000_0000);
            }
        } else {
            self.multiply(op)
        }
    }

    /// MUL, MLA as the core does them (`hil/tests/arm_fuzz`, all 263 that ran): modified
    /// Booth recoding, two bits of Rs a cycle, each partial product added to (or taken
    /// from) Rd through the ALU, Rd written every cycle and Rm read again every cycle --
    /// so with Rd the same as Rm the result is not the product. Rd starts as the
    /// accumulator (MLA) or 0. The multiply stops once the bits of Rs above the ones used
    /// are all 0. Rm as r15 reads as the instruction's address + 12, Rs and the accumulator
    /// + 8. With S: N and Z from the result, C the barrel shifter's carry out in the last
    /// cycle, V kept.
    fn multiply(&mut self, op: u32) {
        let rd = (op >> 16 & 15) as usize;
        let (rm, rs) = (op & 15, op >> 8 & 15);
        let s = self.reg(rs, 8);
        let mut acc = if op & (1 << 21) != 0 { self.reg(op >> 12 & 15, 8) } else { 0 };
        let mut c = self.cpsr & C != 0;
        let mut prev = 0u32; // Booth's bit to the right
        let write = |a: &mut Self, v: u32| {
            if rd != 15 {
                a.r[rd] = v;
            }
        };
        write(self, acc);
        let mut steps = 0u64;
        for k in 0..16 {
            let bits = (s >> (2 * k) & 3) << 1 | prev;
            prev = s >> (2 * k + 1) & 1;
            let (neg, twice, zero) = match bits {
                0 | 7 => (false, false, true),
                1 | 2 => (false, false, false),
                3 => (false, true, false),
                4 => (true, true, false),
                _ => (true, false, false),
            };
            let sh = 2 * k + twice as u32;
            let m = self.reg(rm, 12);
            if sh > 0 {
                c = m >> (32 - sh) & 1 != 0;
            }
            if !zero {
                let p = m << sh;
                acc = if neg { acc.wrapping_sub(p) } else { acc.wrapping_add(p) };
            }
            write(self, acc);
            steps += 1;
            if 2 * k + 1 >= 31 || s >> (2 * k + 1) == 0 {
                break;
            }
        }
        self.cycles += I_CYC * steps.div_ceil(4);
        if op & (1 << 20) != 0 {
            self.set_nz(acc);
            self.cpsr = (self.cpsr & !C) | if c { C } else { 0 };
        }
    }

    fn swap(&mut self, bus: &mut impl ArmBus, op: u32) {
        self.mem(bus, 2);
        let a = self.r[(op >> 16 & 15) as usize];
        // r15 as the value stored reads as the address + 12.
        let rm = self.reg(op & 15, 12);
        let rd = (op >> 12 & 15) as usize;
        if op & (1 << 22) != 0 {
            let t = bus.read8(a);
            bus.write8(a, rm as u8);
            self.r[rd] = t as u32;
        } else {
            let t = bus.read32(a & !3).rotate_right(8 * (a & 3));
            bus.write32(a & !3, rm);
            self.r[rd] = t;
        }
    }

    fn single_transfer(&mut self, bus: &mut impl ArmBus, op: u32) {
        let (pre, up, byte, wb, load) =
            (op & (1 << 24) != 0, op & (1 << 23) != 0, op & (1 << 22) != 0, op & (1 << 21) != 0, op & (1 << 20) != 0);
        let rn = op >> 16 & 15;
        let rd = (op >> 12 & 15) as usize;
        let off = if op & (1 << 25) != 0 {
            let rm = self.reg(op & 15, 8);
            self.shift(rm, op >> 5 & 3, op >> 7 & 31, true).0
        } else {
            op & 0xFFF
        };
        let base = self.reg(rn, 8);
        let moved = if up { base.wrapping_add(off) } else { base.wrapping_sub(off) };
        let a = if pre { moved } else { base };
        if load {
            self.mem(bus, 1);
            self.cycles += I_CYC;
            let v = if byte { bus.read8(a) as u32 } else { bus.read32(a & !3).rotate_right(8 * (a & 3)) };
            if !pre || wb {
                self.r[rn as usize] = moved;
            }
            self.r[rd] = v;
            self.flush |= rd == 15;
        } else {
            self.mem(bus, 1);
            // A stored r15 is the instruction's address + 12.
            let v = if rd == 15 { self.r[15].wrapping_add(8) } else { self.r[rd] };
            if byte {
                bus.write8(a, v as u8);
            } else {
                bus.write32(a & !3, v);
            }
            if !pre || wb {
                self.r[rn as usize] = moved;
            }
        }
    }

    fn block_transfer(&mut self, bus: &mut impl ArmBus, op: u32) {
        let (pre, up, s, wb, load) =
            (op & (1 << 24) != 0, op & (1 << 23) != 0, op & (1 << 22) != 0, op & (1 << 21) != 0, op & (1 << 20) != 0);
        let rn = (op >> 16 & 15) as usize;
        let list = op & 0xFFFF;
        let n = list.count_ones();
        let base = self.r[rn];
        // The lowest register goes to the lowest address.
        let start = match (up, pre) {
            (true, false) => base,
            (true, true) => base.wrapping_add(4),
            (false, false) => base.wrapping_sub(4 * n).wrapping_add(4),
            (false, true) => base.wrapping_sub(4 * n),
        };
        let end = if up { base.wrapping_add(4 * n) } else { base.wrapping_sub(4 * n) };
        // With S (and no r15 loaded) the user bank's registers are transferred. The base
        // written back is the user bank's for an STM, the current mode's for an LDM
        // (hil/tests/arm_fuzz: an STMIB r13!^ left SVC's r13 and stored user r13 as the
        // new base; LDMDA r14!^ and LDMIB r13!^ wrote SVC's).
        let user = s && !(load && list & 0x8000 != 0);
        self.mem(bus, n as u64);
        if load {
            self.cycles += I_CYC;
        }
        self.flush |= load && list & 0x8000 != 0;
        let writeback = |a: &mut Self| {
            if user && !load {
                a.set_user_reg(rn, end)
            } else {
                // An LDM^ writing back a banked base: the user bank's copy of the register
                // gets the old base ORed in as well (hil/tests/arm_fuzz, observe mode: an
                // LDMIB r13!^ in SVC mode left user r13 0xC0E79DBA | 0x4030). With the base
                // not banked the two are one register, and the write-back below wins.
                if user {
                    let u = a.user_reg(rn);
                    a.set_user_reg(rn, u | base);
                }
                a.r[rn] = end
            }
        };
        let mut a = start;
        let mut first = true;
        for i in 0..16 {
            if list & (1 << i) == 0 {
                continue;
            }
            if load {
                let v = bus.read32(a & !3);
                if first && wb {
                    writeback(self);
                }
                if user { self.set_user_reg(i, v) } else { self.r[i] = v }
            } else {
                let v = if i == 15 {
                    self.r[15].wrapping_add(8)
                } else if user {
                    self.user_reg(i)
                } else {
                    self.r[i]
                };
                bus.write32(a & !3, v);
                if first && wb {
                    writeback(self);
                }
            }
            first = false;
            a = a.wrapping_add(4);
        }
        if load && s && list & 0x8000 != 0 {
            let sp = self.spsr();
            self.write_cpsr(sp);
        }
    }
}

fn add(a: u32, b: u32, c: bool) -> (u32, Option<(bool, bool)>) {
    let r = a as u64 + b as u64 + c as u64;
    let res = r as u32;
    (res, Some((r >> 32 != 0, (!(a ^ b) & (a ^ res)) >> 31 != 0)))
}

/// a - b - !c (c is "no borrow").
fn sub(a: u32, b: u32, c: bool) -> (u32, Option<(bool, bool)>) {
    let r = (a as u64).wrapping_sub(b as u64).wrapping_sub(!c as u64);
    let res = r as u32;
    (res, Some((r >> 32 == 0, ((a ^ b) & (a ^ res)) >> 31 != 0)))
}
