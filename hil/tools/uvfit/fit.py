"""Score TSP texture-coordinate models against the UV probe fixtures.

    python3 fit.py <data-dir>            # score the committed model, ruler gaps

<data-dir> holds uv_probe.pkl, uv_grid.pkl, uv_ladder.pkl and uv_ruler.pkl
made by extract.py. A model is a function taking a triangle (three
(x, y, z, u, v) vertices) and returning ev(X, Y) -> (u, v); the texel the
model picks is floor(u * 256) mod 256. `committed` mirrors
accucast-pvr's tsp.rs hw_plane and the shader's uv_hw (shaders/render.comp).

score() counts mismatched coordinates per fixture. ruler_gaps() uses the
uv_ruler flips to measure, per triangle and axis, how far the hardware's
coordinate is from the model's (in 1/4096 texel).
"""
import sys, os, math, pickle, struct

FIXTURES = ('uv_probe', 'uv_grid', 'uv_ladder', 'uv_ruler')
U = 4096

def f32(x): return struct.unpack('<f', struct.pack('<f', x))[0]
def ulp(x, p=24):
    return 0.0 if x == 0 else math.ldexp(1.0, math.frexp(x)[1] - p)
def trunc_p(x, p=24):
    """Round toward zero to p significant bits."""
    if x == 0: return 0.0
    m, e = math.frexp(abs(x)); return math.copysign(math.ldexp(math.floor(m * 2**p) / 2**p, e), x)
def ceil_p(x, p=24):
    if x == 0: return 0.0
    m, e = math.frexp(abs(x)); return math.copysign(math.ldexp(math.ceil(m * 2**p) / 2**p, e), x)
def floor_p(x, p=24): return trunc_p(x, p) if x >= 0 else -ceil_p(-x, p)
def rz(x): return trunc_p(x, 24)
def ru(x):
    t = trunc_p(x, 24); return t if t == x else (t + ulp(t) if x > 0 else t)
def t15(x): return trunc_p(x, 16)

def plane_committed(t, k):
    """Edge-function setup, f32 results truncated, 1/D rounded toward +inf,
    coefficients cut to 16 significant bits. k = -1 for 1/w, 3 for u, 4 for v."""
    r = rz
    val = lambda v: r(v[2] * v[k]) if k >= 0 else v[2]
    (x1, y1, a1), (x2, y2, a2), (x3, y3, a3) = [(v[0], v[1], val(v)) for v in t]
    e1 = r(r(x2 * y3) - r(x3 * y2)); e2 = r(r(x3 * y1) - r(x1 * y3)); e3 = r(r(x1 * y2) - r(x2 * y1))
    s3 = lambda p, q, s: r(r(p + q) + s)
    aa = s3(r(r(y2 - y3) * a1), r(r(y3 - y1) * a2), r(r(y1 - y2) * a3))
    bb = s3(r(r(x3 - x2) * a1), r(r(x1 - x3) * a2), r(r(x2 - x1) * a3))
    cc = s3(r(e1 * a1), r(e2 * a2), r(e3 * a3))
    inv = ru(1.0 / s3(e1, e2, e3))
    return t15(r(aa * inv)), t15(r(bb * inv)), t15(r(cc * inv))

def committed(t):
    z, u, v = plane_committed(t, -1), plane_committed(t, 3), plane_committed(t, 4)
    def ev(X, Y):
        zz = z[0] * X + z[1] * Y + z[2]
        return (u[0] * X + u[1] * Y + u[2]) / zz, (v[0] * X + v[1] * Y + v[2]) / zz
    return ev

def load(d):
    return {f: pickle.load(open(os.path.join(d, f + '.pkl'), 'rb')) for f in FIXTURES
            if os.path.exists(os.path.join(d, f + '.pkl'))}

def score(data, model):
    out = {}
    for name, tris in data.items():
        bad = 0
        for t, px, *_ in tris:
            ev = model(t)
            for X, Y, ue, ve, (hu, hv) in px:
                u, v = ev(X, Y)
                bad += (math.floor(u * 256) % 256 != hu) + (math.floor(v * 256) % 256 != hv)
        out[name] = bad
    return out

def flips(px, k):
    """uv_ruler: per row (u) or column (v), the interval [lo, hi) of hardware
    error at the texel flip, in 1/4096 texel, with the flip location."""
    lines = {}
    for X, Y, ue, ve, h in px:
        m = (ue, ve)[k]; K = round(m); off = float(m - K)
        if abs(off) > 0.1: continue
        ok = h[k] == K % 256
        if not ok and h[k] != (K - 1) % 256: continue
        lines.setdefault(Y if k == 0 else X, []).append((X, Y, off, ok))
    out = []
    for key, ss in sorted(lines.items()):
        lo = max([-o for *_, o, ok in ss if ok], default=-math.inf)
        hi = min([-o for *_, o, ok in ss if not ok], default=math.inf)
        if -math.inf < lo < hi < math.inf:
            at = min(ss, key=lambda s: abs(-s[2] - lo))
            out.append((at[0], at[1], lo * U, hi * U))
    return out

def ruler_gaps(tris, model):
    """Mean (hardware - model) coordinate error per (triangle, axis), 1/4096 texel."""
    gaps = {}
    for ti, (t, px, *_) in enumerate(tris):
        ev = model(t)
        exact = {(s[0], s[1]): s for s in px}
        for k in (0, 1):
            g = []
            for X, Y, lo, hi in flips(px, k):
                s = exact[(X, Y)]
                g.append((lo + hi) / 2 - (ev(X, Y)[k] * 256 - float(s[2 + k])) * U)
            if g: gaps[(ti, k)] = sum(g) / len(g)
    return gaps

if __name__ == '__main__':
    data = load(sys.argv[1])
    print('committed model mismatches:', score(data, committed))
    if 'uv_ruler' in data:
        g = ruler_gaps(data['uv_ruler'], committed)
        print('uv_ruler mean |hw - model| = %.2f / 4096 texel over %d triangle axes' % (sum(map(abs, g.values())) / len(g), len(g)))
