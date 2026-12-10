//! Replays the console's FPU sweeps (hil/hw/fp_sweep, captured with hil/fp_sweep.sh)
//! through accucast-core. FMAC must be bit-exact, the FPSCR flags must match for every
//! operation, and FIPR/FTRV/FSRRA, which the core only approximates, must stay within the
//! error rates measured when the models were fitted.

use accucast_core::sh4::{Bus, Cpu, sr};
use std::path::Path;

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

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// (value mismatches, flag mismatches, inputs)
fn replay(name: &str, op: usize, in_words: usize, out_words: usize, code: u16) -> (usize, usize, usize) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hil/hw/fp_sweep");
    let inp = std::fs::read(dir.join(format!("{name}_in.bin"))).unwrap();
    let out = words(&std::fs::read(dir.join(format!("{name}_out.bin"))).unwrap());
    let hdr = words(&inp[..12]);
    assert_eq!(hdr[0] as usize, op);
    let ins = words(&inp[12..]);
    let n = hdr[1] as usize;
    let (mut value_bad, mut flag_bad) = (0, 0);
    for k in 0..n {
        let i = &ins[k * in_words..(k + 1) * in_words];
        let mut ram = Ram(vec![0; 0x10000]);
        ram.write16(0x1000, code);
        let mut c = Cpu::new();
        c.set_sr(sr::MD);
        c.pc = 0x1000;
        c.fpscr = hdr[2];
        match op {
            1 | 5 => c.fp[0][0] = i[0],
            6 => c.fp[0][..2].copy_from_slice(i),
            2 => c.fp[0][..8].copy_from_slice(i),
            3 => {
                c.fp[1].copy_from_slice(&i[..16]);
                c.fp[0][..4].copy_from_slice(&i[16..20]);
            }
            _ => c.fp[0][..3].copy_from_slice(i),
        }
        c.step(&mut ram);
        let mine: Vec<u32> = match op {
            1 => vec![c.fp[0][0], c.fpscr],
            5 | 6 => vec![c.fpul, c.fpscr],
            2 => vec![c.fp[0][7], c.fpscr],
            3 => vec![c.fp[0][0], c.fp[0][1], c.fp[0][2], c.fp[0][3], c.fpscr],
            _ => vec![c.fp[0][2], c.fpscr],
        };
        let theirs = &out[k * out_words..(k + 1) * out_words];
        value_bad += (mine[..out_words - 1] != theirs[..out_words - 1]) as usize;
        flag_bad += ((mine[out_words - 1] ^ theirs[out_words - 1]) & 0x3_FFFC != 0) as usize;
    }
    (value_bad, flag_bad, n)
}

#[test]
fn fmac_is_bit_exact() {
    assert_eq!(replay("fmac", 4, 3, 2, 0xF21E), (0, 0, 4000));
}

/// FSRRA from the measured tables: the first sweep (random and swept mantissas), then
/// 4,096 random mantissas at each of twelve other exponents plus zeros, denormals,
/// negatives, infinities and NaNs, with FPSCR 0, with DN and with RM = 1 (round to zero).
#[test]
fn fsrra_is_bit_exact() {
    assert_eq!(replay("fsrra", 1, 1, 2, 0xF07D), (0, 0, 4000));
    for name in ["fsrra_fpscr0", "fsrra_dn", "fsrra_rz"] {
        let (v, f, n) = replay(name, 1, 1, 2, 0xF07D);
        assert_eq!((v, f), (0, 0), "{name}: {v} values and {f} flags of {n} differ");
    }
}

#[test]
fn fipr_ftrv_stay_close() {
    // With the multipliers' rounding constant (fpu.rs `dot_product`): FIPR 0.6% of the
    // random vectors differ by an ulp (2.8% before), FTRV (four sums each) 2.3% (12%), the
    // structured vectors (one to four products, close exponents) 1.3%; the flags are exact.
    let (v, f, n) = replay("fipr", 2, 8, 2, 0xF4ED);
    eprintln!("fipr {v}/{n} differ");
    assert_eq!(f, 0);
    assert!(v * 100 <= n, "fipr {v}/{n}");
    let (v, f, n) = replay("ftrv", 3, 20, 5, 0xF1FD);
    eprintln!("ftrv {v}/{n} differ");
    assert_eq!(f, 0);
    assert!(v * 100 <= n * 3, "ftrv {v}/{n}");
    let (v, f, n) = replay("fipr_struct", 2, 8, 2, 0xF4ED);
    eprintln!("fipr_struct {v}/{n} differ");
    assert_eq!(f, 0);
    assert!(v * 100 <= n * 2, "fipr_struct {v}/{n}");
}

/// FTRC FRm/DRm, FPUL against the console: the manual's special cases (NaN, infinities,
/// out of range, denormals: SH-4 Core Architecture, FTRC) and random values, single and
/// double precision, with and without DN.
#[test]
fn ftrc_is_bit_exact() {
    for name in ["ftrc_s", "ftrc_s_dn"] {
        let (v, f, n) = replay(name, 5, 1, 2, 0xF03D);
        assert_eq!((v, f), (0, 0), "{name}: {v} values and {f} flags of {n} differ");
    }
    for name in ["ftrc_d", "ftrc_d_dn"] {
        let (v, f, n) = replay(name, 6, 2, 2, 0xF03D);
        assert_eq!((v, f), (0, 0), "{name}: {v} values and {f} flags of {n} differ");
    }
}
