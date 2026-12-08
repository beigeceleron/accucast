//! `shaders/tsp_fx.glsl` against tsp.rs: floor_bits / trunc_bits(ev_hw(plane, x, y,
//! x0), 16) for planes like hw_plane's (16-bit coefficients, c's exponent setting the
//! scale), every one fx.rs accepts.

use accucast_pvr::isp::Plane;
use accucast_pvr::tsp::{ev_hw, floor_bits, trunc_bits};
use accucast_pvr::fx::FxPlane;
use accucast_pvr::gpu::Gpu;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % (hi - lo + 1) as u64) as i32
    }
}

/// A 16-significant-bit value around 2^e, or a signed zero now and then.
fn v16(r: &mut Rng, e: i32) -> f64 {
    match r.next() % 12 {
        0 => 0.0,
        1 => -0.0,
        _ => {
            let m = (0x8000 | (r.next() & 0x7FFF)) as f64 * if r.next() & 1 == 0 { 1.0 } else { -1.0 };
            m * 2f64.powi(e - 15)
        }
    }
}

#[test]
fn tsp_planes_match_ev_hw() {
    let gpu = match Gpu::new() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no Vulkan device, skipped: {e}");
            return;
        }
    };
    let k = gpu.kernel(accucast_pvr::shaders::TSPTEST, 2, 4).unwrap();
    const N: usize = 1 << 18;
    let mut cases = gpu.buffer(N * 72).unwrap();
    let out = gpu.buffer(N * 16).unwrap();
    let mut r = Rng(0x1234_5678_9ABC_DEF1);
    let (mut bad, mut checked, mut refused, mut c0) = (Vec::new(), 0usize, 0usize, 0usize);
    for _ in 0..16 {
        let mut bytes = Vec::with_capacity(N * 72);
        let mut want = Vec::with_capacity(N);
        while want.len() < N {
            let ec = r.range(-40, 12);
            let c = if r.next().is_multiple_of(5) { if r.next() & 1 == 0 { 0.0 } else { -0.0 } } else { v16(&mut r, ec) };
            let (ea, eb) = (ec + r.range(-30, 6), ec + r.range(-45, 6));
            let p = Plane { a: v16(&mut r, ea), b: v16(&mut r, eb), c };
            // The fixed-point forms only (the software-double fallback is d64.glsl's, tested by d64.rs).
            let Some(fx) = FxPlane::new(&p) else {
                refused += 1;
                continue;
            };
            if fx.flags & accucast_pvr::fx::FX_C0 != 0 {
                c0 += 1;
            }
            // A sample: tile column/row, span start within the row, pixel centres on or off.
            let h = (r.next() & 1) as u32;
            let (tx, ty) = (r.range(0, 63) as u32, r.range(0, 63) as u32);
            let start = r.range(0, 31) as u32;
            let col = r.range(start as i32, 31) as u32;
            let row = r.range(0, 31) as u32;
            let x2_0 = 2 * (tx * 32 + start) + h;
            let y2 = 2 * (ty * 32 + row) + h;
            let d = col - start;
            let (x0, y) = (x2_0 as f64 / 2.0, y2 as f64 / 2.0);
            let ev = ev_hw(&p, x0 + d as f64, y, x0);
            want.push((floor_bits(ev, 16), trunc_bits(ev, 16), p, x2_0, y2, d));
            fx.put(&mut bytes);
            for v in [x2_0, y2, d, 0] {
                bytes.extend(v.to_le_bytes());
            }
        }
        cases.write(0, &bytes);
        gpu.run(&k, &[&cases, &out], &(N as u32).to_le_bytes(), [(N as u32).div_ceil(256), 1, 1]).unwrap();
        let res = out.bytes();
        let val = |m: i32, e: i32| m as f64 * 2f64.powi(e - 15);
        for (i, (wf, wt, p, x2, y2, d)) in want.iter().enumerate() {
            let w: Vec<i32> = (0..4).map(|j| i32::from_le_bytes(res[i * 16 + j * 4..i * 16 + j * 4 + 4].try_into().unwrap())).collect();
            let (gf, gt) = (val(w[0], w[1]), val(w[2], w[3]));
            checked += 1;
            if (gf != *wf || gt != *wt) && bad.len() < 20 {
                bad.push(format!("{p:?} X2 {x2} Y2 {y2} d {d}: gpu floor {gf:e} trunc {gt:e}, model {wf:e} {wt:e}"));
            }
        }
    }
    eprintln!("{checked} samples checked ({c0} of the c = 0 form), {refused} planes left to software doubles");
    assert!(bad.is_empty(), "{} mismatches:\n{}", bad.len(), bad.join("\n"));
}
