//! The integer instructions generated inline: moves, arithmetic, logic, shifts, compares,
//! multiplies and the plain system registers' moves, as the interpreter runs them
//! ([`super::super::super::super::exec`]).
//!
//! Each loads its operands from the `Cpu` into w0 (Rn) and w2 (Rm), works there and
//! stores the result back; T is computed into w3 and written into SR by [`set_t`]. Blocks
//! run only in privileged mode and generated code only with SR.FD clear, so the
//! privileged registers need no check.

use super::super::super::super::decode::Sys;
use super::super::super::super::sr;
use super::super::super::super::{Alu, ImmOp, Un};
use super::*;

/// Rn into `wt`.
fn get(a: &mut Asm, wt: u8, n: u8) {
    a.ld32(wt, CPU, reg(n));
}

/// `wt` into Rn.
fn put(a: &mut Asm, n: u8, wt: u8) {
    a.st32(CPU, reg(n), wt);
}

/// SR.T = w3 (0 or 1).
fn set_t(a: &mut Asm) {
    a.ld32(1, CPU, sr_off());
    a64!(a
        ; bfi w1, w3, 0, 1
    );
    a.st32(CPU, sr_off(), 1);
}

/// SR with the bits of `mask` cleared (`set` false) or set.
fn sr_bits(a: &mut Asm, mask: u32, set: bool) {
    a.ld32(1, CPU, sr_off());
    a.mov32(2, mask);
    if set {
        a64!(a; orr w1, w1, w2);
    } else {
        a64!(a; bic w1, w1, w2);
    }
    a.st32(CPU, sr_off(), 1);
}

/// The SH-4 compares, as the host's conditions after `cmp Rn, Rm`.
#[derive(Clone, Copy)]
enum Cond {
    Eq,
    Hs,
    Ge,
    Hi,
    Gt,
}

/// w3 = the condition `c` of the flags (1 or 0).
fn cset(a: &mut Asm, c: Cond) {
    match c {
        Cond::Eq => a64!(a; cset w3, eq),
        Cond::Hs => a64!(a; cset w3, hs),
        Cond::Ge => a64!(a; cset w3, ge),
        Cond::Hi => a64!(a; cset w3, hi),
        Cond::Gt => a64!(a; cset w3, gt),
    }
}

/// Whether `op` at `pc` runs inline (and then emit it, if `a`).
pub(super) fn inline(op: Op, pc: u32, mode: u32, a: Option<&mut Asm>) -> bool {
    let mut scratch;
    let a = match a {
        Some(a) => a,
        None => {
            scratch = Asm::new(0, false);
            &mut scratch
        }
    };
    match op {
        Op::Nop => {}
        Op::Fpu { op: fop, n, m } => return fpu_move(a, fop, n, m, mode),
        Op::StoreSys { reg: sys, n } => {
            let Some(o) = plain_sys(sys).or(matches!(sys, Sys::Sr).then(sr_off)) else { return false };
            a.ld32(0, CPU, o);
            put(a, n, 0);
        }
        Op::LoadSys { reg: sys, m } => {
            let Some(o) = plain_sys(sys) else { return false };
            get(a, 0, m);
            a.st32(CPU, o, 0);
        }
        Op::MovA { disp } => {
            a.mov32(0, (pc.wrapping_add(4) & !3).wrapping_add(disp));
            put(a, 0, 0);
        }
        Op::Clrmac => {
            a.st32(CPU, offset_of!(Cpu, mach), 31);
            a.st32(CPU, offset_of!(Cpu, macl), 31);
        }
        Op::Div0u => sr_bits(a, sr::M | sr::Q | sr::T, false),
        Op::Clrs => sr_bits(a, sr::S, false),
        Op::Sets => sr_bits(a, sr::S, true),
        Op::Clrt => sr_bits(a, sr::T, false),
        Op::Sett => sr_bits(a, sr::T, true),
        Op::Shad { n, m } | Op::Shld { n, m } => {
            // s >= 0: left by s & 31; else right by 32 - (s & 31), or all the way (SHAD: the
            // sign, SHLD: 0) when that is 32. (A register shift takes its count mod 32.)
            get(a, 0, n);
            get(a, 2, m);
            a64!(a
                ; tbnz w2, 31, >right
                ; lsl w0, w0, w2
                ; b >done
                ; right:
                ; ands w2, w2, 31
                ; b.eq >all
                ; neg w2, w2
            );
            if matches!(op, Op::Shad { .. }) {
                a64!(a
                    ; asr w0, w0, w2
                    ; b >done
                    ; all:
                    ; asr w0, w0, 31
                    ; done:
                );
            } else {
                a64!(a
                    ; lsr w0, w0, w2
                    ; b >done
                    ; all:
                    ; mov w0, wzr
                    ; done:
                );
            }
            put(a, n, 0);
        }
        Op::Mov { n, m } => {
            get(a, 0, m);
            put(a, n, 0);
        }
        Op::MovI { n, imm } => {
            a.mov32(0, imm as u32);
            put(a, n, 0);
        }
        Op::AddI { n, imm } => {
            get(a, 0, n);
            a.mov32(2, imm as u32);
            a64!(a; add w0, w0, w2);
            put(a, n, 0);
        }
        Op::CmpEqI { imm } => {
            get(a, 0, 0);
            a.mov32(2, imm as u32);
            a64!(a; cmp w0, w2);
            cset(a, Cond::Eq);
            set_t(a);
        }
        Op::AluI { op, imm } => {
            // (The immediate is eight bits, zero-extended.)
            get(a, 0, 0);
            a.mov32(2, imm as u32);
            match op {
                ImmOp::And => a64!(a; and w0, w0, w2),
                ImmOp::Or => a64!(a; orr w0, w0, w2),
                ImmOp::Xor => a64!(a; eor w0, w0, w2),
                ImmOp::Tst => {
                    a64!(a; tst w0, w2);
                    cset(a, Cond::Eq);
                    set_t(a);
                    return true;
                }
            }
            put(a, 0, 0);
        }
        Op::Alu { op, n, m } => return alu(a, op, n, m),
        Op::Un { op, n } => return un(a, op, n),
        _ => return false,
    }
    true
}

/// The FPU's register moves (FMOV between registers, FSCHG, FRCHG, FNEG, FABS, FLDI0,
/// FLDI1, FSTS, FLDS) in FPSCR mode `mode`. Generated code runs with the FPU enabled.
fn fpu_move(a: &mut Asm, fop: FOp, n: u8, m: u8, mode: u32) -> bool {
    let fpul = offset_of!(Cpu, fpul);
    match fop {
        FOp::FmovRR if mode & fpscr::SZ == 0 => {
            a.ld32(0, CPU, fpr(mode, m));
            a.st32(CPU, fpr(mode, n), 0);
        }
        FOp::FmovRR => {
            a.ld64(0, CPU, fpair(mode, m));
            a.st64(CPU, fpair(mode, n), 0);
        }
        FOp::Fschg | FOp::Frchg => {
            let bit = if fop == FOp::Fschg { fpscr::SZ } else { fpscr::FR };
            a.ld32(0, CPU, offset_of!(Cpu, fpscr));
            a.mov32(1, bit);
            a64!(a; eor w0, w0, w1);
            a.st32(CPU, offset_of!(Cpu, fpscr), 0);
        }
        FOp::Fneg | FOp::Fabs => {
            a.ld32(0, CPU, fpr(mode, n));
            if fop == FOp::Fneg {
                a64!(a; eor w0, w0, 0x8000_0000);
            } else {
                a64!(a; and w0, w0, 0x7FFF_FFFF);
            }
            a.st32(CPU, fpr(mode, n), 0);
        }
        FOp::Fldi0 | FOp::Fldi1 => {
            a.mov32(0, if fop == FOp::Fldi0 { 0 } else { 0x3F80_0000 });
            a.st32(CPU, fpr(mode, n), 0);
        }
        FOp::Fsts => {
            a.ld32(0, CPU, fpul);
            a.st32(CPU, fpr(mode, n), 0);
        }
        FOp::Flds => {
            a.ld32(0, CPU, fpr(mode, m));
            a.st32(CPU, fpul, 0);
        }
        _ => return false,
    }
    true
}

/// The two-register instructions: Rn in w0, Rm in w2.
fn alu(a: &mut Asm, op: Alu, n: u8, m: u8) -> bool {
    let both = |a: &mut Asm| {
        get(a, 0, n);
        get(a, 2, m);
    };
    let cmp = |a: &mut Asm, c: Cond| {
        both(a);
        a64!(a; cmp w0, w2);
        cset(a, c);
        set_t(a);
    };
    let macl = offset_of!(Cpu, macl);
    match op {
        Alu::Add | Alu::Sub | Alu::And | Alu::Or | Alu::Xor => {
            both(a);
            match op {
                Alu::Add => a64!(a; add w0, w0, w2),
                Alu::Sub => a64!(a; sub w0, w0, w2),
                Alu::And => a64!(a; and w0, w0, w2),
                Alu::Or => a64!(a; orr w0, w0, w2),
                _ => a64!(a; eor w0, w0, w2),
            }
            put(a, n, 0);
        }
        Alu::Not | Alu::Neg | Alu::ExtUB | Alu::ExtUW | Alu::ExtSB | Alu::ExtSW | Alu::SwapB | Alu::SwapW => {
            get(a, 0, m);
            match op {
                Alu::Not => a64!(a; mvn w0, w0),
                Alu::Neg => a64!(a; neg w0, w0),
                Alu::ExtUB => a64!(a; uxtb w0, w0),
                Alu::ExtUW => a64!(a; uxth w0, w0),
                Alu::ExtSB => a64!(a; sxtb w0, w0),
                Alu::ExtSW => a64!(a; sxth w0, w0),
                // The low two bytes swapped, the high half kept.
                Alu::SwapB => a64!(a
                    ; rev16 w1, w0
                    ; bfi w0, w1, 0, 16
                ),
                _ => a64!(a; ror w0, w0, 16),
            }
            put(a, n, 0);
        }
        Alu::Xtrct => {
            // (Rm << 16) | (Rn >> 16): the middle of Rm:Rn.
            both(a);
            a64!(a; extr w0, w2, w0, 16);
            put(a, n, 0);
        }
        Alu::CmpEq => cmp(a, Cond::Eq),
        Alu::CmpHs => cmp(a, Cond::Hs),
        Alu::CmpGe => cmp(a, Cond::Ge),
        Alu::CmpHi => cmp(a, Cond::Hi),
        Alu::CmpGt => cmp(a, Cond::Gt),
        Alu::Tst => {
            both(a);
            a64!(a; tst w0, w2);
            cset(a, Cond::Eq);
            set_t(a);
        }
        Alu::Addc | Alu::Subc | Alu::Negc => {
            // In 64 bits (the words zero-extended): the result's low word, and T the carry
            // (bit 32) or the borrow (the sign).
            if op == Alu::Negc {
                a64!(a; mov w0, wzr);
                get(a, 2, m);
            } else {
                both(a);
            }
            a.ld32(4, CPU, sr_off());
            a64!(a; and x4, x4, 1);
            if op == Alu::Addc {
                a64!(a
                    ; add x0, x0, x2
                    ; add x0, x0, x4
                    ; ubfx x3, x0, 32, 1
                );
            } else {
                a64!(a
                    ; sub x0, x0, x2
                    ; sub x0, x0, x4
                    ; lsr x3, x0, 63
                );
            }
            put(a, n, 0);
            set_t(a);
        }
        Alu::Div0s => {
            // Q = Rn's sign, M = Rm's, T = Q ^ M.
            both(a);
            a64!(a
                ; lsr w0, w0, 31
                ; lsr w2, w2, 31
                ; eor w3, w0, w2
            );
            a.ld32(1, CPU, sr_off());
            a.mov32(5, sr::M | sr::Q | sr::T);
            const { assert!(sr::Q == 1 << 8 && sr::M == 1 << 9 && sr::T == 1) };
            a64!(a
                ; bic w1, w1, w5
                ; orr w1, w1, w0, lsl 8
                ; orr w1, w1, w2, lsl 9
                ; orr w1, w1, w3
            );
            a.st32(CPU, sr_off(), 1);
        }
        Alu::MulL => {
            both(a);
            a64!(a; mul w0, w0, w2);
            a.st32(CPU, macl, 0);
        }
        Alu::MulUW | Alu::MulSW => {
            both(a);
            if op == Alu::MulUW {
                a64!(a
                    ; uxth w0, w0
                    ; uxth w2, w2
                );
            } else {
                a64!(a
                    ; sxth w0, w0
                    ; sxth w2, w2
                );
            }
            a64!(a; mul w0, w0, w2);
            a.st32(CPU, macl, 0);
        }
        Alu::DmulU | Alu::DmulS => {
            both(a);
            if op == Alu::DmulU {
                a64!(a; umull x0, w0, w2);
            } else {
                a64!(a; smull x0, w0, w2);
            }
            a64!(a; lsr x1, x0, 32);
            a.st32(CPU, macl, 0);
            a.st32(CPU, offset_of!(Cpu, mach), 1);
        }
        _ => return false,
    }
    true
}

/// The one-register instructions on Rn (in w0).
fn un(a: &mut Asm, op: Un, n: u8) -> bool {
    match op {
        Un::Dt => {
            get(a, 0, n);
            a64!(a; subs w0, w0, 1);
            cset(a, Cond::Eq);
            put(a, n, 0);
            set_t(a);
        }
        Un::Shll | Un::Shal | Un::Shlr | Un::Shar | Un::Rotl | Un::Rotr | Un::Rotcl | Un::Rotcr => {
            // T is the bit shifted out (or rotated round); through T, the old T comes in.
            get(a, 0, n);
            if matches!(op, Un::Rotcl | Un::Rotcr) {
                a.ld32(4, CPU, sr_off());
                a64!(a; and w4, w4, 1);
            }
            match op {
                Un::Shll | Un::Shal => a64!(a
                    ; lsr w3, w0, 31
                    ; lsl w0, w0, 1
                ),
                Un::Shlr => a64!(a
                    ; and w3, w0, 1
                    ; lsr w0, w0, 1
                ),
                Un::Shar => a64!(a
                    ; and w3, w0, 1
                    ; asr w0, w0, 1
                ),
                Un::Rotl => a64!(a
                    ; lsr w3, w0, 31
                    ; ror w0, w0, 31
                ),
                Un::Rotr => a64!(a
                    ; and w3, w0, 1
                    ; ror w0, w0, 1
                ),
                Un::Rotcl => a64!(a
                    ; lsr w3, w0, 31
                    ; orr w0, w4, w0, lsl 1
                ),
                _ => a64!(a
                    ; and w3, w0, 1
                    ; lsr w0, w0, 1
                    ; orr w0, w0, w4, lsl 31
                ),
            }
            put(a, n, 0);
            set_t(a);
        }
        Un::Shll2 | Un::Shlr2 | Un::Shll8 | Un::Shlr8 | Un::Shll16 | Un::Shlr16 => {
            get(a, 0, n);
            match op {
                Un::Shll2 => a64!(a; lsl w0, w0, 2),
                Un::Shlr2 => a64!(a; lsr w0, w0, 2),
                Un::Shll8 => a64!(a; lsl w0, w0, 8),
                Un::Shlr8 => a64!(a; lsr w0, w0, 8),
                Un::Shll16 => a64!(a; lsl w0, w0, 16),
                _ => a64!(a; lsr w0, w0, 16),
            }
            put(a, n, 0);
        }
        Un::CmpPz | Un::CmpPl => {
            get(a, 0, n);
            a64!(a; cmp w0, 0);
            cset(a, if op == Un::CmpPz { Cond::Ge } else { Cond::Gt });
            set_t(a);
        }
        Un::Movt => {
            a.ld32(0, CPU, sr_off());
            a64!(a; and w0, w0, 1);
            put(a, n, 0);
        }
        _ => return false,
    }
    true
}
