//! accucast-core against the console, one opcode at a time from fixed machine states.
//!
//! hil/hw/exc_suite/sw_alias.txt is what the console did with each opcode the manual
//! leaves undefined (and a few controls) from four register states; sw_fpu.txt the same
//! for every 0xFnnn opcode with FPSCR = 0, PR, SZ and PR | SZ (sw_alias and sw_fpu in
//! hil/exc/exc.S, written out by hil/alias_text.py). This steps accucast-core once over each
//! opcode from the same states and requires the same changes, apart from the cases each
//! test lists as known.

use accucast_core::sh4::{Bus, Cpu, sr};
use std::collections::BTreeSet;
use std::path::Path;

const SCRLO: u32 = 0xACE3_0000;
const SCRN: u32 = 0x400;

struct Ram(Vec<u8>);

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        if a >= 0xE000_0000 { 0 } else { self.0[(a & 0xFF_FFFF) as usize] }
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes([self.read8(a), self.read8(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        u32::from(self.read16(a)) | u32::from(self.read16(a + 2)) << 16
    }
    fn write8(&mut self, a: u32, v: u8) {
        if a < 0xE000_0000 {
            self.0[(a & 0xFF_FFFF) as usize] = v;
        }
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.write8(a, v as u8);
        self.write8(a + 1, (v >> 8) as u8);
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.write16(a, v as u16);
        self.write16(a + 2, (v >> 16) as u16);
    }
}

fn pattern(k: u32) -> u32 {
    0xC300_C300 + ((k >> 8) << 16) + (k & 0xFF)
}

/// The four passes' registers and FPSCR (from the descriptor `desc`: alias_desc or
/// fpu_desc) and MACH, MACL, FPUL, FR0-15, XF0-15 (alias_init).
struct Starts {
    regs: [[u32; 16]; 4],
    fpscr: [u32; 4],
    /// MACH, MACL, FPUL, FR0-15, XF0-15 per pass.
    init: [Vec<u32>; 4],
    slot: u32,
    sr: u32,
    gbr: u32,
    pr: u32,
}

fn starts(root: &Path, desc: &str) -> Starts {
    let bin = std::fs::read(root.join("hil/exc/exc.bin")).unwrap();
    let sym = std::fs::read_to_string(root.join("hil/exc/exc.sym")).unwrap();
    let addr = |name: &str| {
        let l = sym.lines().find(|l| l.split_whitespace().nth(2) == Some(name)).unwrap();
        u32::from_str_radix(l.split_whitespace().next().unwrap(), 16).unwrap() as usize - 0xACE0_0000
    };
    let word = |o: usize| u32::from_le_bytes(bin[o..o + 4].try_into().unwrap());
    let d = addr(desc);
    let r = (word(d + 8) & 0x00FF_FFFF) as usize - 0xE0_0000; // P2 or P0 address of the table
    let (i, stride) = (word(d + 28) as usize - 0xACE0_0000, word(d + 32) as usize);
    let mut regs = [[0; 16]; 4];
    for p in 0..4 {
        for n in 0..16 {
            regs[p][n] = word(r + 64 * p + 4 * n);
        }
    }
    let fpscr = [0, 1, 2, 3].map(|p| word(d + 12 + 4 * p));
    let init = [0, 1, 2, 3].map(|p| (0..35).map(|k| word(i + stride * p + 4 * k)).collect());
    let f = |k: usize| word(d + 36 + 4 * k);
    Starts { regs, fpscr, init, slot: f(0), sr: f(1), gbr: f(2), pr: f(3) }
}

/// What one run of `op` from pass `p` changed, in sw_alias.txt's notation.
fn effect(ram: &mut Ram, st: &Starts, op: u16, p: usize) -> BTreeSet<String> {
    let (regs, init) = (&st.regs, &st.init[p]);
    let (slot, base_sr) = (st.slot, st.sr);
    for k in 0..SCRN {
        ram.write32(SCRLO + 4 * k, pattern(k));
    }
    ram.write16(slot, op);
    ram.write16(slot + 2, 0xC37E);
    let t0 = p as u32 & 1;
    let mut c = Cpu::new();
    c.set_sr(base_sr | t0);
    c.r = regs[p];
    c.mach = init[0];
    c.macl = init[1];
    c.fpul = init[2];
    c.fpscr = st.fpscr[p];
    c.fp[0].copy_from_slice(&init[3..19]);
    c.fp[1].copy_from_slice(&init[19..35]);
    c.gbr = st.gbr;
    c.pr = st.pr;
    c.pc = slot;
    c.step(ram);
    let mut out = BTreeSet::new();
    let (sr_now, r) = if c.expevt != 0 {
        out.insert(format!("exc={:03x},{:08x},{:08x}", c.expevt, c.spc, c.tea));
        // the handler's bank is selected now: bank 0 is in r_bank
        let mut r = c.r;
        if c.sr & sr::RB != 0 {
            r[..8].copy_from_slice(&c.r_bank);
        }
        (c.ssr, r)
    } else {
        assert_eq!(c.pc, slot + 2, "{op:04x} pass {p}: accucast-core left the slot without an exception");
        (c.sr, c.r)
    };
    if sr_now & 1 != t0 {
        out.insert(format!("t={}", sr_now & 1));
    }
    if sr_now & !1 != base_sr {
        out.insert(format!("sr={:08x}", sr_now & !1));
    }
    for i in 0..16 {
        if r[i] != regs[p][i] {
            out.insert(format!("r{i}={:08x}", r[i]));
        }
    }
    for (name, v, s) in [
        ("mach", c.mach, init[0]),
        ("macl", c.macl, init[1]),
        ("gbr", c.gbr, st.gbr),
        ("pr", c.pr, st.pr),
        ("fpul", c.fpul, init[2]),
        ("fpscr", c.fpscr, st.fpscr[p]),
    ] {
        if v != s {
            out.insert(format!("{name}={v:08x}"));
        }
    }
    // The record stores the banks as they read with FPSCR.FR = 0, whatever FR the opcode
    // left: FR0-15 is bank 0, XF0-15 bank 1.
    for i in 0..16 {
        if c.fp[0][i] != init[3 + i] {
            out.insert(format!("fr{i}={:08x}", c.fp[0][i]));
        }
        if c.fp[1][i] != init[19 + i] {
            out.insert(format!("xf{i}={:08x}", c.fp[1][i]));
        }
    }
    let changed: Vec<(u32, u32)> =
        (0..SCRN).map(|k| (k, ram.read32(SCRLO + 4 * k))).filter(|&(k, v)| v != pattern(k)).collect();
    if let Some(&(k, v)) = changed.first() {
        out.insert(format!("scr={k}:{v:08x}/{}", changed.len()));
    }
    out
}

/// Where accucast-core knowingly differs from the console (docs/sh4-core.md, "Undefined opcodes").
fn known(op: u16, p: usize, _hw: &BTreeSet<String>, _ours: &BTreeSet<String>) -> bool {
    let (hi, m, lo) = (op >> 12, (op >> 4) & 15, op & 15);
    // FCNVSD/FCNVDS with FPSCR.PR = 0: the console writes a value accucast-core cannot compute yet
    (hi == 0xF && lo == 0xD && matches!(m, 0xA | 0xB))
        // the alias of LDC.L @Rm+,SGR at an odd address in P4 (0xF6466D5F) did not fault
        || (op == 0x4636 && p == 2)
        // the controls MOV.L @R1,R0 and MOV.L R2,@R1 at random addresses outside the scratch
        || (matches!(op, 0x6012 | 0x2122) && p >= 2)
}

/// Run every opcode of `file` from the passes of `desc`; differences `known` excuses are
/// counted, the rest fail the test.
fn check(file: &str, desc: &str, known: fn(u16, usize, &BTreeSet<String>, &BTreeSet<String>) -> bool) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("hil/hw/exc_suite").join(file)).unwrap();
    let st = starts(&root, desc);
    let mut ram = Ram(vec![0; 1 << 24]);
    let (mut checked, mut excused, mut bad) = (0, 0, Vec::new());
    for line in text.lines() {
        let (op, rest) = line.split_once(' ').unwrap();
        let op = u16::from_str_radix(op, 16).unwrap();
        for (p, hw) in rest.split(" | ").enumerate() {
            let hw: BTreeSet<String> = hw.split(' ').filter(|e| *e != "-").map(String::from).collect();
            let ours = effect(&mut ram, &st, op, p);
            checked += 1;
            if ours != hw {
                if known(op, p, &hw, &ours) {
                    excused += 1;
                } else {
                    bad.push(format!("{op:04x} pass {p}: console {hw:?}, accucast-core {ours:?}"));
                }
            }
        }
    }
    assert!(checked >= 192, "only {checked} runs in {file}");
    assert!(bad.is_empty(), "{} of {checked} runs differ ({excused} known):\n{}", bad.len(), bad[..bad.len().min(20)].join("\n"));
}

#[test]
fn undefined_opcodes_do_what_the_console_does() {
    check("sw_alias.txt", "alias_desc", known);
}

/// Where accucast-core knowingly differs on sw_fpu (docs/sh4-core.md, "FPU modes"); PR = 1 in
/// the odd passes.
fn known_fpu(op: u16, p: usize, _hw: &BTreeSet<String>, _ours: &BTreeSet<String>) -> bool {
    let (m, lo) = ((op >> 4) & 15, op & 15);
    let pr = p & 1 == 1;
    // FCNVSD/FCNVDS with PR = 0: the console writes a value accucast-core does not compute
    (!pr && lo == 0xD && matches!(m, 0xA | 0xB))
        // FSRRA's last bit (its approximation is not reproduced)
        || (!pr && lo == 0xD && m == 7)
        // FMOV loads addressed by R0 alone (R0 = 0x40 or 0x78, not a pointer) read the
        // console's boot ROM, which the test's memory does not have
        || (m == 0 && matches!(lo, 0x6 | 0x8 | 0x9))
}

#[test]
fn fpu_opcodes_in_every_mode_do_what_the_console_does() {
    check("sw_fpu.txt", "fpu_desc", known_fpu);
}

/// FIPR's last bit is open (~97% exact): the same registers changed, each value at most
/// one unit in the last place away.
fn within_one_ulp(hw: &BTreeSet<String>, ours: &BTreeSet<String>) -> bool {
    let split = |s: &BTreeSet<String>| -> Vec<(String, u32)> {
        s.iter()
            .filter_map(|e| e.split_once('=').map(|(k, v)| (k.to_string(), u32::from_str_radix(v, 16).unwrap_or(0))))
            .collect()
    };
    let (a, b) = (split(hw), split(ours));
    a.len() == b.len() && a.iter().zip(&b).all(|((ka, va), (kb, vb))| ka == kb && va.abs_diff(*vb) <= 1)
}

/// sw_alias's list in user mode from P0 (sw_user): all agree but the value FCNVSD/FCNVDS
/// write with PR = 0.
#[test]
fn undefined_opcodes_in_user_mode_do_what_the_console_does() {
    check("sw_user.txt", "user_desc", |op, _, _, _| op >> 12 == 0xF && op & 15 == 0xD && matches!((op >> 4) & 15, 0xA | 0xB));
}

/// FCNVSD, FCNVDS and FIPR with PR = 0 from four random FP states (sw_fcnv). The value
/// FCNVSD/FCNVDS write is not modelled (docs/sh4-core.md); FIPR must agree.
#[test]
fn fcnv_with_pr0_and_fipr_from_random_states() {
    check("sw_fcnv.txt", "fcnv_desc", |op, _, hw, ours| {
        matches!((op >> 4) & 15, 0xA | 0xB) || ((op >> 4) & 15 == 0xE && within_one_ulp(hw, ours))
    });
}

/// The 0x0nm8 group (m = 4..15) from four random register states with SR.S = 1
/// (sw_sbit): SR.S = bit 1 of Rn + Rm where `decode::alias` says so, nothing excused.
#[test]
fn sr_s_from_0x0nm8_with_s_set() {
    check("sw_sbit.txt", "sbit_desc", |_, _, _, _| false);
}

/// Every 0xFnnn opcode with FPSCR = FR, FR | PR, FR | SZ, FR | PR | SZ (sw_fpufr).
#[test]
fn fpu_opcodes_with_fr_set_do_what_the_console_does() {
    check("sw_fpufr.txt", "fpufr_desc", known_fpu);
}

/// Every 0xFnnn opcode from denormals, zeros, infinities and NaNs, with FPSCR = 0, PR, DN,
/// DN | PR (sw_fpudn): the FPU error and its precedence, DN in FCMP/FIPR/FTRV/FSRRA,
/// underflow flags, 0xFnmF.
#[test]
fn fpu_opcodes_on_denormals_and_edges_do_what_the_console_does() {
    // FTRV XMTRX,FV0 (0xF1FD) also raises U on the console, from no row accucast-core can name:
    // the rows are a quiet NaN, an sNaN, 2.0 and 0 (docs/sh4-core.md, "FPU modes").
    check("sw_fpudn.txt", "fpudn_desc", |op, p, hw, ours| {
        known_fpu(op, p, hw, ours) || (op == 0xF1FD && p & 1 == 0)
    });
}

/// Every 0xFnnn opcode from tiny values (sw_fptiny: FIPR/FTRV sums in the denormal range,
/// FMAC and FMUL results there, with FPSCR = 0, DN, RM, DN | RM).
#[test]
fn fpu_opcodes_on_tiny_values_do_what_the_console_does() {
    check("sw_fptiny.txt", "fptiny_desc", |op, _, hw, ours| known_fpu(op, 0, hw, ours)); // PR = 0 throughout
}

/// 0xFnmF from four random FP states (sw_fimac): FRn += FR0 * FRm as integers.
#[test]
fn fnmf_is_an_integer_multiply_accumulate() {
    check("sw_fimac.txt", "fimac_desc", |_, _, _, _| false);
}

/// The operand-less instructions with every n (sw_nless): bits 11:8 are ignored but by
/// CLRS, SETS (sw_sbit) and 0x0119, which sets T.
#[test]
fn operandless_instructions_with_every_n() {
    check("sw_nless.txt", "nless_desc", |_, _, _, _| false);
}
