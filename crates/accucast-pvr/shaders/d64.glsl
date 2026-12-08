// IEEE 754 binary64 arithmetic in 64-bit integers, round to nearest even, for GPUs
// without shaderFloat64. The PVR model's datapath is written as f64 with explicit
// truncations (src/isp.rs, src/tsp.rs, and render.comp per sample); computing the same
// operations bit for bit here keeps the GPU renderer equal to it by construction.
//
// Add, subtract, multiply and the packing/rounding follow Berkeley SoftFloat 3e
// (John R. Hauser, BSD-3-Clause; its notice below and in NOTICE), round-near-even paths
// only. Division is a plain
// restoring long division with a sticky bit, which gives the same correctly rounded
// result. NaN results follow x86 SSE, as Rust's f64 does on the host: a NaN operand
// is returned quieted (the first if both are NaN), an invalid operation gives the
// default NaN 0xFFF8000000000000.
//
// Checked against the host's f64 by `cargo test -p accucast-pvr d64` (random and edge
// operands).

// The SoftFloat parts:
//
// License for Berkeley SoftFloat Release 3e
//
// John R. Hauser
// 2018 January 20
//
// The following applies to the whole of SoftFloat Release 3e as well as to
// each source file individually.
//
// Copyright 2011, 2012, 2013, 2014, 2015, 2016, 2017, 2018 The Regents of the
// University of California.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice,
//     this list of conditions, and the following disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright
//     notice, this list of conditions, and the following disclaimer in the
//     documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the University nor the names of its contributors
//     may be used to endorse or promote products derived from this software
//     without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS "AS IS", AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE, ARE
// DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
// ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

#ifndef D64_GLSL
#define D64_GLSL

#extension GL_EXT_shader_explicit_arithmetic_types_int64 : require
#extension GL_EXT_control_flow_attributes : require

#define D64_SIGN 0x8000000000000000UL
#define D64_NAN 0xFFF8000000000000UL
#define D64_ONE 0x3FF0000000000000UL

int d_exp(uint64_t a) { return int((a >> 52) & 0x7FFUL); }
uint64_t d_frac(uint64_t a) { return a & 0x000FFFFFFFFFFFFFUL; }
bool d_sign(uint64_t a) { return (a >> 63) != 0UL; }
uint64_t d_pack(bool s, int e, uint64_t sig) { return (s ? D64_SIGN : 0UL) + (uint64_t(e) << 52) + sig; }
bool d_isnan(uint64_t a) { return (a & 0x7FFFFFFFFFFFFFFFUL) > 0x7FF0000000000000UL; }
bool d_isinf(uint64_t a) { return (a & 0x7FFFFFFFFFFFFFFFUL) == 0x7FF0000000000000UL; }
bool d_isfinite(uint64_t a) { return d_exp(a) != 0x7FF; }
bool d_iszero(uint64_t a) { return (a & 0x7FFFFFFFFFFFFFFFUL) == 0UL; }
uint64_t d_neg(uint64_t a) { return a ^ D64_SIGN; }
uint64_t d_abs(uint64_t a) { return a & ~D64_SIGN; }

int d_clz(uint64_t a) {
    uint hi = uint(a >> 32), lo = uint(a);
    if (hi != 0u) return 31 - findMSB(hi);
    if (lo != 0u) return 63 - findMSB(lo);
    return 64;
}

uint64_t d_jam(uint64_t a, int dist) {
    if (dist <= 0) return a;
    if (dist < 63) return (a >> dist) | uint64_t((a << (64 - dist)) != 0UL);
    return uint64_t(a != 0UL);
}

uint64_t d_propagate(uint64_t a, uint64_t b) {
    if (d_isnan(a)) return a | 0x0008000000000000UL;
    return b | 0x0008000000000000UL;
}

// SoftFloat's roundPackToF64: sig has its leading one at bit 62 (or lower for a
// subnormal result), exp is the biased exponent less one.
uint64_t d_round_pack(bool s, int e, uint64_t sig) {
    uint roundBits = uint(sig & 0x3FFUL);
    if (uint(e) >= 0x7FDu) {
        if (e < 0) {
            sig = d_jam(sig, -e);
            e = 0;
            roundBits = uint(sig & 0x3FFUL);
        } else if (e > 0x7FD || sig + 0x200UL >= 0x8000000000000000UL) {
            return d_pack(s, 0x7FF, 0UL);
        }
    }
    sig = (sig + 0x200UL) >> 10;
    if (roundBits == 0x200u) sig &= ~1UL;
    if (sig == 0UL) e = 0;
    return d_pack(s, e, sig);
}

uint64_t d_norm_round_pack(bool s, int e, uint64_t sig) {
    int shift = d_clz(sig) - 1;
    e -= shift;
    if (shift >= 10 && uint(e) < 0x7FDu) return d_pack(s, sig != 0UL ? e : 0, sig << (shift - 10));
    return d_round_pack(s, e, sig << shift);
}

uint64_t d_add_mags(uint64_t a, uint64_t b, bool s) {
    int ea = d_exp(a), eb = d_exp(b);
    uint64_t sa = d_frac(a), sb = d_frac(b);
    int diff = ea - eb;
    int ez;
    uint64_t sz;
    if (diff == 0) {
        if (ea == 0) return a + sb;
        if (ea == 0x7FF) return (sa | sb) != 0UL ? d_propagate(a, b) : a;
        ez = ea;
        sz = (0x0020000000000000UL + sa + sb) << 9;
    } else {
        sa <<= 9;
        sb <<= 9;
        if (diff < 0) {
            if (eb == 0x7FF) return sb != 0UL ? d_propagate(a, b) : d_pack(s, 0x7FF, 0UL);
            ez = eb;
            sa = ea != 0 ? sa + 0x2000000000000000UL : sa << 1;
            sa = d_jam(sa, -diff);
        } else {
            if (ea == 0x7FF) return sa != 0UL ? d_propagate(a, b) : a;
            ez = ea;
            sb = eb != 0 ? sb + 0x2000000000000000UL : sb << 1;
            sb = d_jam(sb, diff);
        }
        sz = 0x2000000000000000UL + sa + sb;
        if (sz < 0x4000000000000000UL) {
            ez--;
            sz <<= 1;
        }
    }
    return d_round_pack(s, ez, sz);
}

uint64_t d_sub_mags(uint64_t a, uint64_t b, bool s) {
    int ea = d_exp(a), eb = d_exp(b);
    uint64_t sa = d_frac(a), sb = d_frac(b);
    int diff = ea - eb;
    if (diff == 0) {
        if (ea == 0x7FF) return (sa | sb) != 0UL ? d_propagate(a, b) : D64_NAN;
        int64_t sd = int64_t(sa) - int64_t(sb);
        if (sd == 0L) return 0UL;
        if (ea != 0) ea--;
        if (sd < 0L) {
            s = !s;
            sd = -sd;
        }
        int shift = d_clz(uint64_t(sd)) - 11;
        int ez = ea - shift;
        if (ez < 0) {
            shift = ea;
            ez = 0;
        }
        return d_pack(s, ez, uint64_t(sd) << shift);
    }
    sa <<= 10;
    sb <<= 10;
    int ez;
    uint64_t sz;
    if (diff < 0) {
        s = !s;
        if (eb == 0x7FF) return sb != 0UL ? d_propagate(a, b) : d_pack(s, 0x7FF, 0UL);
        sa += ea != 0 ? 0x4000000000000000UL : sa;
        sa = d_jam(sa, -diff);
        sb |= 0x4000000000000000UL;
        ez = eb;
        sz = sb - sa;
    } else {
        if (ea == 0x7FF) return sa != 0UL ? d_propagate(a, b) : a;
        sb += eb != 0 ? 0x4000000000000000UL : sb;
        sb = d_jam(sb, diff);
        sa |= 0x4000000000000000UL;
        ez = ea;
        sz = sa - sb;
    }
    return d_norm_round_pack(s, ez - 1, sz);
}

uint64_t d_add(uint64_t a, uint64_t b) {
    bool sa = d_sign(a), sb = d_sign(b);
    return sa == sb ? d_add_mags(a, b, sa) : d_sub_mags(a, b, sa);
}

uint64_t d_sub(uint64_t a, uint64_t b) {
    bool sa = d_sign(a), sb = d_sign(b);
    return sa == sb ? d_sub_mags(a, b, sa) : d_add_mags(a, b, sa);
}

// 64 x 64 -> high 64 bits, with a sticky bit for the low half.
uint64_t d_mul_hi_jam(uint64_t a, uint64_t b) {
    uint64_t a0 = a & 0xFFFFFFFFUL, a1 = a >> 32, b0 = b & 0xFFFFFFFFUL, b1 = b >> 32;
    uint64_t p00 = a0 * b0, p01 = a0 * b1, p10 = a1 * b0, p11 = a1 * b1;
    uint64_t mid = (p00 >> 32) + (p01 & 0xFFFFFFFFUL) + (p10 & 0xFFFFFFFFUL);
    uint64_t lo = (p00 & 0xFFFFFFFFUL) | (mid << 32);
    uint64_t hi = p11 + (p01 >> 32) + (p10 >> 32) + (mid >> 32);
    return hi | uint64_t(lo != 0UL);
}

// Normalise a subnormal significand: returns it with its leading one at bit 52 and
// sets e to the matching exponent.
uint64_t d_norm_sub(uint64_t sig, out int e) {
    int shift = d_clz(sig) - 11;
    e = 1 - shift;
    return sig << shift;
}

uint64_t d_mul(uint64_t a, uint64_t b) {
    int ea = d_exp(a), eb = d_exp(b);
    uint64_t sa = d_frac(a), sb = d_frac(b);
    bool s = d_sign(a) != d_sign(b);
    if (ea == 0x7FF) {
        if (sa != 0UL || (eb == 0x7FF && sb != 0UL)) return d_propagate(a, b);
        return (uint64_t(eb) | sb) == 0UL ? D64_NAN : d_pack(s, 0x7FF, 0UL);
    }
    if (eb == 0x7FF) {
        if (sb != 0UL) return d_propagate(a, b);
        return (uint64_t(ea) | sa) == 0UL ? D64_NAN : d_pack(s, 0x7FF, 0UL);
    }
    if (ea == 0) {
        if (sa == 0UL) return d_pack(s, 0, 0UL);
        sa = d_norm_sub(sa, ea);
    }
    if (eb == 0) {
        if (sb == 0UL) return d_pack(s, 0, 0UL);
        sb = d_norm_sub(sb, eb);
    }
    int ez = ea + eb - 0x3FF;
    sa = (sa | 0x0010000000000000UL) << 10;
    sb = (sb | 0x0010000000000000UL) << 11;
    uint64_t sz = d_mul_hi_jam(sa, sb);
    if (sz < 0x4000000000000000UL) {
        ez--;
        sz <<= 1;
    }
    return d_round_pack(s, ez, sz);
}

uint64_t d_div(uint64_t a, uint64_t b) {
    int ea = d_exp(a), eb = d_exp(b);
    uint64_t sa = d_frac(a), sb = d_frac(b);
    bool s = d_sign(a) != d_sign(b);
    if (ea == 0x7FF) {
        if (sa != 0UL) return d_propagate(a, b);
        if (eb == 0x7FF) return sb != 0UL ? d_propagate(a, b) : D64_NAN;
        return d_pack(s, 0x7FF, 0UL);
    }
    if (eb == 0x7FF) return sb != 0UL ? d_propagate(a, b) : d_pack(s, 0, 0UL);
    if (eb == 0) {
        if (sb == 0UL) return (uint64_t(ea) | sa) == 0UL ? D64_NAN : d_pack(s, 0x7FF, 0UL);
        sb = d_norm_sub(sb, eb);
    }
    if (ea == 0) {
        if (sa == 0UL) return d_pack(s, 0, 0UL);
        sa = d_norm_sub(sa, ea);
    }
    sa |= 0x0010000000000000UL;
    sb |= 0x0010000000000000UL;
    int ez = ea - eb + 0x3FE;
    if (sa < sb) {
        ez--;
        sa <<= 1;
    }
    // sa / sb is in [1, 2): 63 quotient bits put its leading one at bit 62.
    uint64_t q = 0UL, r = sa;
    // Kept rolled: unrolled, its 63 steps are inlined at every call site.
    [[dont_unroll]] for (int i = 0; i < 63; i++) {
        q <<= 1;
        if (r >= sb) {
            r -= sb;
            q |= 1UL;
        }
        r <<= 1;
    }
    return d_round_pack(s, ez, q | uint64_t(r != 0UL));
}

// IEEE comparisons (false when either is NaN; -0 == +0).
bool d_eq(uint64_t a, uint64_t b) {
    if (d_isnan(a) || d_isnan(b)) return false;
    return a == b || ((a | b) << 1) == 0UL;
}
bool d_lt(uint64_t a, uint64_t b) {
    if (d_isnan(a) || d_isnan(b)) return false;
    bool sa = d_sign(a), sb = d_sign(b);
    if (sa != sb) return sa && ((a | b) << 1) != 0UL;
    return a != b && (sa != (a < b));
}
bool d_le(uint64_t a, uint64_t b) {
    if (d_isnan(a) || d_isnan(b)) return false;
    bool sa = d_sign(a), sb = d_sign(b);
    if (sa != sb) return sa || ((a | b) << 1) == 0UL;
    return a == b || (sa != (a < b));
}
bool d_gt(uint64_t a, uint64_t b) { return d_lt(b, a); }
bool d_ge(uint64_t a, uint64_t b) { return d_le(b, a); }

// Rust's f64::min/max on x86-64: a NaN operand gives the other, two NaNs the first;
// equal operands (+0 and -0 included) give the second.
uint64_t d_min(uint64_t a, uint64_t b) { return d_isnan(b) ? a : d_isnan(a) ? b : (d_lt(a, b) ? a : b); }
uint64_t d_max(uint64_t a, uint64_t b) { return d_isnan(b) ? a : d_isnan(a) ? b : (d_gt(a, b) ? a : b); }

// Exact conversions in.
uint64_t d_from_f32(uint f) {
    bool s = (f >> 31) != 0u;
    int e = int((f >> 23) & 0xFFu);
    uint64_t m = uint64_t(f & 0x7FFFFFu);
    if (e == 0xFF) return d_pack(s, 0x7FF, m << 29) | (m != 0UL ? 0x0008000000000000UL : 0UL);
    if (e == 0) {
        if (m == 0UL) return d_pack(s, 0, 0UL);
        int sh = d_clz(m) - 40; // leading one to bit 23
        m <<= sh;
        e = 1 - sh;
        m &= 0x7FFFFFUL;
    }
    return d_pack(s, e - 127 + 1023, m << 29);
}
uint64_t d_from_i64(int64_t v) {
    if (v == 0L) return 0UL;
    bool s = v < 0L;
    uint64_t m = s ? uint64_t(-v) : uint64_t(v);
    return d_norm_round_pack(s, 0x43C, m);
}
uint64_t d_from_int(int v) { return d_from_i64(int64_t(v)); }
uint64_t d_from_uint(uint v) { return d_from_i64(int64_t(v)); }

// Rust's 2f64.powi(n): 2^n, infinite above 1023; for n < 0 it is 1 / 2^-n, so 0
// once 2^-n overflows (n < -1023), and 2^-1023 is the one subnormal it gives.
uint64_t d_pow2(int n) {
    if (n > 1023) return 0x7FF0000000000000UL;
    if (n >= -1022) return uint64_t(n + 1023) << 52;
    if (n == -1023) return 1UL << 51;
    return 0UL;
}

// x * 2^k, rounded as IEEE rounds a product by that exact power (a subnormal result
// rounds, a large one overflows), from x's own fields: no 64 x 64 multiply, which
// every copy of d_mul inlines.
uint64_t d_ldexp(uint64_t x, int k) {
    int e = d_exp(x);
    uint64_t f = d_frac(x);
    if (e == 0x7FF) return f != 0UL ? x | 0x0008000000000000UL : x;
    if (e == 0) {
        if (f == 0UL) return x;
        f = d_norm_sub(f, e);
    }
    // As d_mul by 1.0 * 2^k: the leading one at bit 62, the exponent less one.
    return d_round_pack(d_sign(x), e - 1 + k, (f | 0x0010000000000000UL) << 10);
}

// Rust's `x * 2f64.powi(n)` (powi: infinite above 1023, 0 below -1023), and `x /
// 2f64.powi(n)`, without a multiplier or divider: inside powi's range a product or
// quotient by a power of two is x scaled, rounded once; outside it, x times infinity
// or zero, or over them.
uint64_t d_mulp2(uint64_t x, int n) {
    if (n >= -1023 && n <= 1023) return d_ldexp(x, n);
    if (d_isnan(x)) return x | 0x0008000000000000UL;
    bool s = d_sign(x);
    if (n > 1023) return d_iszero(x) ? D64_NAN : d_pack(s, 0x7FF, 0UL); // x * inf
    return d_isinf(x) ? D64_NAN : d_pack(s, 0, 0UL);                    // x * 0
}
uint64_t d_divp2(uint64_t x, int n) {
    if (n >= -1023 && n <= 1023) return d_ldexp(x, -n);
    if (d_isnan(x)) return x | 0x0008000000000000UL;
    bool s = d_sign(x);
    if (n > 1023) return d_isinf(x) ? D64_NAN : d_pack(s, 0, 0UL);       // x / inf
    return d_iszero(x) ? D64_NAN : d_pack(s, 0x7FF, 0UL);                // x / 0
}

// tsp.rs's trunc_bits / floor_bits (and isp.rs's tz = trunc_bits(x, 24)): x to p
// significant bits toward zero / -inf. The model scales by 2^(p-1-e), which is
// infinite for a subnormal or a tiny x (the result is then NaN); otherwise the scaling
// is exact and the result is x with its low 53-p significand bits cleared (and, for
// floor, a negative x with any set moved one step away from zero).
uint64_t d_trunc_bits(uint64_t x, int p) {
    if (d_iszero(x) || !d_isfinite(x)) return x;
    if (p - 1 - (d_exp(x) - 1023) > 1023) return D64_NAN;
    return x & ~((1UL << (53 - p)) - 1UL);
}
uint64_t d_floor_bits(uint64_t x, int p) {
    if (d_iszero(x) || !d_isfinite(x)) return x;
    if (p - 1 - (d_exp(x) - 1023) > 1023) return D64_NAN;
    uint64_t m = (1UL << (53 - p)) - 1UL;
    uint64_t t = x & ~m;
    if (d_sign(x) && (x & m) != 0UL) t += m + 1UL;
    return t;
}

// The binary exponent of the encoding (tsp.rs's `expo`, meant for normals).
int d_expo(uint64_t a) { return d_exp(a) - 1023; }

// Toward zero to an integer (f64::trunc), and toward -inf (f64::floor).
uint64_t d_trunc(uint64_t a) {
    int e = d_exp(a);
    if (e >= 1075) return a; // already integral, or inf/NaN
    if (e < 1023) return a & D64_SIGN;
    return a & ~((1UL << (1075 - e)) - 1UL);
}
uint64_t d_floor(uint64_t a) {
    uint64_t t = d_trunc(a);
    if (d_sign(a) && t != a && !d_isnan(a)) return d_sub(t, D64_ONE);
    return t;
}

// To f32 bits, round to nearest even (Rust's `as f32`): SoftFloat's f64_to_f32 and
// roundPackToF32 (significand with its leading one at bit 30, 7 round bits).
uint d_to_f32(uint64_t a) {
    uint s = uint(a >> 63) << 31;
    int e = d_exp(a);
    uint64_t m = d_frac(a);
    if (e == 0x7FF) return s | 0x7F800000u | (m != 0UL ? (0x400000u | uint(m >> 29)) : 0u);
    if (e == 0) return s; // zero, or a double subnormal: far below half f32's least
    uint sig = uint(d_jam(m | 0x0010000000000000UL, 22));
    int exp = e - 1023 + 127 - 1;
    uint roundBits = sig & 0x7Fu;
    if (uint(exp) >= 0xFDu) {
        if (exp < 0) {
            int d = -exp;
            sig = d < 31 ? (sig >> d) | uint((sig << (32 - d)) != 0u) : uint(sig != 0u);
            exp = 0;
            roundBits = sig & 0x7Fu;
        } else if (exp > 0xFD || sig + 0x40u >= 0x80000000u) {
            return s | 0x7F800000u;
        }
    }
    sig = (sig + 0x40u) >> 7;
    if (roundBits == 0x40u) sig &= ~1u;
    if (sig == 0u) exp = 0;
    return s + (uint(exp) << 23) + sig;
}

// To a signed integer toward zero, saturating, NaN to 0 (Rust's `as i64`).
int64_t d_to_i64(uint64_t a) {
    if (d_isnan(a)) return 0L;
    int e = d_exp(a);
    bool s = d_sign(a);
    if (e < 1023) return 0L;
    if (e >= 1023 + 63) return s ? int64_t(0x8000000000000000UL) : int64_t(0x7FFFFFFFFFFFFFFFUL);
    uint64_t m = d_frac(a) | 0x0010000000000000UL;
    uint64_t v = e >= 1075 ? m << (e - 1075) : m >> (1075 - e);
    return s ? -int64_t(v) : int64_t(v);
}
// Rust's `as u32`: toward zero, saturating at 0 and 2^32-1, NaN to 0.
uint d_to_u32(uint64_t a) {
    if (d_isnan(a) || d_sign(a)) return 0u;
    int64_t v = d_to_i64(a);
    return v > 0xFFFFFFFFL ? 0xFFFFFFFFu : uint(v);
}
int d_to_i32(uint64_t a) {
    int64_t v = d_to_i64(a);
    return v > 0x7FFFFFFFL ? 0x7FFFFFFF : v < -0x80000000L ? int(0x80000000u) : int(v);
}

#endif
