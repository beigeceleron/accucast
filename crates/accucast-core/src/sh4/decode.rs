//! SH-4 instruction decoder: 16-bit opcode to [`Op`].
//!
//! Decoding is a pure function of the opcode, so a cached interpreter can
//! memoise it per instruction address (or build a 64 K-entry table once).
//! Field names follow the manual's operand names: `n` is the destination or
//! the register in bits 11-8, `m` the source in bits 7-4. Displacements are
//! stored already scaled to bytes.

/// Operand size of a memory access.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sz {
    B,
    W,
    L,
}

/// Two-register ALU operations: `Rn = Rn <op> Rm` (compares and `Tst` set T).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alu {
    Add,
    Addc,
    Addv,
    Sub,
    Subc,
    Subv,
    And,
    Or,
    Xor,
    Not,
    Neg,
    Negc,
    ExtUB,
    ExtUW,
    ExtSB,
    ExtSW,
    SwapB,
    SwapW,
    Xtrct,
    CmpEq,
    CmpHs,
    CmpGe,
    CmpHi,
    CmpGt,
    CmpStr,
    Tst,
    Div1,
    Div0s,
    MulL,
    MulUW,
    MulSW,
    DmulU,
    DmulS,
    /// Undefined `0x4nm0` (m >= 3) on the console: `Rn += Rm` with T = (Rn == Rm),
    /// compared before the add (see [`alias`]).
    AddEqT,
    /// Undefined `0x0nm8` (m = 4, 5 with n != 0; m = 6, 7, 12..15): SR.S = bit 1 of
    /// `Rn + Rm`, nothing else changes (sw_sbit, see [`alias`]).
    SumBit1S,
}

/// Single-register operations.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Un {
    Dt,
    Shll,
    Shlr,
    Shal,
    Shar,
    Rotl,
    Rotr,
    Rotcl,
    Rotcr,
    Shll2,
    Shlr2,
    Shll8,
    Shlr8,
    Shll16,
    Shlr16,
    CmpPz,
    CmpPl,
    Movt,
    Tas,
    /// Undefined `0x4nm4` (m = 1, 3..15) on the console: T = bit 31 of Rn, Rn kept
    /// (`ROTL`'s T without its write; see [`alias`]).
    MsbT,
}

/// Immediate logic operations (on R0, or on `@(R0,GBR)` for the `.B` forms).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImmOp {
    And,
    Or,
    Xor,
    Tst,
}

/// Control and system registers reachable with `LDC`/`LDS`/`STC`/`STS`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sys {
    Sr,
    Gbr,
    Vbr,
    Ssr,
    Spc,
    Sgr,
    Dbr,
    Mach,
    Macl,
    Pr,
    Fpul,
    Fpscr,
    /// `R0_BANK`..`R7_BANK`: the general registers of the bank SR.RB does not select.
    Bank(u8),
}

impl Sys {
    /// Registers only privileged mode may access (`LDC`/`STC` forms).
    pub fn privileged(self) -> bool {
        matches!(self, Sys::Sr | Sys::Vbr | Sys::Ssr | Sys::Spc | Sys::Sgr | Sys::Dbr | Sys::Bank(_))
    }
}

/// Floating-point operations. Operand registers are in `n` and `m` of
/// [`Op::Fpu`]; for `Flds`, `Ftrc` and `Fcnvds` the source register is in `m`.
/// For `Fipr`, `n` and `m` are vector numbers (FV0..FV12 as 0..3); `Ftrv`
/// and `Fsca` use `n` only (vector number and even register respectively).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FOp {
    Fadd,
    Fsub,
    Fmul,
    Fdiv,
    FcmpEq,
    FcmpGt,
    Fmac,
    FmovRR,
    FmovLoad,
    FmovLoadInc,
    FmovStore,
    FmovStoreDec,
    FmovLoadR0,
    FmovStoreR0,
    Fsts,
    Flds,
    Float,
    Ftrc,
    Fneg,
    Fabs,
    Fsqrt,
    Fsrra,
    Fldi0,
    Fldi1,
    Fcnvsd,
    Fcnvds,
    Fipr,
    Ftrv,
    Fsca,
    Frchg,
    Fschg,
    /// Undefined `0xFnmF` with PR = 0: FRn += FR0 * FRm on the raw 32-bit patterns
    /// (integer, wrapping), no FPSCR change; with PR = 1 nothing, like FMAC (sw_fpudn).
    Fimac,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Illegal,
    Nop,
    Clrt,
    Sett,
    Clrmac,
    Clrs,
    Sets,
    Div0u,
    Sleep,
    Ldtlb,
    /// `MOV Rm,Rn`
    Mov { n: u8, m: u8 },
    /// `MOV #imm,Rn` (sign-extended)
    MovI { n: u8, imm: i32 },
    /// `MOV.x @Rm,Rn` (sign-extending)
    Load { sz: Sz, n: u8, m: u8 },
    /// `MOV.x @Rm+,Rn`
    LoadInc { sz: Sz, n: u8, m: u8 },
    /// `MOV.x Rm,@Rn`
    Store { sz: Sz, n: u8, m: u8 },
    /// `MOV.x Rm,@-Rn`
    StoreDec { sz: Sz, n: u8, m: u8 },
    /// `MOV.x @(R0,Rm),Rn`
    LoadR0 { sz: Sz, n: u8, m: u8 },
    /// `MOV.x Rm,@(R0,Rn)`
    StoreR0 { sz: Sz, n: u8, m: u8 },
    /// `MOV.x @(disp,Rm),Rn` (`.B`/`.W` forms target R0: `n` is 0)
    LoadDisp { sz: Sz, n: u8, m: u8, disp: u32 },
    /// `MOV.x Rm,@(disp,Rn)` (`.B`/`.W` forms store R0: `m` is 0)
    StoreDisp { sz: Sz, n: u8, m: u8, disp: u32 },
    /// `MOV.x @(disp,GBR),R0`
    LoadGbr { sz: Sz, disp: u32 },
    /// `MOV.x R0,@(disp,GBR)`
    StoreGbr { sz: Sz, disp: u32 },
    /// `MOV.W/L @(disp,PC),Rn`
    LoadPc { sz: Sz, n: u8, disp: u32 },
    /// `MOVA @(disp,PC),R0`
    MovA { disp: u32 },
    Alu { op: Alu, n: u8, m: u8 },
    /// `ADD #imm,Rn`
    AddI { n: u8, imm: i32 },
    /// `CMP/EQ #imm,R0`
    CmpEqI { imm: i32 },
    /// `AND/OR/XOR/TST #imm,R0`
    AluI { op: ImmOp, imm: u8 },
    /// `AND.B/OR.B/XOR.B/TST.B #imm,@(R0,GBR)`
    AluGbr { op: ImmOp, imm: u8 },
    Un { op: Un, n: u8 },
    Shad { n: u8, m: u8 },
    Shld { n: u8, m: u8 },
    /// `MAC.L @Rm+,@Rn+`
    MacL { n: u8, m: u8 },
    /// `MAC.W @Rm+,@Rn+`
    MacW { n: u8, m: u8 },
    /// Branches. Displacements are byte offsets from the instruction address + 4.
    Bt { disp: i32 },
    Bf { disp: i32 },
    BtS { disp: i32 },
    BfS { disp: i32 },
    Bra { disp: i32 },
    Bsr { disp: i32 },
    Braf { n: u8 },
    Bsrf { n: u8 },
    Jmp { n: u8 },
    Jsr { n: u8 },
    Rts,
    Rte,
    Trapa { imm: u8 },
    /// `LDC/LDS Rm,reg`
    LoadSys { reg: Sys, m: u8 },
    /// `STC/STS reg,Rn`
    StoreSys { reg: Sys, n: u8 },
    /// `LDC.L/LDS.L @Rm+,reg`
    LoadSysInc { reg: Sys, m: u8 },
    /// `STC.L/STS.L reg,@-Rn`
    StoreSysDec { reg: Sys, n: u8 },
    Pref { n: u8 },
    Ocbi { n: u8 },
    Ocbp { n: u8 },
    Ocbwb { n: u8 },
    /// `MOVCA.L R0,@Rn`
    Movca { n: u8 },
    /// An undefined opcode the console decodes as a branch: it does nothing, but in a
    /// delay slot it is a slot illegal instruction (see [`alias`]).
    BranchNop,
    /// An undefined opcode in a privileged group: nothing in privileged mode, an illegal
    /// instruction in user mode (see [`alias`]).
    PrivNop,
    Fpu { op: FOp, n: u8, m: u8 },
}

fn sx8(v: u16) -> i32 {
    (v & 0xff) as u8 as i8 as i32
}

fn sx12(v: u16) -> i32 {
    ((v & 0xfff) << 4) as i16 as i32 >> 4
}

/// Decode one 16-bit opcode. Encodings the manual leaves undefined decode as the
/// console runs them ([`alias`]); the ones it rejects give [`Op::Illegal`].
pub fn decode(w: u16) -> Op {
    match defined(w) {
        Op::Illegal => alias(w),
        op => op,
    }
}

/// [`decode`] by table: every opcode decoded once, on first use (512 KB). The
/// interpreter's decoder. Keyed by the opcode, not its address, so it never goes stale:
/// instruction fetch still goes through the bus and its I-cache.
pub fn decode_cached(w: u16) -> Op {
    static TABLE: std::sync::OnceLock<Box<[Op; 1 << 16]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| (0..=0xFFFFu16).map(decode).collect::<Vec<_>>().try_into().unwrap())[w as usize]
}

/// What the console does with an opcode the manual leaves undefined, measured by
/// `sw_alias` (hil/exc/exc.S: every such opcode run from four register states,
/// 2026-11-29; `examples/alias_match.rs` compares the records with every defined
/// instruction), and by the probes after it (sw_user, sw_sbit, sw_nless, sw_fpudn,
/// sw_fimac). Of the 6,113 the console runs, 4,695 changed nothing visible in sw_alias;
/// 256 of those are `0xFnmF` (below), the rest decode as `NOP`. The others:
///
/// - T = (Rn == Rm), as `CMP/EQ Rm,Rn`: `0x2nm3`; `0x4nm1`, `0x4nm5` (m >= 3); `0x4nmB`
///   (odd m >= 3); `0x0nm8` (m = 8, 9); `0x0nm9` (m = 5, 9, 13).
/// - `0x4nm0` (m >= 3): `Rn += Rm`, T = (Rn == Rm) ([`Alu::AddEqT`]).
/// - `0x4nm4` (m = 1, 3..15): T = bit 31 of Rn ([`Un::MsbT`]).
/// - `0x4m36` and `0x4m3A`: SH-4A's `LDC.L @Rm+,SGR` and `LDC Rm,SGR`, which the SH7750
///   manual leaves out: `sc_ldc_sgr` reads SGR back with `STC SGR` and finds the values
///   loaded (sw_alias cannot see SGR: the exception that ends each run overwrites it).
/// - `0x0nm3` (m = 1, 3..7) and `0x4nmB` (even m >= 4) do nothing but are slot illegal
///   in a delay slot, like the branches beside them ([`Op::BranchNop`]).
/// - The free slots of the privileged control-register groups, m = 5, 6, 7 of `0x0nm2`
///   (STC), `0x4nm3` (STC.L), `0x4nm7` (LDC.L) and `0x4nmE` (LDC), and `0x0nB8` (beside
///   LDTLB), do nothing in privileged mode and are illegal in user mode, as privileged
///   instructions are (sw_user, 2026-11-29; [`Op::PrivNop`]).
///
/// - `0xFnmF` beside FMAC: FRn += FR0 * FRm as 32-bit integers with PR = 0, nothing with
///   PR = 1 ([`FOp::Fimac`]; sw_fpudn, where FR0 = 1. In sw_alias and sw_fpu every FR is
///   a multiple of 2^19, so the low 32 bits of each product are 0 and it looked like a NOP).
/// - `FCNVSD`/`FCNVDS` with an odd register (`0xFnAD`, `0xFnBD`, n odd) decode as the
///   instructions (sw_fpu: with PR = 1 they convert like the even forms).
///
/// - `0x0nm8` with m = 6, 7, 12..15, and with m = 4, 5 (`CLRS`, `SETS`) when n != 0:
///   SR.S = bit 1 of `Rn + Rm`, set or cleared (sw_alias from S = 0, sw_sbit from S = 1
///   and four more random states, 2026-11-29; [`Alu::SumBit1S`]).
///
/// Not modelled: the value `FCNVSD`/`FCNVDS`
/// with FPSCR.PR = 0 write to FRn/FPUL (they run without trapping, as on the console, but
/// leave it unchanged; see docs/sh4-core.md). The console's 273 illegal opcodes stay
/// [`Op::Illegal`].
pub fn alias(w: u16) -> Op {
    use Op::*;
    let n = ((w >> 8) & 15) as u8;
    let m = ((w >> 4) & 15) as u8;
    let eq = Alu { op: self::Alu::CmpEq, n, m };
    match (w >> 12, m, w & 15) {
        // the console's illegal instructions (opcode sweep, 2026-11-29)
        (0x0, 0xC..=0xE, 0xA) | (0x0, 3..=7, 0xB) | (0x4, 0xC..=0xE, 2 | 6 | 0xA) => Illegal,
        (0xF, _, _) if w == 0xFFFD => Illegal,
        // FCNVSD/FCNVDS with an odd register: with PR = 1 the console converts as for an
        // even one (the register pairing of `Cpu::dr`); with PR = 0 see below.
        (0xF, 0xA, 0xD) => Fpu { op: FOp::Fcnvsd, n, m: 0 },
        (0xF, 0xB, 0xD) => Fpu { op: FOp::Fcnvds, n: 0, m: n },
        (0xF, _, 0xF) => Fpu { op: FOp::Fimac, n, m },
        (0x0, 1 | 3..=7, 3) => BranchNop,
        (0x0, 5..=7, 2) | (0x0, 0xB, 8) | (0x4, 5..=7, 3 | 7 | 0xE) => PrivNop,
        (0x0, 8 | 9, 8) | (0x0, 5 | 9 | 13, 9) => eq,
        (0x0, 4..=7 | 12.., 8) => Alu { op: self::Alu::SumBit1S, n, m },
        (0x2, _, 3) => eq,
        (0x4, 3.., 0) => Alu { op: self::Alu::AddEqT, n, m },
        (0x4, 3.., 1 | 5) => eq,
        (0x4, _, 4) => Un { op: self::Un::MsbT, n },
        (0x4, 3, 6) => LoadSysInc { reg: Sys::Sgr, m: n },
        (0x4, 3, 0xA) => LoadSys { reg: Sys::Sgr, m: n },
        (0x4, 3.., 0xB) if m & 1 == 1 => eq,
        (0x4, 4.., 0xB) => BranchNop,
        _ => Nop,
    }
}

/// The manual's instruction set: undefined encodings give [`Op::Illegal`].
pub fn defined(w: u16) -> Op {
    use Op::*;
    let n = ((w >> 8) & 15) as u8;
    let m = ((w >> 4) & 15) as u8;
    let d = (w & 15) as u32;
    let lo = w & 0xff;
    let alu = |op| Alu { op, n, m };
    match w >> 12 {
        0x0 => decode0(w, n, m),
        0x1 => StoreDisp { sz: Sz::L, n, m, disp: d * 4 },
        0x2 => match d {
            0 => Store { sz: Sz::B, n, m },
            1 => Store { sz: Sz::W, n, m },
            2 => Store { sz: Sz::L, n, m },
            4 => StoreDec { sz: Sz::B, n, m },
            5 => StoreDec { sz: Sz::W, n, m },
            6 => StoreDec { sz: Sz::L, n, m },
            7 => alu(self::Alu::Div0s),
            8 => alu(self::Alu::Tst),
            9 => alu(self::Alu::And),
            10 => alu(self::Alu::Xor),
            11 => alu(self::Alu::Or),
            12 => alu(self::Alu::CmpStr),
            13 => alu(self::Alu::Xtrct),
            14 => alu(self::Alu::MulUW),
            15 => alu(self::Alu::MulSW),
            _ => Illegal,
        },
        0x3 => match d {
            0 => alu(self::Alu::CmpEq),
            2 => alu(self::Alu::CmpHs),
            3 => alu(self::Alu::CmpGe),
            4 => alu(self::Alu::Div1),
            5 => alu(self::Alu::DmulU),
            6 => alu(self::Alu::CmpHi),
            7 => alu(self::Alu::CmpGt),
            8 => alu(self::Alu::Sub),
            10 => alu(self::Alu::Subc),
            11 => alu(self::Alu::Subv),
            12 => alu(self::Alu::Add),
            13 => alu(self::Alu::DmulS),
            14 => alu(self::Alu::Addc),
            15 => alu(self::Alu::Addv),
            _ => Illegal,
        },
        0x4 => decode4(w, n, m),
        0x5 => LoadDisp { sz: Sz::L, n, m, disp: d * 4 },
        0x6 => match d {
            0 => Load { sz: Sz::B, n, m },
            1 => Load { sz: Sz::W, n, m },
            2 => Load { sz: Sz::L, n, m },
            3 => Mov { n, m },
            4 => LoadInc { sz: Sz::B, n, m },
            5 => LoadInc { sz: Sz::W, n, m },
            6 => LoadInc { sz: Sz::L, n, m },
            7 => alu(self::Alu::Not),
            8 => alu(self::Alu::SwapB),
            9 => alu(self::Alu::SwapW),
            10 => alu(self::Alu::Negc),
            11 => alu(self::Alu::Neg),
            12 => alu(self::Alu::ExtUB),
            13 => alu(self::Alu::ExtUW),
            14 => alu(self::Alu::ExtSB),
            _ => alu(self::Alu::ExtSW),
        },
        0x7 => AddI { n, imm: sx8(w) },
        0x8 => match n {
            0 => StoreDisp { sz: Sz::B, n: m, m: 0, disp: d },
            1 => StoreDisp { sz: Sz::W, n: m, m: 0, disp: d * 2 },
            4 => LoadDisp { sz: Sz::B, n: 0, m, disp: d },
            5 => LoadDisp { sz: Sz::W, n: 0, m, disp: d * 2 },
            8 => CmpEqI { imm: sx8(w) },
            9 => Bt { disp: sx8(w) * 2 },
            11 => Bf { disp: sx8(w) * 2 },
            13 => BtS { disp: sx8(w) * 2 },
            15 => BfS { disp: sx8(w) * 2 },
            _ => Illegal,
        },
        0x9 => LoadPc { sz: Sz::W, n, disp: (lo as u32) * 2 },
        0xA => Bra { disp: sx12(w) * 2 },
        0xB => Bsr { disp: sx12(w) * 2 },
        0xC => {
            let dd = lo as u32;
            match n {
                0 => StoreGbr { sz: Sz::B, disp: dd },
                1 => StoreGbr { sz: Sz::W, disp: dd * 2 },
                2 => StoreGbr { sz: Sz::L, disp: dd * 4 },
                3 => Trapa { imm: lo as u8 },
                4 => LoadGbr { sz: Sz::B, disp: dd },
                5 => LoadGbr { sz: Sz::W, disp: dd * 2 },
                6 => LoadGbr { sz: Sz::L, disp: dd * 4 },
                7 => MovA { disp: dd * 4 },
                8 => AluI { op: ImmOp::Tst, imm: lo as u8 },
                9 => AluI { op: ImmOp::And, imm: lo as u8 },
                10 => AluI { op: ImmOp::Xor, imm: lo as u8 },
                11 => AluI { op: ImmOp::Or, imm: lo as u8 },
                12 => AluGbr { op: ImmOp::Tst, imm: lo as u8 },
                13 => AluGbr { op: ImmOp::And, imm: lo as u8 },
                14 => AluGbr { op: ImmOp::Xor, imm: lo as u8 },
                _ => AluGbr { op: ImmOp::Or, imm: lo as u8 },
            }
        }
        0xD => LoadPc { sz: Sz::L, n, disp: (lo as u32) * 4 },
        0xE => MovI { n, imm: sx8(w) },
        _ => decode_f(w, n, m),
    }
}

fn decode0(w: u16, n: u8, m: u8) -> Op {
    use Op::*;
    let lo = (w & 0xff) as u8;
    match lo & 0xf {
        4 => return StoreR0 { sz: Sz::B, n, m },
        5 => return StoreR0 { sz: Sz::W, n, m },
        6 => return StoreR0 { sz: Sz::L, n, m },
        7 => return Alu { op: self::Alu::MulL, n, m },
        0xC => return LoadR0 { sz: Sz::B, n, m },
        0xD => return LoadR0 { sz: Sz::W, n, m },
        0xE => return LoadR0 { sz: Sz::L, n, m },
        0xF => return MacL { n, m },
        _ => {}
    }
    let st = |reg| StoreSys { reg, n };
    match lo {
        0x02 => st(Sys::Sr),
        0x12 => st(Sys::Gbr),
        0x22 => st(Sys::Vbr),
        0x32 => st(Sys::Ssr),
        0x42 => st(Sys::Spc),
        l if l & 0x8f == 0x82 => st(Sys::Bank((l >> 4) & 7)),
        0x03 => Bsrf { n },
        0x23 => Braf { n },
        0x83 => Pref { n },
        0x93 => Ocbi { n },
        0xA3 => Ocbp { n },
        0xB3 => Ocbwb { n },
        0xC3 => Movca { n },
        // The operand-less instructions ignore bits 11:8: the console runs 0x0n08 as
        // CLRT, 0x0n1B as SLEEP and so on for every n (opcode sweep, 2026-11-29).
        0x08 => Clrt,
        0x18 => Sett,
        0x28 => Clrmac,
        0x38 => Ldtlb,
        // CLRS and SETS only with n = 0: 0x0n48/0x0n58 otherwise are sw_sbit's SR.S rule
        // (`alias`).
        0x48 if n == 0 => Clrs,
        0x58 if n == 0 => Sets,
        0x09 => Nop,
        // 0x0119 sets T (sw_nless, 2026-11-29); every other n is DIV0U.
        0x19 if n == 1 => Sett,
        0x19 => Div0u,
        0x29 => Un { op: self::Un::Movt, n },
        0x0A => st(Sys::Mach),
        0x1A => st(Sys::Macl),
        0x2A => st(Sys::Pr),
        0x3A => st(Sys::Sgr),
        0x5A => st(Sys::Fpul),
        0x6A => st(Sys::Fpscr),
        0xFA => st(Sys::Dbr),
        0x0B => Rts,
        0x1B => Sleep,
        0x2B => Rte,
        _ => Illegal,
    }
}

fn decode4(w: u16, n: u8, m: u8) -> Op {
    use Op::*;
    let lo = (w & 0xff) as u8;
    let un = |op| Un { op, n };
    match lo & 0xf {
        0xC => return Shad { n, m },
        0xD => return Shld { n, m },
        0xF => return MacW { n, m },
        _ => {}
    }
    // Banked-register forms have bit 7 set: STC.L Rm_BANK,@-Rn is 4n m3,
    // LDC.L @Rm+,Rn_BANK is 4m n7 and LDC Rm,Rn_BANK is 4m nE (bank in bits 6-4).
    let bank = Sys::Bank((lo >> 4) & 7);
    if lo & 0x8f == 0x83 {
        return StoreSysDec { reg: bank, n };
    }
    if lo & 0x8f == 0x87 {
        return LoadSysInc { reg: bank, m: n };
    }
    if lo & 0x8f == 0x8e {
        return LoadSys { reg: bank, m: n };
    }
    let (ld, ldinc, stdec) = (
        |reg| LoadSys { reg, m: n },
        |reg| LoadSysInc { reg, m: n },
        |reg| StoreSysDec { reg, n },
    );
    match lo {
        0x00 => un(self::Un::Shll),
        0x01 => un(self::Un::Shlr),
        0x04 => un(self::Un::Rotl),
        0x05 => un(self::Un::Rotr),
        0x08 => un(self::Un::Shll2),
        0x09 => un(self::Un::Shlr2),
        0x10 => un(self::Un::Dt),
        0x11 => un(self::Un::CmpPz),
        0x15 => un(self::Un::CmpPl),
        0x18 => un(self::Un::Shll8),
        0x19 => un(self::Un::Shlr8),
        0x1B => un(self::Un::Tas),
        0x20 => un(self::Un::Shal),
        0x21 => un(self::Un::Shar),
        0x24 => un(self::Un::Rotcl),
        0x25 => un(self::Un::Rotcr),
        0x28 => un(self::Un::Shll16),
        0x29 => un(self::Un::Shlr16),
        0x0B => Jsr { n },
        0x2B => Jmp { n },
        0x02 => stdec(Sys::Mach),
        0x12 => stdec(Sys::Macl),
        0x22 => stdec(Sys::Pr),
        0x32 => stdec(Sys::Sgr),
        0x52 => stdec(Sys::Fpul),
        0x62 => stdec(Sys::Fpscr),
        0xF2 => stdec(Sys::Dbr),
        0x03 => stdec(Sys::Sr),
        0x13 => stdec(Sys::Gbr),
        0x23 => stdec(Sys::Vbr),
        0x33 => stdec(Sys::Ssr),
        0x43 => stdec(Sys::Spc),
        0x06 => ldinc(Sys::Mach),
        0x16 => ldinc(Sys::Macl),
        0x26 => ldinc(Sys::Pr),
        0x56 => ldinc(Sys::Fpul),
        0x66 => ldinc(Sys::Fpscr),
        0xF6 => ldinc(Sys::Dbr),
        0x07 => ldinc(Sys::Sr),
        0x17 => ldinc(Sys::Gbr),
        0x27 => ldinc(Sys::Vbr),
        0x37 => ldinc(Sys::Ssr),
        0x47 => ldinc(Sys::Spc),
        0x0A => ld(Sys::Mach),
        0x1A => ld(Sys::Macl),
        0x2A => ld(Sys::Pr),
        0x5A => ld(Sys::Fpul),
        0x6A => ld(Sys::Fpscr),
        0xFA => ld(Sys::Dbr),
        0x0E => ld(Sys::Sr),
        0x1E => ld(Sys::Gbr),
        0x2E => ld(Sys::Vbr),
        0x3E => ld(Sys::Ssr),
        0x4E => ld(Sys::Spc),
        _ => Illegal,
    }
}

fn decode_f(w: u16, n: u8, m: u8) -> Op {
    use FOp::*;
    let f = |op, n, m| Op::Fpu { op, n, m };
    match w & 0xf {
        0 => f(Fadd, n, m),
        1 => f(Fsub, n, m),
        2 => f(Fmul, n, m),
        3 => f(Fdiv, n, m),
        4 => f(FcmpEq, n, m),
        5 => f(FcmpGt, n, m),
        6 => f(FmovLoadR0, n, m),
        7 => f(FmovStoreR0, n, m),
        8 => f(FmovLoad, n, m),
        9 => f(FmovLoadInc, n, m),
        10 => f(FmovStore, n, m),
        11 => f(FmovStoreDec, n, m),
        12 => f(FmovRR, n, m),
        14 => f(Fmac, n, m),
        13 => match m {
            0 => f(Fsts, n, 0),
            1 => f(Flds, 0, n),
            2 => f(Float, n, 0),
            3 => f(Ftrc, 0, n),
            4 => f(Fneg, n, 0),
            5 => f(Fabs, n, 0),
            6 => f(Fsqrt, n, 0),
            7 => f(Fsrra, n, 0),
            8 => f(Fldi0, n, 0),
            9 => f(Fldi1, n, 0),
            10 if n & 1 == 0 => f(Fcnvsd, n, 0),
            11 if n & 1 == 0 => f(Fcnvds, 0, n),
            14 => f(Fipr, n >> 2, n & 3),
            15 if w == 0xF3FD => f(Fschg, 0, 0),
            15 if w == 0xFBFD => f(Frchg, 0, 0),
            15 if n & 3 == 1 => f(Ftrv, n >> 2, 0),
            15 if n & 1 == 0 => f(Fsca, n, 0),
            _ => Op::Illegal,
        },
        _ => Op::Illegal,
    }
}

impl Op {
    /// Branches with a delay slot (the slot executes before the jump lands).
    /// `BT/S` and `BF/S` count only when taken; see the interpreter.
    pub fn has_delay_slot(self) -> bool {
        matches!(
            self,
            Op::BtS { .. }
                | Op::BfS { .. }
                | Op::Bra { .. }
                | Op::Bsr { .. }
                | Op::Braf { .. }
                | Op::Bsrf { .. }
                | Op::Jmp { .. }
                | Op::Jsr { .. }
                | Op::Rts
                | Op::Rte
        )
    }

    /// Instructions that may not sit in a delay slot (slot illegal instruction
    /// exception): anything that changes the PC, and the PC-relative loads and
    /// `MOVA` (the console raises it for `MOVA`: `hil/exc` `sc_slot_mova`).
    pub fn is_branch(self) -> bool {
        self.has_delay_slot()
            || matches!(self, Op::Bt { .. } | Op::Bf { .. } | Op::Trapa { .. } | Op::LoadPc { .. } | Op::MovA { .. } | Op::BranchNop)
    }
}
