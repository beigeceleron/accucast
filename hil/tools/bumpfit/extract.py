"""Read the bump intensity of every bump_trig probe texel from a capture.

Usage: python3 extract.py <bump_trig.hw.png> <out.pkl>

Run `accucast-hil render fixtures/bump_trig` first; the PNG is
hil/out/render/bump_trig.hw.png. Output: {(panel, texture row): [256 x
(lo, hi)]}, the intensity interval of each texel along x. Readout mode A
(ZERO / INV_SRC_ALPHA over white) shows 255 - I exactly; mode B (SRC_ALPHA
/ ZERO) shows I - 1 for 2..254, 0 for I = 0 or 1 and 255 for 255.
"""
import sys, pickle
from PIL import Image
im = Image.open(sys.argv[1]).convert('RGB'); px = im.load()
MODE = [0,1,0,0,0,1,0,0,0,0,1,0,1,0]
def inv(v, b):
    if b == 0:
        return (255 - v, 255 - v)
    if v == 255: return (255, 255)
    if v == 0: return (0, 1)
    return (v + 1, v + 1)
out = {}; bad = 0
for i in range(14):
    y0 = 8 + i * 33
    for r in range(16):
        row = []
        for x in range(256):
            vals = {px[64 + 2 * x + dx, y0 + 2 * r + dy] for dx in (0, 1) for dy in (0, 1)}
            if len(vals) != 1 or len(set(next(iter(vals)))) != 1: bad += 1
            row.append(inv(px[64 + 2 * x + 1, y0 + 2 * r + 1][1], MODE[i]))
        out[(i, r)] = row
print('inconsistent texels', bad)
pickle.dump(out, open(sys.argv[2], 'wb'))
