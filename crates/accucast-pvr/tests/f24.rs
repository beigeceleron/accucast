//! `shaders/f24.glsl` against isp.rs's f64 `tz` arithmetic: `tz(p + q)` and
//! `tz(a * x)` for 24-bit values, with operands chosen to hit the exponent gaps where
//! the f64 rounding matters (around 53-55 bits) and every sign and mantissa case.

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

/// isp.rs tz, literally.
fn tz(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let e = ((v.to_bits() >> 52) & 0x7FF) as i32 - 1023;
    let s = 2f64.powi(23 - e);
    (v * s).trunc() / s
}

fn val(m: u32, e: i32) -> f64 {
    if m & 0xFF_FFFF == 0 {
        return 0.0;
    }
    let v = (m & 0xFF_FFFF) as f64 * 2f64.powi(e - 23);
    if m >> 31 != 0 { -v } else { v }
}

/// A 24-bit mantissa: random, a power of two, all ones, or near those.
fn mant(r: &mut Rng) -> u32 {
    match r.next() % 6 {
        0 => 0x80_0000,
        1 => 0xFF_FFFF,
        2 => 0x80_0000 + (r.next() % 4) as u32,
        3 => 0xFF_FFFF - (r.next() % 4) as u32,
        _ => 0x80_0000 | (r.next() as u32 & 0x7F_FFFF),
    }
}

#[test]
fn f24_matches_the_models_tz_arithmetic() {
    let gpu = match Gpu::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    let k = gpu.kernel(accucast_pvr::shaders::F24TEST, 2, 4).unwrap();
    const N: usize = 1 << 20;
    let mut cases = gpu.buffer(N * 20).unwrap();
    let out = gpu.buffer(N * 8).unwrap();
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    let mut bad = Vec::new();
    for round in 0..8 {
        let mut v = Vec::with_capacity(N * 5);
        let mut want = Vec::with_capacity(N);
        for i in 0..N {
            let op = (i % 4 == 3) as u32; // three adds to each multiply
            let pe = (r.next() % 400) as i32 - 200;
            let pm = mant(&mut r) | ((r.next() & 1) as u32) << 31;
            let (qm, qe) = if op == 0 {
                let gap = match r.next() % 4 {
                    0 => (r.next() % 3) as i32,
                    1 => 50 + (r.next() % 8) as i32,
                    _ => (r.next() % 64) as i32,
                };
                let qm = if r.next().is_multiple_of(16) { 0 } else { mant(&mut r) | ((r.next() & 1) as u32) << 31 };
                (qm, if r.next() & 1 == 0 { pe - gap } else { pe + gap })
            } else {
                ((r.next() % 8400) as u32, 0) // x2: twice a coordinate up to 4200
            };
            v.extend([op, pm, pe as u32, qm, qe as u32]);
            let w = if op == 0 { tz(val(pm, pe) + val(qm, qe)) } else { tz(val(pm, pe) * (qm as f64 / 2.0)) };
            want.push(w);
        }
        let bytes: Vec<u8> = v.iter().flat_map(|w| w.to_le_bytes()).collect();
        cases.write(0, &bytes);
        gpu.run(&k, &[&cases, &out], &(N as u32).to_le_bytes(), [(N as u32).div_ceil(256), 1, 1]).unwrap();
        let res = out.bytes();
        for i in 0..N {
            let m = u32::from_le_bytes(res[i * 8..i * 8 + 4].try_into().unwrap());
            let e = i32::from_le_bytes(res[i * 8 + 4..i * 8 + 8].try_into().unwrap());
            let g = val(m, e);
            if g.to_bits() != want[i].to_bits() && !(g == 0.0 && want[i] == 0.0) && bad.len() < 20 {
                bad.push(format!("round {round} case {:?}: gpu {g:e} model {:e}", &v[5 * i..5 * i + 5], want[i]));
            }
        }
    }
    assert!(bad.is_empty(), "{} mismatches:\n{}", bad.len(), bad.join("\n"));
}
