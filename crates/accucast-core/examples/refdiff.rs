//! Differential testing of accucast-core's SH-4 interpreter against reference
//! implementations, using the bare-metal template in `refsim/` (see
//! `refsim/README.md`).
//!
//! Against the GNU simulator (gdb's `sim/sh`, built in `toolchains/gdb-sim`):
//!   `refdiff [--single N] [--seq N] [--len L] [--seed S] [--ftrc] [--show K] [--no-mem] [--no-branch]`
//!
//! Against the console (no simulator, wider instruction set):
//!   `refdiff --emit DIR [--single N] [--seq N] [--len L] [--seed S]`   writes the cases and accucast-core's results
//!   (run `hil/tests/insn_fuzz` on the Dreamcast: it writes `hw.bin` next to them)
//!   `refdiff --compare DIR [--show K] [--fpscr-flags]`                  compares hw.bin with accucast-core
//!
//! Random instructions are drawn from the set the reference is expected to
//! implement and run from random register, FPU and scratch-memory states.
//! Loads, stores and branches get their operand registers pointed at the
//! scratch buffer or into the instruction slots so they are usually valid;
//! a case where accucast-core itself touches memory outside the buffer, jumps out
//! of the slots, faults or runs away is discarded before the reference sees it.
//! The console set (`--ext`, implied by `--emit`) adds double precision,
//! `FPSCR` modes, `FIPR FTRV FSCA FSRRA FMAC FTRC`, `MAC.L/W`, `MOV @Rm+,Rm`:
//! things the simulator cannot judge but the hardware can. Cases in which accucast-core
//! sees a denormal with `FPSCR.DN = 0` are dropped (the hardware takes an FPU
//! error exception there, which would stop the runner).

use accucast_core::sh4::{Alu, Bus, Cpu, FOp, Op, Sys, Sz, Un, decode, defined, fpscr, sr};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CASE_WORDS: usize = 54;
const SLOTS: usize = 128;
const SCR_WORDS: usize = 64;
const SCR_BYTES: u32 = SCR_WORDS as u32 * 4;
const CASE_BYTES: usize = CASE_WORDS * 4 + SLOTS * 2 + SCR_WORDS * 4;
const OUT_BYTES: usize = CASE_WORDS * 4 + SCR_WORDS * 4;
const SENTINEL: u32 = 0xFFFF_FFF0;
const RAM_MASK: u32 = 0x00FF_FFFF; // 16 MB, mirrored

/// Where the template and its buffers live.
#[derive(Clone, Copy)]
struct Layout {
    text: u32,
    run: u32,
    exec: u32,
    case: u32,
    out: u32,
}

impl Layout {
    fn scr(&self) -> u32 {
        self.case + 472
    }
}

/// Which of the output words are compared, with masks.
fn mask(i: usize, fpscr_flags: bool) -> u32 {
    match i {
        19 => 0x0000_0303, // sr: T, S, Q, M
        // fpscr: RM, DN, PR, SZ, FR; the flag, enable and cause bits only on request (the
        // simulator keeps none and accucast-core does not model them yet).
        20 => 0x003C_0003 | if fpscr_flags { 0x0003_F07C } else { 0 },
        _ => 0xFFFF_FFFF,
    }
}

const NAMES: [&str; CASE_WORDS] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
    "pr", "mach", "macl", "gbr", "sr", "fpscr", "fpul", "fr0", "fr1", "fr2", "fr3", "fr4", "fr5",
    "fr6", "fr7", "fr8", "fr9", "fr10", "fr11", "fr12", "fr13", "fr14", "fr15", "xf0", "xf1",
    "xf2", "xf3", "xf4", "xf5", "xf6", "xf7", "xf8", "xf9", "xf10", "xf11", "xf12", "xf13", "xf14",
    "xf15",
];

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
    fn word(&mut self) -> u32 {
        const SPECIAL: [u32; 12] = [
            0,
            1,
            0xFFFF_FFFF,
            0x7FFF_FFFF,
            0x8000_0000,
            0x0000_FFFF,
            0xFFFF_0000,
            0x0000_8000,
            0xFFFF_8000,
            0x80,
            0xFFFF_FF80,
            2,
        ];
        match self.below(4) {
            0 => SPECIAL[self.below(SPECIAL.len() as u32) as usize],
            1 => self.next() as u32 & 0xFF,
            _ => self.next() as u32,
        }
    }
    fn float_bits(&mut self) -> u32 {
        const SPECIAL: [u32; 16] = [
            0x0000_0000,
            0x8000_0000,
            0x3F80_0000,
            0xBF80_0000,
            0x3F00_0000,
            0x4000_0000,
            0x7149_F2CA,
            0x0DA2_4260,
            0x7F80_0000,
            0xFF80_0000,
            0x7FC0_0000,
            0x0000_0001,
            0x007F_FFFF,
            0x4B00_0000,
            0x4F00_0000,
            0xCF00_0000,
        ];
        match self.below(3) {
            0 => SPECIAL[self.below(16) as usize],
            1 => f32::to_bits((self.next() as u32 % 2001) as f32 / 8.0 - 125.0),
            _ => self.next() as u32,
        }
    }
    /// A float that cannot trip the hardware: no denormals, moderate exponents.
    fn safe_float_bits(&mut self) -> u32 {
        const SPECIAL: [u32; 12] = [
            0x0000_0000,
            0x8000_0000,
            0x3F80_0000,
            0xBF80_0000,
            0x3F00_0000,
            0x4000_0000,
            0x4B7F_FFFF,
            0xCB00_0000,
            0x4F00_0000,
            0x7F80_0000,
            0xFF80_0000,
            0x7FC0_0000,
        ];
        match self.below(4) {
            0 => SPECIAL[self.below(12) as usize],
            1 => f32::to_bits((self.next() as u32 % 2001) as f32 / 8.0 - 125.0),
            _ => {
                let exp = 127 - 30 + self.below(61);
                (self.next() as u32 & 0x8000_0000) | exp << 23 | (self.next() as u32 & 0x007F_FFFF)
            }
        }
    }
    /// A random FPSCR mode: PR, SZ, FR, RM (nearest or zero), DN; never the enable bits.
    fn fpscr_mode(&mut self) -> u32 {
        if self.below(3) == 0 {
            return 0;
        }
        let mut v = 0;
        if self.below(2) == 0 {
            v |= fpscr::PR;
        }
        if self.below(2) == 0 {
            v |= fpscr::SZ;
        }
        if self.below(3) == 0 {
            v |= fpscr::FR;
        }
        if self.below(3) == 0 {
            v |= 1;
        }
        if self.below(3) == 0 {
            v |= fpscr::DN;
        }
        v
    }
}

#[derive(Clone)]
struct Case {
    words: [u32; CASE_WORDS],
    code: [u16; SLOTS],
    scratch: [u32; SCR_WORDS],
}

impl Case {
    fn bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(CASE_BYTES);
        for w in self.words {
            v.extend(w.to_le_bytes());
        }
        for c in self.code {
            v.extend(c.to_le_bytes());
        }
        for w in self.scratch {
            v.extend(w.to_le_bytes());
        }
        v
    }

    fn from_bytes(b: &[u8]) -> Self {
        let w = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let mut c = Case {
            words: [0; CASE_WORDS],
            code: [0; SLOTS],
            scratch: [0; SCR_WORDS],
        };
        for i in 0..CASE_WORDS {
            c.words[i] = w(i * 4);
        }
        for i in 0..SLOTS {
            c.code[i] = u16::from_le_bytes(b[CASE_WORDS * 4 + i * 2..][..2].try_into().unwrap());
        }
        for i in 0..SCR_WORDS {
            c.scratch[i] = w(CASE_WORDS * 4 + SLOTS * 2 + i * 4);
        }
        c
    }
}

#[derive(Clone, Copy)]
struct Opts {
    ftrc: bool,
    mem: bool,
    branch: bool,
    ext: bool,
}

/// Instructions the reference should agree on. Register operands exclude r15 (the
/// template's work pointer).
fn allowed(op: Op, o: &Opts) -> bool {
    let ok = |r: u8| r != 15;
    let sys_ok = |reg: Sys| matches!(reg, Sys::Mach | Sys::Macl | Sys::Gbr | Sys::Fpul | Sys::Pr);
    match op {
        Op::Nop | Op::Clrt | Op::Sett | Op::Clrmac | Op::Clrs | Op::Sets | Op::Div0u => true,
        Op::Mov { n, m } => ok(n) && ok(m),
        Op::MovI { n, .. } | Op::AddI { n, .. } => ok(n),
        // DIV1 Rn,Rn: the simulator shifts Rn before reading Rm; the console does not.
        Op::Alu { op: aop, n, m } => ok(n) && ok(m) && (aop != Alu::Div1 || n != m || o.ext),
        Op::CmpEqI { .. } | Op::AluI { .. } => true,
        Op::Un { op, n } => (op != Un::Tas || o.mem) && ok(n),
        Op::Shad { n, m } | Op::Shld { n, m } => ok(n) && ok(m),
        Op::LoadSys { reg, m } => (sys_ok(reg) || o.ext && reg == Sys::Fpscr) && ok(m),
        Op::StoreSys { reg, n } => (sys_ok(reg) || reg == Sys::Fpscr) && ok(n),
        Op::LoadSysInc { reg, m } => o.mem && (sys_ok(reg) || o.ext && reg == Sys::Fpscr) && ok(m),
        Op::StoreSysDec { reg, n } => o.mem && (sys_ok(reg) || reg == Sys::Fpscr) && ok(n),
        // MOV @Rm+,Rm: the simulator increments the loaded value, QEMU, Reicast and accucast-core do not.
        Op::LoadInc { n, m, .. } => o.mem && ok(n) && ok(m) && (n != m || o.ext),
        Op::Load { n, m, .. } | Op::LoadR0 { n, m, .. } | Op::LoadDisp { n, m, .. } => {
            o.mem && ok(n) && ok(m)
        }
        Op::Store { n, m, .. }
        | Op::StoreDec { n, m, .. }
        | Op::StoreR0 { n, m, .. }
        | Op::StoreDisp { n, m, .. } => o.mem && ok(n) && ok(m),
        Op::LoadGbr { .. } | Op::StoreGbr { .. } | Op::AluGbr { .. } | Op::MovA { .. } => o.mem,
        Op::LoadPc { n, .. } => o.mem && ok(n),
        // MAC.L/MAC.W: the simulator implements the SH-1/SH-2 forms (10-bit MACH, no 48-bit
        // saturation), so it is no reference for the SH-4's; only the console is.
        Op::MacL { n, m } | Op::MacW { n, m } => o.mem && o.ext && ok(n) && ok(m),
        Op::Bt { .. }
        | Op::Bf { .. }
        | Op::BtS { .. }
        | Op::BfS { .. }
        | Op::Bra { .. }
        | Op::Bsr { .. } => o.branch,
        Op::Braf { n } | Op::Bsrf { n } | Op::Jmp { n } | Op::Jsr { n } => o.branch && ok(n),
        Op::Rts => o.branch,
        Op::Fpu { op, n, m } => {
            let load = matches!(op, FOp::FmovLoad | FOp::FmovLoadInc | FOp::FmovLoadR0);
            let store = matches!(op, FOp::FmovStore | FOp::FmovStoreDec | FOp::FmovStoreR0);
            if load || store {
                return o.mem && ok(if load { m } else { n });
            }
            if o.ext {
                return true;
            }
            matches!(
                op,
                FOp::Fadd
                    | FOp::Fsub
                    | FOp::Fmul
                    | FOp::Fdiv
                    | FOp::FcmpEq
                    | FOp::FcmpGt
                    | FOp::FmovRR
                    | FOp::Fsts
                    | FOp::Flds
                    | FOp::Float
                    | FOp::Fneg
                    | FOp::Fabs
                    | FOp::Fsqrt
                    | FOp::Fldi0
                    | FOp::Fldi1
                    | FOp::Frchg
            ) || (o.ftrc && op == FOp::Ftrc)
        }
        _ => false,
    }
}

fn scratch_ptr(rng: &mut Rng, lay: &Layout) -> u32 {
    lay.scr() + 16 + rng.below(47) * 4
}

/// Point the registers an instruction uses at valid places and fix up branch displacements.
fn arrange(rng: &mut Rng, lay: &Layout, w: u16, p: usize, case: &mut Case) -> u16 {
    let op = decode(w);
    let reg = |n: u8| n as usize;
    let target = |rng: &mut Rng| -> usize {
        if rng.below(6) == 0 {
            rng.below(p as u32 + 2) as usize
        } else {
            (p + 2 + rng.below(8) as usize).min(SLOTS)
        }
    };
    let ptr = |rng: &mut Rng| scratch_ptr(rng, lay);
    let mut word = w;
    match op {
        Op::Load { m, .. } | Op::LoadInc { m, .. } | Op::LoadDisp { m, .. } => {
            case.words[reg(m)] = ptr(rng)
        }
        Op::Store { n, .. } | Op::StoreDec { n, .. } | Op::StoreDisp { n, .. } => {
            case.words[reg(n)] = ptr(rng)
        }
        Op::LoadR0 { m, .. } => {
            case.words[reg(m)] = ptr(rng);
            case.words[0] = rng.below(16) * 4;
        }
        Op::StoreR0 { n, .. } => {
            case.words[reg(n)] = ptr(rng);
            case.words[0] = rng.below(16) * 4;
        }
        Op::LoadGbr { .. } | Op::StoreGbr { .. } => case.words[18] = ptr(rng),
        Op::AluGbr { .. } => {
            case.words[18] = ptr(rng);
            case.words[0] = rng.below(8) * 4;
        }
        Op::Un { op: Un::Tas, n } => case.words[reg(n)] = ptr(rng),
        Op::MacL { n, m } | Op::MacW { n, m } => {
            case.words[reg(m)] = ptr(rng);
            case.words[reg(n)] = ptr(rng);
        }
        Op::LoadSys { reg: Sys::Fpscr, m } => case.words[reg(m)] = rng.fpscr_mode(),
        Op::LoadSysInc { reg: sysreg, m } => {
            let a = ptr(rng);
            case.words[reg(m)] = a;
            if sysreg == Sys::Fpscr {
                case.scratch[((a - lay.scr()) / 4) as usize] = rng.fpscr_mode();
            }
        }
        Op::StoreSysDec { n, .. } => case.words[reg(n)] = ptr(rng),
        Op::Fpu { op: f, n, m } => match f {
            FOp::FmovLoad | FOp::FmovLoadInc => case.words[reg(m)] = ptr(rng),
            FOp::FmovLoadR0 => {
                case.words[reg(m)] = ptr(rng);
                case.words[0] = rng.below(16) * 4;
            }
            FOp::FmovStore | FOp::FmovStoreDec => case.words[reg(n)] = ptr(rng),
            FOp::FmovStoreR0 => {
                case.words[reg(n)] = ptr(rng);
                case.words[0] = rng.below(16) * 4;
            }
            _ => {}
        },
        Op::Bt { .. } | Op::Bf { .. } | Op::BtS { .. } | Op::BfS { .. } => {
            let t = target(rng) as i32;
            word = (w & 0xFF00) | ((t - (p as i32 + 2)) as u16 & 0xFF);
        }
        Op::Bra { .. } | Op::Bsr { .. } => {
            let t = target(rng) as i32;
            word = (w & 0xF000) | ((t - (p as i32 + 2)) as u16 & 0xFFF);
        }
        Op::Jmp { n } | Op::Jsr { n } => case.words[reg(n)] = lay.exec + 2 * target(rng) as u32,
        Op::Braf { n } | Op::Bsrf { n } => {
            let t = target(rng) as i32;
            case.words[reg(n)] = (2 * (t - (p as i32 + 2))) as u32;
        }
        Op::Rts => case.words[15] = lay.exec + 2 * target(rng) as u32,
        _ => {}
    }
    word
}

fn random_case(rng: &mut Rng, lay: &Layout, len: u32, o: &Opts) -> Case {
    let mut words = [0u32; CASE_WORDS];
    for (i, w) in words.iter_mut().enumerate() {
        *w = match i {
            0..=14 | 16..=18 | 21 => rng.word(),
            22..=53 if o.ext => rng.safe_float_bits(),
            22..=53 => rng.float_bits(),
            _ => 0,
        };
    }
    words[15] = rng.word();
    words[19] = sr::MD | (rng.next() as u32 & 0x303); // T, S, Q, M random
    words[20] = if o.ext { rng.fpscr_mode() } else { 0 };
    let mut scratch = [0u32; SCR_WORDS];
    for s in scratch.iter_mut() {
        *s = if o.ext && rng.below(2) == 0 {
            rng.safe_float_bits()
        } else {
            rng.word()
        };
    }
    let mut case = Case {
        words,
        code: [0x0009u16; SLOTS],
        scratch,
    };
    for p in 0..len as usize {
        let w = loop {
            let w = rng.next() as u16;
            if allowed(defined(w), o) {
                break w;
            }
        };
        case.code[p] = arrange(rng, lay, w, p, &mut case);
    }
    case
}

/// Memory for accucast-core's side: flat RAM (16 MB, mirrored) that notes accesses the case
/// should not make.
struct Ram {
    mem: Vec<u8>,
    /// The assembled template, reloaded before every run: a case that writes where it
    /// should not (and is discarded) must not damage it for the next one.
    image: Vec<u8>,
    lay: Layout,
    /// Drop cases that touch a denormal with FPSCR.DN = 0 (hardware cases only).
    drop_denormals: bool,
    /// Set while a slot instruction executes, so the template's own accesses are not judged.
    in_slots: bool,
    bad: Option<String>,
}

impl Ram {
    fn check(&mut self, a: u32, size: u32, store: bool) {
        if !self.in_slots || self.bad.is_some() {
            return;
        }
        let end = a.saturating_add(size);
        let scr = self.lay.scr();
        let in_scr = a >= scr && end <= scr + SCR_BYTES;
        let in_code = a >= self.lay.exec && end <= self.lay.exec + 2 * SLOTS as u32;
        if !(in_scr || (!store && in_code)) {
            self.bad = Some(format!(
                "{} {size} bytes at {a:#x}",
                if store { "store" } else { "load" }
            ));
        }
    }
    fn idx(a: u32) -> usize {
        (a & RAM_MASK) as usize
    }
    fn rd(&mut self, a: u32) -> u8 {
        self.mem[Self::idx(a)]
    }
}

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.check(a, 1, false);
        self.rd(a)
    }
    fn read16(&mut self, a: u32) -> u16 {
        self.check(a, 2, false);
        u16::from_le_bytes([self.rd(a), self.rd(a.wrapping_add(1))])
    }
    fn read32(&mut self, a: u32) -> u32 {
        self.check(a, 4, false);
        u32::from_le_bytes([
            self.rd(a),
            self.rd(a.wrapping_add(1)),
            self.rd(a.wrapping_add(2)),
            self.rd(a.wrapping_add(3)),
        ])
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.check(a, 1, true);
        self.mem[Self::idx(a)] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.check(a, 2, true);
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.mem[Self::idx(a.wrapping_add(i as u32))] = b;
        }
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.check(a, 4, true);
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.mem[Self::idx(a.wrapping_add(i as u32))] = b;
        }
    }
}

type Out = ([u32; CASE_WORDS], [u32; SCR_WORDS]);

/// Run one case on accucast-core. `Err` says why the case is unusable (a fault, a wild access,
/// a runaway, a denormal the hardware would trap on).
fn run_ours(ram: &mut Ram, case: &Case) -> Result<Out, String> {
    let lay = ram.lay;
    let t = Ram::idx(lay.text);
    ram.mem[t..t + ram.image.len()].copy_from_slice(&ram.image);
    for (i, b) in case.bytes().iter().enumerate() {
        ram.mem[Ram::idx(lay.case) + i] = *b;
    }
    ram.bad = None;
    let (lo, hi) = (lay.exec, lay.exec + 2 * SLOTS as u32);
    let mut cpu = Cpu::new();
    cpu.set_sr(sr::MD);
    cpu.fpscr = 0;
    cpu.pr = SENTINEL;
    cpu.pc = lay.run;
    let (mut steps, mut slot_steps) = (0, 0);
    while cpu.pc != SENTINEL {
        let was_in = cpu.pc >= lo && cpu.pc < hi;
        ram.in_slots = was_in;
        cpu.step(ram);
        steps += 1;
        slot_steps += was_in as u32;
        if cpu.expevt != 0 {
            return Err(format!("exception {:#x} at pc {:#x}", cpu.expevt, cpu.spc));
        }
        if steps > 5000 || slot_steps > 400 {
            return Err("runaway".into());
        }
        if was_in && !(cpu.pc >= lo && cpu.pc <= hi) {
            return Err(format!("left the slots for {:#x}", cpu.pc));
        }
        if let Some(b) = &ram.bad {
            return Err(b.clone());
        }
        if ram.drop_denormals && cpu.fp_denormal.get() {
            return Err("denormal operand".into());
        }
    }
    ram.in_slots = false;
    let mut out = [0u32; CASE_WORDS];
    for (i, o) in out.iter_mut().enumerate() {
        *o = ram.read32(lay.out + 4 * i as u32);
    }
    let mut scr = [0u32; SCR_WORDS];
    for (i, o) in scr.iter_mut().enumerate() {
        *o = ram.read32(lay.out + 216 + 4 * i as u32);
    }
    Ok((out, scr))
}

/// Run cases through the simulator. Cases it dies on come back as `None`.
fn run_sim(sim: &PathBuf, elf: &PathBuf, cases: &[Case], scratch: &Path) -> Vec<Option<Out>> {
    let mut results = vec![None; cases.len()];
    let mut start = 0;
    while start < cases.len() {
        let mut input = Vec::new();
        for c in &cases[start..] {
            input.extend(c.bytes());
        }
        let inp = scratch.join("cases.bin");
        std::fs::write(&inp, &input).unwrap();
        let out = Command::new(sim)
            .arg(elf)
            .stdin(Stdio::from(std::fs::File::open(&inp).unwrap()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .expect("run the simulator");
        let n = out.stdout.len() / OUT_BYTES;
        for k in 0..n {
            results[start + k] = Some(parse_out(&out.stdout[k * OUT_BYTES..(k + 1) * OUT_BYTES]));
        }
        start += n + 1; // skip the case the simulator stopped on
    }
    results
}

fn parse_out(b: &[u8]) -> Out {
    let rd = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    let mut w = [0u32; CASE_WORDS];
    let mut s = [0u32; SCR_WORDS];
    for (i, x) in w.iter_mut().enumerate() {
        *x = rd(i);
    }
    for (i, x) in s.iter_mut().enumerate() {
        *x = rd(CASE_WORDS + i);
    }
    (w, s)
}

fn out_bytes(o: &Out) -> Vec<u8> {
    o.0.iter()
        .chain(o.1.iter())
        .flat_map(|w| w.to_le_bytes())
        .collect()
}

fn describe(case: &Case, len: usize) -> String {
    case.code[..len]
        .iter()
        .map(|&w| format!("{w:04x}:{:?}", decode(w)))
        .collect::<Vec<_>>()
        .join(" ; ")
}

fn size_name(sz: Sz) -> &'static str {
    match sz {
        Sz::B => "B",
        Sz::W => "W",
        Sz::L => "L",
    }
}

fn family(case: &Case) -> String {
    let op = decode(case.code[0]);
    let s = format!("{op:?}");
    let base = s.split([' ', '{']).next().unwrap().to_string();
    base + &match op {
        Op::Alu { op, .. } => format!("::{op:?}"),
        Op::Un { op, .. } => format!("::{op:?}"),
        Op::AluI { op, .. } | Op::AluGbr { op, .. } => format!("::{op:?}"),
        Op::Fpu { op, .. } => format!("::{op:?}"),
        Op::LoadSys { reg, .. }
        | Op::StoreSys { reg, .. }
        | Op::LoadSysInc { reg, .. }
        | Op::StoreSysDec { reg, .. } => format!("::{reg:?}"),
        Op::Load { sz, .. }
        | Op::LoadInc { sz, .. }
        | Op::Store { sz, .. }
        | Op::StoreDec { sz, .. }
        | Op::LoadR0 { sz, .. }
        | Op::StoreR0 { sz, .. }
        | Op::LoadDisp { sz, .. }
        | Op::StoreDisp { sz, .. }
        | Op::LoadGbr { sz, .. }
        | Op::StoreGbr { sz, .. }
        | Op::LoadPc { sz, .. } => format!("::{}", size_name(sz)),
        _ => String::new(),
    }
}

fn parse_symbol(sym: &str, name: &str, file: &str) -> u32 {
    sym.lines()
        .find(|l| l.ends_with(&format!(" {name}")))
        .and_then(|l| u32::from_str_radix(l.split_whitespace().next()?, 16).ok())
        .unwrap_or_else(|| panic!("symbol {name} not in {file} (run refsim/build.sh)"))
}

struct Report {
    total: u32,
    bad: u32,
    missing: u32,
    by_family: BTreeMap<String, (u32, u32)>,
}

/// Compare `theirs` with accucast-core's `ours` for every case; print the first `show` mismatches.
fn compare(
    lay: &Layout,
    cases: &[(Case, usize, Out)],
    theirs: &[Option<Out>],
    who: &str,
    show: usize,
    fpscr_flags: bool,
) -> Report {
    let mut r = Report {
        total: 0,
        bad: 0,
        missing: 0,
        by_family: BTreeMap::new(),
    };
    let mut shown = 0;
    for (i, (case, l, (ours, ours_scr))) in cases.iter().enumerate() {
        let Some((theirs, theirs_scr)) = &theirs[i] else {
            r.missing += 1;
            if r.missing as usize <= show {
                println!("NO RESULT from {who} for {}", describe(case, *l));
            }
            continue;
        };
        r.total += 1;
        // The console's default NaN is 0x7FBFFFFF (single); the simulator's is the host's.
        // Two NaNs in a floating-point register only differ in payload, so with the
        // simulator they count as equal.
        let both_nan = |w: usize| {
            who == "sim" && (22..54).contains(&w) && {
                let nan = |v: u32| v & 0x7F80_0000 == 0x7F80_0000 && v & 0x007F_FFFF != 0;
                nan(ours[w]) && nan(theirs[w])
            }
        };
        let diffs: Vec<usize> = (0..CASE_WORDS)
            .filter(|&w| (ours[w] ^ theirs[w]) & mask(w, fpscr_flags) != 0 && !both_nan(w))
            .collect();
        let mem_diffs: Vec<usize> = (0..SCR_WORDS)
            .filter(|&w| ours_scr[w] != theirs_scr[w])
            .collect();
        let bad_here = !diffs.is_empty() || !mem_diffs.is_empty();
        if *l == 1 {
            let e = r.by_family.entry(family(case)).or_default();
            e.0 += 1;
            e.1 += bad_here as u32;
        }
        if bad_here {
            r.bad += 1;
            if shown < show {
                shown += 1;
                println!(
                    "MISMATCH {}  [sr init {:03x} fpscr init {:08x}]",
                    describe(case, *l),
                    case.words[19] & 0x303,
                    case.words[20]
                );
                for &w in diffs.iter().take(8) {
                    println!(
                        "   {:6} init {:08x}  {who} {:08x}  ours {:08x}",
                        NAMES[w],
                        case.words[w],
                        theirs[w] & mask(w, fpscr_flags),
                        ours[w] & mask(w, fpscr_flags)
                    );
                }
                if std::env::var("REFDIFF_FULL").is_ok() {
                    println!(
                        "   ours {:x?}\n   {who}  {:x?}\n   init {:x?}",
                        &ours[..24],
                        &theirs[..24],
                        &case.words[..24]
                    );
                }
                for &w in mem_diffs.iter().take(4) {
                    println!(
                        "   mem[{:#x}] init {:08x}  {who} {:08x}  ours {:08x}",
                        lay.scr() + 4 * w as u32,
                        case.scratch[w],
                        theirs_scr[w],
                        ours_scr[w]
                    );
                }
            }
        }
    }
    r
}

fn print_summary(r: &Report, discarded: Option<&BTreeMap<String, u32>>, who: &str) {
    println!(
        "\ncases {}  mismatches {}  ({who} gave no result for {}{})",
        r.total,
        r.bad,
        r.missing,
        discarded
            .map(|d| format!("; discarded before the reference: {d:?}"))
            .unwrap_or_default()
    );
    println!("single-instruction families with mismatches:");
    for (f, (n, b)) in &r.by_family {
        if *b > 0 {
            println!("  {f:28} {b:5} / {n}");
        }
    }
    let clean = r.by_family.values().filter(|v| v.1 == 0).count();
    println!(
        "  ({clean} families clean, {} with mismatches)",
        r.by_family.values().filter(|v| v.1 > 0).count()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str, d: u64| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let sval = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let has = |k: &str| args.iter().any(|a| a == k);
    let (n_single, n_seq, len, seed, show) = (
        get("--single", 20000),
        get("--seq", 5000),
        get("--len", 6) as u32,
        get("--seed", 1),
        get("--show", 6) as usize,
    );
    let emit = sval("--emit");
    let cmp = sval("--compare");
    let hw_layout = emit.is_some() || cmp.is_some() || sval("--layout").as_deref() == Some("hw");
    let opts = Opts {
        ftrc: has("--ftrc"),
        mem: !has("--no-mem"),
        branch: !has("--no-branch"),
        ext: has("--ext") || emit.is_some() || cmp.is_some(),
    };
    let fpscr_flags = has("--fpscr-flags");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refsim");
    let (stem, lay0) = if hw_layout {
        (
            "template_hw",
            Layout {
                text: 0xACE0_0000,
                run: 0xACE0_0000,
                exec: 0,
                case: 0xACE1_0000,
                out: 0xACE1_0400,
            },
        )
    } else {
        (
            "template",
            Layout {
                text: 0x1000,
                run: 0x1000,
                exec: 0,
                case: 0x3000,
                out: 0x3400,
            },
        )
    };
    let sym_file = format!("{stem}.sym");
    let hint = if hw_layout {
        "run refsim/build.sh hw"
    } else {
        "run refsim/build.sh"
    };
    let bin = std::fs::read(root.join(format!("{stem}.bin"))).unwrap_or_else(|_| panic!("{hint}"));
    let sym = std::fs::read_to_string(root.join(&sym_file)).unwrap_or_else(|_| panic!("{hint}"));
    let lay = Layout {
        exec: parse_symbol(&sym, "L_exec_start", &sym_file),
        ..lay0
    };
    let mut ram = Ram {
        mem: vec![0; 0x100_0000],
        image: bin,
        lay,
        drop_denormals: opts.ext,
        in_slots: false,
        bad: None,
    };

    // --compare: accucast-core's side comes from the files, the other side is hw.bin.
    if let Some(dir) = cmp {
        let dir = PathBuf::from(dir);
        let cases_b = std::fs::read(dir.join("cases.bin")).expect("cases.bin");
        let ours_b = std::fs::read(dir.join("ours.bin")).expect("ours.bin");
        let lens_b = std::fs::read(dir.join("lens.bin")).expect("lens.bin");
        let hw_b = std::fs::read(dir.join("hw.bin")).unwrap_or_default();
        let n = cases_b.len() / CASE_BYTES;
        let cases: Vec<(Case, usize, Out)> = (0..n)
            .map(|i| {
                (
                    Case::from_bytes(&cases_b[i * CASE_BYTES..(i + 1) * CASE_BYTES]),
                    lens_b[i] as usize,
                    parse_out(&ours_b[i * OUT_BYTES..(i + 1) * OUT_BYTES]),
                )
            })
            .collect();
        let theirs: Vec<Option<Out>> = (0..n)
            .map(|i| {
                (hw_b.len() >= (i + 1) * OUT_BYTES)
                    .then(|| parse_out(&hw_b[i * OUT_BYTES..(i + 1) * OUT_BYTES]))
            })
            .collect();
        if hw_b.len() < n * OUT_BYTES {
            println!(
                "hw.bin holds {} of {n} results: the first missing case is #{} (a hang there stops the run)",
                hw_b.len() / OUT_BYTES,
                hw_b.len() / OUT_BYTES
            );
        }
        let r = compare(&lay, &cases, &theirs, "hw", show, fpscr_flags);
        print_summary(&r, None, "the console");
        return;
    }

    // Generate cases and keep the ones accucast-core itself runs cleanly.
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut cases: Vec<(Case, usize, Out)> = Vec::new();
    let mut discarded: BTreeMap<String, u32> = BTreeMap::new();
    let mut fill = |count: u64,
                    lens: &dyn Fn(&mut Rng) -> u32,
                    cases: &mut Vec<(Case, usize, Out)>,
                    rng: &mut Rng| {
        let mut got = 0;
        while got < count {
            let l = lens(rng);
            let c = random_case(rng, &lay, l, &opts);
            match run_ours(&mut ram, &c) {
                Ok(o) => {
                    cases.push((c, l as usize, o));
                    got += 1;
                }
                Err(e) => {
                    if std::env::var("REFDIFF_DEBUG").is_ok() && discarded.values().sum::<u32>() < 5
                    {
                        eprintln!("discard: {e}: {}", describe(&c, l as usize));
                    }
                    let k = e
                        .split(" at ")
                        .next()
                        .unwrap()
                        .split(" for ")
                        .next()
                        .unwrap()
                        .split(' ')
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ");
                    *discarded.entry(k).or_default() += 1;
                }
            }
        }
    };
    fill(n_single, &|_| 1, &mut cases, &mut rng);
    fill(
        n_seq,
        &|r| 2 + r.below(len.saturating_sub(1).max(1)),
        &mut cases,
        &mut rng,
    );

    if let Some(dir) = emit {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cases.bin"),
            cases.iter().flat_map(|c| c.0.bytes()).collect::<Vec<u8>>(),
        )
        .unwrap();
        std::fs::write(
            dir.join("ours.bin"),
            cases
                .iter()
                .flat_map(|c| out_bytes(&c.2))
                .collect::<Vec<u8>>(),
        )
        .unwrap();
        std::fs::write(
            dir.join("lens.bin"),
            cases.iter().map(|c| c.1 as u8).collect::<Vec<u8>>(),
        )
        .unwrap();
        std::fs::write(dir.join("meta.txt"), format!("cases {}\nseed {seed}\nsingle {n_single}\nseq {n_seq}\nlen {len}\ndiscarded {discarded:?}\n", cases.len())).unwrap();
        // The console runner reads the template next to the cases.
        std::fs::copy(root.join("template_hw.bin"), dir.join("template_hw.bin")).unwrap();
        println!(
            "wrote {} cases to {} (discarded {:?}); now run hil/tests/insn_fuzz, then refdiff --compare {}",
            cases.len(),
            dir.display(),
            discarded,
            dir.display()
        );
        return;
    }

    let elf = root.join(format!("{stem}.elf"));
    let sim = std::env::var("REFSIM")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            accucast_core::deps_dir().join("toolchains/gdb-sim/build/sim/sh/run")
        });
    let scratch_dir = std::env::temp_dir().join(format!("refdiff-{}", std::process::id()));
    std::fs::create_dir_all(&scratch_dir).unwrap();
    let just: Vec<Case> = cases.iter().map(|c| c.0.clone()).collect();
    let sim_out = run_sim(&sim, &elf, &just, &scratch_dir);
    let r = compare(&lay, &cases, &sim_out, "sim", show, fpscr_flags);
    print_summary(&r, Some(&discarded), "the simulator");
    let _ = std::fs::remove_dir_all(&scratch_dir);
    std::io::stdout().flush().ok();
}
