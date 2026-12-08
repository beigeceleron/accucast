"""Solve the bump unit's tables and datapath from a bump_trig capture.

Usage: python3 extract.py hil/out/render/bump_trig.hw.png /tmp/bt.pkl
       python3 fit.py /tmp/bt.pkl

extract.py reads the intensity of every probe texel (panel, texture row,
x) as an interval (exact except where the readout blend saturates).
This script then solves, in order: the sine table from the K2-only panels
((K2*sin) >> 8 at K2 = 255, 128, 77), the cosine-of-S table from the R = 0
row of the Q = 0 panels, the signed rotation table from the S = 0 row, and
checks the whole model, I = clamp(K1 + (K2*sin[S] >> 8) +-
(((K3*cos[S]) >> 8) * |cos| >> 8)) with the rotation taken of |R - Q|,
against every texel. It prints the tables accucast-pvr embeds (tsp.rs,
BUMP_SIN and BUMP_COS).
"""
import sys, pickle
d = pickle.load(open(sys.argv[1], 'rb'))
# K1, K2, K3, Q per panel and the texture layout: keep in step with
# draw_bump_trig / setup_bump_trig in hil/tests/pvr_suite/main.c.
K = [(0,255,0,0),(0,255,0,0),(0,128,0,0),(0,77,0,0),(0,0,255,0),(0,0,255,0),(128,0,127,0),(128,0,127,0x40),
     (128,0,100,0x93),(64,64,64,0),(255,0,255,0),(0,0,255,0x80),(200,200,200,0),(128,0,255,0)]
BT_S = [0,1,16,32,64,96,128,160,192,224,254,255]; R4 = [0,0x80,0x40,0x20]
ok = lambda v, o: o[0] <= v <= o[1]
clamp = lambda v: max(0, min(255, v))
one = lambda c, what: c[0] if c else sys.exit('no solution for ' + what)

T = [one([t for t in range(300) if all(ok((t*K[p][1]) >> 8, d[(p, 0)][s]) for p in (0, 1, 2, 3))], 'sin[%d]' % s) for s in range(256)]
C = [one([c for c in range(258) if all(ok(clamp(K[p][0] + (K[p][1]*T[s] >> 8) + (((K[p][2]*c) >> 8)*255 >> 8)), d[(p, 0)][s])
                                       for p in (4, 5, 6, 9, 10, 12, 13))], 'cos[%d]' % s) for s in range(256)]
M = [one([sg*m for sg in (1, -1) for m in range(258)
          if all(ok(clamp(K[p][0] + sg*(((K[p][2]*C[0]) >> 8)*m >> 8)), d[(p, 4)][x]) for p in (4, 5, 6, 9, 10, 12, 13))], 'rot[%d]' % x)
     for x in range(256)]

def model(k, s, r):
    m = M[abs(r - k[3])]
    x = ((k[2]*C[s]) >> 8)*abs(m) >> 8
    return clamp(k[0] + (k[1]*T[s] >> 8) + (x if m >= 0 else -x))

bad = 0
for p in range(14):
    for r in range(16):
        for x in range(256):
            s, rr = (x, R4[r]) if r < 4 else (BT_S[r - 4], x)
            bad += not ok(model(K[p], s, rr), d[(p, r)][x])
print('texels the model misses:', bad, 'of', 14*16*256)
print('rotation magnitude == cos[4f], quadrants 1 and 3 on 63 - f:',
      all(abs(M[q*64 + f]) == C[4*(f if q % 2 == 0 else 63 - f)] for q in range(4) for f in range(64)),
      'signs + - - +:', all((M[q*64 + f] >= 0) == (q in (0, 3)) for q in range(4) for f in range(64)))
for name, t in (('BUMP_SIN', T), ('BUMP_COS', C)):
    print(name)
    for b in range(0, 256, 16): print('    ' + ' '.join('%d,' % v for v in t[b:b + 16]))
