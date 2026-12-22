//! The fast core held to the interpreter: random SH-4
//! programs run twice, once on the interpreter alone and once with the fast core taking
//! the quiet runs, for random numbers of steps at a time; after each, every register, the
//! pipeline's state, clock, bus holds, events and counters, both caches, the bus model,
//! the store queues and RAM must agree.
//!
//! The programs are the core prototype's `fuzz` generator (experiments/core-proto): every
//! load and store form (misaligned ones too: an exception the handler steps over), FPU
//! work in random FPSCR modes, store-queue stores and flushes, PREF, OCBI, OCBP, OCBWB,
//! MOVCA.L, CCR writes (OCI, ICI, the instruction cache off and on, its index mode), runs
//! of uncached stores (bus holds), code bigger than the instruction cache, code rewritten
//! while the instruction cache may hold the old, and an interrupt source asserting at
//! random times, taken as `Machine::step` takes one. Added in the review of 2026-12-02:
//! every kind of branch (BRA, BRAF, JMP, BSR, BSRF, JSR, RTS) with a random delay slot
//! (loads and stores that may fault there included), TRAPA, SR rewritten (IMASK, S, the
//! register bank), FSCHG and FRCHG, pushes and pops of system registers, MAC.L, MAC.W,
//! TAS.B and PC-relative loads. And one load that reads one of the CPU's own registers
//! or RAM from one run to the next (2026-12-06).
//!
//! `FAST_SEEDS=a-b` runs those seeds (default 1-24), `FAST_STEPS` steps each (default
//! 60,000).

use accucast_core::sh4::cache::{CacheBus, PhysMem};
use accucast_core::sh4::fast::{FastCore, GATE, Quiet, quiet_ref};
use accucast_core::sh4::timing::Pipeline;
use accucast_core::sh4::{Bus, Cpu, decode};

const RAM: usize = 0x100_0000;
const CODE: u32 = 0x8C01_0000;
const VBR: u32 = 0x8C00_0000;
const DATA: u32 = 0x8C10_0000;
const SMC: u32 = 0x8C02_0000;

/// System RAM behind the caches; anything else reads 0.
#[derive(Clone)]
struct Mem(Vec<u8>);
impl Mem {
    fn ram(a: u32) -> Option<usize> {
        (a & 0x1C00_0000 == 0x0C00_0000).then_some((a & 0xFF_FFFF) as usize)
    }
}
impl PhysMem for Mem {
    fn ram_base(&self) -> *const u8 {
        self.0.as_ptr()
    }
    fn read8(&mut self, a: u32) -> u8 {
        Mem::ram(a).map_or(0, |i| self.0[i])
    }
    fn read16(&mut self, a: u32) -> u16 {
        Mem::ram(a).map_or(0, |i| u16::from_le_bytes([self.0[i], self.0[i + 1]]))
    }
    fn read32(&mut self, a: u32) -> u32 {
        Mem::ram(a).map_or(0, |i| u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap()))
    }
    fn write8(&mut self, a: u32, v: u8) {
        if let Some(i) = Mem::ram(a) {
            self.0[i] = v
        }
    }
    fn write16(&mut self, a: u32, v: u16) {
        if let Some(i) = Mem::ram(a) {
            self.0[i..i + 2].copy_from_slice(&v.to_le_bytes())
        }
    }
    fn write32(&mut self, a: u32, v: u32) {
        if let Some(i) = Mem::ram(a) {
            self.0[i..i + 4].copy_from_slice(&v.to_le_bytes())
        }
    }
}

/// xorshift64*.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() >> 33) as u32 % n
    }
    fn chance(&mut self, pct: u32) -> bool {
        self.below(100) < pct
    }
}

struct Gen {
    r: Rng,
    code: Vec<u16>,
    /// The seed's bits from 32 up ([`setup`]).
    variant: u32,
}

impl Gen {
    fn emit(&mut self, w: u16) {
        self.code.push(w)
    }
    fn d(&mut self) -> u16 {
        1 + self.r.below(6) as u16
    }
    fn any(&mut self) -> u16 {
        self.r.below(7) as u16
    }
    fn p(&mut self) -> u16 {
        8 + self.r.below(2) as u16
    }
    fn mov_imm(&mut self, n: u16, v: i8) {
        self.emit(0xE000 | n << 8 | v as u8 as u16)
    }

    fn alu(&mut self) {
        let (n, m) = (self.any(), self.any());
        let w = match self.r.below(36) {
            0 => 0x6003 | n << 8 | m << 4,
            1 => 0xE000 | n << 8 | self.r.below(256) as u16,
            2 => 0x300C | n << 8 | m << 4,
            3 => 0x7000 | n << 8 | self.r.below(256) as u16,
            4 => 0x3008 | n << 8 | m << 4,
            5 => 0x2009 | n << 8 | m << 4,
            6 => 0x200B | n << 8 | m << 4,
            7 => 0x200A | n << 8 | m << 4,
            8 => 0x6007 | n << 8 | m << 4,
            9 => 0x600B | n << 8 | m << 4,
            10 => 0x600C | n << 8 | m << 4,
            11 => 0x600D | n << 8 | m << 4,
            12 => 0x600E | n << 8 | m << 4,
            13 => 0x600F | n << 8 | m << 4,
            14 => 0x3000 | n << 8 | m << 4,
            15 => 0x3002 | n << 8 | m << 4,
            16 => 0x3003 | n << 8 | m << 4,
            17 => 0x3006 | n << 8 | m << 4,
            18 => 0x3007 | n << 8 | m << 4,
            19 => 0x2008 | n << 8 | m << 4,
            20 => [0x4000, 0x4001, 0x4021, 0x4004, 0x4005, 0x4008, 0x4009, 0x4018, 0x4019, 0x4028, 0x4029, 0x4024, 0x4025][self.r.below(13) as usize] | n << 8,
            21 => 0x0007 | n << 8 | m << 4,
            22 => 0x300D | n << 8 | m << 4,
            23 => 0x3005 | n << 8 | m << 4,
            24 => 0x001A | n << 8,
            25 => 0x000A | n << 8,
            26 => 0x0029 | n << 8,
            27 => [0x0018, 0x0008, 0x0019][self.r.below(3) as usize],
            28 => 0x6009 | n << 8 | m << 4,
            29 => 0x200D | n << 8 | m << 4,
            30 => 0x300E | n << 8 | m << 4,
            31 => 0x300A | n << 8 | m << 4,
            32 => 0x2007 | n << 8 | m << 4,
            33 => 0x3004 | n << 8 | m << 4,
            34 => 0x400C | n << 8 | m << 4,
            _ => 0x400D | n << 8 | m << 4,
        };
        self.emit(w)
    }

    fn mem(&mut self) {
        let (p, d) = (self.p(), self.d());
        let disp = self.r.below(16) as u16;
        if self.r.chance(2) {
            // A load through a null pointer or one near it (the first kilobyte of P0,
            // not RAM: it reads 0): no line of the cache holds it, valid or not, though
            // one that is not valid may be where it looks, with what it last held.
            let v = 4 * self.r.below(32) as i8;
            self.mov_imm(0, v);
            let w = [0x6000, 0x6001, 0x6002][self.r.below(3) as usize] | d << 8;
            self.emit(w);
            return;
        }
        if self.r.chance(3) {
            let v = 1 + 2 * self.r.below(8) as i8;
            self.mov_imm(0, v);
            let w = match self.r.below(4) {
                0 => 0x0005 | p << 8 | d << 4,
                1 => 0x0006 | p << 8 | d << 4,
                2 => 0x000D | d << 8 | p << 4,
                _ => 0x000E | d << 8 | p << 4,
            };
            self.emit(w);
            return;
        }
        let w = match self.r.below(14) {
            0 => 0x1000 | p << 8 | d << 4 | disp,
            1 => 0x5000 | d << 8 | p << 4 | disp,
            2 => 0x8000 | p << 4 | disp,
            3 => 0x8100 | p << 4 | disp,
            4 => 0x8400 | p << 4 | disp,
            5 => 0x8500 | p << 4 | disp,
            6 => 0xC000 | self.r.below(256) as u16,
            7 => 0xC100 | self.r.below(128) as u16,
            8 => 0xC200 | self.r.below(64) as u16,
            9 => 0xC400 | self.r.below(256) as u16,
            10 => 0xC500 | self.r.below(128) as u16,
            11 => 0xC600 | self.r.below(64) as u16,
            12 => {
                let v = 4 * self.r.below(16) as i8;
                self.mov_imm(0, v);
                match self.r.below(6) {
                    k @ 0..=2 => [0x0004, 0x0005, 0x0006][k as usize] | p << 8 | d << 4,
                    k => [0x000C, 0x000D, 0x000E][k as usize - 3] | d << 8 | p << 4,
                }
            }
            _ => match self.r.below(6) {
                k @ 0..=2 => [0x2000, 0x2001, 0x2002][k as usize] | p << 8 | d << 4,
                k => [0x6000, 0x6001, 0x6002][k as usize - 3] | d << 8 | p << 4,
            },
        };
        self.emit(w)
    }

    fn fpu(&mut self) {
        let (n, m) = (self.r.below(16) as u16, self.r.below(16) as u16);
        if self.r.chance(6) {
            match self.r.below(8) {
                0 => self.mov_imm(1, 0),
                1 => self.mov_imm(1, 1),
                2 => {
                    self.mov_imm(1, 4);
                    self.emit(0x4128);
                }
                3 => {
                    self.mov_imm(1, 4);
                    self.emit(0x4128);
                    self.emit(0x7101);
                }
                4 => {
                    self.mov_imm(1, 64);
                    self.emit(0x311C);
                }
                5 => {
                    self.mov_imm(1, 8);
                    self.emit(0x4128);
                }
                6 => {
                    self.mov_imm(1, 16);
                    self.emit(0x4128);
                }
                _ => self.mov_imm(1, -128),
            }
            self.emit(0x416A);
            return;
        }
        let p = self.p();
        let w = match self.r.below(23) {
            0 => 0xF000 | n << 8 | m << 4,
            1 => 0xF001 | n << 8 | m << 4,
            2 => 0xF002 | n << 8 | m << 4,
            3 => 0xF003 | n << 8 | m << 4,
            4 => 0xF004 | n << 8 | m << 4,
            5 => 0xF005 | n << 8 | m << 4,
            6 => 0xF00E | n << 8 | m << 4,
            7 => 0xF00C | n << 8 | m << 4,
            8 => 0xF008 | n << 8 | p << 4,
            9 => 0xF00A | p << 8 | m << 4,
            10 => 0xF04D | n << 8,
            11 => 0xF05D | n << 8,
            12 => 0xF06D | n << 8,
            13 => 0xF07D | n << 8,
            14 => 0xF08D | n << 8,
            15 => 0xF09D | n << 8,
            16 => 0xF02D | n << 8,
            17 => 0xF03D | m << 8,
            18 => 0xF0ED | (self.r.below(4) as u16) << 10 | (self.r.below(4) as u16) << 8,
            19 => 0xF1FD | (self.r.below(4) as u16) << 10,
            20 => 0xF01D | m << 8,
            // FSCA FPUL, DRn.
            22 => 0xF0FD | (self.r.below(8) as u16) << 9,
            // FSCHG and FRCHG now and then (a block follows the mode through them).
            21 if self.r.chance(15) => [0xF3FD, 0xFBFD][self.r.below(2) as usize],
            _ => 0xF00D | n << 8,
        };
        self.emit(w)
    }

    fn cache(&mut self) {
        let p = self.p();
        let w = [0x0083, 0x0093, 0x00A3, 0x00B3, 0x00C3][self.r.below(5) as usize] | p << 8;
        self.emit(w)
    }

    fn sq(&mut self) {
        let q = self.r.below(2) as u16 * 8;
        for k in 0..8 {
            let d = self.d();
            self.emit(0x1A00 | d << 4 | (q + k));
        }
        if self.r.chance(30) {
            let v = if self.r.below(2) == 0 { 0x0C } else { 0x10 };
            self.mov_imm(1, v);
            let v = 0x1D10 | self.r.below(2) as u16;
            self.emit(v);
        }
        if q == 0 {
            self.emit(0x0A83);
        } else {
            self.emit(0x61A3);
            self.emit(0x7120);
            self.emit(0x0183);
        }
    }

    fn ccr(&mut self) {
        // KOS's settings, the operand cache write-through, the instruction cache off (its
        // lines kept) and its index mode (IIX).
        let v = if self.variant & WRITTEN_THROUGH != 0 {
            // P1 written through, as dcload has it: also with P0, with OIX, with either
            // cache emptied; and now and then copied back.
            [0x101, 0x901, 0x109, 0x103, 0x181, 0x105][self.r.below(6) as usize]
        } else if self.variant & CACHE_MODES != 0 {
            // And the operand cache numbering its lines by address bit 25 (OIX), with
            // P0's stores written through (WT), both, and with P1's written through too.
            [0x10D, 0x905, 0x105, 0x185, 0x107, 0x187, 0x183, 0x18D, 0x8185, 0x985][self.r.below(10) as usize]
        } else {
            [0x10D, 0x905, 0x105, 0x105, 0x005, 0x8105, 0x8905][self.r.below(7) as usize]
        };
        self.mov_imm(1, (v >> 8) as i8);
        self.emit(0x4118);
        self.emit(0x7100 | (v & 0xFF) as u16);
        self.emit(0x2C12);
    }

    /// A load from QACR0 (one of the CPU's own registers, which the pipeline counts as no
    /// operand access) or from RAM, by T: one instruction that does either from one run
    /// of it to the next (the fast core enters a block timed as it last went).
    fn p4_or_ram(&mut self) {
        // r0 = -T; r1 = T ? R13 (0xFF000038) : R8.
        self.emit(0x0029);
        self.emit(0x600B);
        self.emit(0x6183);
        self.emit(0x21DA);
        self.emit(0x2109);
        self.emit(0x218A);
        let d = self.d();
        self.emit(0x6012 | d << 8 | 1 << 4);
    }

    fn holds(&mut self) {
        for k in 0..40 {
            let d = self.d();
            self.emit(0x1B00 | d << 4 | (k & 15));
        }
    }

    /// The performance counters: read PMCTR1L or 2L (counting CPU cycles since the
    /// start), or restart counter 2 in another mode.
    fn counters(&mut self) {
        // r1 = 0xFF100008 or 0xFF100010: MOV #-1,R1; SHLL16; SHLL8 (0xFF000000), then 0x10 << 16.
        self.mov_imm(1, -1);
        self.emit(0x4128);
        self.emit(0x4118);
        self.mov_imm(2, 0x10);
        self.emit(0x4228);
        self.emit(0x312C);
        let w = if self.r.chance(50) { 0x7108 } else { 0x7110 };
        self.emit(w);
        if self.r.chance(80) {
            let d = self.d();
            self.emit(0x6012 | d << 8 | 1 << 4);
        } else {
            // PMCR2 (0xFF000088) = 0xC000 | mode: r1 = 0xFF000088.
            self.mov_imm(1, -1);
            self.emit(0x4128);
            self.emit(0x4118);
            self.emit(0x7144);
            self.emit(0x7144);
            let mode = [0x13u16, 0x14, 0x23, 0x0E, 0x28][self.r.below(5) as usize];
            self.mov_imm(2, -64);
            self.emit(0x4218);
            self.emit(0x7200 | mode);
            self.emit(0x2121);
        }
    }

    fn smc(&mut self) {
        let p2 = self.r.chance(50);
        self.mov_imm(0, if p2 { -84 } else { -116 });
        self.emit(0x4018);
        self.emit(0x7002);
        self.emit(0x4028);
        let x = self.r.below(128) as u16;
        self.mov_imm(2, -31);
        self.emit(0x4218);
        self.emit(0x7200 | x);
        self.emit(0x2021);
        if !p2 && self.r.chance(60) {
            self.emit(0x00B3);
        }
        if self.r.chance(60) {
            self.mov_imm(1, 9);
            self.emit(0x4118);
            self.emit(0x7105);
            self.emit(0x2C12);
        }
        let call_p2 = self.r.chance(30);
        if call_p2 != p2 {
            self.mov_imm(3, 32);
            self.emit(0x4318);
            self.emit(0x4328);
            self.emit(0x203A);
        }
        self.emit(0x400B);
        self.emit(0x0009);
    }

    /// Exactly one instruction that may sit in a delay slot: an ALU operation, a load or
    /// store of a single-instruction form (misaligned ones raise in the slot), an FMOV,
    /// a read of PR, or a PREF (of a store queue, which flushes it, or of a line of RAM:
    /// a block's last instruction that can wait).
    fn slot(&mut self) {
        let (p, d) = (self.p(), self.d());
        let disp = self.r.below(16) as u16;
        let w = match self.r.below(12) {
            10 => 0x0A83,
            11 => 0x0083 | p << 8,
            0..=4 => return self.alu(),
            5 => match self.r.below(6) {
                k @ 0..=2 => [0x2000, 0x2001, 0x2002][k as usize] | p << 8 | d << 4,
                k => [0x6000, 0x6001, 0x6002][k as usize - 3] | d << 8 | p << 4,
            },
            6 => [0x1000 | p << 8 | d << 4 | disp, 0x5000 | d << 8 | p << 4 | disp, 0x8400 | p << 4 | disp, 0x8100 | p << 4 | disp][self.r.below(4) as usize],
            7 => match self.r.below(6) {
                k @ 0..=2 => [0x2004, 0x2005, 0x2006][k as usize] | p << 8 | d << 4,
                k => [0x6004, 0x6005, 0x6006][k as usize - 3] | d << 8 | p << 4,
            },
            8 => [0xF008 | (self.r.below(16) as u16) << 8 | p << 4, 0xF00A | p << 8 | (self.r.below(16) as u16) << 4][self.r.below(2) as usize],
            _ => 0x002A | d << 8,
        };
        self.emit(w)
    }

    /// The register-only filler a branch jumps over.
    fn filler(&mut self, k: u32) {
        for _ in 0..k {
            self.alu();
        }
    }

    /// Unconditional branches of every kind, each with a random slot: BRA, BRAF, JMP over
    /// a few instructions; BSR, BSRF, JSR to a routine that returns with RTS.
    fn branches(&mut self) {
        let k = self.r.below(4);
        match self.r.below(6) {
            0 => {
                self.emit(0xA000 | k as u16);
                self.slot();
                self.filler(k);
            }
            1 => {
                self.mov_imm(3, 2 * k as i8);
                self.emit(0x0323);
                self.slot();
                self.filler(k);
            }
            2 => {
                // MOVA @(d,PC),R0; JMP @R0; slot; filler; (pad) target, 4-aligned.
                let i = self.code.len();
                self.emit(0);
                self.emit(0x402B);
                self.slot();
                self.filler(k);
                if !self.code.len().is_multiple_of(2) {
                    self.emit(0x0009);
                }
                let t = self.code.len();
                self.code[i] = 0xC700 | ((t - (i & !1) - 2) / 2) as u16;
            }
            kind => {
                // A call: [setup] call; slot; BRA over; slot; routine: filler; RTS; slot.
                let j = self.r.below(4);
                let i = self.code.len();
                match kind {
                    3 => self.emit(0xB002),
                    4 => {
                        self.mov_imm(3, 4);
                        self.emit(0x0303);
                    }
                    _ => {
                        self.emit(0);
                        self.emit(0x400B);
                    }
                }
                self.slot();
                // The BRA the routine returns to: its slot must not fault, or the handler's
                // step over it would land in the routine, which returns here again.
                let bra = self.code.len();
                self.emit(0);
                self.alu();
                if kind == 5 && !self.code.len().is_multiple_of(2) {
                    self.emit(0x0009);
                }
                let routine = self.code.len();
                if kind == 5 {
                    self.code[i] = 0xC700 | ((routine - (i & !1) - 2) / 2) as u16;
                }
                self.filler(j);
                self.emit(0x000B);
                self.slot();
                let end = self.code.len();
                self.code[bra] = 0xA000 | (end - bra - 2) as u16;
                // BSR's and BSRF's targets are fixed above: the routine follows the BRA's slot.
                debug_assert!(kind == 5 || routine == bra + 2);
            }
        }
    }

    /// A TRAPA (the handler steps over the NOP after it), or SR rewritten: IMASK and S
    /// changed, and now and then the register bank.
    fn system(&mut self) {
        if self.r.chance(40) {
            let imm = self.r.below(256) as u16;
            self.emit(0xC300 | imm);
            self.emit(0x0009);
            return;
        }
        let bank = self.r.chance(25);
        for pass in 0..1 + bank as u32 {
            self.emit(0x0102);
            let x = (self.r.below(256) & 0x72) as i8;
            self.mov_imm(2, x);
            self.emit(0x212A);
            if bank {
                // Into the other bank, some work there, and back (R7 counts loops).
                self.mov_imm(3, 0x20);
                self.emit(0x4328);
                self.emit(0x4318);
                self.emit(0x213A);
            }
            self.emit(0x410E);
            if bank && pass == 0 {
                let k = 1 + self.r.below(3);
                self.filler(k);
            }
        }
    }

    /// The stack (R15): system and general registers pushed and popped in pairs, MAC.L
    /// and MAC.W, TAS.B, PC-relative loads.
    fn stack(&mut self) {
        let d = self.d();
        match self.r.below(7) {
            0 => {
                self.emit(0x4F22);
                self.alu();
                self.emit(0x4F26);
            }
            1 => {
                self.emit(0x4F12);
                self.alu();
                self.emit(0x4F16);
            }
            2 => {
                self.emit(0x4F13);
                self.alu();
                self.emit(0x4F17);
            }
            3 => {
                self.emit(0x2F06 | d << 4);
                self.alu();
                self.emit(0x60F6 | d << 8);
            }
            4 => {
                let (n, m) = (self.p(), self.p());
                let w = [0x000F, 0x400F][self.r.below(2) as usize] | n << 8 | m << 4;
                self.emit(w);
            }
            5 => {
                let p = self.p();
                self.emit(0x401B | p << 8);
            }
            _ => {
                let disp = self.r.below(256) as u16;
                let w = [0xD000, 0x9000][self.r.below(2) as usize] | d << 8 | disp;
                self.emit(w);
            }
        }
    }

    fn body(&mut self, len: u32) {
        for _ in 0..len {
            // R8 and R9 put back on an 8-byte boundary now and then: otherwise the byte and
            // word forms leave them misaligned, nearly every access faults, and the inline
            // hit paths of generated code are hardly reached.
            if self.r.chance(12) {
                self.mov_imm(0, -8);
                let w = 0x2009 | self.p() << 8;
                self.emit(w);
            }
            match self.r.below(100) {
                0..=35 => self.alu(),
                36..=39 => self.branches(),
                40..=64 => self.mem(),
                65..=84 => self.fpu(),
                85..=89 => self.cache(),
                90..=92 => self.sq(),
                93 => self.counters(),
                94 => self.ccr(),
                95 if self.r.chance(50) => self.holds(),
                95 => self.p4_or_ram(),
                96 | 97 => self.smc(),
                _ => match self.r.below(8) {
                    0..=4 => self.branches(),
                    5 => self.system(),
                    _ => self.stack(),
                },
            }
        }
    }

    fn program(&mut self, segments: u32) {
        for _ in 0..segments {
            if self.r.chance(50) {
                let v = 2 + self.r.below(6) as i8;
                self.mov_imm(7, v);
                let top = self.code.len();
                let len = 4 + self.r.below(30);
                self.body(len);
                let disp = top as i32 - (self.code.len() as i32 + 3);
                if disp >= -128 {
                    self.emit(0x4710);
                    self.emit(0x8B00 | disp as i8 as u8 as u16);
                }
            } else {
                let len = 4 + self.r.below(40);
                self.body(len);
                let skip = self.r.below(6) as u16;
                let v = 0x2008 | (self.d() << 8) | (self.d() << 4);
                self.emit(v);
                let v = [0x8900, 0x8B00, 0x8D00, 0x8F00][self.r.below(4) as usize] | skip;
                self.emit(v);
                // (A delayed branch's slot is the first of these: a PREF there now and then.)
                if v & 0x0400 != 0 && self.r.chance(25) {
                    let w = if self.r.below(2) == 0 { 0x0A83 } else { 0x0083 | self.p() << 8 };
                    self.emit(w);
                } else {
                    self.alu();
                }
                for _ in 0..skip {
                    self.alu();
                }
            }
        }
        // Round again from the top: MOV.L @(disp,PC),R0; JMP @R0; NOP; the address.
        let i = self.code.len();
        self.emit(0);
        self.emit(0x402B);
        self.emit(0x0009);
        if !self.code.len().is_multiple_of(2) {
            self.emit(0x0009);
        }
        let t = self.code.len();
        self.code[i] = 0xD000 | ((t - (i & !1) - 2) / 2) as u16;
        self.emit(CODE as u16);
        self.emit((CODE >> 16) as u16);
    }
}

/// A small machine: the CPU behind its caches, RAM, and an interrupt source asserting at
/// random times, taken as `Machine::step` takes one. Runs as `Machine::run` does: a step
/// (with the interrupt check), then a quiet run up to the next assertion.
struct Sim {
    cpu: Cpu,
    bus: CacheBus<Mem>,
    pipe: Pipeline,
    irq_at: u64,
    irq_rng: Rng,
    irqs: u64,
    steps: u64,
    fast: Option<FastCore>,
}

impl Sim {
    fn run(&mut self, max: u64) {
        let mut left = max;
        while left > 0 {
            let pc = self.cpu.pc;
            if self.pipe.now() >= self.irq_at && self.cpu.sr & 0x1000_0000 == 0 {
                let w = self.bus.peek_fetch(pc);
                let op = decode(w);
                if !self.pipe.mid_pair(&self.cpu, w, op) && self.cpu.enter_interrupt(0x400) {
                    self.pipe.interrupt(&self.cpu, Some((w, op)));
                    self.irq_at = self.pipe.now() + 30 + self.irq_rng.below(3000) as u64;
                    self.irqs += 1;
                    self.steps += 1;
                    left -= 1;
                    continue;
                }
            }
            self.bus.mem.advance(self.pipe.now());
            self.cpu.step_timed(&mut self.bus, &mut self.pipe);
            self.steps += 1;
            left -= 1;
            if left == 0 || self.pipe.now() >= self.irq_at {
                continue;
            }
            let q = Quiet { max: left, until: self.irq_at, gate: self.cpu.sr & GATE, io: 0, watch_low: false, resume: false };
            let e = match &mut self.fast {
                Some(f) => f.quiet(&mut self.cpu, &mut self.bus, &mut self.pipe, &q),
                None => quiet_ref(&mut self.cpu, &mut self.bus, &mut self.pipe, &q),
            };
            assert!(e.reset.is_none(), "manual reset");
            self.steps += e.steps;
            left -= e.steps;
        }
    }
}

/// In a seed from bit 32 up: the program's data pointers (R8, R9, R15, GBR) are in P0,
/// the same RAM by its other name (R14 stays in P1).
const DATA_IN_P0: u32 = 1;
/// The cache starts with its lines numbered by address bit 25 (`CCR.OIX`).
const OIX_FIRST: u32 = 2;
/// The program's CCR writes choose among more modes ([`Gen::ccr`]).
const CACHE_MODES: u32 = 4;
/// No interrupts (a program that keeps its own SPC and SSR: one taken would leave its
/// return there).
const NO_IRQS: u32 = 8;
/// The cache starts with P1 written through (`CCR.CB` clear, as dcload has it), and the
/// program's CCR writes mostly leave it so.
const WRITTEN_THROUGH: u32 = 16;

/// A machine with seed `seed`'s program, or `code` in its place (the rest from the seed).
/// The seed's bits from 32 up choose a variant of the machine ([`DATA_IN_P0`],
/// [`OIX_FIRST`], [`CACHE_MODES`], [`WRITTEN_THROUGH`]).
fn setup(seed: u64, fast: bool, code: Option<&[u16]>) -> Sim {
    let variant = (seed >> 32) as u32;
    let mut g = Gen { r: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), code: Vec::new(), variant };
    g.program(400);
    if let Some(c) = code {
        g.code = c.to_vec();
    }
    let mut mem = vec![0u8; RAM];
    let put = |mem: &mut Vec<u8>, a: u32, w: &[u16]| {
        let o = (a & 0xFF_FFFF) as usize;
        for (k, x) in w.iter().enumerate() {
            mem[o + 2 * k..o + 2 * k + 2].copy_from_slice(&x.to_le_bytes());
        }
    };
    put(&mut mem, CODE, &g.code);
    put(&mut mem, VBR + 0x100, &[0x0042, 0x7002, 0x404E, 0x002B, 0x0009]);
    put(&mut mem, SMC, &[0xE100, 0x000B, 0x0009]);
    // (A TLB miss, with translation on: stepped over like the other exceptions.)
    put(&mut mem, VBR + 0x400, &[0x0042, 0x7002, 0x404E, 0x002B, 0x0009]);
    put(&mut mem, VBR + 0x600, &[0x002B, 0x0009]);
    for b in mem.iter_mut().skip((DATA & 0xFF_FFFF) as usize).take(0x2_0000) {
        *b = (g.r.next() >> 56) as u8;
    }
    let mut cpu = Cpu::new();
    cpu.faults = true;
    cpu.pc = CODE;
    cpu.vbr = VBR;
    cpu.set_sr(0x4000_0000);
    cpu.fpscr = 0x0004_0000;
    for r in cpu.r.iter_mut().take(8) {
        *r = g.r.next() as u32;
    }
    cpu.r[8] = DATA;
    cpu.r[9] = DATA + 0x8000;
    cpu.r[10] = 0xE000_0000;
    cpu.r[11] = 0xAC11_0000;
    cpu.r[12] = 0xFF00_001C;
    cpu.r[13] = 0xFF00_0038;
    cpu.r[14] = DATA + 0x1_0000;
    cpu.r[15] = 0x8C0F_0000;
    cpu.gbr = DATA + 0x1000;
    if variant & DATA_IN_P0 != 0 {
        for r in [8, 9, 15] {
            cpu.r[r] &= 0x1FFF_FFFF;
        }
        cpu.gbr &= 0x1FFF_FFFF;
    }
    for bank in cpu.fp.iter_mut() {
        for f in bank.iter_mut() {
            *f = (1.0f32 + (g.r.below(1000) as f32) / 7.0).to_bits() ^ (g.r.below(2) << 31);
        }
    }
    let mut bus = CacheBus::new(Mem(mem));
    bus.set_ccr(match (variant & WRITTEN_THROUGH != 0, variant & OIX_FIRST != 0) {
        (false, false) => 0x105,
        (false, true) => 0x185,
        (true, false) => 0x101,
        (true, true) => 0x181,
    });
    bus.write32(0xFF00_0038, 0x10);
    bus.write32(0xFF00_003C, 0x10);
    bus.bsc = accucast_core::sh4::bsc::Bsc::new();
    let mut irq_rng = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1);
    let irq_at = if variant & NO_IRQS != 0 { u64::MAX } else { 30 + irq_rng.below(3000) as u64 };
    Sim { cpu, bus, pipe: Pipeline::new(), irq_at, irq_rng, irqs: 0, steps: 0, fast: fast.then(fast_core) }
}

/// Where two machines (the interpreter's `a`, the fast core's `b`) differ, if they do.
fn differ_parts(a: (&Cpu, &CacheBus<Mem>, &Pipeline), b: (&Cpu, &CacheBus<Mem>, &Pipeline)) -> Option<String> {
    let mut d = Vec::new();
    if format!("{:?}", a.0) != format!("{:?}", b.0) {
        d.push(format!("cpu:\n  ref  {:x?}\n  fast {:x?}", a.0, b.0));
    }
    let (pa, pb) = (a.2, b.2);
    if (pa.cycle(), pa.held(), pa.now()) != (pb.cycle(), pb.held(), pb.now()) {
        d.push(format!("clock: ref cycle {} held {}, fast cycle {} held {}", pa.cycle(), pa.held(), pb.cycle(), pb.held()));
    }
    if pa.carry() != pb.carry() {
        d.push(format!("pipeline state:\n  ref  {:?}\n  fast {:?}", pa.carry(), pb.carry()));
    }
    let (ea, eb) = (pa.event_totals(), pb.event_totals());
    if ea != eb {
        let e: Vec<_> = (0..64).filter(|&m| ea[m] != eb[m]).map(|m| (m, ea[m], eb[m])).collect();
        d.push(format!("events (mode, ref, fast): {e:x?}"));
    }
    if format!("{:?}", pa.pmu) != format!("{:?}", pb.pmu) {
        d.push(format!("counters: ref {:?} fast {:?}", pa.pmu, pb.pmu));
    }
    if pa.fetch_state() != pb.fetch_state() {
        d.push(format!("fetch: ref {:?} fast {:?}", pa.fetch_state(), pb.fetch_state()));
    }
    let (ba, bb) = (a.1, b.1);
    if ba.stats != bb.stats {
        d.push(format!("cache stats:\n  ref  {:?}\n  fast {:?}", ba.stats, bb.stats));
    }
    if ba.ic[..] != bb.ic[..] {
        d.push("instruction cache".into());
    }
    if ba.oc[..] != bb.oc[..] {
        d.push("operand cache".into());
    }
    if ba.sq != bb.sq || ba.ccr() != bb.ccr() {
        d.push("store queues or CCR".into());
    }
    // The fetch the bus last heard of is scratch, set afresh by every fetch that can use it.
    let (mut sa, sb) = (ba.bsc.clone(), bb.bsc.clone());
    (sa.fetch, sa.fetch_target) = (sb.fetch, sb.fetch_target);
    if format!("{sa:?}") != format!("{sb:?}") {
        d.push(format!("bus:\n  ref  {sa:?}\n  fast {sb:?}"));
    }
    if ba.mem.0 != bb.mem.0 {
        let i = (0..RAM).find(|&i| ba.mem.0[i] != bb.mem.0[i]).unwrap();
        d.push(format!("RAM from {:#x}", i));
    }
    (!d.is_empty()).then(|| d.join("\n"))
}

fn differ(a: &Sim, b: &Sim) -> Option<String> {
    let mut d: Vec<String> = differ_parts((&a.cpu, &a.bus, &a.pipe), (&b.cpu, &b.bus, &b.pipe)).into_iter().collect();
    if a.steps != b.steps || a.irqs != b.irqs {
        d.push(format!("steps ref {} fast {}, interrupts ref {} fast {}", a.steps, b.steps, a.irqs, b.irqs));
    }
    (!d.is_empty()).then(|| d.join("\n"))
}

fn lockstep(seed: u64, steps: u64, code: Option<&[u16]>) -> Result<(u64, accucast_core::sh4::fast::FastStats), String> {
    let (mut a, mut b) = (setup(seed, false, code), setup(seed, true, code));
    let mut r = Rng(seed ^ 0x5DEE_CE66);
    let mut done = 0;
    let mut chunks = Vec::new();
    while done < steps {
        let k = match r.below(4) {
            0 => 1 + r.below(8) as u64,
            1 => 1 + r.below(100) as u64,
            _ => 1 + r.below(3000) as u64,
        };
        a.run(k);
        b.run(k);
        if differ(&a, &b).is_some() {
            return Err(narrow(seed, &chunks, k, done, code));
        }
        chunks.push(k);
        done += k;
    }
    Ok((a.irqs, b.fast.unwrap().stats))
}

/// Run both again to where they last agreed, then the chunk that differed with the fast
/// core's state compared after every block it ran; describe the first that differs.
fn narrow(seed: u64, chunks: &[u64], k: u64, last: u64, code: Option<&[u16]>) -> String {
    let (mut a, mut b) = (setup(seed, false, code), setup(seed, true, code));
    for &c in chunks {
        a.run(c);
        b.run(c);
    }
    let mut left = k;
    while left > 0 {
        let pc = a.cpu.pc;
        // The step, with the interrupt check, on both (both run it on the interpreter).
        if a.pipe.now() >= a.irq_at && a.cpu.sr & 0x1000_0000 == 0 {
            let w = a.bus.peek_fetch(pc);
            let op = decode(w);
            if !a.pipe.mid_pair(&a.cpu, w, op) && a.cpu.enter_interrupt(0x400) {
                a.pipe.interrupt(&a.cpu, Some((w, op)));
                assert!(b.cpu.enter_interrupt(0x400));
                b.pipe.interrupt(&b.cpu, Some((w, op)));
                a.irq_at = a.pipe.now() + 30 + a.irq_rng.below(3000) as u64;
                b.irq_at = b.pipe.now() + 30 + b.irq_rng.below(3000) as u64;
                (a.irqs, b.irqs, a.steps, b.steps) = (a.irqs + 1, b.irqs + 1, a.steps + 1, b.steps + 1);
                left -= 1;
                continue;
            }
        }
        for s in [&mut a, &mut b] {
            s.bus.mem.advance(s.pipe.now());
            s.cpu.step_timed(&mut s.bus, &mut s.pipe);
            s.steps += 1;
        }
        left -= 1;
        if let Some(e) = differ(&a, &b) {
            return format!("seed {seed}: the step at {pc:08x} differs ({} steps in):\n{e}", a.steps);
        }
        if left == 0 || a.pipe.now() >= a.irq_at {
            continue;
        }
        let q = Quiet { max: left, until: a.irq_at, gate: a.cpu.sr & GATE, io: 0, watch_low: false, resume: false };
        let mut found = None;
        let mut done = 0;
        let mut prev = (a.cpu.pc, format!("{:?}", a.pipe.carry()));
        let Sim { cpu: acpu, bus: abus, pipe: apipe, .. } = &mut a;
        let fast = b.fast.as_mut().unwrap();
        let e = fast.quiet_each(&mut b.cpu, &mut b.bus, &mut b.pipe, &q, &mut |cpu, bus, pipe, n| {
            if found.is_some() || n == done {
                return;
            }
            let qa = Quiet { max: n - done, ..q };
            let r = quiet_ref(acpu, abus, apipe, &qa);
            if r.steps != n - done {
                found = Some(format!("the interpreter took {} steps where the fast core took {}", r.steps, n - done));
            } else if let Some(e) = differ_parts((acpu, abus, apipe), (cpu, bus, pipe)) {
                let words: Vec<String> = (0..16).map(|i| format!("{:04x}", bus.peek_fetch(prev.0.wrapping_add(2 * i)))).collect();
                found = Some(format!("{} steps from {:08x} [{}], entered in {}:\n{e}", n - done, prev.0, words.join(" "), prev.1));
            }
            done = n;
            prev = (cpu.pc, format!("{:?}", pipe.carry()));
        });
        if let Some(f) = found {
            let words: Vec<String> = (0..16).map(|i| format!("{:04x}", b.bus.peek_fetch(prev.0.wrapping_add(2 * i)))).collect();
            return format!("seed {seed}: a fast run from {:08x} after {} steps (last agreed at {last}): {f}\n  code at the block: {}", prev.0, b.steps, words.join(" "));
        }
        a.steps += e.steps;
        b.steps += e.steps;
        left -= e.steps;
    }
    format!("seed {seed}: differs in the chunk after {last} but not block by block")
}

#[test]
fn fast_core_matches_the_interpreter_on_random_programs() {
    let (lo, hi) = std::env::var("FAST_SEEDS")
        .ok()
        .and_then(|s| {
            let (a, b) = s.split_once('-')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((1u64, 24u64));
    let steps = std::env::var("FAST_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(60_000u64);
    let mut fails = Vec::new();
    for seed in lo..=hi {
        match lockstep(seed, steps, None) {
            Ok((irqs, st)) => {
                if std::env::var("FAST_VERBOSE").is_ok() {
                    eprintln!("seed {seed}: {irqs} interrupts; {st:?}");
                }
            }
            Err(e) => {
                eprintln!("{e}");
                fails.push(seed);
            }
        }
    }
    assert!(fails.is_empty(), "seeds that differ: {fails:?}");
}

/// The fast core in the mode `FAST_CORE` asks for: `block` (the block interpreter alone) or
/// generated code (the default).
fn fast_core() -> FastCore {
    let mut f = FastCore::new();
    f.jit = std::env::var("FAST_CORE").map_or(true, |v| v != "block");
    f.trace = std::env::var_os("FAST_TRACE").is_some();
    // (Events counted with no counter running too: the totals are compared.)
    f.always_count = true;
    f
}

/// For tuning the generator: where seed `FAST_SEEDS` (one number) keeps faulting on the
/// interpreter (a program that loops on a fault exercises little else).
/// One function called from twelve places in a loop that changes register bank (FRCHG) each
/// time round: each return address is reached by the function's RTS in both FR modes, and
/// with more targets than an indirect way's slots, the later ones are found in the table
/// of targets. Its key must have the mode: keyed by the pipeline's state alone, the FR=1
/// way found the FR=0 code for its target and added into the other bank (Dead or Alive
/// 2's title, 2026-12-07).
#[test]
fn a_return_reached_in_both_register_banks() {
    // FADD FR1,FRn after each return (n = 2..7) and ADD #1,R1, FADD FR1,FR8 and ADD #1,R2
    // in the function (an ADD so that each block is compiled).
    let fadd = |n: u16| 0xF010 | n << 8;
    let mut code = Vec::new();
    let mut calls = Vec::new();
    for k in 0..12 {
        calls.push(code.len());
        code.extend([0xB000, 0x0009, fadd(2 + k % 6), 0x7101]);
    }
    // FRCHG; BRA to the top; NOP.
    code.push(0xFBFD);
    let at = code.len();
    code.extend([0xA000 | ((0i32 - (at as i32 + 2)) as u16 & 0xFFF), 0x0009]);
    let f = code.len();
    code.extend([fadd(8), 0x7201, 0x000B, 0x0009]);
    for c in calls {
        code[c] |= (f as i32 - (c as i32 + 2)) as u16 & 0xFFF;
    }
    for seed in 1..=4 {
        match lockstep(seed, 60_000, Some(&code)) {
            Err(e) => panic!("{e}"),
            Ok((_, st)) => assert!(st.links > 10 && st.compiled_runs > 1000, "chains were not made: {st:?}"),
        }
    }
}

/// A loop in privileged mode whose second block ends with an RTE back to the first, SR.BL
/// set every other time round (each time round flips it in SSR): with BL clear the RTE is
/// followed by no wait or second access (`hil/tests/mmu_user`), with it set (as in a
/// handler) it is, as the block's schedule has it. So the block runs from its schedule
/// with BL set only (`run_block` looks at SR.BL), the interpreter running it otherwise.
/// The first block starts with a load, which a handler's RTE would have made twice.
#[test]
fn an_rte_with_bl_clear_runs_on_the_interpreter() {
    // (No interrupts: one taken would leave its own return in SPC and SSR.)
    let code = [
        0x0602, // STC SR,R6
        0xE710, // MOV #0x10,R7
        0x4728, // SHLL16 R7
        0x4718, // SHLL8 R7: SR.BL
        0x463E, // LDC R6,SSR
        0xC701, // MOVA @(4,PC),R0: the loop's top
        0x404E, // LDC R0,SPC
        0x0009,
        0x6482, // top: MOV.L @R8,R4
        0x267A, // XOR R7,R6
        0x463E, // LDC R6,SSR
        0xA000, // BRA to the RTE's block
        0x0009,
        0x7201, // ADD #1,R2
        0x002B, // RTE
        0x0009,
    ];
    for seed in 1..=4 {
        match lockstep((NO_IRQS as u64) << 32 | seed, 60_000, Some(&code)) {
            Err(e) => panic!("{e}"),
            Ok((_, st)) => assert!(st.compiled > 1 && st.compiled_runs > 1000 && st.why[7] > 1000 && st.blocks > 10_000, "not run as meant: {st:?}"),
        }
    }
}

/// Blocks whose lines evict each other, chained: B at + 0x11C and C at + 0x2118 share an
/// instruction-cache line, and B's delay slot, in the line after, takes the line after
/// C's; so each time round the loop (B, A at + 0x1110, C, B again) the chain from A into
/// C and the jump from C into B find the block's first line gone: generated code fills it
/// on the way (`jit::fill_direct`) as the dispatcher would. A's BRA issues beside the use
/// of a load, which makes C's target late (`TARGET_LATE`), and C's JMP is in its line's
/// fourth-to-last word, so the fetch runs on from C's target into the next line.
/// And the same with B at + 0x100, A at + 0x1100 and C at + 0x2100 (C's JMP early in
/// its line), the line after C's left in the cache.
#[test]
fn chains_into_lines_that_evict_each_other() {
    let program = |b: u32, b_code: [u16; 3], a: u32, a_code: [u16; 5], c: u32, c_code: [u16; 4]| {
        let mut code = vec![0x0009u16; 0x2120 / 2];
        let b_at = 0x8C01_0000 + b;
        code[..6].copy_from_slice(&[
            0xD701, // MOV.L @(4,PC),R7: B
            0x472B, // JMP @R7
            0x0009,
            0x0009,
            b_at as u16,
            (b_at >> 16) as u16,
        ]);
        code[b as usize / 2..b as usize / 2 + 3].copy_from_slice(&b_code);
        code[a as usize / 2..a as usize / 2 + 5].copy_from_slice(&a_code);
        code[c as usize / 2..c as usize / 2 + 4].copy_from_slice(&c_code);
        code
    };
    // B: ADD #1,R2; BRA A. A: NOP; MOV.L @R8,R4; ADD R4,R1; BRA C. C: ADD #1,R3; NOP;
    // JMP @R7 (B).
    let (b_add, a_head, c_code) = (0x7201, [0x0009, 0x6482, 0x314C], [0x7301, 0x0009, 0x472B, 0x0009]);
    let programs = [
        program(0x11C, [b_add, 0xA777, 0x0009], 0x1110, [a_head[0], a_head[1], a_head[2], 0xA7FF, 0x0009], 0x2118, c_code),
        program(0x100, [b_add, 0xA7FE, 0x0009], 0x1100, [a_head[0], a_head[1], a_head[2], 0xA7FB, 0x0009], 0x2100, c_code),
    ];
    for (k, code) in programs.iter().enumerate() {
        for seed in 1..=4 {
            match lockstep(seed, 60_000, Some(code)) {
                Err(e) => panic!("program {k}: {e}"),
                Ok((_, st)) => assert!(st.chain_fills > 100 && (k == 1 || st.cuts > 100), "program {k} not run as meant: {st:?}"),
            }
        }
    }
}

/// The same programs with their data in P0 (the same RAM by its other name), with the
/// operand cache numbering its lines by address bit 25 (`CCR.OIX`), and with CCR writes
/// that turn that and write-through for P0 (`CCR.WT`) on and off: what the generated
/// code's hit path is made for ([`accucast_core::sh4::fast::Hits`]), each way and
/// changing under it. (Dead or Alive 2 and Jet Grind Radio keep their data in P1; Crazy
/// Taxi's is in P0, and Sonic Adventure runs with OIX.)
#[test]
fn fast_core_matches_the_interpreter_with_data_in_p0_and_the_caches_other_modes() {
    matches_in_variants(1..8);
}

/// And with P1 written through, where generated code takes the loads that hit and leaves
/// the stores to the bus: the data in P1 and in P0, the lines numbered either way.
#[test]
fn fast_core_matches_the_interpreter_with_p1_written_through() {
    matches_in_variants(WRITTEN_THROUGH as u64..WRITTEN_THROUGH as u64 + 4);
}

/// Six programs in each of `variants`, on the interpreter and the fast core alike.
fn matches_in_variants(variants: std::ops::Range<u64>) {
    let steps = std::env::var("FAST_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(60_000u64);
    let mut fails = Vec::new();
    for variant in variants {
        for n in 1..=6u64 {
            let seed = variant << 32 | n;
            match lockstep(seed, steps, None) {
                Ok((_, st)) => {
                    if std::env::var("FAST_VERBOSE").is_ok() {
                        eprintln!("seed {seed:#x}: {st:?}");
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    fails.push(seed);
                }
            }
        }
    }
    assert!(fails.is_empty(), "seeds that differ: {fails:?}");
}

/// A loop that loads and stores through a pointer in P0 and one in P1 and ends by writing
/// `MMUCR` with address translation (AT) as bit 6 of its count: off for 64 times round,
/// then on for 64. With it off both pointers hit the operand cache in generated code;
/// with it on the address in P0 is translated (a TLB miss here, no page being set up: the
/// handler steps over the instruction) and only P1's may hit there. Every time round
/// takes the same way to the top, so the code made there with translation off is what the
/// first time round with it on would run: it must not.
#[test]
fn translation_switched_under_data_in_p0() {
    let mut code = vec![
        0xD400, // MOV.L @(lit,PC),R4: MMUCR
        0x0009, // NOP
        // top (2):
        // (32 bytes on from R8: R8 and R14 are both at the start of the cache's line 0.)
        0x5188, // MOV.L @(32,R8),R1 (P0)
        0x7101, // ADD #1,R1
        0x1818, // MOV.L R1,@(32,R8)
        0x62E1, // MOV.W @R14,R2 (P1)
        0x7201, // ADD #1,R2
        0x2E21, // MOV.W R2,@R14
        0x7301, // ADD #1,R3
        0x6033, // MOV R3,R0
        0x4009, // SHLR2 R0
        0x4009, // SHLR2 R0
        0x4009, // SHLR2 R0
        0xC901, // AND #1,R0
        0x2402, // MOV.L R0,@R4
        0xA000, // BRA top
        0x0009, // NOP
        0x0009,
    ];
    code[15] |= (2i32 - (15 + 2)) as u16 & 0xFFF;
    // The literal, at the first multiple of four past the code.
    let lit = code.len() + code.len() % 2;
    code.resize(lit, 0x0009);
    code[0] |= ((lit - 2) / 2) as u16;
    code.extend([0x0010, 0xFF00]);
    for seed in 1..=4u64 {
        match lockstep((DATA_IN_P0 as u64) << 32 | seed, 120_000, Some(&code)) {
            Err(e) => panic!("{e}"),
            Ok((_, st)) => assert!(st.compiled_runs > 1000 && st.faults > 1000, "the loop did not run compiled, or took no TLB miss: {st:?}"),
        }
    }
}

#[test]
#[ignore]
fn fault_sites() {
    let seed: u64 = std::env::var("FAST_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3);
    let mut a = setup(seed, false, None);
    let mut h = std::collections::BTreeMap::new();
    for _ in 0..20000 {
        a.run(1);
        if a.cpu.pc == VBR + 0x100 {
            *h.entry((a.cpu.spc, a.cpu.expevt)).or_insert(0) += 1;
        }
    }
    for ((spc, e), n) in h.iter().filter(|x| *x.1 > 20) {
        let w: Vec<String> = (0..6).map(|i| format!("{:04x}", a.bus.peek_fetch(spc.wrapping_sub(4) + 2 * i))).collect();
        eprintln!("{spc:08x} {e:03x} x{n}: {}", w.join(" "));
    }
}

/// A read of MMUCR in a BRA's delay slot, and at the BRA's target another BRA: that one
/// comes within `EARLY_WINDOW` after the held read, so its target, at 2 modulo 4, is
/// fetched early and pairs with the instruction after it (`Pipeline::fetch`). The fast
/// core leaves the second BRA and its target to the interpreter (`Ran::Ref(8)`), which a
/// block run must hand on from a delay slot as from any other instruction, and a quiet
/// run that ends between must hand on to the next.
#[test]
fn a_branch_after_a_slot_that_read_p4_fetches_early_on_both() {
    let code = [
        0xE9FF, // MOV #-1,R9
        0x4928, // SHLL16 R9
        0x4918, // SHLL8 R9
        0x7910, // ADD #16,R9: MMUCR
        0xA001, // top (+ 8): BRA + 14
        0x6392, // MOV.L @R9,R3: MMUCR, in the slot
        0x0009,
        0xA000, // + 14: BRA + 18
        0x0009,
        0x7201, // + 18: ADD #1,R2, at 2 modulo 4
        0x6323, // MOV R2,R3: pairs with it when it was fetched early
        0xAFF7, // BRA top
        0x0009,
    ];
    for seed in 1..=4 {
        match lockstep((NO_IRQS as u64) << 32 | seed, 60_000, Some(&code)) {
            Err(e) => panic!("{e}"),
            Ok((_, st)) => assert!(st.why[8] > 1000 && st.blocks > 5_000, "not run as meant: {st:?}"),
        }
    }
}

/// A loop reading the UTLB address array, with 16 instructions after the access: each
/// access is slow (it issues paired with the other half of its word, and the issue after
/// does not stall), so the pipeline is held after it and the next turn's access waits
/// for the last one's end (`Bsc::array`). The fast core leaves what follows an array
/// access to the interpreter until that is over.
#[test]
fn an_array_loop_runs_as_on_the_interpreter() {
    let mut code = vec![
        0xE4F6, // MOV #-10,R4
        0x4428, // SHLL16 R4
        0x4418, // SHLL8 R4: 0xF6000000, the UTLB address array
        0x0009,
        0x6042, // top: MOV.L @R4,R0
    ];
    code.extend(std::iter::repeat_n(0x7201u16, 16)); // ADD #1,R2
    code.push(0x8BED); // BF top (T clear: always)
    code.push(0x0009);
    for seed in 1..=4 {
        match lockstep((NO_IRQS as u64) << 32 | seed, 30_000, Some(&code)) {
            Err(e) => panic!("{e}"),
            Ok((_, st)) => assert!(st.blocks > 100, "not run as meant: {st:?}"),
        }
    }
}
