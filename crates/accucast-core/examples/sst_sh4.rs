//! Runs the SingleStepTests/sh4 suite (`.json.bin` files, generated from
//! Reicast's interpreter; MIT) against accucast-core's interpreter.
//!
//! `sst_sh4 [--dir PATH] [--show K] [pattern...]`
//!
//! The suite's protocol (see its README): each test sets the initial state,
//! feeds the opcode stream `NOP, op, ADD R1,R1, NOP, ADD R2,R2` (the last for
//! any fetch outside the first four slots), runs four instructions, and
//! compares the final state plus the memory accesses. RAM is a flat 32-bit
//! space; the tests do not exercise exceptions or alignment faults, so a test
//! where our core raises one is counted separately.
//!
//! These are Reicast's results, not hardware's: where we and the suite
//! disagree, the third oracle (the GNU simulator through `refdiff`, or the
//! console) decides.

use accucast_core::sh4::{Bus, Cpu, decode};
use std::collections::BTreeMap;
use std::path::PathBuf;

const TESTS_PER_FILE: usize = 500;

#[derive(Clone, Debug, Default)]
struct State {
    r: [u32; 16],
    r_: [u32; 8],
    fp: [[u32; 16]; 2],
    pc: u32,
    gbr: u32,
    sr: u32,
    ssr: u32,
    spc: u32,
    vbr: u32,
    sgr: u32,
    dbr: u32,
    macl: u32,
    mach: u32,
    pr: u32,
    fpscr: u32,
    fpul: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Access {
    addr: u32,
    size: u32,
    val: u64,
}

struct Test {
    initial: State,
    fin: State,
    opcodes: [u16; 5],
    reads: Vec<Access>,
    writes: Vec<Access>,
}

fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}

fn state_at(b: &[u8], p: usize) -> (usize, State) {
    let size = u32_at(b, p) as usize;
    let v = |i: usize| u32_at(b, p + 8 + 4 * i);
    let mut s = State::default();
    for i in 0..16 {
        s.r[i] = v(i);
        s.fp[0][i] = v(24 + i);
        s.fp[1][i] = v(40 + i);
    }
    for i in 0..8 {
        s.r_[i] = v(16 + i);
    }
    (s.pc, s.gbr, s.sr, s.ssr, s.spc, s.vbr, s.sgr, s.dbr) = (v(56), v(57), v(58), v(59), v(60), v(61), v(62), v(63));
    (s.macl, s.mach, s.pr, s.fpscr, s.fpul) = (v(64), v(65), v(66), v(67), v(68));
    (size, s)
}

fn parse(bytes: &[u8]) -> Vec<Test> {
    let mut tests = Vec::new();
    let mut p = 0;
    for _ in 0..TESTS_PER_FILE {
        let full = u32_at(bytes, p) as usize;
        let mut q = p + 4;
        let (sz, initial) = state_at(bytes, q);
        q += sz;
        let (sz, fin) = state_at(bytes, q);
        q += sz;
        let csz = u32_at(bytes, q) as usize;
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        for i in 0..4 {
            let c = q + 12 + i * 44;
            let actions = u32_at(bytes, c);
            if actions & 2 != 0 {
                writes.push(Access { addr: u32_at(bytes, c + 12), val: u64_at(bytes, c + 16), size: u32_at(bytes, c + 24) });
            }
            if actions & 1 != 0 {
                reads.push(Access { addr: u32_at(bytes, c + 28), val: u64_at(bytes, c + 32), size: u32_at(bytes, c + 40) });
            }
        }
        q += csz;
        let mut opcodes = [0u16; 5];
        for (i, o) in opcodes.iter_mut().enumerate() {
            *o = u32_at(bytes, q + 8 + 4 * i) as u16;
        }
        tests.push(Test { initial, fin, opcodes, reads, writes });
        p += full;
    }
    tests
}

/// Flat memory that answers reads from the test script and records accesses.
struct Script<'a> {
    base: u32,
    ops: [u16; 5],
    expect: &'a [Access],
    reads: Vec<Access>,
    writes: Vec<Access>,
    unexpected_read: bool,
}

impl Script<'_> {
    fn load(&mut self, addr: u32, size: u32) -> u64 {
        for e in self.expect {
            let esize = e.size.max(1);
            if addr >= e.addr && addr + size <= e.addr + esize {
                let shift = 8 * (addr - e.addr);
                let v = (e.val >> shift) & if size >= 8 { u64::MAX } else { (1u64 << (8 * size)) - 1 };
                self.reads.push(Access { addr, size, val: v });
                return v;
            }
        }
        self.unexpected_read = true;
        self.reads.push(Access { addr, size, val: 0 });
        0
    }
    fn store(&mut self, addr: u32, size: u32, val: u64) {
        self.writes.push(Access { addr, size, val });
    }
}

impl Bus for Script<'_> {
    fn read8(&mut self, a: u32) -> u8 {
        self.load(a, 1) as u8
    }
    fn read16(&mut self, a: u32) -> u16 {
        self.load(a, 2) as u16
    }
    fn read32(&mut self, a: u32) -> u32 {
        self.load(a, 4) as u32
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.store(a, 1, v as u64)
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.store(a, 2, v as u64)
    }
    fn write32(&mut self, a: u32, v: u32) {
        self.store(a, 4, v as u64)
    }
    fn fetch(&mut self, a: u32) -> u16 {
        let i = a.wrapping_sub(self.base) / 2;
        if a >= self.base && i < 4 { self.ops[i as usize] } else { self.ops[4] }
    }
}

/// Split 8-byte accesses of the expected list into two longwords, as the core issues them.
fn halves(list: &[Access]) -> Vec<Access> {
    let mut out = Vec::new();
    for a in list {
        if a.size == 8 {
            out.push(Access { addr: a.addr, size: 4, val: a.val & 0xFFFF_FFFF });
            out.push(Access { addr: a.addr + 4, size: 4, val: a.val >> 32 });
        } else {
            out.push(Access { addr: a.addr, size: a.size, val: a.val & if a.size >= 4 { 0xFFFF_FFFF } else { (1u64 << (8 * a.size)) - 1 } });
        }
    }
    out
}

fn float_equiv(mine: u32, theirs: u32) -> bool {
    let (a, b) = (f32::from_bits(mine), f32::from_bits(theirs));
    if mine == theirs || a == b || (a.is_nan() && b.is_nan()) {
        return true;
    }
    let d = mine.wrapping_sub(theirs);
    d < 5 || d > 0xFFFF_FFFD
}

fn run(t: &Test, fpu_lenient: bool) -> Result<(), Vec<String>> {
    let mut cpu = Cpu::new();
    cpu.faults = false;
    let i = &t.initial;
    cpu.r = i.r;
    cpu.r_bank = i.r_;
    // The suite's FP1 is always the register file software sees as FR and FP0 the
    // one it sees as XF; the core keeps physical banks (bank FPSCR.FR selects is FR).
    let phys = |fp: &[[u32; 16]; 2], fpscr: u32| if fpscr & accucast_core::sh4::fpscr::FR == 0 { [fp[1], fp[0]] } else { *fp };
    cpu.fp = phys(&i.fp, i.fpscr);
    cpu.pc = i.pc;
    (cpu.gbr, cpu.sr, cpu.ssr, cpu.spc, cpu.vbr, cpu.sgr, cpu.dbr) = (i.gbr, i.sr, i.ssr, i.spc, i.vbr, i.sgr, i.dbr);
    (cpu.macl, cpu.mach, cpu.pr, cpu.fpscr, cpu.fpul) = (i.macl, i.mach, i.pr, i.fpscr, i.fpul);
    let expect_all: Vec<Access> = t.reads.clone();
    let mut bus = Script { base: i.pc, ops: t.opcodes, expect: &expect_all, reads: vec![], writes: vec![], unexpected_read: false };
    let mut guard = 0;
    while cpu.insns < 4 && guard < 8 {
        cpu.step(&mut bus);
        guard += 1;
    }
    let mut diffs = Vec::new();
    if cpu.expevt != 0 {
        diffs.push(format!("exception {:#x} (tea {:#x})", cpu.expevt, cpu.tea));
    }
    let f = &t.fin;
    macro_rules! cmp {
        ($name:expr, $mine:expr, $theirs:expr) => {
            if $mine != $theirs {
                diffs.push(format!("{} mine {:08x} suite {:08x}", $name, $mine, $theirs));
            }
        };
    }
    for k in 0..16 {
        cmp!(format!("r{k}"), cpu.r[k], f.r[k]);
    }
    for k in 0..8 {
        cmp!(format!("r{k}_bank"), cpu.r_bank[k], f.r_[k]);
    }
    let mine_fp = phys(&cpu.fp, cpu.fpscr);
    for b in 0..2 {
        for k in 0..16 {
            let (m, s) = (mine_fp[b][k], f.fp[b][k]);
            if m != s && !(fpu_lenient && float_equiv(m, s)) {
                diffs.push(format!("fp{b}[{k}] mine {m:08x} suite {s:08x}"));
            }
        }
    }
    cmp!("pc", cpu.pc, f.pc);
    cmp!("gbr", cpu.gbr, f.gbr);
    // RB is ignored (and not kept by Reicast) while MD = 0.
    let sr_view = |s: u32| if s & accucast_core::sh4::sr::MD == 0 { s & !accucast_core::sh4::sr::RB } else { s };
    cmp!("sr", sr_view(cpu.sr), sr_view(f.sr));
    cmp!("ssr", cpu.ssr, f.ssr);
    cmp!("spc", cpu.spc, f.spc);
    cmp!("vbr", cpu.vbr, f.vbr);
    cmp!("sgr", cpu.sgr, f.sgr);
    cmp!("dbr", cpu.dbr, f.dbr);
    cmp!("macl", cpu.macl, f.macl);
    cmp!("mach", cpu.mach, f.mach);
    cmp!("pr", cpu.pr, f.pr);
    // Reicast keeps the reserved FPSCR bits 31:22 that the hardware reads as zero.
    // Reicast keeps no cause or flag bits (2..17); the console does (see docs/sh4-core.md).
    cmp!("fpscr", cpu.fpscr & 0x003C_0003, f.fpscr & 0x003C_0003);
    cmp!("fpul", cpu.fpul, f.fpul);
    let want_w = halves(&t.writes);
    if bus.writes != want_w {
        diffs.push(format!("writes mine {:x?} suite {:x?}", bus.writes, want_w));
    }
    if bus.unexpected_read {
        diffs.push(format!("read outside the script: {:x?} (suite {:x?})", bus.reads, halves(&t.reads)));
    }
    if diffs.is_empty() { Ok(()) } else { Err(diffs) }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--probe") {
        probe(&args[i + 1]);
        return;
    }
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let dir = opt("--dir").map(PathBuf::from).unwrap_or_else(|| accucast_core::deps_dir().join("refs/SingleStepTests-sh4"));
    let show: usize = opt("--show").and_then(|s| s.parse().ok()).unwrap_or(3);
    let lenient = !args.iter().any(|a| a == "--strict-fp");
    let pats: Vec<&String> = args.iter().skip(1).filter(|a| !a.starts_with("--") && opt("--dir").as_deref() != Some(a.as_str()) && opt("--show").as_deref() != Some(a.as_str())).collect();

    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).expect("suite directory").filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".json.bin")).collect();
    files.sort();
    let (mut total, mut passed, mut exc) = (0usize, 0usize, 0usize);
    let mut failing_files: Vec<(String, usize, usize)> = Vec::new();
    let mut field_hist: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().trim_end_matches(".json.bin").to_string();
        if !pats.is_empty() && !pats.iter().any(|p| name.contains(p.as_str())) {
            continue;
        }
        let tests = parse(&std::fs::read(&f).unwrap());
        let (mut ok, mut shown) = (0, 0);
        let mut fail = 0;
        for (n, t) in tests.iter().enumerate() {
            total += 1;
            match run(t, lenient) {
                Ok(()) => {
                    ok += 1;
                    passed += 1;
                }
                Err(d) => {
                    fail += 1;
                    if d[0].starts_with("exception") {
                        exc += 1;
                    }
                    for x in &d {
                        let key = x.split_whitespace().next().unwrap().trim_end_matches(|c: char| c.is_ascii_digit() || c == '[' || c == ']').to_string();
                        *field_hist.entry(key).or_default() += 1;
                    }
                    if shown < show {
                        shown += 1;
                        println!("FAIL {name} #{n}  ops {:04x?}", t.opcodes);
                        for x in d.iter().take(std::env::var("SST_DIFFS").ok().and_then(|s| s.parse().ok()).unwrap_or(6)) {
                            println!("    {x}");
                        }
                    }
                }
            }
        }
        if fail > 0 {
            failing_files.push((name, ok, fail));
        }
    }
    println!("\n{passed} / {total} tests pass ({exc} raise an exception in our core)");
    println!("{} files with failures:", failing_files.len());
    for (n, ok, fail) in &failing_files {
        println!("  {n:40} {ok:3} ok {fail:3} fail   {:?}", decode(u16::from_str_radix(&n.chars().take(16).map(|c| if c == '0' || c == '1' { c } else { '0' }).collect::<String>(), 2).unwrap_or(0)));
    }
    println!("fields in failures: {field_hist:?}");
}

#[allow(dead_code)]
pub fn probe(file: &str) {
    let tests = parse(&std::fs::read(file).unwrap());
    for t in tests.iter().take(12) {
        let (i, f) = (&t.initial, &t.fin);
        let changed: Vec<String> = (0..2).flat_map(|b| (0..16).filter(move |&k| i.fp[b][k] != f.fp[b][k]).map(move |k| format!("FP{b}[{k}]"))).collect();
        println!("op {:04x} fpscr {:08x} (FR={} SZ={} PR={}) changed {:?}", t.opcodes[1], i.fpscr, i.fpscr >> 21 & 1, i.fpscr >> 20 & 1, i.fpscr >> 19 & 1, changed);
    }
}
