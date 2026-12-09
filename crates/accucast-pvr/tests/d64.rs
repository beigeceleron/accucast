//! `shaders/d64.glsl` against the host's f64, operation by operation.

use accucast_pvr::gpu::Gpu;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Operands of many kinds: special values, random bits, f32-valued numbers like the
/// renderer's, and numbers near each other (cancellation) or near powers of two.
fn operand(r: &mut Rng, other: u64) -> u64 {
    const SPECIAL: [u64; 14] = [
        0, 1 << 63, 0x3FF0_0000_0000_0000, 0xBFF0_0000_0000_0000, 0x7FF0_0000_0000_0000, 0xFFF0_0000_0000_0000,
        0x7FF8_0000_0000_0000, 0x7FF4_0000_0000_0001, 1, 0x000F_FFFF_FFFF_FFFF, 0x0010_0000_0000_0000,
        0x7FEF_FFFF_FFFF_FFFF, 0x3FE0_0000_0000_0000, 0x4330_0000_0000_0000,
    ];
    match r.next() % 10 {
        0 => SPECIAL[(r.next() % SPECIAL.len() as u64) as usize],
        1 | 2 => r.next(),
        3 | 4 => (f32::from_bits(r.next() as u32) as f64).to_bits(),
        5 => {
            // f32-valued in a renderer-like range
            let v = ((r.next() % 2_000_000) as f64 - 1_000_000.0) / (1u64 << (r.next() % 24)) as f64;
            (v as f32 as f64).to_bits()
        }
        6 => other ^ (r.next() & 0xFF),
        7 => other.wrapping_add(r.next() % 5).wrapping_sub(2),
        8 => (r.next() & 0x800F_FFFF_FFFF_FFFF) | ((r.next() % 2047) << 52),
        _ => {
            let e = (r.next() % 120) as i32 - 60;
            (2f64.powi(e) * (1.0 + (r.next() % 8) as f64 * f64::EPSILON)).to_bits() ^ ((r.next() & 1) << 63)
        }
    }
}

fn host(op: u64, a: u64, b: u64) -> u64 {
    let (x, y) = (f64::from_bits(a), f64::from_bits(b));
    match op {
        0 => (x + y).to_bits(),
        1 => (x - y).to_bits(),
        2 => (x * y).to_bits(),
        3 => (x / y).to_bits(),
        // A NaN as it came: libm's trunc and floor pass a signalling NaN through, as the
        // shader does, but SSE4.1's roundsd (x86-64-v3 builds) quiets it.
        4 | 5 if x.is_nan() => a,
        4 => x.trunc().to_bits(),
        5 => x.floor().to_bits(),
        6 => (x as f32).to_bits() as u64,
        7 => (f32::from_bits(a as u32) as f64).to_bits(),
        8 => (x as i64) as u64,
        9 => (a as i64 as f64).to_bits(),
        10 => (x < y) as u64 | ((x <= y) as u64) << 1 | ((x == y) as u64) << 2 | ((x > y) as u64) << 3 | ((x >= y) as u64) << 4,
        11 => x.min(y).to_bits(),
        12 => x.max(y).to_bits(),
        13 => 2f64.powi(a as i64 as i32).to_bits(),
        14 => (x as u32) as u64,
        15 | 16 => {
            // tsp.rs's trunc_bits / floor_bits, literally.
            if x == 0.0 || !x.is_finite() {
                return a;
            }
            let e = ((x.to_bits() >> 52) & 0x7FF) as i32 - 1023;
            let s = 2f64.powi(b as i32 - 1 - e);
            (if op == 15 { (x * s).trunc() } else { (x * s).floor() } / s).to_bits()
        }
        17 => (x / 2f64.powi(b as i64 as i32)).to_bits(),
        18 => (x * 2f64.powi(b as i64 as i32)).to_bits(),
        _ => unreachable!(),
    }
}

#[test]
fn d64_matches_host_f64() {
    let gpu = match Gpu::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    eprintln!("on {}", gpu.name);
    let k = gpu.kernel(accucast_pvr::shaders::D64TEST, 2, 4).unwrap();
    const N: usize = 1 << 20;
    let mut cases = gpu.buffer(N * 24).unwrap();
    let out = gpu.buffer(N * 8).unwrap();
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let mut bad = Vec::new();
    let rounds = std::env::var("D64_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
    for _ in 0..rounds {
        let mut v = Vec::with_capacity(N * 3);
        for i in 0..N {
            let op = (i % 19) as u64;
            let a = operand(&mut r, 0);
            let b = operand(&mut r, a);
            let (a, b) = match op {
                7 => (r.next() & 0xFFFF_FFFF, 0),
                9 => (if r.next() & 1 == 0 { r.next() } else { (r.next() % 100_000) as i64 as u64 - 50_000 }, 0),
                13 => (((r.next() % 2400) as i64 - 1200) as u64, 0),
                15 | 16 => (a, [16u64, 20, 24][(r.next() % 3) as usize]),
                17 | 18 => (a, ((r.next() % 2400) as i64 - 1200) as u64),
                _ => (a, b),
            };
            v.extend([op, a, b]);
        }
        let bytes: Vec<u8> = v.iter().flat_map(|w| w.to_le_bytes()).collect();
        cases.write(0, &bytes);
        gpu.run(&k, &[&cases, &out], &(N as u32).to_le_bytes(), [(N as u32).div_ceil(256), 1, 1]).unwrap();
        let res = out.bytes();
        for i in 0..N {
            let (op, a, b) = (v[3 * i], v[3 * i + 1], v[3 * i + 2]);
            let g = u64::from_le_bytes(res[i * 8..i * 8 + 8].try_into().unwrap());
            let h = host(op, a, b);
            // NaN payloads: both must be NaN with the same bits (x86 rules), except that
            // x86 min/max return the second operand for NaN; Rust's min/max are IEEE.
            if g != h && bad.len() < 30 {
                bad.push(format!("op {op} a {a:016x} b {b:016x}: gpu {g:016x} host {h:016x}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} mismatches, first:\n{}", bad.len(), bad.join("\n"));
}
