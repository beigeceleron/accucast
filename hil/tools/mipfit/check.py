"""Check the mip-level arithmetic against a mip_stage capture.

Usage: python3 check.py hil/out/render/mip_stage.hw.png <recip-slopes.txt>

Run `accucast-hil render fixtures/mip_stage` first. <recip-slopes.txt> holds the 512
reciprocal slopes (the numbers of RECIP_SLOPE in accucast-pvr's tsp.rs, or the
last 32 lines `hil/tools/uvfit/recip.py` prints).

The scene shows, for the same D, the mip level (a level-coded chain), and
the trilinear pass A and pass B weights (a white chain). This script decodes
them and compares with D = K * w^2 computed in 8-bit mantissas the way
VideoLogic's Series 1 simulator does (texas.c, "calculate d"):

    m8 = top 8 bits of the reciprocal's mantissa;  m = norm(m8 * m8)
    D  = norm(m * pm)        pm = K's mantissa truncated to 8 bits
    norm(p) = p >> 8 if p has bit 15 set (exponent kept), else p >> 7 (one less)

The level is D's exponent, the trilinear fraction f the seven bits below
its leading one; pass B is weighted 2f/256 and pass A the rest, with f = 127
counted as 128.
"""
import sys, re, math, collections
from PIL import Image

hw = Image.open(sys.argv[1]).convert('RGB').load()
S = [int(v) for v in re.findall(r'\d+', open(sys.argv[2]).read())]
assert len(S) == 512
recip = lambda m: min(((2**32 // (m & ~63) + 1) * 64 - 1 - S[(m - 32768) >> 6] * (m & 63)) >> 7, 65535)

def level(c):
    """log2 of the level's size from the coded chain's colour."""
    for l in range(9):
        r5, g6, b5 = l * 3, l * 7, 31 - l * 3
        if c == ((r5 << 3) | (r5 >> 2), (g6 << 2) | (g6 >> 4), (b5 << 3) | (b5 >> 2)):
            return l
    sys.exit('undecodable level colour %s' % (c,))

norm = lambda p, e: (p >> 8, e) if p & 0x8000 else (p >> 7, e - 1)

def model(r, pm, pe):
    """Level (log2 size), pass A and pass B framebuffer values for a white texel.
    r: the reciprocal's 16-bit mantissa with w = r / 65536; K = pm/256 * 2^pe."""
    m, e = norm((r >> 8) ** 2, 0)
    m, e = norm(m * pm, e + pe)
    lod = e - 1                       # D = m/256 * 2^e lies in [2^lod, 2^(lod+1))
    if lod < 0:
        return 8, 255, 0
    f = m & 127
    wb = 256 if f == 127 else 2 * f
    return max(8 - lod, 0), (255 * (256 - wb)) >> 8, (255 * wb) >> 8

def k8(k):
    e = math.floor(math.log2(k)) + 1
    return int(k / 2**e * 256), e

bad = n = 0
# per-pixel part: strips of three types, 1/w from 1 to 2 along x
for k in range(10):
    xl, U = (64 + k / 8, 64) if k < 8 else (64 + (k - 8) * 0.5, 96)
    for x in range(66, 575):
        mz = 32768 * (1 + (x + 0.5 - xl) / 512)
        if mz != int(mz):
            continue
        y = k * 24
        got = (level(hw[x, y + 3]), hw[x, y + 11][0], hw[x, y + 19][0])
        n += 1
        bad += got != model(recip(int(mz)), *k8(U / 2))
print('per-pixel samples: %d, model misses %d' % (n, bad))

# per-polygon part: 8x4 cells at 1/w = 1 (reciprocal 65535)
KLEN = 1697 / 4096                    # sqrt(2) - 1, rounded up to 12 bits
bad = collections.Counter()
for i in range(1152):
    px = lambda t: (64 + (i % 64) * 8 + 3, 240 + (t * 18 + i // 64) * 4 + 1)
    got = (level(hw[px(0)]), hw[px(1)][0], hw[px(2)][0])
    if i < 1024:
        K, kind = 2 ** (i / 256 - 1), 'isotropic'
    else:
        th = (i - 1024) / 128 * math.pi / 2
        c, s = abs(math.cos(th)), abs(math.sin(th))
        K, kind = 3 * (max(c, s) + KLEN * min(c, s)), 'rotated'
    bad[kind] += got != model(65535, *k8(K))
print('per-polygon cells: isotropic misses %d of 1024, rotated misses %d of 128' % (bad['isotropic'], bad['rotated']))
print('(the cells use the ideal K here; the renderer computes it from the chip\'s 16-bit plane coefficients (tsp.rs mip_k) and matches every cell)')
