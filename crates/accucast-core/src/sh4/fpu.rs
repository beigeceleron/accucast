//! FPU execution.
//!
//! Arithmetic here uses the host's IEEE operations and is a placeholder for
//! the chip's behaviour: FPSCR rounding mode, denormal flushing (DN), the
//! cause/flag/enable exceptions, the precision of `FMAC`/`FIPR`/`FTRV`
//! intermediates, `FTRC` saturation of NaN, and the approximations behind
//! `FSRRA`/`FSCA` are all unmeasured. See `docs/sh4-core.md`.

use super::decode::FOp;
use super::{Bus, Cpu, Exc, expevt, fpscr, sr};

/// Single-precision default NaN the hardware produces for any NaN result (also for a
/// quiet NaN operand): measured on the console, not the IEEE quiet NaN 0x7FC00000.
const NAN32: u32 = 0x7FBF_FFFF;
const NAN64: u64 = 0x7FF7_FFFF_FFFF_FFFF;

fn toward_zero32(r: f32) -> f32 {
    f32::from_bits(r.to_bits() - 1)
}

fn toward_zero64(r: f64) -> f64 {
    f64::from_bits(r.to_bits() - 1)
}

/// Round-to-zero single-precision arithmetic (FPSCR.RM = 1): take the round-to-nearest
/// result and the exact error it left, and step one ulp toward zero if it overshot.
fn rz32(op: FOp, a: f32, b: f32) -> f32 {
    // The error's sign, taken in f64 where the products are exact: in f32 it underflows
    // to zero for a result in the denormal range (sw_fptiny: 1.5 x 2^-150 truncates to 0).
    let (r, err) = match op {
        FOp::Fadd | FOp::Fsub => {
            // Two-sum in f64 as well: in f32 its `s - a` overflows when an operand is
            // near the largest float, and the error came out infinite (no truncation).
            let b = if op == FOp::Fsub { -b } else { b };
            let r = a + b;
            let (a, b) = (a as f64, b as f64);
            let s = a + b;
            let bb = s - a;
            (r, (s - r as f64) + ((a - (s - bb)) + (b - bb)))
        }
        FOp::Fmul => {
            let p = a * b;
            (p, a as f64 * b as f64 - p as f64)
        }
        FOp::Fdiv => {
            let q = a / b;
            // The quotient's error has the sign of a - q*b times b's.
            (q, (a as f64 - q as f64 * b as f64) * b.signum() as f64)
        }
        _ => {
            let q = a.sqrt();
            (q, a as f64 - q as f64 * q as f64)
        }
    };
    if r.is_nan() {
        return r;
    }
    if r.is_infinite() {
        // An overflow rounds to the largest finite value, but only if the operands were
        // finite and it is not a division by zero.
        let div0 = op == FOp::Fdiv && b == 0.0;
        return if a.is_finite() && b.is_finite() && !div0 { f32::MAX.copysign(r) } else { r };
    }
    if r != 0.0 && err != 0.0 && err.is_finite() && (err < 0.0) == (r > 0.0) {
        return toward_zero32(r);
    }
    r
}

fn rz64(op: FOp, a: f64, b: f64) -> f64 {
    let (r, err) = match op {
        FOp::Fadd | FOp::Fsub => {
            let b = if op == FOp::Fsub { -b } else { b };
            let s = a + b;
            let bb = s - a;
            (s, (a - (s - bb)) + (b - bb))
        }
        // The residuals are taken on operands scaled by powers of two to about one, so
        // they cannot underflow: unscaled, a product or quotient near the denormal range
        // (or a quotient by a tiny divisor) leaves a residual below the smallest
        // denormal, read as zero, and the result was not truncated.
        FOp::Fmul => {
            let p = a * b;
            let err = if a == 0.0 || b == 0.0 || !p.is_finite() {
                0.0
            } else {
                let (ea, eb) = (ilogb(a), ilogb(b));
                ldexp(a, -ea).mul_add(ldexp(b, -eb), -ldexp(p, -(ea + eb)))
            };
            (p, err)
        }
        FOp::Fdiv => {
            let q = a / b;
            let err = if a == 0.0 || !q.is_finite() || b == 0.0 || !b.is_finite() {
                0.0
            } else {
                let (ea, eb) = (ilogb(a), ilogb(b));
                (-ldexp(q, eb - ea)).mul_add(ldexp(b, -eb), ldexp(a, -ea)) * b.signum()
            };
            (q, err)
        }
        _ => {
            let q = a.sqrt();
            let err = if a == 0.0 || !q.is_finite() || q.is_nan() {
                0.0
            } else {
                let k = ilogb(a).div_euclid(2);
                (-ldexp(q, -k)).mul_add(ldexp(q, -k), ldexp(a, -2 * k))
            };
            (q, err)
        }
    };
    if r.is_nan() {
        return r;
    }
    if r.is_infinite() {
        let div0 = op == FOp::Fdiv && b == 0.0;
        return if a.is_finite() && b.is_finite() && !div0 { f64::MAX.copysign(r) } else { r };
    }
    if r != 0.0 && err != 0.0 && err.is_finite() && (err < 0.0) == (r > 0.0) {
        return toward_zero64(r);
    }
    r
}

/// The binary exponent of a finite non-zero double (denormals included).
fn ilogb(x: f64) -> i32 {
    let bits = x.to_bits();
    let field = ((bits >> 52) & 0x7FF) as i32;
    if field != 0 { field - 1023 } else { -1023 - (bits << 12).leading_zeros() as i32 }
}

/// `x * 2^k`, exact when the result is in range: applied in steps that all move the same
/// way, so none passes through the denormal range on the way to a normal result.
fn ldexp(mut x: f64, mut k: i32) -> f64 {
    while k > 1000 {
        x *= f64::from_bits((1000 + 1023) << 52);
        k -= 1000;
    }
    while k < -1000 {
        x *= f64::from_bits(((-1000i64 + 1023) as u64) << 52);
        k += 1000;
    }
    x * f64::from_bits(((k + 1023) as u64) << 52)
}

/// `a*b + c` rounded toward zero. The product is exact in f64; two-sum gives the sum's
/// error, and the f32 round-to-nearest result steps toward zero if it overshot.
fn fmac_rz(a: f32, b: f32, c: f32) -> f32 {
    let fused = a.mul_add(b, c);
    if !fused.is_finite() || fused == 0.0 {
        return fused;
    }
    let p = a as f64 * b as f64;
    let c = c as f64;
    let s = p + c;
    let bb = s - p;
    let err = (p - (s - bb)) + (c - bb);
    let r = s as f32;
    let d = (s - r as f64) + err;
    let r = if r.is_infinite() { f32::MAX.copysign(r) } else { r };
    if d != 0.0 && (d < 0.0) == (r > 0.0) { toward_zero32(r) } else { r }
}

/// The console's FSCA sine for a 16-bit angle (65536 = a full turn), as float bits.
///
/// The hardware does not compute libm values: every result is a multiple of 2^-26 within
/// about 8 of that of the exact sine, with no table structure worth reproducing, so
/// `fsca_sin.bin` holds the measured result for angles 0..0x7FFF (`hil/fp_sweep.sh`,
/// 2026-11-25). Cosine is the sine a quarter turn on, and the second half turn is the
/// first with the sign flipped (zero stays +0): both checked exact over all 65536 angles.
fn fsca_sin(a: u16, rz: bool) -> u32 {
    // The fixed-point result converts to float under FPSCR.RM, so round-to-zero (also the
    // reset value of RM) has its own table (`fsca_sin_rz.bin`, same sweep with RM = 1).
    static RN: &[u8] = include_bytes!("fsca_sin.bin");
    static RZ: &[u8] = include_bytes!("fsca_sin_rz.bin");
    let t = if rz { RZ } else { RN };
    let i = (a & 0x7FFF) as usize * 4;
    let v = u32::from_le_bytes([t[i], t[i + 1], t[i + 2], t[i + 3]]);
    if a & 0x8000 != 0 && v != 0 { v ^ 0x8000_0000 } else { v }
}

/// The correctly rounded 1/sqrt of a positive normal float's bits, as float bits: what the
/// FSRRA tables ([`fsrra`]) hold their differences from.
pub fn fsrra_reference(x: u32) -> u32 {
    ((1.0 / (f32::from_bits(x) as f64).sqrt()) as f32).to_bits()
}

/// The console's FSRRA of a positive normal float (bits), under FPSCR.RM (`rz`).
///
/// The hardware's approximation (32 segments a binade, a curve in each with truncated
/// intermediates: within about 1.6 ulp of the exact value) is not reproduced as arithmetic:
/// `fsrra_rn.zst` and `fsrra_rz.zst` hold the measured result of every mantissa at
/// exponents 127 and 128 (`hil/fp_sweep.sh`, 2026-12-09; built by `examples/fsrra_table`),
/// as differences from [`fsrra_reference`]. Any other exponent is one of those two with the
/// result's exponent moved: checked exact on 4,096 random mantissas at each of twelve
/// exponents from 1 to 254, with and without DN.
fn fsrra(x: u32, rz: bool) -> u32 {
    use std::sync::OnceLock;
    static RN: OnceLock<Box<[u8]>> = OnceLock::new();
    static RZ: OnceLock<Box<[u8]>> = OnceLock::new();
    let unpack = |z: &[u8]| zstd::bulk::decompress(z, 1 << 24).expect("the FSRRA table is built in").into_boxed_slice();
    let t = if rz { RZ.get_or_init(|| unpack(include_bytes!("fsrra_rz.zst"))) } else { RN.get_or_init(|| unpack(include_bytes!("fsrra_rn.zst"))) };
    // x = 1.m * 2^(2k + p), p = 0 or 1: the table's exponent 127 + p, and the result over 2^k.
    let e = ((x >> 23) & 0xFF) as i32 - 127;
    let p = e.rem_euclid(2);
    let k = (e - p) / 2;
    let x0 = ((127 + p) as u32) << 23 | (x & 0x007F_FFFF);
    let d = t[(p as usize) << 23 | (x & 0x007F_FFFF) as usize] as i8 as i32;
    (fsrra_reference(x0) as i32 + d - (k << 23)) as u32
}

/// The columns of a FIPR/FTRV product below which its multiplier's tree drops what it holds
/// ([`dot_lost`]): bits 0-17.
const TREE_LOW: u32 = 0x3_FFFF;

/// What FIPR/FTRV's multiplier loses of the product of 24-bit mantissas `a` and `b` (`b`
/// the one recoded: FIPR FVm,FVn's FVn element, FTRV's matrix element): the sum of its
/// carry-save vectors' bits below column 18, which it drops. Measured on the console
/// (2026-12-10, `hil/tools/fipr_band`; all of the 937,000 labelled products in
/// hil/out/fipr match): `b` is recoded radix-4 Booth, digit k a row of 0, +-a or +-2a at
/// column 2k (a negative one inverted, its +1, the "hot one", in a row of its own); rows
/// 0-2, 3-5 and 6-8 go through a 3:2 counter each; then (sum 0-2, carry 0-2, sum 3-5) and
/// (sum 6-8, carry 6-8, carry 3-5); then the first pair's two vectors with the second's
/// sum. Those three vectors and the hot ones lose their bits below column 18. Rows 9-12
/// start at column 18.
#[inline]
fn dot_lost(a: u64, b: u64) -> u64 {
    let (a, bb) = (a as u32, (b as u32) << 1);
    let csa = |x: u32, y: u32, z: u32| (x ^ y ^ z, ((x & y) | (z & (x | y))) << 1);
    // b's bit j - 1 as a mask of all ones or none.
    let bit = |j: u32| 0u32.wrapping_sub((bb >> j) & 1);
    let mut r = [0u32; 9];
    let mut hot = 0u32;
    let mut lo = bit(0);
    for (k, row) in r.iter_mut().enumerate() {
        let i = 2 * k as u32;
        // Digit k from b's bits 2k+1, 2k, 2k-1: 0 (000, 111), 1 (001, 010), 2 (011),
        // -2 (100), -1 (101, 110).
        let (mid, hi) = (bit(i + 1), bit(i + 2));
        let one = mid ^ lo;
        let two = !one & (hi ^ mid);
        let neg = hi & !(mid & lo);
        let m = ((a & one) | ((a << 1) & two)) << i;
        *row = (m ^ neg) & !(neg & ((1u32 << i) - 1));
        hot |= neg & (1 << i);
        lo = hi;
    }
    let (sa, ca) = csa(r[0], r[1], r[2]);
    let (sb, cb) = csa(r[3], r[4], r[5]);
    let (sc, cc) = csa(r[6], r[7], r[8]);
    let (x, y) = csa(sa, ca, sb);
    let (w, z) = csa(sc, cc, cb);
    let (u, v) = csa(x, y, w);
    // (The hot ones are all below column 18.)
    ((u & TREE_LOW) + (v & TREE_LOW) + (z & TREE_LOW) + hot) as u64
}

/// [`dot_lost`] for sixteen products at once: `a` and `b` mantissas in 32-bit lanes, two
/// registers of eight (the second left out, as zeros, if `HALVES` is 1); the losses in the
/// same lanes.
///
/// The tree's work is done in 16-bit lanes on columns 2-17: columns 0 and 1 hold only row
/// 0's bits (every other row starts at column 2 or above), which no counter carries out of.
/// Row k >= 1 there is a times |digit| times 2^(2k-2) (one multiply), a negative one xored
/// with the ones from its column up, which is 0 - 2^(2k-2).
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
#[inline]
fn dot_lost16<const HALVES: usize>(a: [std::arch::x86_64::__m256i; 2], b: [std::arch::x86_64::__m256i; 2]) -> [std::arch::x86_64::__m256i; 2] {
    use std::arch::x86_64::*;
    // SAFETY: the build has AVX2 (the `cfg`); no memory is touched.
    unsafe {
        let zero = _mm256_setzero_si256();
        let c32 = |v: i32| _mm256_set1_epi32(v);
        let (mut mag, mut neg16, mut row0, mut a16, mut low) = ([zero; 2], [zero; 2], [zero; 2], [zero; 2], [zero; 2]);
        for h in 0..HALVES {
            let (a, b) = (a[h], b[h]);
            // Digit k's kind at bit 2k, from b's bits 2k+1 (hi), 2k (mid), 2k-1 (lo).
            let (lo, hi) = (_mm256_slli_epi32::<1>(b), _mm256_srli_epi32::<1>(b));
            let even = c32(0x1_5555);
            let one = _mm256_and_si256(_mm256_xor_si256(b, lo), even);
            let two = _mm256_andnot_si256(one, _mm256_and_si256(_mm256_xor_si256(hi, b), even));
            let neg = _mm256_and_si256(_mm256_andnot_si256(_mm256_and_si256(b, lo), hi), even);
            // |digit k| in bits 2k and 2k+1.
            let m = _mm256_or_si256(one, _mm256_slli_epi32::<1>(two));
            mag[h] = _mm256_and_si256(_mm256_srli_epi32::<2>(m), c32(0xFFFF));
            neg16[h] = _mm256_and_si256(_mm256_srli_epi32::<2>(neg), c32(0xFFFF));
            // Row 0 whole: its columns 0-1 are lost as they are, 2-17 go to the tree.
            let lane = |w: __m256i| _mm256_sub_epi32(zero, _mm256_and_si256(w, c32(1)));
            let r0 = _mm256_or_si256(_mm256_and_si256(a, lane(one)), _mm256_and_si256(_mm256_slli_epi32::<1>(a), lane(two)));
            let r0 = _mm256_xor_si256(r0, lane(neg));
            row0[h] = _mm256_and_si256(_mm256_srli_epi32::<2>(r0), c32(0xFFFF));
            a16[h] = _mm256_and_si256(a, c32(0xFFFF));
            // Columns 0-1 and the hot ones (all below column 18).
            low[h] = _mm256_add_epi32(_mm256_and_si256(r0, c32(3)), neg);
        }
        let pack = |w: [__m256i; 2]| _mm256_packus_epi32(w[0], w[1]);
        let (mag, neg, a, r0) = (pack(mag), pack(neg16), pack(a16), pack(row0));
        let c16 = |v: i16| _mm256_set1_epi16(v);
        macro_rules! row {
            ($f:literal) => {
                _mm256_xor_si256(
                    _mm256_mullo_epi16(a, _mm256_and_si256(mag, c16((3u16 << $f) as i16))),
                    _mm256_sub_epi16(zero, _mm256_and_si256(neg, c16((1u16 << $f) as i16))),
                )
            };
        }
        let csa = |x: __m256i, y: __m256i, z: __m256i| {
            let s = _mm256_xor_si256(_mm256_xor_si256(x, y), z);
            let c = _mm256_or_si256(_mm256_and_si256(x, y), _mm256_and_si256(z, _mm256_or_si256(x, y)));
            (s, _mm256_slli_epi16::<1>(c))
        };
        let (sa, ca) = csa(r0, row!(0), row!(2));
        let (sb, cb) = csa(row!(4), row!(6), row!(8));
        let (sc, cc) = csa(row!(10), row!(12), row!(14));
        let (x, y) = csa(sa, ca, sb);
        let (w, z) = csa(sc, cc, cb);
        let (u, v) = csa(x, y, w);
        // Back to 32-bit lanes (undoing the pack's order) and columns 2-17 to their place.
        let wide = |t: __m256i, h: usize| if h == 0 { _mm256_unpacklo_epi16(t, zero) } else { _mm256_unpackhi_epi16(t, zero) };
        [0, 1].map(|h| {
            let s = _mm256_add_epi32(_mm256_add_epi32(wide(u, h), wide(v, h)), wide(z, h));
            _mm256_add_epi32(_mm256_slli_epi32::<2>(s), low[h])
        })
    }
}

/// Four exact 48-bit products (64-bit lanes), given their mantissas (32-bit lanes), as
/// FIPR/FTRV's adder receives them ([`dot_product`]); `lost` is [`dot_lost8`]'s for them.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
#[inline]
fn dot_product4(a: std::arch::x86_64::__m128i, b: std::arch::x86_64::__m128i, lost: std::arch::x86_64::__m128i) -> std::arch::x86_64::__m256i {
    use std::arch::x86_64::*;
    // SAFETY: the build has AVX2 (the `cfg`); no memory is touched.
    unsafe {
        let p = _mm256_mul_epu32(_mm256_cvtepu32_epi64(a), _mm256_cvtepu32_epi64(b));
        let p = _mm256_add_epi64(_mm256_sub_epi64(p, _mm256_cvtepu32_epi64(lost)), _mm256_set1_epi64x(0x8_0000));
        _mm256_and_si256(p, _mm256_set1_epi64x(!0xF_FFFFi64))
    }
}

/// One FIPR/FTRV product of two 24-bit mantissas (`b` the recoded one, as in [`dot_lost`])
/// as the adder receives it, in units of bit 20 of the 48-bit product: the product less
/// what the multiplier's tree drops ([`dot_lost`]), rounded to nearest at bit 20 (ties up).
/// Bit-exact against every console label (the earlier fit, a constant 0x4E000 added, got
/// 83% of the products near the cut).
#[inline]
fn dot_product(a: u64, b: u64) -> u64 {
    (a * b - dot_lost(a, b) + 0x8_0000) & !0xF_FFFF
}

/// The sum of four products as the console's FIPR/FTRV adder forms it (bit-exact against
/// every console sweep: 4,000 random FIPR vectors, 20,000 structured ones, 4,000 FTRV; where
/// correctly rounding the exact sum gets 93.5%). Each product ([`dot_product`]) is aligned to the
/// largest sum of input exponents, truncated toward zero to 27 bits below that, summed as
/// an integer and rounded to nearest. Anything but finite normal non-zero operands (zeros,
/// denormals, infinities, NaN) uses the plain f64 sum.
fn dot4(a: [f32; 4], b: [f32; 4], rz: bool) -> f32 {
    // Rounded to nearest, or toward zero with FPSCR.RM = 1 (sw_fptiny).
    let round = |v: f64| {
        let r = v as f32;
        if rz && r.is_finite() && (r as f64).abs() > v.abs() { toward_zero32(r) } else { r }
    };
    let plain = || round(a.iter().zip(&b).map(|(&x, &y)| x as f64 * y as f64).sum::<f64>());
    let mut terms = [(0u64, 0i32, false); 4];
    let mut ee = i32::MIN;
    for j in 0..4 {
        let (x, y) = (a[j], b[j]);
        if !x.is_finite() || !y.is_finite() || x.is_subnormal() || y.is_subnormal() {
            return plain();
        }
        if x == 0.0 || y == 0.0 {
            continue;
        }
        let m = |v: f32| (v.to_bits() & 0x007F_FFFF | 0x0080_0000) as u64;
        let e = |v: f32| ((v.to_bits() >> 23) & 0xFF) as i32 - 127;
        terms[j] = (dot_product(m(y), m(x)), e(x) + e(y), (x.to_bits() ^ y.to_bits()) >> 31 != 0);
        ee = ee.max(terms[j].1);
    }
    if ee == i32::MIN {
        return plain();
    }
    let mut sum = 0i64;
    for &(prod, e, neg) in &terms {
        if prod == 0 {
            continue;
        }
        let shift = (20 + ee - e) as u32;
        let v = if shift >= 64 { 0 } else { (prod >> shift) as i64 };
        sum += if neg { -v } else { v };
    }
    if sum == 0 {
        return 0.0;
    }
    // 2^(ee - 26), built from its bits (ee - 26 is within -278..=228, a normal double).
    round(sum as f64 * f64::from_bits(((ee - 26 + 1023) as u64) << 52))
}

/// [`Cpu::dot_row`]'s result for the usual row, rounded to nearest or (`rz`, FPSCR.RM = 1)
/// toward zero: every operand normal
/// or zero, the sum zero or not below the smallest normal, the result normal or zero. (Its
/// one exception is inexact, always: `dot_sum`.) The same steps as `dot_row`, `dot_sum`
/// and [`dot4`] take for such a row, without their looks at the operands for everything
/// else, and with no branch that the operands' signs or sizes decide (a matrix times a
/// vector has them at random); `None` leaves the row to them.
#[inline]
fn dot_usual(x: &[f32; 4], y: &[f32; 4], rz: bool) -> Option<f32> {
    let (sum, ee) = dot_terms(x, y)?;
    if ee == i32::MIN {
        // No product but zeros: their plain sum, as `dot4` forms it.
        return Some(x.iter().zip(y).map(|(&a, &b)| a as f64 * b as f64).sum::<f64>() as f32);
    }
    // A sum below the smallest normal (and not zero) is the full path's (`dot_sum`, by the
    // sum of the products as doubles). It is not that small when this one, whose unit is
    // 2^(ee - 26) and which is less than four units from the exact sum (each product was
    // cut by less than one), is eight units or more of 2^-126 at least: then the doubles
    // need not be formed.
    if sum.unsigned_abs() < 8 || ee < -100 {
        let s = (0..4).fold(0f64, |s, j| s + x[j] as f64 * y[j] as f64);
        if s != 0.0 && s.abs() < f32::MIN_POSITIVE as f64 {
            return None;
        }
    }
    if sum == 0 {
        return Some(0.0);
    }
    // (The sum is exact in a double: the one rounding is this, as `dot4` makes it.)
    let v = sum as f64 * f64::from_bits(((ee - 26 + 1023) as u64) << 52);
    let r = v as f32;
    let r = if rz && r.is_finite() && (r as f64).abs() > v.abs() { toward_zero32(r) } else { r };
    r.is_normal().then_some(r)
}

/// The integer sum of a usual row's products ([`dot4`]'s, each cut at 2^(ee - 26)) and
/// `ee`, the largest sum of two operands' exponents (`i32::MIN` if every product is zero);
/// `None` if an operand is neither normal nor zero.
#[cfg(not(all(target_arch = "x86_64", target_feature = "avx2")))]
#[inline]
fn dot_terms(x: &[f32; 4], y: &[f32; 4]) -> Option<(i64, i32)> {
    let (mut prod, mut exp, mut neg) = ([0u64; 4], [i32::MIN; 4], [0i64; 4]);
    let mut other = false;
    for j in 0..4 {
        let (bx, by) = (x[j].to_bits(), y[j].to_bits());
        // Without the sign: zero is 0, a denormal below 2^24, an infinity or a NaN from
        // 0xFF000000 on.
        let (tx, ty) = (bx << 1, by << 1);
        let odd = |t: u32| (t.wrapping_sub(1) < 0x00FF_FFFF) | (t >= 0xFF00_0000);
        other |= odd(tx) | odd(ty);
        let m = |b: u32| (b & 0x007F_FFFF | 0x0080_0000) as u64;
        let live = (tx != 0) & (ty != 0);
        prod[j] = if live { dot_product(m(by), m(bx)) } else { 0 };
        exp[j] = if live { (tx >> 24) as i32 + (ty >> 24) as i32 - 254 } else { i32::MIN };
        // All ones for a negative product.
        neg[j] = -(((bx ^ by) >> 31) as i64);
    }
    if other {
        return None;
    }
    let ee = exp[0].max(exp[1]).max(exp[2]).max(exp[3]);
    let mut sum = 0i64;
    if ee != i32::MIN {
        for j in 0..4 {
            // (A zero's place in the sum is anywhere: the shift only has to be one.)
            let shift = (20i32.wrapping_add(ee).wrapping_sub(exp[j]) as u32).min(63);
            let v = (prod[j] >> shift) as i64;
            sum += (v ^ neg[j]) - neg[j];
        }
    }
    Some((sum, ee))
}

/// The same, the four products at once, where the build is for a host with AVX2 (the
/// released binary: x86-64-v3). `dot_tests` checks whichever is built.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
#[inline]
fn dot_terms(x: &[f32; 4], y: &[f32; 4]) -> Option<(i64, i32)> {
    use std::arch::x86_64::*;
    // SAFETY: the build has AVX2 (the `cfg`); the loads are of four floats each.
    unsafe {
        let bx = _mm_loadu_si128(x.as_ptr() as *const __m128i);
        let by = _mm_loadu_si128(y.as_ptr() as *const __m128i);
        // Without the sign: zero is 0, a denormal below 2^24, an infinity or a NaN from
        // 0xFF000000 on (unsigned compares, by a minimum or maximum that changes nothing).
        let (tx, ty) = (_mm_slli_epi32::<1>(bx), _mm_slli_epi32::<1>(by));
        let odd = |t: __m128i| {
            let d = _mm_add_epi32(t, _mm_set1_epi32(-1));
            let small = _mm_cmpeq_epi32(_mm_min_epu32(d, _mm_set1_epi32(0x00FF_FFFE)), d);
            let big = _mm_cmpeq_epi32(_mm_max_epu32(t, _mm_set1_epi32(0xFF00_0000u32 as i32)), t);
            _mm_or_si128(small, big)
        };
        if _mm_movemask_epi8(_mm_or_si128(odd(tx), odd(ty))) != 0 {
            return None;
        }
        let zero = _mm_setzero_si128();
        let dead = _mm_or_si128(_mm_cmpeq_epi32(tx, zero), _mm_cmpeq_epi32(ty, zero));
        let m = |b: __m128i| _mm_or_si128(_mm_and_si128(b, _mm_set1_epi32(0x007F_FFFF)), _mm_set1_epi32(0x0080_0000));
        let (ma, mb) = (m(by), m(bx));
        let wide = |x: __m128i| _mm256_set_m128i(_mm_setzero_si128(), x);
        let lost = _mm256_castsi256_si128(dot_lost16::<1>([wide(ma), _mm256_setzero_si256()], [wide(mb), _mm256_setzero_si256()])[0]);
        let prod = dot_product4(ma, mb, lost);
        let prod = _mm256_andnot_si256(_mm256_cvtepi32_epi64(dead), prod);
        let e = _mm_sub_epi32(_mm_add_epi32(_mm_srli_epi32::<24>(tx), _mm_srli_epi32::<24>(ty)), _mm_set1_epi32(254));
        let e = _mm_blendv_epi8(e, _mm_set1_epi32(i32::MIN), dead);
        let m2 = _mm_max_epi32(e, _mm_shuffle_epi32::<0b01_00_11_10>(e));
        let ee = _mm_cvtsi128_si32(_mm_max_epi32(m2, _mm_shuffle_epi32::<0b10_11_00_01>(m2)));
        if ee == i32::MIN {
            return Some((0, ee));
        }
        // Each product down to the common unit (a shift of 64 or more leaves nothing, a
        // zero's among them), negated where its sign says, and the four added.
        let shift = _mm_sub_epi32(_mm_set1_epi32(20i32.wrapping_add(ee)), e);
        let v = _mm256_srlv_epi64(prod, _mm256_cvtepu32_epi64(shift));
        let neg = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(_mm_xor_si128(bx, by)));
        let v = _mm256_sub_epi64(_mm256_xor_si256(v, neg), neg);
        let s2 = _mm_add_epi64(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
        Some((_mm_cvtsi128_si64(_mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2))), ee))
    }
}

/// FTRV's four rows at once, where each is a usual row whose result needs no more than
/// [`dot_terms`]'s sum (the rows as the vectors' lanes: XMTRX is stored by column, so a
/// column times one of `x`'s elements is one step): the four results' bits, or `None` to
/// leave the instruction to [`dot_usual`] row by row (an operand neither normal nor zero, a
/// sum of under 8 units or a largest exponent sum under -100, where `dot_usual` may look
/// further, or a result not normal). A row of zero products (an affine matrix's last row
/// times a direction, w = 0) is their sum as `dot_usual` forms it: -0 if all four are -0,
/// else +0. `m` is XF0-XF15, `x` FVn.
///
/// The products of two 24-bit significands are under 2^48 and each is cut by at least 2^20,
/// so the four's sum is under 2^30: it converts to a double exactly from 32 bits, and
/// times 2^(ee - 26) is still exact, so the one rounding is the conversion to single, as
/// in `dot_usual`.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
#[inline]
fn ftrv_rows(m: &[u32; 16], x: &[u32; 4], rz: bool) -> Option<[u32; 4]> {
    use std::arch::x86_64::*;
    // SAFETY: the build has AVX2 (the `cfg`); every load and store is of four words.
    unsafe {
        let col = |j: usize| _mm_loadu_si128(m.as_ptr().add(4 * j) as *const __m128i);
        let cols = [col(0), col(1), col(2), col(3)];
        // FVn element by element, each its own 32-bit load (volatile, so that they are not
        // merged into one): generated code writes the registers 32 bits at a time, and a
        // wider load of four just written waits for the stores to reach the cache (no
        // store forwarding).
        let xs = [0, 1, 2, 3].map(|j| _mm_set1_epi32(std::ptr::read_volatile(x.as_ptr().add(j)) as i32));
        // Without the sign: zero is 0, a denormal below 2^24, an infinity or a NaN from
        // 0xFF000000 on (as in `dot_terms`).
        let odd = |t: __m128i| {
            let d = _mm_add_epi32(t, _mm_set1_epi32(-1));
            let small = _mm_cmpeq_epi32(_mm_min_epu32(d, _mm_set1_epi32(0x00FF_FFFE)), d);
            let big = _mm_cmpeq_epi32(_mm_max_epu32(t, _mm_set1_epi32(0xFF00_0000u32 as i32)), t);
            _mm_or_si128(small, big)
        };
        let xv = _mm_blend_epi32::<0b1100>(_mm_blend_epi32::<0b0010>(xs[0], xs[1]), _mm_blend_epi32::<0b1000>(xs[2], xs[3]));
        let mut bad = odd(_mm_slli_epi32::<1>(xv));
        for c in cols {
            bad = _mm_or_si128(bad, odd(_mm_slli_epi32::<1>(c)));
        }
        if _mm_movemask_epi8(bad) != 0 {
            return None;
        }
        let zero = _mm_setzero_si128();
        let mant = |b: __m128i| _mm_or_si128(_mm_and_si128(b, _mm_set1_epi32(0x007F_FFFF)), _mm_set1_epi32(0x0080_0000));
        // What each product's multiplier drops, all sixteen at once.
        let pair = |v: [__m128i; 4], j: usize| _mm256_setr_m128i(mant(v[j]), mant(v[j + 1]));
        let lost = dot_lost16::<2>([pair(xs, 0), pair(xs, 2)], [pair(cols, 0), pair(cols, 2)]);
        let lost = [
            _mm256_castsi256_si128(lost[0]),
            _mm256_extracti128_si256::<1>(lost[0]),
            _mm256_castsi256_si128(lost[1]),
            _mm256_extracti128_si256::<1>(lost[1]),
        ];
        let mut prod = [_mm256_setzero_si256(); 4];
        let mut e = [zero; 4];
        let mut ee = _mm_set1_epi32(i32::MIN);
        // All ones in a row whose products are all negative (zeros among them).
        let mut all_neg = _mm_set1_epi32(-1);
        for j in 0..4 {
            all_neg = _mm_and_si128(all_neg, _mm_srai_epi32::<31>(_mm_xor_si128(cols[j], xs[j])));
            let (tc, tx) = (_mm_slli_epi32::<1>(cols[j]), _mm_slli_epi32::<1>(xs[j]));
            let dead = _mm_or_si128(_mm_cmpeq_epi32(tc, zero), _mm_cmpeq_epi32(tx, zero));
            let p = dot_product4(mant(xs[j]), mant(cols[j]), lost[j]);
            prod[j] = _mm256_andnot_si256(_mm256_cvtepi32_epi64(dead), p);
            let ej = _mm_sub_epi32(_mm_add_epi32(_mm_srli_epi32::<24>(tc), _mm_srli_epi32::<24>(tx)), _mm_set1_epi32(254));
            e[j] = _mm_blendv_epi8(ej, _mm_set1_epi32(i32::MIN), dead);
            ee = _mm_max_epi32(ee, e[j]);
        }
        // A row of zero products is its sum of zeros; one whose exponents are too small to
        // be sure here is `dot_usual`'s.
        let dead = _mm_cmpeq_epi32(ee, _mm_set1_epi32(i32::MIN));
        if _mm_movemask_epi8(_mm_andnot_si128(dead, _mm_cmpgt_epi32(_mm_set1_epi32(-100), ee))) != 0 {
            return None;
        }
        let mut sum = _mm256_setzero_si256();
        for j in 0..4 {
            // (A shift of 64 or more, a zero's, leaves nothing.)
            let shift = _mm_sub_epi32(_mm_add_epi32(ee, _mm_set1_epi32(20)), e[j]);
            let v = _mm256_srlv_epi64(prod[j], _mm256_cvtepu32_epi64(shift));
            let neg = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(_mm_xor_si128(cols[j], xs[j])));
            sum = _mm256_add_epi64(sum, _mm256_sub_epi64(_mm256_xor_si256(v, neg), neg));
        }
        // Under 8 units (zero among them): `dot_usual`'s.
        let near = _mm256_and_si256(_mm256_cmpgt_epi64(sum, _mm256_set1_epi64x(-8)), _mm256_cmpgt_epi64(_mm256_set1_epi64x(8), sum));
        if _mm256_movemask_epi8(_mm256_andnot_si256(_mm256_cvtepi32_epi64(dead), near)) != 0 {
            return None;
        }
        // The sums' low words (each under 2^30) to doubles, times 2^(ee - 26), to singles.
        let lo = _mm256_castsi256_si128(_mm256_permutevar8x32_epi32(sum, _mm256_setr_epi32(0, 2, 4, 6, 0, 2, 4, 6)));
        let scale = _mm256_slli_epi64::<52>(_mm256_add_epi64(_mm256_cvtepi32_epi64(ee), _mm256_set1_epi64x(1023 - 26)));
        let v = _mm256_mul_pd(_mm256_cvtepi32_pd(lo), _mm256_castsi256_pd(scale));
        let r = _mm256_cvtpd_ps(v);
        let mut bits = _mm_castps_si128(r);
        if rz {
            // Toward zero: a single that the rounding to nearest made larger than the sum
            // is the one before it (its bits less one), as in `dot_usual`. (An infinity,
            // which is larger too, is not normal either way: turned down below.)
            let abs = _mm256_castsi256_pd(_mm256_set1_epi64x(i64::MAX));
            let over = _mm256_castpd_si256(_mm256_cmp_pd::<_CMP_GT_OQ>(_mm256_and_pd(_mm256_cvtps_pd(r), abs), _mm256_and_pd(v, abs)));
            let over = _mm256_castsi256_si128(_mm256_permutevar8x32_epi32(over, _mm256_setr_epi32(0, 2, 4, 6, 0, 2, 4, 6)));
            let finite = _mm_cmpgt_epi32(_mm_set1_epi32(0x7F80_0000), _mm_and_si128(bits, _mm_set1_epi32(0x7FFF_FFFF)));
            bits = _mm_add_epi32(bits, _mm_and_si128(over, finite));
        }
        // Normal: the exponent field neither 0 nor 255.
        let ex = _mm_and_si128(_mm_srli_epi32::<23>(bits), _mm_set1_epi32(0xFF));
        let not_normal = _mm_or_si128(_mm_cmpeq_epi32(ex, zero), _mm_cmpeq_epi32(ex, _mm_set1_epi32(0xFF)));
        if _mm_movemask_epi8(_mm_andnot_si128(dead, not_normal)) != 0 {
            return None;
        }
        let zeros = _mm_and_si128(all_neg, _mm_set1_epi32(0x8000_0000u32 as i32));
        let bits = _mm_blendv_epi8(bits, zeros, dead);
        let mut out = [0u32; 4];
        _mm_storeu_si128(out.as_mut_ptr() as *mut __m128i, bits);
        Some(out)
    }
}

#[cfg(test)]
mod dot_tests {
    use super::*;

    /// The usual row's result is the full path's, with its one exception, for operands of
    /// every kind (zeros, denormals, infinities and NaN among them, exponents near and
    /// far apart, sums that cancel).
    #[test]
    fn the_usual_row_is_the_full_one() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut cpu = Cpu::new();
        let (mut some, mut none) = (0u32, 0u32);
        for round in 0..10_000_000u32 {
            let mut row = [[0f32; 4]; 2];
            let near = next() % 4 != 0;
            let base = 100 + (next() % 56) as u32;
            for v in row.iter_mut().flatten() {
                let r = next();
                let exp = if near { base + (r >> 8) as u32 % 8 } else { (r >> 8) as u32 % 256 };
                let bits = (r >> 32) as u32 & 0x807F_FFFF | exp << 23;
                *v = f32::from_bits(match r % 16 {
                    0 => bits & 0x8000_0000,
                    1 => bits & 0x807F_FFFF,
                    2 => bits | 0x7F80_0000,
                    3 => bits & 0xFF80_0000,
                    _ => bits,
                });
            }
            if round % 8 == 0 {
                // A sum that cancels, or nearly.
                (row[0][1], row[1][1]) = (-row[0][0], row[1][0]);
                if round % 16 == 0 {
                    (row[0][2], row[0][3]) = (0.0, -0.0);
                }
            }
            if round % 8 == 1 {
                // Products near the smallest normal that all but cancel: sums of a few
                // units, where the result is or is not below it.
                let r = next();
                let (ex, ey) = (56 + r as u32 % 12, 86 + (r >> 8) as u32 % 12);
                let m = (r >> 16) as u32 & 0x007F_FFFF;
                row[0][0] = f32::from_bits(ex << 23 | m);
                row[1][0] = f32::from_bits(ey << 23 | (r >> 40) as u32 & 0x007F_FFFF);
                row[0][1] = -f32::from_bits(ex << 23 | m.wrapping_add((r >> 4) as u32 % 64) & 0x007F_FFFF);
                row[1][1] = row[1][0];
                if round % 16 == 1 {
                    (row[0][2], row[0][3]) = (0.0, 0.0);
                } else {
                    let tiny = |r: u64| f32::from_bits((30 + r as u32 % 40) << 23 | (r >> 20) as u32 & 0x807F_FFFF);
                    (row[0][2], row[1][2], row[0][3], row[1][3]) = (tiny(next()), tiny(next()), tiny(next()), tiny(next()));
                }
            }
            // (Rounding to nearest and toward zero, with DN and without.)
            let rz = round / 2 % 2 == 1;
            cpu.fpscr = if round % 2 == 0 { fpscr::DN } else { 0 } | if rz { fpscr::RM } else { 0 };
            let Some(r) = dot_usual(&row[0], &row[1], rz) else {
                none += 1;
                continue;
            };
            some += 1;
            let (full, e) = cpu.dot_row(row[0], row[1]);
            assert_eq!((r.to_bits(), FI), (full.to_bits(), e), "{:08x?} . {:08x?}", row[0].map(f32::to_bits), row[1].map(f32::to_bits));
        }
        assert!(some > 500_000 && none > 100_000, "{some} usual, {none} not");
    }

    /// FTRV's four rows at once give each row's [`dot_usual`] result wherever they give one,
    /// and give one for most matrices whose rows are all usual (random operands as above:
    /// exponents near each other or anywhere, zeros, denormals, infinities, NaN, rows that
    /// cancel).
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    #[test]
    fn ftrv_rows_are_the_usual_rows() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut both, mut all_usual) = (0u32, 0u32);
        for round in 0..4_000_000u32 {
            let near = next() % 4 != 0;
            let base = 100 + (next() % 56) as u32;
            let mut val = |kinds: u64| {
                let r = next();
                let exp = if near { base + (r >> 8) as u32 % 8 } else { (r >> 8) as u32 % 256 };
                let bits = (r >> 32) as u32 & 0x807F_FFFF | exp << 23;
                match r % kinds {
                    0 => bits & 0x8000_0000,
                    1 => bits & 0x807F_FFFF,
                    2 => bits | 0x7F80_0000,
                    3 => bits & 0xFF80_0000,
                    _ => bits,
                }
            };
            // Odd values in one round of four, else zeros only now and then.
            let kinds = if round % 4 == 0 { 16 } else { 64 };
            let mut m = [0u32; 16];
            for v in m.iter_mut() {
                *v = val(kinds);
                if kinds == 64 && *v & 0x7F80_0000 != 0 && (*v >> 23 & 0xFF) == 0xFF {
                    *v &= !0x4000_0000;
                }
            }
            let mut x = [0u32; 4];
            for v in x.iter_mut() {
                *v = val(kinds);
            }
            if round % 8 == 5 {
                // Row 1 cancels: its first two products equal and opposite.
                (m[1], m[5], x[1]) = (m[1], m[1] ^ 0x8000_0000, x[0]);
            }
            if round % 8 == 6 {
                // An affine matrix's last row times a direction (w = 0): zero products,
                // signed at random.
                let r = next();
                (m[3], m[7], m[11], m[15]) = (r as u32 & 0x8000_0000, (r >> 8) as u32 & 0x8000_0000, (r >> 16) as u32 & 0x8000_0000, 0x3F80_0000 | (r >> 24) as u32 & 0x8000_0000);
                x[3] = (r >> 32) as u32 & 0x8000_0000;
            }
            let f = |b: u32| f32::from_bits(b);
            let xf = x.map(f);
            // (Rounding to nearest and toward zero in turn.)
            let rz = round % 2 == 1;
            let rows: Vec<Option<f32>> = (0..4).map(|i| dot_usual(&[0, 1, 2, 3].map(|j| f(m[i + 4 * j])), &xf, rz)).collect();
            let usual = rows.iter().all(|r| r.is_some());
            all_usual += usual as u32;
            if let Some(out) = ftrv_rows(&m, &x, rz) {
                both += 1;
                for i in 0..4 {
                    assert_eq!(Some(out[i]), rows[i].map(f32::to_bits), "row {i}: m {m:08x?} x {x:08x?}");
                }
            }
        }
        assert!(both as f64 > 0.9 * all_usual as f64 && all_usual > 1_000_000, "{both} of {all_usual} usual matrices");
    }
}

fn f2i(x: f64) -> u32 {
    if x.is_nan() || x <= -2147483648.0 {
        0x8000_0000
    } else if x >= 2147483648.0 {
        0x7FFF_FFFF
    } else {
        x as i32 as u32
    }
}

impl Cpu {
    /// With FPSCR.DN set, denormal operands and results are treated as zero (sign kept).
    fn dn32(&self, x: f32) -> f32 {
        if !x.is_subnormal() {
            return x;
        }
        if self.fpscr & fpscr::DN != 0 {
            f32::from_bits(x.to_bits() & 0x8000_0000)
        } else {
            self.fp_denormal.set(true);
            x
        }
    }

    fn dn64(&self, x: f64) -> f64 {
        if self.fpscr & fpscr::DN != 0 && x.is_subnormal() { f64::from_bits(x.to_bits() & 0x8000_0000_0000_0000) } else { x }
    }

    fn fr_sel(&self) -> usize {
        (self.fpscr >> 21) as usize & 1
    }

    fn frb(&self, i: u8) -> u32 {
        self.fp[self.fr_sel()][i as usize]
    }

    fn set_frb(&mut self, i: u8, v: u32) {
        let s = self.fr_sel();
        self.fp[s][i as usize] = v;
    }

    pub fn fr(&self, i: u8) -> f32 {
        f32::from_bits(self.frb(i))
    }

    fn set_fr(&mut self, i: u8, v: f32) {
        self.set_frb(i, v.to_bits());
    }

    pub fn xf(&self, i: u8) -> f32 {
        f32::from_bits(self.fp[1 - self.fr_sel()][i as usize])
    }

    /// DRi with FPSCR.PR = 1. Measured on the console (sw_fpu, 2026-11-29): the high word
    /// is FR[i] and the low word FR[i | 1], so an odd i reads FR[i] twice; the manual
    /// leaves odd register numbers undefined and the console runs them this way.
    pub fn dr(&self, i: u8) -> f64 {
        f64::from_bits((self.frb(i) as u64) << 32 | self.frb(i | 1) as u64)
    }

    /// Write a double result to DRi: the low word to FR[i | 1], then the high word to
    /// FR[i] (an odd i keeps the high word). `FDIV` and `FSQRT` put the high word in
    /// FR[i & !1] instead ([`Cpu::set_dr_div`]).
    fn set_dr(&mut self, i: u8, v: f64) {
        let b = v.to_bits();
        self.set_frb(i | 1, b as u32);
        self.set_frb(i, (b >> 32) as u32);
    }

    fn set_dr_div(&mut self, i: u8, v: f64) {
        let b = v.to_bits();
        self.set_frb(i | 1, b as u32);
        self.set_frb(i & !1, (b >> 32) as u32);
    }

    /// With FPSCR.SZ=1 an odd register number names the XD pair (`XF` bank).
    fn pair_get(&self, r: u8) -> (u32, u32) {
        let (bank, i) = if r & 1 != 0 { (1 - self.fr_sel(), (r - 1) as usize) } else { (self.fr_sel(), r as usize) };
        (self.fp[bank][i], self.fp[bank][i + 1])
    }

    fn pair_set(&mut self, r: u8, v: (u32, u32)) {
        let (bank, i) = if r & 1 != 0 { (1 - self.fr_sel(), (r - 1) as usize) } else { (self.fr_sel(), r as usize) };
        self.fp[bank][i] = v.0;
        self.fp[bank][i + 1] = v.1;
    }

    /// Note (in `fp_denormal`) a denormal operand or result of an arithmetic operation
    /// while FPSCR.DN = 0, where the hardware would raise an FPU error exception.
    fn note_denormals(&self, op: FOp, n: u8, m: u8, pr: bool, results: bool) {
        if self.fpscr & fpscr::DN != 0 {
            return;
        }
        let f = |i: u8| {
            if self.fr(i).is_subnormal() {
                self.fp_denormal.set(true);
            }
        };
        let d = |i: u8| {
            if self.dr(i).is_subnormal() {
                self.fp_denormal.set(true);
            }
        };
        let any = |i: u8| if pr { d(i) } else { f(i) };
        // With PR = 1 these do nothing on the console (sw_fpu).
        if pr && matches!(op, FOp::Fmac | FOp::Fsrra | FOp::Fipr | FOp::Ftrv | FOp::Fsca | FOp::Fimac) {
            return;
        }
        match op {
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::FcmpEq | FOp::FcmpGt => {
                any(n);
                if !results {
                    any(m);
                }
            }
            FOp::Fsqrt | FOp::Fsrra => any(n),
            FOp::Fmac => {
                any(n);
                if !results {
                    f(0);
                    f(m);
                }
            }
            FOp::Fipr => (0..4).for_each(|i| {
                f(n * 4 + i);
                if !results {
                    f(m * 4 + i);
                }
            }),
            FOp::Ftrv => {
                (0..4).for_each(|i| f(n * 4 + i));
                if !results {
                    (0..16).for_each(|i| {
                        if self.xf(i).is_subnormal() {
                            self.fp_denormal.set(true);
                        }
                    });
                }
            }
            FOp::Ftrc | FOp::Fcnvds if !results => any(m),
            FOp::Fcnvsd if !results && f32::from_bits(self.fpul).is_subnormal() => self.fp_denormal.set(true),
            FOp::Fcnvds if results && f32::from_bits(self.fpul).is_subnormal() => self.fp_denormal.set(true),
            FOp::Fcnvsd if results => d(n),
            _ => {}
        }
    }

    /// A denormal operand of an arithmetic operation while DN = 0 (the `fp_denormal` note,
    /// restored afterwards because it is also the fuzzer's "drop this case" marker).
    fn denormal_operand(&self, op: FOp, n: u8, m: u8, pr: bool) -> bool {
        let before = self.fp_denormal.replace(false);
        self.note_denormals(op, n, m, pr, false);
        let hit = self.fp_denormal.replace(before);
        hit
    }

    /// Whether an operand of `op` is a NaN (which takes precedence over the FPU error).
    fn nan_operand(&self, op: FOp, n: u8, m: u8, pr: bool) -> bool {
        let v = |i: u8| if pr { self.dr(i).is_nan() } else { self.fr(i).is_nan() };
        match op {
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv => v(n) || v(m),
            FOp::Fsqrt | FOp::Fsrra => v(n),
            FOp::Fmac => self.fr(0).is_nan() || self.fr(m).is_nan() || self.fr(n).is_nan(),
            FOp::Fcnvsd => f32::from_bits(self.fpul).is_nan(),
            FOp::Fcnvds => self.dr(m).is_nan(),
            _ => false,
        }
    }

    /// Arithmetic that yields a NaN (an invalid operation, or a NaN operand) leaves the
    /// hardware's default NaN in the destination rather than the host's NaN.
    fn canonical_nan(&mut self, op: FOp, n: u8, pr: bool) {
        // With PR = 1 these do nothing at all: a NaN already in FRn stays as it is.
        if pr && matches!(op, FOp::Fmac | FOp::Fsrra | FOp::Fipr | FOp::Ftrv | FOp::Fsca) {
            return;
        }
        let single = |cpu: &mut Self, i: u8| {
            if f32::from_bits(cpu.frb(i)).is_nan() {
                cpu.set_frb(i, NAN32);
            }
        };
        match op {
            // Doubles get the default NaN where they are written (exec_fpu_inner).
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt if pr => {}
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac | FOp::Fsrra => single(self, n),
            FOp::Fipr => single(self, n * 4 + 3),
            FOp::Ftrv => (0..4).for_each(|i| single(self, n * 4 + i)),
            _ => {}
        }
    }

    /// Run an FPU instruction: the common cases by the fast paths below, the rest by
    /// [`Cpu::exec_fpu_slow`]. Each fast path gives the same registers, FPSCR, T and
    /// `fp_denormal` as the slow path (`tests::fpu_fast_paths_match_the_slow_path`).
    pub(super) fn exec_fpu<B: Bus>(&mut self, bus: &mut B, op: FOp, n: u8, m: u8) -> Result<(), Exc> {
        match op {
            // No status, no denormal note, no NaN rewriting: the operation alone.
            FOp::FmovRR
            | FOp::FmovLoad
            | FOp::FmovLoadInc
            | FOp::FmovStore
            | FOp::FmovStoreDec
            | FOp::FmovLoadR0
            | FOp::FmovStoreR0
            | FOp::Fsts
            | FOp::Flds
            | FOp::Fneg
            | FOp::Fabs
            | FOp::Fldi0
            | FOp::Fldi1
            | FOp::Frchg
            | FOp::Fschg
            | FOp::Fimac => return self.exec_fpu_inner(bus, op, n, m),
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac | FOp::FcmpEq | FOp::FcmpGt | FOp::Fipr | FOp::Ftrv | FOp::Float | FOp::Ftrc | FOp::Fsca | FOp::Fsrra
                if self.fast_fpu(op, n, m) =>
            {
                return Ok(());
            }
            _ => {}
        }
        self.exec_fpu_slow(bus, op, n, m)
    }

    /// The fast paths: no exception enabled, FPU on, common operands. Returns false,
    /// having changed nothing, where the slow path must decide.
    pub(super) fn fast_fpu(&mut self, op: FOp, n: u8, m: u8) -> bool {
        const ENABLES: u32 = 0x1F << 7;
        if self.fpscr & ENABLES != 0 || self.sr & sr::FD != 0 {
            return false;
        }
        // FSCA (single precision): its table's sine and cosine, always inexact (the full
        // path's status; neither result is a denormal or a NaN).
        if op == FOp::Fsca && self.fpscr & fpscr::PR == 0 {
            let (a, rz) = (self.fpul as u16, self.fpscr & fpscr::RM != 0);
            self.set_frb(n, fsca_sin(a, rz));
            self.set_frb(n + 1, fsca_sin(a.wrapping_add(0x4000), rz));
            self.fpscr = (self.fpscr & !(0x3F << 12)) | FI << 12 | FI << 2 | (self.fpscr & (0x1F << 2));
            return true;
        }
        // FSRRA of a positive normal (single precision): the console's tables' result,
        // always inexact (the full path's status for it; any other operand is the full
        // path's to sort out).
        if op == FOp::Fsrra && self.fpscr & fpscr::PR == 0 {
            let a = self.frb(n);
            if !(0x0080_0000..=0x7F7F_FFFF).contains(&a) {
                return false;
            }
            self.set_frb(n, fsrra(a, self.fpscr & fpscr::RM != 0));
            self.fpscr = (self.fpscr & !(0x3F << 12)) | FI << 12 | FI << 2;
            return true;
        }
        // Single precision is cheaper in software than through MXCSR (FADD 26 ns against
        // 30-33 on Haswell), rounding to nearest or toward zero; the host takes FDIV,
        // FSQRT, doubles, and what the software path declines.
        let soft = self.fpscr & fpscr::PR == 0 && !matches!(op, FOp::Fdiv | FOp::Fsqrt);
        if soft && self.soft_fpu(op, n, m) {
            return true;
        }
        #[cfg(target_arch = "x86_64")]
        if matches!(op, FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt | FOp::Fmac) {
            return self.host_arith(op, n, m);
        }
        false
    }

    /// Whether the usual-case paths apply: no FPU exception enabled, the FPU on, single
    /// precision (rounding either way).
    #[inline]
    fn usual_mode(&self) -> bool {
        self.fpscr & (0x1F << 7 | fpscr::PR) == 0 && self.sr & sr::FD == 0
    }

    /// FTRV XMTRX,FVn where every row is a usual one ([`dot_usual`]); else nothing is
    /// done and it says no.
    pub(super) fn ftrv_usual(&mut self, n: u8) -> bool {
        if !self.usual_mode() {
            return false;
        }
        let rz = self.fpscr & fpscr::RM != 0;
        #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
        {
            let s = self.fr_sel();
            let x = &self.fp[s][4 * n as usize..4 * n as usize + 4];
            if let Some(out) = ftrv_rows(&self.fp[1 - s], x.try_into().unwrap(), rz) {
                self.fp[s][4 * n as usize..4 * n as usize + 4].copy_from_slice(&out);
                self.fpscr = (self.fpscr & !(0x3F << 12)) | FI << 12 | FI << 2 | (self.fpscr & (0x1F << 2));
                return true;
            }
        }
        let x = [0, 1, 2, 3].map(|j| self.fr(n * 4 + j));
        let mut out = [0f32; 4];
        for i in 0..4u8 {
            let row = [0u8, 1, 2, 3].map(|j| self.xf(i + 4 * j));
            let Some(r) = dot_usual(&row, &x, rz) else { return false };
            out[i as usize] = r;
        }
        for i in 0..4u8 {
            self.set_fr(n * 4 + i, out[i as usize]);
        }
        self.fpscr = (self.fpscr & !(0x3F << 12)) | FI << 12 | FI << 2 | (self.fpscr & (0x1F << 2));
        true
    }

    /// FIPR FVm,FVn where the row is a usual one ([`dot_usual`]); else nothing is done
    /// and it says no.
    pub(super) fn fipr_usual(&mut self, n: u8, m: u8) -> bool {
        if !self.usual_mode() {
            return false;
        }
        let (x, y) = self.fipr_rows(n, m);
        let Some(r) = dot_usual(&x, &y, self.fpscr & fpscr::RM != 0) else { return false };
        self.set_fr(n * 4 + 3, r);
        self.fpscr = (self.fpscr & !(0x3F << 12)) | FI << 12 | FI << 2 | (self.fpscr & (0x1F << 2));
        true
    }

    /// The software fast paths, for single precision, rounding to nearest or toward zero
    /// (FPSCR.RM = 1: the result rounded to nearest, and the single before it if that is
    /// past the exact result, as [`rz32`] and [`fmac_rz`] have it).
    fn soft_fpu(&mut self, op: FOp, n: u8, m: u8) -> bool {
        // Normal or zero: no denormal handling, no NaN, no infinity.
        let plain = |x: f32| x.is_normal() || x == 0.0;
        let rz = self.fpscr & fpscr::RM != 0;
        // `r`, a normal rounded to nearest that the exact result differs from by `d`'s
        // sign (exact less `r`), in the mode: toward zero it is the single before `r`
        // where `r` is the larger.
        let mode = |r: f32, d: f64| if rz && d != 0.0 && (d < 0.0) == (r > 0.0) { toward_zero32(r) } else { r };
        let ex = match op {
            FOp::Fadd | FOp::Fsub | FOp::Fmul => {
                let (a, b) = (self.fr(n), self.fr(m));
                if !(plain(a) && plain(b)) {
                    return false;
                }
                let r = match op {
                    FOp::Fadd => a + b,
                    FOp::Fsub => a - b,
                    _ => a * b,
                };
                if !r.is_normal() {
                    return false;
                }
                // The exact result less `r` (zero or not, and its sign): a single-precision
                // product is exact in f64; a sum's as `inexact` has it.
                let d = if op == FOp::Fmul {
                    a as f64 * b as f64 - r as f64
                } else {
                    let (a, b) = (a as f64, if op == FOp::Fsub { -(b as f64) } else { b as f64 });
                    let s = a + b;
                    let bb = s - a;
                    (s - r as f64) + ((a - (s - bb)) + (b - bb))
                };
                let r = mode(r, d);
                // (The smallest normal, stepped toward zero, is a denormal.)
                if !r.is_normal() {
                    return false;
                }
                self.set_fr(n, r);
                if d != 0.0 { FI } else { 0 }
            }
            FOp::Fmac => {
                let (a, b, c) = (self.fr(0), self.fr(m), self.fr(n));
                if !(plain(a) && plain(b) && plain(c)) {
                    return false;
                }
                let r = a.mul_add(b, c);
                if !r.is_normal() {
                    return false;
                }
                // As fp_status: the sum's error by two-sum on the exact product.
                let p = a as f64 * b as f64;
                let s = p + c as f64;
                let bb = s - p;
                let e = (p - (s - bb)) + (c as f64 - bb);
                let d = (s - r as f64) + e;
                let r = mode(r, d);
                if !r.is_normal() {
                    return false;
                }
                self.set_fr(n, r);
                if d != 0.0 { FI } else { 0 }
            }
            FOp::FcmpEq | FOp::FcmpGt => {
                let (a, b) = (self.fr(n), self.fr(m));
                if !(plain(a) && plain(b)) {
                    return false;
                }
                self.set_t(if op == FOp::FcmpEq { a == b } else { a > b });
                0
            }
            FOp::Float => {
                // An integer makes no denormal and no NaN; inexact past 24 bits.
                let v = self.fpul as i32;
                let r = v as f32;
                let d = v as f64 - r as f64;
                self.set_fr(n, mode(r, d));
                if d != 0.0 { FI } else { 0 }
            }
            FOp::Ftrc => {
                // In range (out of it is an invalid operation: the slow path's).
                let x = self.fr(m);
                if !plain(x) || !(-2147483648.0..2147483648.0).contains(&(x as f64)) {
                    return false;
                }
                self.fpul = f2i(x as f64);
                0
            }
            FOp::Fipr | FOp::Ftrv => {
                if if op == FOp::Fipr { self.fipr_usual(n, m) } else { self.ftrv_usual(n) } {
                    return true;
                }
                let (rows, k) = if op == FOp::Fipr { ([self.fipr_rows(n, m); 4], 1) } else { (self.ftrv_rows(n), 4) };
                let mut out = [0f32; 4];
                let mut ex = 0;
                let mut clean = true;
                for i in 0..k {
                    let (x, y) = rows[i];
                    clean &= x.iter().chain(&y).all(|&v| plain(v));
                    let (r, e) = self.dot_row(x, y);
                    clean &= plain(r);
                    out[i] = r;
                    ex |= e;
                }
                // Operands and results all normal or zero leave the denormal notes and the
                // NaN rewrite nothing to do; otherwise the slow path's steps, in its order.
                if !clean {
                    self.note_denormals(op, n, m, false, false);
                }
                let first = if op == FOp::Fipr { n * 4 + 3 } else { n * 4 };
                for (i, &r) in out[..k].iter().enumerate() {
                    self.set_fr(first + i as u8, r);
                }
                if !clean {
                    self.canonical_nan(op, n, false);
                }
                self.fpscr = (self.fpscr & !(0x3F << 12)) | ex << 12 | ex << 2 | (self.fpscr & (0x1F << 2));
                if !clean {
                    self.note_denormals(op, n, m, false, true);
                }
                return true;
            }
            _ => return false,
        };
        self.fpscr = (self.fpscr & !(0x3F << 12)) | ex << 12 | ex << 2 | (self.fpscr & (0x1F << 2));
        true
    }

    /// FADD FSUB FMUL FDIV FSQRT (either precision) and FMAC (single) on the host's SSE
    /// unit, under FPSCR's rounding and DN modes ([`super::host_fp`]). Taken only when no
    /// operand is a NaN or infinity and the host raised nothing but inexact, and the
    /// result is not a denormal: then the full path's value and status are the host's,
    /// and its denormal notes see nothing (an operand denormal with DN = 0 raises the
    /// host's DE; with DN = 1 both treat it as zero). A result of the largest finite
    /// value is left to the full path too: rounding toward zero, an exact result less
    /// than an ulp beyond it is no overflow to the host (IEEE), but the full path flags
    /// O wherever rounding to nearest would overflow, and the console is unmeasured there.
    #[cfg(target_arch = "x86_64")]
    fn host_arith(&mut self, op: FOp, n: u8, m: u8) -> bool {
        use super::host_fp::{self as h, Op};
        let pr = self.fpscr & fpscr::PR != 0;
        let csr = h::mxcsr(self.fpscr & fpscr::RM != 0, self.fpscr & fpscr::DN != 0);
        const BAD: u32 = h::IE | h::DE | h::ZE | h::OE | h::UE;
        let hop = match op {
            FOp::Fadd => Op::Add,
            FOp::Fsub => Op::Sub,
            FOp::Fmul => Op::Mul,
            FOp::Fdiv => Op::Div,
            FOp::Fsqrt => Op::Sqrt,
            _ => Op::Add,
        };
        let flags = if pr {
            if op == FOp::Fmac {
                return false;
            }
            let special = |x: f64| !x.is_finite();
            let (a, b) = (self.dr(n), self.dr(m));
            let (a, b) = if op == FOp::Fsqrt { (a, a) } else { (a, b) };
            if special(a) || special(b) {
                return false;
            }
            let (r, flags) = h::f64_op(hop, a, b, csr);
            if flags & BAD != 0 || r.is_subnormal() || r.abs() == f64::MAX {
                return false;
            }
            if matches!(op, FOp::Fdiv | FOp::Fsqrt) { self.set_dr_div(n, r) } else { self.set_dr(n, r) }
            flags
        } else {
            let special = |x: f32| !x.is_finite();
            let (r, flags) = if op == FOp::Fmac {
                let (a, b, c) = (self.fr(0), self.fr(m), self.fr(n));
                if special(a) || special(b) || special(c) || !h::has_fma() {
                    return false;
                }
                h::f32_fma(a, b, c, csr)
            } else {
                let (a, b) = (self.fr(n), self.fr(m));
                let (a, b) = if op == FOp::Fsqrt { (a, a) } else { (a, b) };
                if special(a) || special(b) {
                    return false;
                }
                h::f32_op(hop, a, b, csr)
            };
            if flags & BAD != 0 || r.is_subnormal() || r.abs() == f32::MAX {
                return false;
            }
            self.set_fr(n, r);
            flags
        };
        let ex = if flags & h::PE != 0 { FI } else { 0 };
        self.fpscr = (self.fpscr & !(0x3F << 12)) | ex << 12 | ex << 2 | (self.fpscr & (0x1F << 2));
        // A double written to an odd register can read back as a denormal (`dr`).
        self.note_denormals(op, n, m, pr, true);
        true
    }

    /// Every FPU instruction in full: denormal notes, status, exceptions, the operation.
    pub(super) fn exec_fpu_slow<B: Bus>(&mut self, bus: &mut B, op: FOp, n: u8, m: u8) -> Result<(), Exc> {
        let pr = self.fpscr & fpscr::PR != 0;
        self.note_denormals(op, n, m, pr, false);
        let status = self.fp_status(op, n, m, pr);
        if self.faults && self.sr & sr::FD == 0 {
            // An enabled exception, or an unimplemented operation (a denormal operand with
            // DN = 0, FPU error), stops the instruction before it writes anything. The cause
            // field changes and, measured on the console (sc_fe_*), the flags accumulate
            // as well; the FPU error has no flag bit.
            // The console also traps before knowing the result: FADD FSUB FMUL FDIV FMAC
            // whenever the I, U or O enable is set, FSQRT and FLOAT whenever I is, with
            // the operation's real exceptions (often none) in the cause field (exact
            // operations under each enable, exc_suite sc_fx_*, 2026-11-29).
            let enables = (self.fpscr >> 7) & 0x1F;
            let early = match op {
                FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fmac => enables & (FI | FU | FO) != 0,
                FOp::Fsqrt | FOp::Float => enables & FI != 0,
                _ => false,
            };
            // The FPU error comes only from these, and an invalid operation or a division
            // by zero takes precedence over it (sw_fpudn: a denormal and an sNaN give V and
            // the default NaN, with a quiet NaN that NaN, a denormal over zero gives Z and
            // infinity, a denormal and infinity still traps; FCMP, FTRC, FIPR
            // and FTRV use a denormal as it is).
            let e_op = matches!(
                op,
                FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fmac | FOp::Fsqrt | FOp::Fsrra | FOp::Fcnvsd | FOp::Fcnvds
            );
            let cause = if e_op
                && status.is_some_and(|ex| ex & (FV | FZ) == 0)
                && !self.nan_operand(op, n, m, pr)
                && self.denormal_operand(op, n, m, pr)
            {
                Some(FE)
            } else if let Some(ex) = status.filter(|ex| ex & enables != 0) {
                Some(ex)
            } else if early && status.is_some() {
                status
            } else {
                None
            };
            if let Some(c) = cause {
                self.fpscr = (self.fpscr & !(0x3F << 12)) | c << 12 | (c & 0x1F) << 2;
                return Err(Exc::new(expevt::FPU_EXC));
            }
        }
        self.exec_fpu_inner(bus, op, n, m)?;
        self.canonical_nan(op, n, pr);
        if let Some(ex) = status {
            self.fpscr = (self.fpscr & !(0x3F << 12)) | ex << 12 | ex << 2 | (self.fpscr & (0x1F << 2));
        }
        self.note_denormals(op, n, m, self.fpscr & fpscr::PR != 0, true);
        Ok(())
    }

    fn exec_fpu_inner<B: Bus>(&mut self, bus: &mut B, op: FOp, n: u8, m: u8) -> Result<(), Exc> {
        if self.faults && self.sr & sr::FD != 0 {
            return Err(Exc::new(expevt::FPU_DISABLED));
        }
        let pr = self.fpscr & fpscr::PR != 0;
        let sz = self.fpscr & fpscr::SZ != 0;
        let rz = self.fpscr & fpscr::RM != 0;
        let nan = |r: f64| if r.is_nan() { f64::from_bits(NAN64) } else { r };
        // With PR = 1 nothing in the FPU space is illegal on the console (sw_fpu, 2026-11-29):
        // odd register numbers read and write as `dr`/`set_dr` say, FMAC FSRRA FIPR FTRV
        // FSCA do nothing, FLDI0/FLDI1 load a single as with PR = 0.
        if pr && matches!(op, FOp::Fmac | FOp::Fsrra | FOp::Fipr | FOp::Ftrv | FOp::Fsca | FOp::Fimac) {
            return Ok(());
        }
        match op {
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv => {
                if pr {
                    let (a, b) = (self.dn64(self.dr(n)), self.dn64(self.dr(m)));
                    let r = if rz {
                        rz64(op, a, b)
                    } else {
                        match op {
                            FOp::Fadd => a + b,
                            FOp::Fsub => a - b,
                            FOp::Fmul => a * b,
                            _ => a / b,
                        }
                    };
                    let r = nan(self.dn64(r));
                    if op == FOp::Fdiv { self.set_dr_div(n, r) } else { self.set_dr(n, r) }
                } else {
                    let (a, b) = (self.dn32(self.fr(n)), self.dn32(self.fr(m)));
                    let r = if rz {
                        rz32(op, a, b)
                    } else {
                        match op {
                            FOp::Fadd => a + b,
                            FOp::Fsub => a - b,
                            FOp::Fmul => a * b,
                            _ => a / b,
                        }
                    };
                    self.set_fr(n, self.dn32(r));
                }
            }
            FOp::FcmpEq | FOp::FcmpGt => {
                // DN = 1 compares a denormal as zero (sw_fpudn: 0x00000001 == 0x80400000).
                let t = if pr {
                    let (a, b) = (self.dn64(self.dr(n)), self.dn64(self.dr(m)));
                    if op == FOp::FcmpEq { a == b } else { a > b }
                } else {
                    let (a, b) = (self.dn32(self.fr(n)), self.dn32(self.fr(m)));
                    if op == FOp::FcmpEq { a == b } else { a > b }
                };
                self.set_t(t);
            }
            FOp::Fmac => {
                let (a, b, c) = (self.dn32(self.fr(0)), self.dn32(self.fr(m)), self.dn32(self.fr(n)));
                let r = if self.fpscr & fpscr::RM != 0 { fmac_rz(a, b, c) } else { a.mul_add(b, c) };
                self.set_fr(n, self.dn32(r));
            }
            FOp::FmovRR => {
                if sz {
                    let v = self.pair_get(m);
                    self.pair_set(n, v);
                } else {
                    let v = self.frb(m);
                    self.set_frb(n, v);
                }
            }
            FOp::FmovLoad | FOp::FmovLoadInc | FOp::FmovLoadR0 => {
                // FMOV @Rm,FRn: here n is the FP register and m the address register.
                let base = self.r[m as usize];
                let a = if op == FOp::FmovLoadR0 { base.wrapping_add(self.r[0]) } else { base };
                self.user_check(a, false)?;
                if sz {
                    // A 64-bit transfer needs an 8-byte aligned address (measured on the
                    // console: FMOV FRm,@Rn with SZ=1 faults on a 4-aligned address).
                    if self.faults && a & 7 != 0 {
                        return Err(Exc::addr(expevt::ADDR_ERR_READ, a));
                    }
                    self.xlat(bus, a, super::mmu::Access::Read)?;
                    let v = bus.read64(a);
                    self.pair_set(n, v);
                    if op == FOp::FmovLoadInc {
                        self.r[m as usize] = base.wrapping_add(8);
                    }
                } else {
                    if self.faults && a & 3 != 0 {
                        return Err(Exc::addr(expevt::ADDR_ERR_READ, a));
                    }
                    self.xlat(bus, a, super::mmu::Access::Read)?;
                    let v = bus.read32(a);
                    self.set_frb(n, v);
                    if op == FOp::FmovLoadInc {
                        self.r[m as usize] = base.wrapping_add(4);
                    }
                }
            }
            FOp::FmovStore | FOp::FmovStoreDec | FOp::FmovStoreR0 => {
                // FMOV FRm,@Rn: n is the address register, m the FP register.
                let base = self.r[n as usize];
                let width = if sz { 8 } else { 4 };
                let a = match op {
                    FOp::FmovStoreDec => base.wrapping_sub(width),
                    FOp::FmovStoreR0 => base.wrapping_add(self.r[0]),
                    _ => base,
                };
                self.user_check(a, true)?;
                if self.faults && a & (width - 1) != 0 {
                    return Err(Exc::addr(expevt::ADDR_ERR_WRITE, a));
                }
                self.xlat(bus, a, super::mmu::Access::Write)?;
                if sz {
                    let v = self.pair_get(m);
                    bus.write64(a, v);
                } else {
                    let v = self.frb(m);
                    bus.write32(a, v);
                }
                if op == FOp::FmovStoreDec {
                    self.r[n as usize] = a;
                }
            }
            FOp::Fsts => self.set_frb(n, self.fpul),
            FOp::Flds => self.fpul = self.frb(m),
            FOp::Float => {
                let v = self.fpul as i32;
                if pr {
                    self.set_dr(n, v as f64);
                } else {
                    let r = v as f32;
                    // Round to zero: the nearest float may lie beyond the integer.
                    let r = if rz && (r as f64).abs() > (v as f64).abs() { toward_zero32(r) } else { r };
                    self.set_fr(n, r);
                }
            }
            FOp::Ftrc => {
                self.fpul = if pr {
                    f2i(self.dr(m))
                } else {
                    f2i(self.fr(m) as f64)
                };
            }
            FOp::Fneg | FOp::Fabs => {
                // Sign-bit operations; a double's sign lives in the even (high) register.
                let b = self.frb(n);
                self.set_frb(n, if op == FOp::Fneg { b ^ 0x8000_0000 } else { b & 0x7FFF_FFFF });
            }
            FOp::Fsqrt => {
                if pr {
                    let a = self.dn64(self.dr(n));
                    let r = if rz { rz64(op, a, 0.0) } else { a.sqrt() };
                    self.set_dr_div(n, nan(self.dn64(r)));
                } else {
                    let a = self.dn32(self.fr(n));
                    let r = if rz { rz32(op, a, 0.0) } else { a.sqrt() };
                    self.set_fr(n, self.dn32(r));
                }
            }
            FOp::Fsrra => {
                // Measured (fp_sweep, 2026-12-09): a positive normal input from the console's
                // tables ([`fsrra`]); +0 and -0 (or a denormal under DN) give infinity of
                // their sign, +infinity gives +0, and a NaN or a negative number the
                // console's quiet NaN. (A denormal without DN does not get here: FPU error.)
                let a = self.dn32(self.fr(n));
                let r = if a.is_nan() || a < 0.0 {
                    f32::from_bits(0x7FBF_FFFF)
                } else if a == 0.0 {
                    f32::INFINITY.copysign(a)
                } else if a.is_infinite() {
                    0.0
                } else {
                    f32::from_bits(fsrra(a.to_bits(), self.fpscr & fpscr::RM != 0))
                };
                self.set_fr(n, r);
            }
            FOp::Fldi0 | FOp::Fldi1 => {
                self.set_fr(n, if op == FOp::Fldi0 { 0.0 } else { 1.0 });
            }
            FOp::Fcnvsd => {
                if !pr {
                    // The console does not trap here: it writes FRn with a value that is
                    // not understood (sw_fcnv, 2026-11-29: it depends on FRn's group of
                    // four and on FRn), and flags inexact. Not reproduced: FRn is left
                    // as it was, only the flag is set (fp_status).
                    return Ok(());
                }
                let x = self.dn32(f32::from_bits(self.fpul));
                self.set_dr(n, nan(x as f64));
            }
            FOp::Fcnvds => {
                if !pr {
                    // As FCNVSD with PR = 0: no trap on the console, FPUL gets a value not
                    // reproduced here (left as it was); inexact is flagged.
                    return Ok(());
                }
                let d = self.dn64(self.dr(m));
                let mut r = d as f32;
                if rz && r.is_finite() && (r as f64).abs() > d.abs() {
                    r = toward_zero32(r);
                }
                self.fpul = if r.is_nan() { NAN32 } else { self.dn32(r).to_bits() };
            }
            FOp::Fipr => {
                let (x, y) = self.fipr_rows(n, m);
                self.set_fr(n * 4 + 3, self.dot_row(x, y).0);
            }
            FOp::Ftrv => {
                let v = n * 4;
                let out = self.ftrv_rows(n).map(|(x, y)| self.dot_row(x, y).0);
                for (i, o) in out.iter().enumerate() {
                    self.set_fr(v + i as u8, *o);
                }
            }
            FOp::Fimac => {
                let r = self.frb(n).wrapping_add(self.frb(0).wrapping_mul(self.frb(m)));
                self.set_frb(n, r);
            }
            FOp::Fsca => {
                let (a, rz) = (self.fpul as u16, self.fpscr & fpscr::RM != 0);
                self.set_frb(n, fsca_sin(a, rz));
                self.set_frb(n + 1, fsca_sin(a.wrapping_add(0x4000), rz));
            }
            FOp::Frchg => self.fpscr ^= fpscr::FR,
            FOp::Fschg => self.fpscr ^= fpscr::SZ,
        }
        Ok(())
    }
}

// ---- FPSCR cause and flag bits ----
//
// Each arithmetic FPU operation replaces the cause field (FPSCR bits 16:12) with
// the exceptions it raised and ORs them into the flag field (bits 6:2). The enable
// bits and the FPU exception they would raise are not modelled. Layout of the
// five-bit status: I = 1, U = 2, O = 4, Z = 8, V = 16 (same order in both fields).
const FI: u32 = 1;
const FU: u32 = 2;
const FO: u32 = 4;
const FZ: u32 = 8;
const FV: u32 = 16;
/// FPU error (cause bit 17): unimplemented operation, never maskable.
const FE: u32 = 32;

// On the SH-4 the "quiet" bit is inverted from IEEE: the default NaN 0x7FBFFFFF is quiet,
// and a NaN with mantissa bit 22 set (0x7FC00000) is signalling (measured: it raises V).
fn snan32(x: f32) -> bool {
    x.is_nan() && x.to_bits() & 0x0040_0000 != 0
}

fn snan64(x: f64) -> bool {
    x.is_nan() && x.to_bits() & 0x0008_0000_0000_0000 != 0
}

/// Whether `a op b` is inexact, given its correctly rounded result `r` (as f64).
/// All terms are exact in f64 for single-precision operands; for double precision the
/// fused multiply-add and two-sum give the error.
fn inexact(op: FOp, a: f64, b: f64, r: f64) -> bool {
    match op {
        FOp::Fadd | FOp::Fsub => {
            let b = if op == FOp::Fsub { -b } else { b };
            let s = a + b;
            let bb = s - a;
            let e = (a - (s - bb)) + (b - bb);
            (s - r) + e != 0.0
        }
        // Compared exactly on the mantissas: a residual by fused multiply-add underflows
        // when the result is tiny (sw_fpudn: a double FMUL to zero, a double FDIV near
        // 2^-1012, both inexact on the console).
        FOp::Fmul => a != 0.0 && b != 0.0 && exact(a) * exact(b) != exact(r),
        FOp::Fdiv => a != 0.0 && exact(r) * exact(b) != exact(a),
        _ => exact(r) * exact(r) != exact(a),
    }
}

/// A finite double as an odd mantissa and a binary exponent (zero as (0, 0)), so that
/// products of two compare exactly.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Exact(u128, i32);

fn exact(x: f64) -> Exact {
    let bits = x.to_bits();
    let (field, frac) = (((bits >> 52) & 0x7FF) as i32, (bits & ((1 << 52) - 1)) as u128);
    let (m, e) = if field == 0 { (frac, -1074) } else { (frac | 1 << 52, field - 1075) };
    if m == 0 {
        return Exact(0, 0);
    }
    let tz = m.trailing_zeros();
    Exact(m >> tz, e + tz as i32)
}

impl std::ops::Mul for Exact {
    type Output = Exact;
    fn mul(self, o: Exact) -> Exact {
        if self.0 == 0 || o.0 == 0 { Exact(0, 0) } else { Exact(self.0 * o.0, self.1 + o.1) }
    }
}

impl Cpu {
    /// FIPR FVm,FVn's two vectors.
    fn fipr_rows(&self, n: u8, m: u8) -> ([f32; 4], [f32; 4]) {
        ([0, 1, 2, 3].map(|i| self.fr(n * 4 + i)), [0, 1, 2, 3].map(|i| self.fr(m * 4 + i)))
    }

    /// FTRV XMTRX,FVn's four rows, each with FVn. XMTRX is column-major in XF0..XF15:
    /// element (row i, column j) is XF[i + 4j].
    fn ftrv_rows(&self, n: u8) -> [([f32; 4], [f32; 4]); 4] {
        let x = [0, 1, 2, 3].map(|j| self.fr(n * 4 + j));
        [0u8, 1, 2, 3].map(|i| ([0u8, 1, 2, 3].map(|j| self.xf(i + 4 * j)), x))
    }

    /// One FIPR/FTRV sum and its exceptions. Measured (sw_fpudn, sw_fptiny, 2026-11-29):
    /// - no FPU error for a denormal, with either DN;
    /// - a denormal counts as zero for infinity x zero only with DN = 1, but the products
    ///   use its value with either;
    /// - a row with a NaN gives the default NaN and flags nothing but V for an sNaN;
    /// - a sum below the smallest normal raises U and I; it is the denormal it rounds to
    ///   with DN = 0, a zero of its sign with DN = 1, and +0 in both if it rounds to zero;
    /// - inexact otherwise always, rounding as FPSCR.RM says.
    fn dot_row(&self, x: [f32; 4], y: [f32; 4]) -> (f32, u32) {
        let dn = self.fpscr & fpscr::DN != 0;
        let rz = self.fpscr & fpscr::RM != 0;
        let zero = |v: f32| v == 0.0 || (dn && v.is_subnormal());
        let pairs = || x.iter().copied().zip(y.iter().copied());
        // Normal or zero operands (the usual case) have no NaN, infinity or denormal to
        // look for, and products too small to overflow the f64 sum.
        let plain = |v: &f32| v.is_normal() || *v == 0.0;
        if x.iter().all(plain) && y.iter().all(plain) {
            return Self::dot_sum(x, y, pairs().map(|(a, b)| a as f64 * b as f64).sum(), dn, rz);
        }
        if pairs().any(|(a, b)| snan32(a) || snan32(b)) {
            return (f32::NAN, FV);
        }
        if pairs().any(|(a, b)| (zero(a) && b.is_infinite()) || (a.is_infinite() && zero(b))) {
            return (f32::NAN, FV);
        }
        if pairs().any(|(a, b)| a.is_nan() || b.is_nan()) {
            return (f32::NAN, 0);
        }
        let s: f64 = pairs().map(|(a, b)| a as f64 * b as f64).sum();
        if s.is_nan() {
            return (f32::NAN, FV);
        }
        if s.is_infinite() {
            return (s as f32, 0);
        }
        Self::dot_sum(x, y, s, dn, rz)
    }

    /// A finite FIPR/FTRV sum `s` (exact in f64 but for rounding) and its exceptions.
    fn dot_sum(x: [f32; 4], y: [f32; 4], s: f64, dn: bool, rz: bool) -> (f32, u32) {
        if s != 0.0 && s.abs() < f32::MIN_POSITIVE as f64 {
            let r = s as f32;
            let r = if rz && (r as f64).abs() > s.abs() { toward_zero32(r) } else { r };
            let r = if r == 0.0 { 0.0 } else if dn { 0f32.copysign(r) } else { r };
            return (r, FU | FI);
        }
        let r = dot4(x, y, rz);
        (r, if r.is_infinite() { FO | FI } else { FI })
    }

    /// Status of `a op b` (I/U/O/Z/V). `rn` is the round-to-nearest result, `tiny_below` the
    /// smallest normal of the format.
    fn arith_status(op: FOp, a: f64, b: f64, sn: bool, rn: f64, r: f64, tiny_below: f64, dn: bool) -> u32 {
        if sn {
            return FV;
        }
        if a.is_nan() || b.is_nan() {
            return 0;
        }
        match op {
            FOp::Fadd | FOp::Fsub => {
                let b = if op == FOp::Fsub { -b } else { b };
                if a.is_infinite() && b.is_infinite() && a.is_sign_positive() != b.is_sign_positive() {
                    return FV;
                }
            }
            FOp::Fmul => {
                if (a == 0.0 && b.is_infinite()) || (a.is_infinite() && b == 0.0) {
                    return FV;
                }
            }
            FOp::Fdiv => {
                if (a == 0.0 && b == 0.0) || (a.is_infinite() && b.is_infinite()) {
                    return FV;
                }
                if b == 0.0 && a.is_finite() {
                    return FZ;
                }
            }
            _ => {
                if a < 0.0 {
                    return FV;
                }
            }
        }
        if !(a.is_finite() && b.is_finite()) {
            return 0;
        }
        if rn.is_infinite() {
            return FO | FI;
        }
        // With DN = 1 a result in the denormal range is flushed to zero: underflow and
        // inexact even when the denormal itself was exact (sc_fe_underflow on the console).
        if dn && r != 0.0 && r.abs() < tiny_below {
            return FU | FI;
        }
        if inexact(op, a, b, r) {
            return FI | if r.abs() < tiny_below { FU } else { 0 };
        }
        0
    }

    /// The exceptions the operation is about to raise, or `None` for operations that
    /// leave the cause and flag fields alone. Called before the operation executes.
    pub(super) fn fp_status(&self, op: FOp, n: u8, m: u8, pr: bool) -> Option<u32> {
        let rz = self.fpscr & fpscr::RM != 0;
        match op {
            FOp::Fadd | FOp::Fsub | FOp::Fmul | FOp::Fdiv | FOp::Fsqrt => {
                let sq = op == FOp::Fsqrt;
                if pr {
                    let (a, b) = (self.dn64(self.dr(n)), if sq { 0.0 } else { self.dn64(self.dr(m)) });
                    let sn = snan64(a) || snan64(b);
                    let rn = match op {
                        FOp::Fadd => a + b,
                        FOp::Fsub => a - b,
                        FOp::Fmul => a * b,
                        FOp::Fdiv => a / b,
                        _ => a.sqrt(),
                    };
                    let r = if rz { rz64(op, a, b) } else { rn };
                    Some(Self::arith_status(op, a, b, sn, rn, r, f64::MIN_POSITIVE, self.fpscr & fpscr::DN != 0))
                } else {
                    let (a, b) = (self.dn32(self.fr(n)), if sq { 0.0 } else { self.dn32(self.fr(m)) });
                    let sn = snan32(a) || snan32(b);
                    let rn = match op {
                        FOp::Fadd => a + b,
                        FOp::Fsub => a - b,
                        FOp::Fmul => a * b,
                        FOp::Fdiv => a / b,
                        _ => a.sqrt(),
                    };
                    let r = if rz { rz32(op, a, b) } else { rn };
                    Some(Self::arith_status(op, a as f64, b as f64, sn, rn as f64, r as f64, f32::MIN_POSITIVE as f64, self.fpscr & fpscr::DN != 0))
                }
            }
            FOp::FcmpEq | FOp::FcmpGt => {
                let (nan, sn) = if pr {
                    let (a, b) = (self.dr(n), self.dr(m));
                    (a.is_nan() || b.is_nan(), snan64(a) || snan64(b))
                } else {
                    let (a, b) = (self.fr(n), self.fr(m));
                    (a.is_nan() || b.is_nan(), snan32(a) || snan32(b))
                };
                Some(if (op == FOp::FcmpGt && nan) || sn { FV } else { 0 })
            }
            FOp::Fmac if !pr => {
                let (a, b, c) = (self.dn32(self.fr(0)), self.dn32(self.fr(m)), self.dn32(self.fr(n)));
                if snan32(a) || snan32(b) || snan32(c) {
                    return Some(FV);
                }
                if a.is_nan() || b.is_nan() || c.is_nan() {
                    return Some(0);
                }
                if (a == 0.0 && b.is_infinite()) || (a.is_infinite() && b == 0.0) {
                    return Some(FV);
                }
                let prod_inf = a.is_infinite() || b.is_infinite();
                if prod_inf && c.is_infinite() && (a.is_sign_positive() == b.is_sign_positive()) != c.is_sign_positive() {
                    return Some(FV);
                }
                if prod_inf || c.is_infinite() {
                    return Some(0);
                }
                let r = a.mul_add(b, c);
                if r.is_infinite() {
                    return Some(FO | FI);
                }
                // With DN = 1 a result in the denormal range is flushed: U and I even when
                // exact (sw_fptiny; with DN = 0 the exact denormal is written, no flags).
                if self.fpscr & fpscr::DN != 0 && r != 0.0 && r.abs() < f32::MIN_POSITIVE {
                    return Some(FU | FI);
                }
                let p = a as f64 * b as f64;
                let s = p + c as f64;
                let bb = s - p;
                let e = (p - (s - bb)) + (c as f64 - bb);
                Some(if (s - r as f64) + e != 0.0 {
                    FI | if r.abs() < f32::MIN_POSITIVE { FU } else { 0 }
                } else {
                    0
                })
            }
            FOp::Fsrra if !pr => {
                let a = self.dn32(self.fr(n));
                Some(if snan32(a) || a < 0.0 {
                    FV
                } else if a.is_nan() || a.is_infinite() {
                    0
                } else if a == 0.0 {
                    FZ
                } else {
                    // Always inexact, even for exact powers of four (measured).
                    FI
                })
            }
            FOp::Fsca if !pr => Some(FI),
            FOp::Fipr if !pr => {
                let (x, y) = self.fipr_rows(n, m);
                Some(self.dot_row(x, y).1)
            }
            FOp::Ftrv if !pr => Some(self.ftrv_rows(n).iter().fold(0, |ex, &(x, y)| ex | self.dot_row(x, y).1)),
            FOp::Float => {
                let v = self.fpul as i32;
                Some(if !pr && (v as f32) as f64 != v as f64 { FI } else { 0 })
            }
            FOp::Fcnvds if pr => {
                let d = self.dn64(self.dr(m));
                if snan64(d) {
                    return Some(FV);
                }
                if d.is_nan() || d.is_infinite() {
                    return Some(0);
                }
                let r = d as f32;
                Some(if r.is_infinite() {
                    FO | FI
                } else if r as f64 != d {
                    FI | if r.abs() < f32::MIN_POSITIVE { FU } else { 0 }
                } else {
                    0
                })
            }
            FOp::Fcnvsd if pr => Some(if snan32(self.dn32(f32::from_bits(self.fpul))) { FV } else { 0 }),
            // PR = 0: the console flags inexact (most cases in sw_fcnv; the value is not modelled)
            FOp::Fcnvsd | FOp::Fcnvds => Some(FI),
            FOp::Ftrc => {
                let x = if pr { self.dr(m) } else { self.fr(m) as f64 };
                // Invalid when the truncated value is out of range: -2147483648.9 is not
                // (it truncates to -2^31), -2147483649 is (ftrc_d, 2026-12-09).
                Some(if x.is_nan() || x >= 2147483648.0 || x <= -2147483649.0 { FV } else { 0 })
            }
            _ => None,
        }
    }
}
