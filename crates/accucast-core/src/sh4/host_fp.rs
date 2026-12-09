//! FPU arithmetic on the host's SSE unit, under the guest's rounding and flush modes.
//!
//! Each operation loads MXCSR with FPSCR's modes (RM = 1: round toward zero; DN = 1:
//! flush-to-zero and denormals-are-zero) and every exception masked and cleared, runs
//! one instruction, reads the flags it raised and loads the default modes again.
//! Rust code therefore never runs under a mode LLVM does not expect (changing MXCSR around
//! ordinary float code would be unsound); the default is the only mode it may assume, so
//! there is nothing else to restore.
//!
//! The caller ([`super::Cpu::fast_fpu`]) keeps the result only when the host raised
//! nothing but inexact; anything else (invalid, division by zero, overflow, underflow, a
//! denormal operand) goes to the full path, which holds the console's own rules.

use core::arch::asm;

pub const IE: u32 = 0x01;
pub const DE: u32 = 0x02;
pub const ZE: u32 = 0x04;
pub const OE: u32 = 0x08;
pub const UE: u32 = 0x10;
pub const PE: u32 = 0x20;

/// Round to nearest, every exception masked, no flush: what Rust code runs under, with
/// the inexact flag left set. Flags are sticky status that Rust code never reads, and
/// clearing one an instruction just raised costs Haswell ~170 cycles (measured: 0x1F80
/// here made FADD 88 ns, against 30 when this load leaves the flags as they were).
const DEFAULT: u32 = 0x1F80 | PE;

/// Every exception masked, flags clear; round toward zero and FTZ/DAZ as asked.
pub fn mxcsr(rz: bool, dn: bool) -> u32 {
    0x1F80 | if rz { 0x6000 } else { 0 } | if dn { 0x8040 } else { 0 }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
}

/// `insn {a}, {b}` under `csr`, returning the new `a` and the exception flags.
macro_rules! sse {
    ($insn:literal, $reg:ty, $a:expr, $b:expr, $csr:expr) => {{
        let mut a: $reg = $a;
        let csr: u32 = $csr;
        let mut flags = 0u32;
        // SAFETY: only MXCSR and the named registers change, and MXCSR ends at the default.
        unsafe {
            asm!(
                "ldmxcsr [{csr}]",
                concat!($insn, " {a}, {b}"),
                "stmxcsr [{flags}]",
                "ldmxcsr [{dflt}]",
                a = inout(xmm_reg) a,
                b = in(xmm_reg) $b,
                csr = in(reg) &csr,
                dflt = in(reg) &DEFAULT,
                flags = in(reg) &mut flags,
                options(nostack, preserves_flags),
            );
        }
        (a, flags & 0x3F)
    }};
}

/// `a op b` in single precision (FSQRT: the root of `b`).
#[inline(always)]
pub fn f32_op(op: Op, a: f32, b: f32, csr: u32) -> (f32, u32) {
    match op {
        Op::Add => sse!("addss", f32, a, b, csr),
        Op::Sub => sse!("subss", f32, a, b, csr),
        Op::Mul => sse!("mulss", f32, a, b, csr),
        Op::Div => sse!("divss", f32, a, b, csr),
        Op::Sqrt => sse!("sqrtss", f32, a, b, csr),
    }
}

/// `a op b` in double precision (FSQRT: the root of `b`).
#[inline(always)]
pub fn f64_op(op: Op, a: f64, b: f64, csr: u32) -> (f64, u32) {
    match op {
        Op::Add => sse!("addsd", f64, a, b, csr),
        Op::Sub => sse!("subsd", f64, a, b, csr),
        Op::Mul => sse!("mulsd", f64, a, b, csr),
        Op::Div => sse!("divsd", f64, a, b, csr),
        Op::Sqrt => sse!("sqrtsd", f64, a, b, csr),
    }
}

/// Whether the host has FMA3 (Haswell and later; checked once by std).
#[inline(always)]
pub fn has_fma() -> bool {
    std::arch::is_x86_feature_detected!("fma")
}

/// `a * b + c` rounded once, single precision. Only call when [`has_fma`].
#[inline(always)]
pub fn f32_fma(a: f32, b: f32, c: f32, csr: u32) -> (f32, u32) {
    let mut c = c;
    let mut flags = 0u32;
    // SAFETY: as in `sse!`; the caller checked FMA3.
    unsafe {
        asm!(
            "ldmxcsr [{csr}]",
            "vfmadd231ss {c}, {a}, {b}",
            "stmxcsr [{flags}]",
            "ldmxcsr [{dflt}]",
            c = inout(xmm_reg) c,
            a = in(xmm_reg) a,
            b = in(xmm_reg) b,
            csr = in(reg) &csr,
            dflt = in(reg) &DEFAULT,
            flags = in(reg) &mut flags,
            options(nostack, preserves_flags),
        );
    }
    (c, flags & 0x3F)
}
