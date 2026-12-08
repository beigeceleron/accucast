//! Which defined instruction does each undefined opcode behave as on the console?
//!
//! `alias_match <sw_alias.bin>` reads the console's sw_alias records (hil/exc/exc.S: four
//! runs per opcode from four register states) and, for every defined opcode, runs it once
//! on accucast-core from the same four states. An alias whose four results all equal some
//! defined opcode's is printed with the opcodes it matches; one that matches none is
//! printed with what it changed. `--summary` prints only the per-family rules.

use accucast_core::sh4::{Bus, Cpu, Op, decode, defined};
use std::collections::HashMap;

const SLOT: u32 = 0xACE2_4000;
const SCRLO: u32 = 0xACE3_0000;
const SCRN: u32 = 0x400;
const GBR: u32 = 0xACE3_0820;
const LAND: u32 = 0xACE2_4100;
const BASE_SR: u32 = 0x4000_00E0;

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

/// The machine state a record compares: R0-15, SR, MACH, MACL, GBR, PR, FPUL, FPSCR,
/// the first changed scratch word (count, index, value), FR0-15, XF0-15.
type State = Vec<u32>;

/// The four starting states, read from exc.bin's alias_regs and alias_init.
struct Start {
    regs: [[u32; 16]; 4],
    init: [u32; 35],
}

fn load_start() -> Start {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/exc");
    let bin = std::fs::read(dir.join("exc.bin")).expect("hil/exc/exc.bin");
    let sym = std::fs::read_to_string(dir.join("exc.sym")).expect("hil/exc/exc.sym");
    let addr = |name: &str| {
        let l = sym.lines().find(|l| l.split_whitespace().nth(2) == Some(name)).expect(name);
        u32::from_str_radix(l.split_whitespace().next().unwrap(), 16).unwrap() - 0xACE0_0000
    };
    let word = |off: u32| u32::from_le_bytes(bin[off as usize..off as usize + 4].try_into().unwrap());
    let (r, i) = (addr("alias_regs"), addr("alias_init"));
    let mut s = Start { regs: [[0; 16]; 4], init: [0; 35] };
    for p in 0..4 {
        for n in 0..16 {
            s.regs[p][n] = word(r + 64 * p as u32 + 4 * n as u32);
        }
    }
    for k in 0..35 {
        s.init[k] = word(i + 4 * k as u32);
    }
    s
}

/// Run `op` once on accucast-core from pass `p`'s state. `None` if it did not simply fall
/// through to the next instruction (a branch, an exception, an illegal opcode).
fn run(ram: &mut Ram, st: &Start, op: u16, p: usize) -> Option<State> {
    for k in 0..SCRN {
        ram.write32(SCRLO + 4 * k, pattern(k));
    }
    ram.write16(SLOT, op);
    ram.write16(SLOT + 2, 0xC37E);
    let mut c = Cpu::new();
    c.set_sr(BASE_SR | (p as u32 & 1));
    c.r = st.regs[p];
    c.mach = st.init[0];
    c.macl = st.init[1];
    c.fpul = st.init[2];
    c.fpscr = 0;
    for n in 0..16 {
        c.fp[0][n] = st.init[3 + n];
        c.fp[1][n] = st.init[19 + n];
    }
    c.gbr = GBR;
    c.pr = LAND;
    c.spc = SLOT;
    c.ssr = BASE_SR | (p as u32 & 1);
    c.pc = SLOT;
    c.step(ram);
    if c.expevt != 0 || c.pc != SLOT + 2 {
        return None;
    }
    let mut s: State = c.r.to_vec();
    s.extend([c.sr, c.mach, c.macl, c.gbr, c.pr, c.fpul, c.fpscr]);
    let (mut cnt, mut idx, mut val) = (0, u32::MAX, 0);
    for k in 0..SCRN {
        let v = ram.read32(SCRLO + 4 * k);
        if v != pattern(k) {
            if cnt == 0 {
                idx = k;
                val = v;
            }
            cnt += 1;
        }
    }
    s.extend([cnt, idx, val]);
    // The record stores the banks as they read with FPSCR.FR = 0: bank 0, then bank 1.
    s.extend(c.fp[0]);
    s.extend(c.fp[1]);
    Some(s)
}

/// The same state from a console record, or `None` if it did not fall through.
fn from_record(w: &[u32]) -> Option<State> {
    if w[1] != 1 || w[2] != 0x160 || w[5] != SLOT + 4 {
        return None;
    }
    let mut s: State = w[7..23].to_vec();
    s.push(w[6]);
    s.extend(&w[23..29]);
    s.extend(&w[29..32]);
    s.extend(&w[32..64]);
    Some(s)
}

const NAMES: [&str; 26] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
    "r15", "sr", "mach", "macl", "gbr", "pr", "fpul", "fpscr", "scr_n", "scr_i", "scr_v",
];

fn diff(a: &State, b: &State) -> String {
    let mut v = Vec::new();
    for i in 0..a.len() {
        if a[i] != b[i] {
            let name = if i < 26 { NAMES[i].to_string() } else if i < 42 { format!("fr{}", i - 26) } else { format!("xf{}", i - 42) };
            v.push(format!("{name}={:08x}", b[i]));
        }
    }
    if v.is_empty() { "-".into() } else { v.join(" ") }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.iter().skip(1).find(|a| !a.starts_with("--")).expect("alias_match <sw_alias.bin>");
    let summary = args.iter().any(|a| a == "--summary");
    let hw = std::fs::read(path).expect("read the records");
    let st = load_start();
    let mut ram = Ram(vec![0; 1 << 24]);

    // Every defined opcode's four results, by result.
    let mut by_result: HashMap<Vec<State>, Vec<u16>> = HashMap::new();
    let mut nop: Vec<State> = Vec::new();
    for op in 0..=0xFFFFu16 {
        if matches!(defined(op), Op::Illegal) {
            continue;
        }
        let r: Option<Vec<State>> = (0..4).map(|p| run(&mut ram, &st, op, p)).collect();
        if let Some(r) = r {
            if op == 0x0009 {
                nop = r.clone();
            }
            by_result.entry(r).or_default().push(op);
        }
    }

    let words = |k: usize| -> Vec<u32> {
        (0..64).map(|i| u32::from_le_bytes(hw[k * 256 + 4 * i..k * 256 + 4 * i + 4].try_into().unwrap())).collect()
    };
    let n = hw.len() / 1024;
    let mut fam: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<u16>>> = Default::default();
    for k in 0..n {
        let recs: Vec<Vec<u32>> = (0..4).map(|p| words(4 * k + p)).collect();
        let op = recs[0][0] as u16;
        let states: Option<Vec<State>> = recs.iter().map(|w| from_record(w)).collect();
        let verdict = match &states {
            None => {
                let w = recs.iter().find(|w| from_record(w).is_none()).unwrap();
                format!("did not fall through: n={} expevt={:03x} spc={:08x} tea={:08x}", w[1], w[2], w[5], w[4])
            }
            Some(s) if *s == nop => "NOP".into(),
            Some(s) => match by_result.get(s) {
                Some(ops) => {
                    let list: Vec<String> = ops.iter().take(4).map(|o| format!("{o:04x} {:?}", decode(*o))).collect();
                    format!("= {}{}", list.join(", "), if ops.len() > 4 { format!(" (+{})", ops.len() - 4) } else { String::new() })
                }
                None => {
                    let d: Vec<String> = (0..4).map(|p| format!("p{p}: {}", diff(&nop[p], &s[p]))).collect();
                    format!("no match; {}", d.join(" | "))
                }
            },
        };
        if !summary {
            println!("{op:04x} {verdict}");
        }
        // Family: the opcode with the n field (and for most formats m) blanked.
        let f = format!("{:X}n{:X}{:X}", op >> 12, (op >> 4) & 15, op & 15);
        let short = if verdict.starts_with("= ") {
            // say which defined opcode, relative to this one's n and m
            let first = verdict[2..6].to_string();
            let m = u16::from_str_radix(&first, 16).unwrap();
            if m & 0xF0FF == op & 0xF0FF { format!("= {:X}n{:02X}", m >> 12, m & 0xFF) } else { format!("= {first}") }
        } else if verdict.starts_with("no match") {
            "no match".into()
        } else {
            verdict.clone()
        };
        fam.entry(f).or_default().entry(short).or_default().push(op);
    }
    if summary {
        for (f, v) in &fam {
            let parts: Vec<String> = v.iter().map(|(s, ops)| format!("{s} x{}", ops.len())).collect();
            println!("{f}: {}", parts.join("; "));
        }
    }
}
