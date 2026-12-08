//! Runs `hil/exc/exc.bin` (the exception and interrupt scenarios, see hil/exc/exc.S) on the
//! core and prints the same `EX ...` lines hil/tests/exc_suite writes on the console, so a
//! diff shows every place the core disagrees with the hardware.
//!
//! `exc_suite_model` prints; hil/tests/exc_suite/main.c is the console side.

use accucast_core::sh4::{Bus, Cpu, sr};
use std::fmt::Write;

const BASE: u32 = 0xACE0_0000;
const STATE: u32 = 0xACE1_0000;
const STACK: u32 = 0xACE2_0000;

/// 16 MB of RAM seen through P0-P3 (the low 24 bits), plus the few peripheral registers
/// the scenarios touch.
struct Mach {
    ram: Vec<u8>,
    expevt: u32,
    tra: u32,
    tea: u32,
    intevt: u32,
    /// A write to one of the exception registers this step: (address, value).
    wrote: Option<(u32, u32)>,
    /// TMU1: started (TSTR bit 1) with UNIE; fires a fixed number of loop iterations later.
    tmu1_fire_at: Option<u64>,
    tmu1_pending: bool,
    iter: u64,
    /// Writes to the P4 area the scenarios make (SQ stores etc.), ignored.
    p4: std::collections::HashMap<u32, u32>,
}

impl Mach {
    fn new() -> Self {
        Mach { ram: vec![0; 1 << 24], expevt: 0, tra: 0, tea: 0, intevt: 0, wrote: None, tmu1_fire_at: None, tmu1_pending: false, iter: 0, p4: Default::default() }
    }
    fn idx(a: u32) -> usize {
        (a & 0x00FF_FFFF) as usize
    }
}

impl Bus for Mach {
    fn read8(&mut self, a: u32) -> u8 {
        self.ram[Self::idx(a)]
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes([self.read8(a), self.read8(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        match a {
            0xFF00_0024 => self.expevt,
            0xFF00_0020 => self.tra,
            0xFF00_000C => self.tea,
            0xFF00_0028 => self.intevt,
            _ if a >= 0xE000_0000 => *self.p4.get(&a).unwrap_or(&0),
            _ => u32::from(self.read16(a)) | u32::from(self.read16(a + 2)) << 16,
        }
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.ram[Self::idx(a)] = v;
        if a == 0xFFD8_0004 {
            // TSTR: TMU1 starting arms the underflow; stopping it disarms
            if v & 2 != 0 {
                if self.tmu1_fire_at.is_none() {
                    self.tmu1_fire_at = Some(self.iter + 3000);
                }
            } else {
                self.tmu1_fire_at = None;
            }
        }
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.write8(a, v as u8);
        self.write8(a + 1, (v >> 8) as u8);
        if a == 0xFFD8_001C {
            // TCR1: writing clears UNF; without UNIE the underflow raises nothing
            self.tmu1_pending = false;
        }
    }
    fn write32(&mut self, a: u32, v: u32) {
        if matches!(a, 0xFF00_000C | 0xFF00_0020 | 0xFF00_0024 | 0xFF00_0028) {
            self.wrote = Some((a, v));
        } else if a >= 0xE000_0000 {
            self.p4.insert(a, v);
        } else {
            self.write16(a, v as u16);
            self.write16(a + 2, (v >> 16) as u16);
        }
    }
}

fn rd(m: &mut Mach, a: u32) -> u32 {
    m.read32(a)
}

fn scenarios() -> Vec<(String, u32)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/exc");
    std::fs::read_to_string(dir.join("exc.list"))
        .expect("hil/exc/exc.list (run hil/exc/build.sh)")
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let name = it.next()?.to_string();
            let addr = u32::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
            Some((name, addr))
        })
        .collect()
}

fn run(bin: &[u8], entry: u32, max_steps: u64) -> (Mach, Cpu, bool) {
    run_with(bin, entry, max_steps, &[])
}

/// `run` with extra state words set first: (offset from STATE, value).
fn run_with(bin: &[u8], entry: u32, max_steps: u64, init: &[(u32, u32)]) -> (Mach, Cpu, bool) {
    let mut m = Mach::new();
    for (i, b) in bin.iter().enumerate() {
        m.ram[Mach::idx(BASE) + i] = *b;
    }
    for (i, v) in [0x3F80_0000u32, 0x4040_0000, 0, 0x0040_0000].iter().enumerate() {
        m.write32(STATE + 48 + 4 * i as u32, *v);
    }
    for &(off, v) in init {
        m.write32(STATE + off, v);
    }
    let mut c = Cpu::new();
    // What KallistiOS leaves: privileged, bank 0, interrupts masked, FPU on.
    c.set_sr(sr::MD | (0xF << sr::IMASK_SHIFT));
    c.pc = BASE + 0x800;
    c.r[4] = entry;
    c.r[5] = STATE;
    c.r[15] = STACK;
    c.pr = 0xACE3_F000; // the return address: where the loop stops
    let stop = c.pr;
    let mut steps = 0u64;
    while c.pc != stop && steps < max_steps && c.manual_resets == 0 {
        m.iter += 1;
        if m.tmu1_fire_at.is_some_and(|t| m.iter >= t) {
            m.tmu1_fire_at = None;
            m.tmu1_pending = true;
        }
        let mut intc = accucast_core::sh4::intc::Intc::new();
        intc.ipr[0] = m.read16(0xFFD0_0004);
        if m.tmu1_pending && m.read16(0xFFD8_001C) & 0x20 != 0 {
            intc.raise(0x420);
        }
        if c.poll_interrupt(&intc, None) {
            m.tmu1_pending = false;
            m.intevt = c.intevt;
        }
        c.step(&mut m);
        match m.wrote.take() {
            Some((0xFF00_000C, v)) => c.tea = v,
            Some((0xFF00_0020, v)) => c.tra = v,
            Some((0xFF00_0024, v)) => c.expevt = v,
            Some((_, v)) => c.intevt = v,
            None => {}
        }
        m.expevt = c.expevt;
        m.tra = c.tra;
        m.tea = c.tea;
        m.intevt = c.intevt;
        steps += 1;
    }
    let ok = c.pc == stop;
    (m, c, ok)
}

fn bin() -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/exc");
    std::fs::read(dir.join("exc.bin")).expect("hil/exc/exc.bin (run hil/exc/build.sh)")
}

/// The text of every scenario's lines (the sweeps, `sw_*`, are separate).
pub fn render() -> String {
    let bin = bin();
    let mut text = String::new();
    for (name, entry) in scenarios() {
        if name.starts_with("sw_") {
            continue;
        }
        let (mut m, c, ok) = run(&bin, entry, 200_000);
        let w = |m: &mut Mach, i: u32| rd(m, STATE + 4 * i);
        let n = w(&mut m, 0);
        let res: Vec<String> = (4..12).map(|i| format!("{:08x}", w(&mut m, i))).collect();
        let _ = writeln!(text, "EX {name} n={n} res={}", res.join(","));
        for r in 0..n.min(8) {
            let rec = |m: &mut Mach, k: u32| w(m, 16 + 16 * r + k);
            let _ = writeln!(
                text,
                "EX {name} rec{r} tag={} expevt={:08x} tra={:08x} tea={:08x} spc={:08x} ssr={:08x} sgr={:08x} sr={:08x} intevt={:08x} r15={:08x}",
                rec(&mut m, 0), rec(&mut m, 1), rec(&mut m, 2), rec(&mut m, 3), rec(&mut m, 4),
                rec(&mut m, 5), rec(&mut m, 6), rec(&mut m, 7), rec(&mut m, 8), rec(&mut m, 9)
            );
        }
        if c.manual_resets > 0 {
            // The console reboots into its boot ROM here: dcload is gone.
            let _ = writeln!(text, "EX {name} MANUAL RESET (exception {:03x} while SR.BL = 1)", c.reset_cause);
        } else if !ok {
            let _ = writeln!(text, "EX {name} MODEL DID NOT RETURN (pc {:08x})", c.pc);
        }
    }
    text
}

/// The opcode sweep's table: 131072 bytes, `opcode * 2 + in_delay_slot` -> EXPEVT >> 4 of the
/// first exception (0 = none, 0xFE = skipped).
pub fn opsweep() -> Vec<u8> {
    let bin = bin();
    let entry = scenarios().into_iter().find(|(n, _)| n == "sw_opsweep").expect("sw_opsweep").1;
    let (mut m, c, ok) = run(&bin, entry, 2_000_000_000);
    let idx = m.read32(STATE + 0x300);
    assert!(ok, "the sweep did not return: run {idx:#x} (opcode {:04x}), pc {:08x}, insns {}", idx >> 1, c.pc, c.insns);
    m.ram[Mach::idx(0xACE4_0000)..Mach::idx(0xACE4_0000) + 0x20000].to_vec()
}

/// sw_alias's or sw_fpu's records (256 bytes per run, see hil/exc/exc.S), run in chunks
/// as hil/tests/exc_suite/main.c does on the console.
pub fn alias(name: &str) -> Vec<u8> {
    const RECBUF: u32 = 0xACE6_0000;
    const CHUNK: u32 = 0x100;
    let bin = bin();
    let entry = scenarios().into_iter().find(|(n, _)| n == name).expect(name).1;
    let mut out = Vec::new();
    let mut from = 0;
    loop {
        let (mut m, c, ok) = run_with(&bin, entry, 2_000_000_000, &[(0x304, from), (0x308, from + CHUNK)]);
        let next = m.read32(STATE + 0x300);
        assert!(ok, "{name} did not return: run {next:#x}, pc {:08x}", c.pc);
        let a = Mach::idx(RECBUF);
        out.extend_from_slice(&m.ram[a..a + 256 * (next - from) as usize]);
        if m.read32(STATE + 0x30C) != 0 {
            return out;
        }
        from = next;
    }
}

#[allow(dead_code)]
fn main() {
    if std::env::args().any(|a| a == "--alias") {
        let t = alias("sw_alias");
        std::fs::write(std::env::args().nth(2).unwrap_or("alias_model.bin".into()), t).unwrap();
    } else if std::env::args().any(|a| a == "--fpu") {
        let t = alias("sw_fpu");
        std::fs::write(std::env::args().nth(2).unwrap_or("fpu_model.bin".into()), t).unwrap();
    } else if std::env::args().any(|a| a == "--probe") {
        // --probe <scenario> <records file>: any of the sw_alias-style probes
        let a: Vec<String> = std::env::args().collect();
        std::fs::write(&a[3], alias(&a[2])).unwrap();
    } else if std::env::args().any(|a| a == "--opsweep") {
        let t = opsweep();
        std::fs::write(std::env::args().nth(2).unwrap_or("opsweep_model.bin".into()), t).unwrap();
    } else {
        print!("{}", render());
    }
}
