"""Extract per-pixel texel samples from a coordinate-coded UV fixture.

Usage: python3 extract.py <fixture-dir> <render-out-dir> <out.pkl>

Point-sampled polygons must use a pvr_suite coordinate-coded RGB565 texture
(texel (x, y) of a w x h texture holds x*h + y; uv_probe, uv_grid, uv_ladder,
uv_ruler, uv_persp, uv_wrap, uv_big). Bilinear polygons must use the parity
texture (R = 255 on odd x, G = 255 on odd y; uv_bilinear), whose output gives
the 5-bit texel fraction. Texture size and filter mode come from each
polygon's TSP word, so one fixture may mix them.

Output: a list of (verts, px, meta) per polygon, where verts holds the three
or four (x, y, z, u, v) vertices as the parameter buffer stores them, meta is
{'su', 'sv', 'off'} and px lists (X, Y, ue, ve, (hu, hv)) for every pixel
strictly inside the polygon. The hardware index along u is
floor(u * su - off) mod su, i.e. the texel (su = width, off = 0) for point
sampling and texel*32 + 5-bit fraction (su = 32 * width, off = 16: the half
texel offset) for bilinear; ue and ve are the exact u * su - off and
v * sv - off (Fractions) computed from the parameter buffer.
Run `accucast-hil render <fixture>` first so <render-out-dir>/<name>.hw.png exists.
"""
import sys, os, struct, pickle, json, subprocess
from fractions import Fraction as Fr
from PIL import Image


def load_polys(d):
    rd = lambda n: subprocess.run(['zstd', '-dc', os.path.join(d, n + '.bin.zst')], capture_output=True, check=True).stdout
    regs, pre = rd('pvr_regs'), rd('vram_pre')
    R = lambda o: struct.unpack_from('<I', regs, o)[0]

    def m32(o):
        o &= 0x7fffff; b = (o >> 22) & 1
        return (o & 3) | ((o & 0x3ffffc) << 1) | (b << 2)
    V = lambda o: struct.unpack_from('<I', pre, m32(o))[0]
    F = lambda o: struct.unpack('<f', struct.pack('<I', V(o)))[0]
    H = lambda w: struct.unpack('<f', struct.pack('<I', w & 0xffff0000))[0]

    def vert(addr, i, skip, uv16):
        a = addr + 12 + i * (3 + skip) * 4
        x, y, z = F(a), F(a + 4), F(a + 8)
        if uv16:
            w = V(a + 12); u, v = H(w), H(w << 16)
        else:
            u, v = F(a + 12), F(a + 16)
        return (x, y, z, u, v)

    def meta(addr):
        isp, tsp = V(addr), V(addr + 4)
        return {'tw': 8 << ((tsp >> 3) & 7), 'th': 8 << (tsp & 7), 'filt': (tsp >> 13) & 3,
                'uv16': bool(isp & (1 << 22)), 'tex': bool(isp & (1 << 25))}

    rb = R(0x2c) & 0xfffffc; pb = R(0x20) & 0xf00000
    polys = {}
    for t in range(4096):
        e = [V(rb + t * 24 + j * 4) for j in range(6)]
        if not e[1] & 0x80000000:
            a = e[1] & 0xfffffc
            for _ in range(10000):
                w = V(a); a += 4
                if w >> 29 == 7:
                    if w & (1 << 28): break
                    a = w & 0xfffffc; continue
                if w >> 29 in (4, 5):
                    n = 4 if w >> 29 == 5 else 3; cnt = ((w >> 25) & 15) + 1; skip = (w >> 21) & 7
                    a0 = (pb + (w & 0x1fffff) * 4) & 0x7fffff
                    for k in range(cnt):
                        addr = a0 + k * (3 + n * (3 + skip)) * 4
                        if addr in polys: continue
                        m = meta(addr)
                        polys[addr] = ([vert(addr, i, skip, m['uv16']) for i in range(n)], m)
                    continue
                if w >> 31 == 0:
                    addr = (pb + (w & 0x1fffff) * 4) & 0x7fffff; skip = (w >> 21) & 7
                    mask = (w >> 25) & 0x3f
                    m = meta(addr)
                    vs = [vert(addr, i, skip, m['uv16']) for i in range(8)]
                    for t6 in range(6):
                        if mask & (0x20 >> t6):
                            tri = [vs[t6], vs[t6 + 1], vs[t6 + 2]]
                            if t6 & 1: tri[0], tri[1] = tri[1], tri[0]
                            polys[(addr, t6)] = (tri, m)
        if e[0] & 0x80000000: break
    return [p for p in polys.values() if p[1]['tex']]


def inside(t, X, Y):
    """Strictly inside a convex polygon (either winding)."""
    n = len(t); sg = 0
    for i in range(n):
        (ax, ay), (bx, by) = t[i][:2], t[(i + 1) % n][:2]
        e = (bx - ax) * (Y - ay) - (by - ay) * (X - ax)
        if e == 0: return False
        s = 1 if e > 0 else -1
        if sg and s != sg: return False
        sg = s
    return True


def exact_plane(t, k):
    (x1, y1), (x2, y2), (x3, y3) = [(Fr(v[0]), Fr(v[1])) for v in t[:3]]
    f = [Fr(v[2]) * Fr(v[k]) for v in t[:3]] if k >= 0 else [Fr(v[2]) for v in t[:3]]
    det = (x2 - x1) * (y3 - y1) - (x3 - x1) * (y2 - y1)
    A = ((f[1] - f[0]) * (y3 - y1) - (f[2] - f[0]) * (y2 - y1)) / det
    B = ((f[2] - f[0]) * (x2 - x1) - (f[1] - f[0]) * (x3 - x1)) / det
    return A, B, f[0] - A * x1 - B * y1


def code(p):
    return ((p[0] >> 3) << 11) | ((p[1] >> 2) << 5) | (p[2] >> 3)


def bil_index(c8, fe, s):
    """Bilinear over the parity texture: channel c8 = (255*a)>>5 between an
    even and an odd texel (or (255*(32-a))>>5 from odd to even) for 5-bit
    fraction a. The two readings mirror each other about even texel
    positions; return texel*32 + a for the one nearer the exact position fe
    (in texels, half-texel offset applied), mod s*32, and its distance from
    fe. (Hardware setup error reaches 0.3 texel on slivers, still well short
    of the mirror image.)"""
    best = None
    for a in range(32):
        for par, val in ((0, (255 * a) >> 5), (1, (255 * (32 - a)) >> 5)):
            if val != c8: continue
            t = fe - Fr(a, 32) - Fr(1, 64)
            x0 = 2 * round((t - par) / 2) + par
            dist = abs(x0 + Fr(a, 32) + Fr(1, 64) - fe)
            if best is None or dist < best[0]: best = (dist, x0 * 32 + a)
    return best[1] % (s * 32), best[0]


if __name__ == '__main__':
    fx, outdir, dst = sys.argv[1:4]
    name = json.load(open(os.path.join(fx, 'meta.json')))['name']
    hw = Image.open(os.path.join(outdir, name + '.hw.png')).convert('RGB').load()
    out = []; far = 0
    for t, m in load_polys(fx):
        tw, th, bil = m['tw'], m['th'], m['filt'] != 0
        su, sv, off = (tw * 32, th * 32, 16) if bil else (tw, th, 0)
        pz, pu, pv = exact_plane(t, -1), exact_plane(t, 3), exact_plane(t, 4)
        xs = [v[0] for v in t]; ys = [v[1] for v in t]; px = []
        for y in range(max(0, int(min(ys))), min(480, int(max(ys)) + 1)):
            for x in range(max(0, int(min(xs))), min(640, int(max(xs)) + 1)):
                X, Y = x + .5, y + .5
                if not inside(t, X, Y): continue
                FX, FY = Fr(X), Fr(Y)
                zz = pz[0] * FX + pz[1] * FY + pz[2]
                ue = (pu[0] * FX + pu[1] * FY + pu[2]) / zz * su - off
                ve = (pv[0] * FX + pv[1] * FY + pv[2]) / zz * sv - off
                p = hw[x, y]
                if bil:
                    (hu, du), (hv, dv) = bil_index(p[0], ue / 32, tw), bil_index(p[1], ve / 32, th)
                    far += max(du, dv) > Fr(1, 8)
                else:
                    c = code(p); hu, hv = c // th, c % th
                px.append((X, Y, ue, ve, (hu, hv)))
        out.append((t, px, {'su': su, 'sv': sv, 'off': off}))
    pickle.dump(out, open(dst, 'wb'))
    print(name, 'polygons', len(out), 'pixels', sum(len(p) for _, p, _ in out), 'bilinear >1/8 texel off', far)
