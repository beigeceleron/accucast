"""Solve the TSP reciprocal table from a uv_recip capture.

Usage: python3 extract.py fixtures/uv_recip hil/out/render /tmp/uv_recip.pkl
       python3 recip.py /tmp/uv_recip.pkl

uv_recip holds u/w at exactly 128 and sweeps 1/w from 1 to 2, so with the
1024-texel axis the texel index is twice the reciprocal's 16-bit mantissa
(mod 1024). The reciprocal of mantissa m (32768..65535) turns out to be a
512-segment table with linear interpolation over the low six bits:

    r = ((T*64 - 1 - S*lo) >> 7),  T = floor(2^32 / (m & ~63)) + 1

This script recovers r for every mantissa the capture visits, solves the
slope S of each segment, checks the table against every sample and prints
it (accucast-pvr tsp.rs, RECIP_SLOPE).
"""
import sys, pickle
from fractions import Fraction as Fr

polys = pickle.load(open(sys.argv[1], 'rb'))
R = {}
for t, px, m in polys:
    for X, Y, ue, ve, (hu, hv) in px:
        # 1/w at the pixel, exact by the scene's design (see draw_uv_recip)
        z = 1 + (Fr(X) - 64 - Fr(int(Y) // 8, 64)) / 512
        mz = z * 32768
        assert mz.denominator == 1 and hu % 2 == 0
        d = (hu - 2 * ((1 << 31) // int(mz))) % 1024
        r = (1 << 31) // int(mz) + (d - 1024 if d > 512 else d) // 2
        assert R.setdefault(int(mz), r) == r, 'the same mantissa gave two results'
print('mantissas visited:', len(R))

rec = lambda T, S, lo: min((T * 64 - 1 - S * lo) >> 7, 65535)
table = []
for a in range(32768, 65536, 64):
    T = (1 << 32) // a + 1
    seg = [(m - a, R[m]) for m in range(a, a + 64) if m in R]
    sol = [S for S in range(40, 300) if all(rec(T, S, lo) == r for lo, r in seg)]
    if not sol:
        sys.exit('segment %d has no slope' % a)
    if len({tuple(rec(T, S, lo) for lo in range(64)) for S in sol}) > 1:
        print('segment %d: slopes %s differ on mantissas the capture does not visit' % (a, sol))
    table.append(min(sol))
full = lambda m: rec((1 << 32) // (m & ~63) + 1, table[(m - 32768) >> 6], m & 63)
print('samples the table misses:', sum(full(m) != r for m, r in R.items()))
diff = [full(m) - (1 << 31) // m for m in range(32768, 65536)]
print('against the truncated quotient: equal %d, above %d, below %d' % (diff.count(0), diff.count(1), diff.count(-1)))
for b in range(0, 512, 16):
    print('    ' + ' '.join('%d,' % v for v in table[b:b + 16]))
