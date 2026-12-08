// F24: the ISP setup's truncating f32 arithmetic in integers, exactly as isp.rs
// computes it in f64 (`tz`): values with 24-bit mantissas and an integer
// exponent, so no float hardware or range limits are involved. Checked against the
// model by `cargo test -p accucast-pvr f24`.
#ifndef F24_GLSL
#define F24_GLSL
#extension GL_EXT_shader_explicit_arithmetic_types_int64 : require

// F24: a value the setup truncated to 24 bits, m * 2^(e-23) with m in [2^23, 2^24),
// or zero (m = 0).
struct F24 { uint m; int e; bool neg; };

// tz(a * x) for x = x2 / 2 >= 0: the product is exact in f64 (37 bits), then
// truncated to 24.
F24 f24_mulx(F24 a, uint x2) {
    F24 r;
    r.neg = a.neg;
    r.m = 0u;
    r.e = 0;
    if (a.m == 0u || x2 == 0u) return r;
    uint hi, lo;
    umulExtended(a.m, x2, hi, lo);
    int k = hi != 0u ? 32 + findMSB(hi) : findMSB(lo);
    int sh = k - 23;
    uint m;
    if (sh <= 0) m = lo << uint(-sh);
    else if (sh >= 32) m = hi >> uint(sh - 32);
    else m = (lo >> uint(sh)) | (hi << uint(32 - sh));
    r.m = m;
    r.e = a.e + k - 24;
    return r;
}

// tz(p + q): the model rounds the f64 sum to nearest and truncates it to 24 bits. That
// equals truncating the exact sum, except where the f64 rounding lands back on p
// itself (q of the opposite sign and at most half an f64 unit of p), handled first.
F24 f24_add(F24 p, F24 q) {
    if (q.m == 0u) return p;
    if (p.m == 0u) return q;
    if (q.e > p.e || (q.e == p.e && q.m > p.m)) {
        F24 t = p;
        p = q;
        q = t;
    }
    int d = p.e - q.e;
    F24 r;
    r.neg = p.neg;
    if (p.neg == q.neg) {
        uint S = p.m + (d >= 32 ? 0u : q.m >> uint(d));
        r.e = p.e;
        if (S >= 0x1000000u) {
            S >>= 1;
            r.e++;
        }
        r.m = S;
        return r;
    }
    bool pow2p = p.m == 0x800000u;
    int far = pow2p ? 54 : 53;
    if (d > far || (d == far && q.m == 0x800000u)) return p;
    if (d <= 1) {
        // Exact, at q's scale.
        uint64_t D = (uint64_t(p.m) << uint(d)) - uint64_t(q.m);
        if (D == 0UL) {
            r.m = 0u;
            r.e = 0;
            r.neg = false;
            return r;
        }
        uint dh = uint(D >> 32), dl = uint(D);
        int k = dh != 0u ? 32 + findMSB(dh) : findMSB(dl);
        r.m = k >= 23 ? uint(D >> uint(k - 23)) : uint(D << uint(23 - k));
        r.e = q.e + k - 23;
        return r;
    }
    // d >= 2: the result is at least p/2. At half p's unit: 2 p.m - ceil(q.m 2^(1-d)).
    uint c = d - 1 >= 32 ? 1u : (q.m + ((1u << uint(d - 1)) - 1u)) >> uint(d - 1);
    uint D2 = 2u * p.m - c;
    if (D2 >= 0x1000000u) {
        r.m = D2 >> 1;
        r.e = p.e;
    } else {
        r.m = D2;
        r.e = p.e - 1;
    }
    return r;
}

#endif
