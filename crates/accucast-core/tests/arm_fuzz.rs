//! The ARM7DI core against the console: `hil/tests/arm_fuzz` ran 6000 random instructions
//! on the AICA's ARM, each from a random state (`hil/hw/arm_fuzz.txt`). This replays them
//! on `accucast_core::aica::arm7` alone: the same generator, the same harness in the same
//! RAM, one core kept from test to test and reset between them as the console's was, and
//! the same output lines.

use accucast_core::aica::arm7::{Arm7, ArmBus};
use std::path::Path;

struct Ram(Vec<u8>);

impl ArmBus for Ram {
    fn read32(&mut self, a: u32) -> u32 {
        let o = (a & 0x1F_FFFC) as usize;
        u32::from_le_bytes(self.0[o..o + 4].try_into().unwrap())
    }
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0x1F_FFFF) as usize]
    }
    fn write32(&mut self, a: u32, v: u32) {
        let o = (a & 0x1F_FFFC) as usize;
        self.0[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0x1F_FFFF) as usize] = v;
    }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

const SCRATCH: u32 = 0x3E00;
const SCRATCH_WORDS: u32 = 272;
fn pattern(i: u32) -> u32 {
    0x9E37_79B9u32.wrapping_mul(i + 1) ^ (i << 24)
}

/// `gen()` of hil/tests/arm_fuzz/main.c. `r` has a 16th slot for the probe's writes to
/// r[15] (one past its array; harmless there).
fn generate(rnd: &mut Rng, r: &mut [u32; 16]) -> (u32, u32) {
    let mut c = rnd.next() % 16;
    if rnd.next() % 4 != 0 {
        c = 14;
    }
    let cc = c << 28;
    let x = rnd.next();
    let cls = rnd.next() % 20;
    let (rn, rd, rm) = (x >> 16 & 15, x >> 12 & 15, x & 15);
    let sp = |rnd: &mut Rng| 0x4000 + (rnd.next() & 0x3C);
    let insn = match cls {
        0..=9 => {
            let mut i = cc | (x & 0x03FF_FFFF);
            if i & (1 << 25) == 0 && i & 0x90 == 0x90 {
                i &= !0x80;
            }
            if i >> 12 & 15 == 15 {
                i &= !(1 << 12);
            }
            if i >> 23 & 3 == 2 && i & (1 << 20) == 0 {
                i |= 1 << 20;
            }
            i
        }
        10 => {
            let mut i = cc | (x & 0x003F_FF0F) | 0x90;
            if i >> 16 & 15 == 15 {
                i &= !(1 << 16);
            }
            i
        }
        11 => cc | 0x0080_0090 | (x & 0x007F_FF0F),
        12 => {
            let mut i = cc | 0x0100_0090 | (x & 0x0040_0000) | (x & 0x0000_F00F);
            i = (i & !0x000F_0000) | (if rn == 15 { 1 } else { rn }) << 16;
            if i >> 12 & 15 == 15 {
                i &= !(1 << 12);
            }
            r[(i >> 16 & 15) as usize] = sp(rnd);
            i
        }
        13 => {
            let mut i = cc | (x & 0x01F0_F000) | 0x90 | (((x >> 5) % 3 + 1) << 5) | (x & 0x0F);
            if i & (1 << 22) != 0 {
                i = (i & !0x0F0F) | ((x >> 8) & 0x0F0F & 0x0303);
            }
            i = (i & !0x000F_0000) | (if rn == 15 { 2 } else { rn }) << 16;
            if i >> 12 & 15 == 15 {
                i &= !(1 << 12);
            }
            if i & (1 << 22) == 0 {
                r[(i & 15) as usize] = rnd.next() & 0x1E;
            }
            r[(i >> 16 & 15) as usize] = sp(rnd);
            i
        }
        14 | 15 => {
            let mut i = cc | 0x0400_0000 | (x & 0x01F0_F000);
            if x & (1 << 25) != 0 {
                let amt = rnd.next() % 2 + 1;
                let typ = rnd.next() & 0x60;
                i |= (1 << 25) | (amt << 7) | typ | rm;
            } else {
                i |= rnd.next() & 0x7F;
            }
            i = (i & !0x000F_0000) | (if rn == 15 { 3 } else { rn }) << 16;
            if i >> 12 & 15 == 15 && i & (1 << 20) != 0 {
                i &= !(1 << 12);
            }
            if i & (1 << 25) != 0 {
                r[(i & 15) as usize] = rnd.next() & 0x3F;
            }
            r[(i >> 16 & 15) as usize] = sp(rnd);
            i
        }
        16 => {
            let mut i = cc | 0x0800_0000 | (x & 0x01F0_0000) | (rnd.next() & 0xFFFF);
            i = (i & !0x000F_0000) | (if rn == 15 { 4 } else { rn }) << 16;
            if i & (1 << 20) != 0 {
                i &= !0x8000;
            }
            if i & 0xFFFF == 0 {
                i |= 1 << (rnd.next() % 15);
            }
            r[(i >> 16 & 15) as usize] = sp(rnd);
            i
        }
        17 => match rnd.next() % 4 {
            0 => cc | 0x010F_0000 | (x & 0x0040_0000) | (if rd == 15 { 0 } else { rd }) << 12,
            1 => cc | 0x0120_F000 | (x & 0x0040_0000) | (x & 0x000F_0000) | rm,
            2 => cc | 0x0320_F000 | (x & 0x0040_0000) | (x & 0x000F_0000) | (rnd.next() & 0xFFF),
            _ => cc | 0x0128_F000 | rm,
        },
        18 => match rnd.next() % 3 {
            0 => cc | 0x0AFF_FFFF,
            1 => cc | 0x0BFF_FFFF,
            _ => {
                r[rm as usize] = 0x204 | (rnd.next() & 1);
                cc | 0x012F_FF10 | rm
            }
        },
        _ => match rnd.next() % 3 {
            0 => cc | 0x0F00_0000 | (x & 0xFF_FFFF),
            1 => {
                let mut i = cc | 0x0C00_0000 | (x & 0x03FF_FFFF);
                if i & 0x0E00_0000 != 0x0C00_0000 && i & 0x0F00_0000 != 0x0E00_0000 {
                    i &= !0x0200_0000;
                }
                i
            }
            _ => cc | 0x0600_0010 | (x & 0x01FF_FFEF),
        },
    };
    let cpsr = (rnd.next() & 0xF000_0000) | 0xD3;
    (insn, cpsr)
}

fn harness(m: &mut Ram) {
    let vec = [0xEA00003Eu32, 0xEA00002D, 0xEA00002E, 0xEA00002F, 0xEA000030, 0xEA000031, 0xEA000032, 0xEA000033];
    for (i, v) in vec.iter().enumerate() {
        m.write32(4 * i as u32, *v);
    }
    for k in 0..8u32 {
        m.write32(0xC0 + 8 * k, 0xE58F_E000 | (0x838 - 4 * k));
        m.write32(0xC4 + 8 * k, 0xEA00_0000 | (0x4E - 2 * k));
    }
    for (a, v) in [
        (0x100, 0xE59F06F8u32), (0x104, 0xE129F000), (0x108, 0xE59F06F4), (0x10C, 0xE8907FFF), (0x110, 0xEA00003A),
        (0x204, 0xE58F0674), (0x208, 0xE10F0000), (0x20C, 0xE58F0670), (0x210, 0xE59F05F0), (0x214, 0xE8807FFE),
        (0x218, 0xE3A01001), (0x21C, 0xE5801040), (0x220, 0xEAFFFFFE), (0x804, 0x840), (0x808, 0x888),
    ] {
        m.write32(a, v);
    }
    for i in 0..SCRATCH_WORDS {
        m.write32(SCRATCH + 4 * i, pattern(i));
    }
}

#[test]
fn arm_fuzz_matches_the_console() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/hw/arm_fuzz.txt");
    let console: Vec<String> = std::fs::read_to_string(path).unwrap().lines().filter(|l| l.starts_with("A ") && l != &"A done").map(String::from).collect();
    let mut m = Ram(vec![0; 2 << 20]);
    harness(&mut m);
    let mut arm = Arm7::new();
    // What earlier programs had left in the banks the probe does not load, as its own
    // results show them (r8-r14; the FIQ bank's are KOS's sound driver's).
    arm.banked[0][5..7].copy_from_slice(&[0xAAA3_6B82, 0xEEFC_FE57]);
    arm.banked[1] = [0x0080_2D04, 1, 0xD4, 0, 0xFFFF_FFFF, 0xDBC, 0x1EB8];
    for b in [2, 4, 5] {
        arm.banked[b][5..7].copy_from_slice(&[0xFFFF_FFFF, 0xFFFF_FFFF]);
    }
    let mut rnd = Rng(0x2468_ACE1);
    let mut wrong = Vec::new();
    for (n, want) in console.iter().enumerate() {
        let mut r = [0u32; 16];
        for x in r.iter_mut().take(15) {
            *x = rnd.next();
        }
        let (insn, cpsr) = generate(&mut rnd, &mut r);
        m.write32(0x200, insn);
        m.write32(0x800, cpsr);
        for (i, x) in r.iter().take(15).enumerate() {
            m.write32(0x840 + 4 * i as u32, *x);
        }
        for k in 0..8 {
            m.write32(0x900 + 4 * k, 0);
        }
        m.write32(0x8C8, 0);
        arm.reset();
        let mut steps = 0;
        let trace = std::env::var("ARM_FUZZ_TRACE").ok().and_then(|v| v.parse::<usize>().ok()) == Some(n);
        while m.read32(0x8C8) != 1 && steps < 1000 {
            if trace {
                eprintln!("pc {:08x} cpsr {:08x} r {:08x?} user {:08x?}", arm.r[15], arm.cpsr, &arm.r[..15], arm.banked[0]);
            }
            arm.step(&mut m);
            steps += 1;
        }
        let mut got = format!("A {n} {insn:08x} {cpsr:08x}");
        if steps >= 1000 {
            got += " hang";
        }
        got += " o";
        got += &format!(" {:08x}", m.read32(0x880));
        for i in 1..15 {
            got += &format!(" {:08x}", m.read32(0x888 + 4 * (i - 1)));
        }
        got += &format!(" {:08x} x", m.read32(0x884));
        for k in 0..8 {
            let v = m.read32(0x900 + 4 * k);
            if v != 0 {
                got += &format!(" {k}:{v:08x}");
            }
        }
        got += " m";
        for i in 0..SCRATCH_WORDS {
            let v = m.read32(SCRATCH + 4 * i);
            if v != pattern(i) {
                got += &format!(" {:04x}:{v:08x}", SCRATCH + 4 * i);
                m.write32(SCRATCH + 4 * i, pattern(i));
            }
        }
        if &got != want {
            wrong.push(format!("console {want}\n   here {got}"));
        }
    }
    if let Ok(p) = std::env::var("ARM_FUZZ_DIFF") {
        std::fs::write(p, wrong.join("\n")).unwrap();
    }
    assert!(wrong.is_empty(), "{} of {} differ; first:\n{}", wrong.len(), console.len(), wrong.iter().take(3).cloned().collect::<Vec<_>>().join("\n"));
}
