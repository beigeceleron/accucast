//! Replays hil/out/fp_sweep/sweep_in.bin (see hil/tests/fp_sweep/main.c) through accucast-core and
//! compares every output word and the FPSCR with the console's sweep_out.bin.
//!
//! `fpsweep [--dir DIR] [--show K]`

use accucast_core::sh4::{Bus, Cpu, sr};

struct Ram(Vec<u8>);
impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 {
        self.0[(a & 0xFFFF) as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes([self.read8(a), self.read8(a + 1)])
    }
    fn read32(&mut self, a: u32) -> u32 {
        u32::from(self.read16(a)) | u32::from(self.read16(a + 2)) << 16
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.0[(a & 0xFFFF) as usize] = v;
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

const IN_WORDS: [usize; 5] = [1, 1, 8, 20, 3];
const OUT_WORDS: [usize; 5] = [3, 2, 2, 5, 2];
const NAMES: [&str; 5] = ["fsca", "fsrra", "fipr", "ftrv", "fmac"];
const CODE: [u16; 5] = [0xF0FD, 0xF07D, 0xF4ED, 0xF1FD, 0xF21E];

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let dir = opt("--dir").unwrap_or_else(|| "hil/out/fp_sweep".into());
    let show: usize = opt("--show").and_then(|s| s.parse().ok()).unwrap_or(8);
    let inp = std::fs::read(format!("{dir}/sweep_in.bin")).expect("sweep_in.bin");
    let out = std::fs::read(format!("{dir}/sweep_out.bin")).expect("sweep_out.bin");
    let hdr = words(&inp[..12]);
    let (op, count, fpscr) = (hdr[0] as usize, hdr[1] as usize, hdr[2]);
    let (iw, ow) = (IN_WORDS[op], OUT_WORDS[op]);
    let (ins, outs) = (words(&inp[12..]), words(&out));
    let n = count.min(outs.len() / ow);
    let (mut bad, mut bad_flags, mut shown) = (0, 0, 0);
    let mut dev = std::collections::BTreeMap::<i64, u32>::new();
    for k in 0..n {
        let inp = &ins[k * iw..(k + 1) * iw];
        let mut ram = Ram(vec![0; 0x10000]);
        ram.write16(0x1000, CODE[op]);
        let mut c = Cpu::new();
        c.set_sr(sr::MD);
        c.pc = 0x1000;
        c.fpscr = fpscr;
        match op {
            0 => c.fpul = inp[0],
            1 => c.fp[0][0] = inp[0],
            2 => c.fp[0][..8].copy_from_slice(inp),
            3 => {
                c.fp[1].copy_from_slice(&inp[..16]);
                c.fp[0][..4].copy_from_slice(&inp[16..20]);
            }
            _ => c.fp[0][..3].copy_from_slice(inp),
        }
        c.step(&mut ram);
        let mine: Vec<u32> = match op {
            0 => vec![c.fp[0][0], c.fp[0][1], c.fpscr],
            1 => vec![c.fp[0][0], c.fpscr],
            2 => vec![c.fp[0][7], c.fpscr],
            3 => vec![c.fp[0][0], c.fp[0][1], c.fp[0][2], c.fp[0][3], c.fpscr],
            _ => vec![c.fp[0][2], c.fpscr],
        };
        let theirs = &outs[k * ow..(k + 1) * ow];
        let value_bad = mine[..ow - 1] != theirs[..ow - 1];
        let flag_bad = (mine[ow - 1] ^ theirs[ow - 1]) & 0x3_FFFC != 0;
        bad += value_bad as u32;
        bad_flags += flag_bad as u32;
        if value_bad {
            for j in 0..ow - 1 {
                let sign = if mine[j] >> 31 != 0 { -1 } else { 1 };
                // Signed difference in the direction of the result's magnitude.
                *dev.entry(sign * (theirs[j] as i64 - mine[j] as i64)).or_default() += 1;
            }
        }
        if (value_bad || flag_bad) && shown < show {
            shown += 1;
            println!("{} in {:08x?}\n   hw   {:08x?}\n   ours {:08x?}", NAMES[op], inp, theirs, mine);
        }
    }
    println!("{}: {n} inputs, {bad} value mismatches, {bad_flags} flag mismatches", NAMES[op]);
    let top: Vec<_> = dev.iter().filter(|(d, _)| d.abs() < 5).collect();
    println!("hw - ours in units of the last place, positive = hw has the larger magnitude: {top:?}");
}
