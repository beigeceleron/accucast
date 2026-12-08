// The TSP's per-sample arithmetic in integers, equal to the model's f64 (src/tsp.rs) under
// the bounds src/fx.rs proves per plane. Checked by `cargo test -p accucast-pvr tsp`.
#ifndef TSP_FX_GLSL
#define TSP_FX_GLSL
#extension GL_EXT_shader_explicit_arithmetic_types_int64 : require

#define FX_ZERO 1u
#define FX_A_NEGZERO 2u
#define FX_A_NEG 4u
#define FX_C0 8u
#define FX_SOFT 16u

// fx.rs FxPlane: c, q(a) and the -0 b correction in units 2^U; a = ma*2^(ea-15) with
// a*x0/g = ma*X2*2^sa; units of g to U: << gu; b*y in units U: mb*Y2 << sb.
struct FxPlane { int64_t C, QA, DEL; int ma, sa, gu, mb, sb, U; uint flags, pad; };

int msb64(uint64_t v) {
    uint h = uint(v >> 32);
    return h != 0u ? 32 + findMSB(h) : findMSB(uint(v));
}

// tsp.rs floor_bits(v, 24) for v in some unit: the top 24 significant bits, toward -inf.
int64_t floor24(int64_t v) {
    if (v == 0L) return 0L;
    bool neg = v < 0L;
    uint64_t mag = uint64_t(neg ? -v : v);
    int k = msb64(mag);
    if (k <= 23) return v;
    uint drop = uint(k - 23);
    uint64_t m = mag >> drop;
    if (neg && (mag & ((1UL << drop) - 1UL)) != 0UL) m += 1UL;
    m <<= drop;
    return neg ? -int64_t(m) : int64_t(m);
}

// tsp.rs ev_hw at span start x0 = X2/2, row y = Y2/2, d = x - x0 samples into the
// span: the value in units 2^U.
int64_t fx_ev(FxPlane p, uint X2, uint Y2, uint d) {
    if ((p.flags & FX_ZERO) != 0u) return 0L;
    if ((p.flags & FX_C0) != 0u) {
        // c = 0: floor_bits(floor_bits(a*x0, 24) + floor_bits(b*y, 24), 24) + (x - x0)*a.
        int64_t ax = p.ma == 0 ? 0L : (int64_t(p.ma) * int64_t(X2)) << p.sa;
        int64_t by = p.mb == 0 ? 0L : (int64_t(p.mb) * int64_t(Y2)) << p.sb;
        int64_t da = p.ma == 0 ? 0L : (int64_t(p.ma) * int64_t(d)) << p.gu;
        return floor24(floor24(ax) + floor24(by)) + da;
    }
    int64_t qx; // q(a * x0) in units of g
    if ((p.flags & FX_A_NEGZERO) != 0u || ((p.flags & FX_A_NEG) != 0u && X2 == 0u)) qx = -1L; // a*x0 is -0
    else if (p.ma == 0 || X2 == 0u) qx = 0L;
    else {
        int64_t m = int64_t(p.ma) * int64_t(X2);
        if (p.sa >= 0) qx = m << p.sa;
        else if (p.sa > -63) qx = m >> (-p.sa); // arithmetic: floor
        else qx = m < 0L ? -1L : 0L;
    }
    int64_t by = p.mb == 0 ? 0L : (int64_t(p.mb) * int64_t(Y2)) << p.sb;
    return (qx << p.gu) + (by + p.C - p.DEL) + int64_t(d) * p.QA;
}

// tsp.rs trunc_bits / floor_bits(v * 2^U, 16): (M, E) with the value M * 2^(E-15),
// |M| in [2^15, 2^16), or (0, 0).
ivec2 fx_bits16(int64_t v, int U, bool flr) {
    if (v == 0L) return ivec2(0);
    bool neg = v < 0L;
    uint64_t mag = uint64_t(neg ? -v : v);
    int k = msb64(mag);
    uint64_t m;
    if (k > 15) {
        uint drop = uint(k - 15);
        m = mag >> drop;
        if (flr && neg && (mag & ((1UL << drop) - 1UL)) != 0UL) {
            m += 1UL;
            if (m == 65536UL) {
                m >>= 1;
                k++;
            }
        }
    } else {
        m = mag << uint(15 - k);
    }
    return ivec2(neg ? -int(m) : int(m), U + k);
}

#endif
