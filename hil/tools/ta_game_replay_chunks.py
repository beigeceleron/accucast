#!/usr/bin/env python3
"""What each part of a game's TA input costs, the console against the emulator: the `TC`
records of hil/tests/ta_game_replay (the lines by CH2-DMAs of 64, each DMA's end) with
what each 64 lines hold (vertices by format, strips, triangles and the tiles their boxes
cover, the model's partitions of up to six triangles, headers, sprites, modifier volume
triangles), and a least-squares fit of each side's cycles a chunk to those counts.

    hil/tools/ta_game_replay_chunks.py <dir> [name ...]

<dir> holds <name>.pack, <name>_hw*.txt (the console's) and <name>_emu.txt (the emulator's
lines: `accucast run <name>_emu.elf`). With no names, every pack with both.
"""
import glob
import os
import struct
import sys


SMALL = 64
TILE = 32


def lines_of(pack):
    b = open(pack, 'rb').read()
    _, nev, nl, _, _, nr = struct.unpack_from('<4sIIIII', b, 0)
    off = 24 + 8 * nr + 16 * nev
    off = (off + 31) // 32 * 32
    return [struct.unpack_from('<8I', b, off + 32 * i) for i in range(nl)]


def f32(w):
    return struct.unpack('<f', struct.pack('<I', w))[0]


FEATURES = ['lines', 'hdr', 'hdr64', 'v32', 'v32f', 'v32i', 'v32t', 'v32ti', 'v64', 'strips', 'tris', 'tri_tiles', 'parts', 'part_tiles',
            'single', 'spr', 'spr_tiles', 'mod', 'mod_tiles', 'eol']
# Fitted: `parts` would be nearly `strips` (short strips), so the parts past a strip's first;
# triangles are the vertices less two a strip.
# Vertices by format: 32-byte untextured with a packed colour (`v32`), floats (`v32f`) or an
# intensity (`v32i`), 32-byte textured with a packed colour (`v32t`) or an intensity
# (`v32ti`), 64-byte (`v64`); `hdr64` a header of two lines.
FIT = ['hdr', 'hdr64', 'v32', 'v32f', 'v32i', 'v32t', 'v32ti', 'v64', 'strips', 'more_parts', 'part_tiles', 'single', 'spr',
       'spr_tiles', 'mod', 'mod_tiles', 'eol']


def features(lines, tx=20, ty=15):
    """Per chunk of SMALL lines: a dict of counts (what a parameter's last line falls in)."""
    n = len(lines)
    out = [dict.fromkeys(FEATURES, 0) for _ in range((n + SMALL - 1) // SMALL)]
    kind, vsize, vclass, slen = 'poly', 8, 'v32', 6
    strip = []
    i = 0

    def tile(x, y):
        return (min(max(int(x // TILE), 0), tx - 1), min(max(int(y // TILE), 0), ty - 1))

    def box(pts):
        ts = [tile(x, y) for x, y in pts]
        xs, ys = [t[0] for t in ts], [t[1] for t in ts]
        return (max(xs) - min(xs) + 1) * (max(ys) - min(ys) + 1), (min(xs), min(ys), max(xs), max(ys))

    def end_strip(c):
        if len(strip) < 3:
            return
        tris = [strip[k:k + 3] for k in range(len(strip) - 2)]
        c['strips'] += 1
        c['tris'] += len(tris)
        for t in tris:
            c['tri_tiles'] += box(t)[0]
        for p in range(0, len(tris), slen):
            part = tris[p:p + slen]
            c['parts'] += 1
            if len(part) == 1:
                c['single'] += 1
            pts = [v for t in part for v in t]
            c['part_tiles'] += box(pts)[0]

    while i < n:
        w = lines[i]
        t = w[0] >> 29
        c = out[i // SMALL]
        if t in (4, 5):
            col, tex, off, vol, lt = (w[0] >> 4) & 3, (w[0] >> 3) & 1, (w[0] >> 2) & 1, (w[0] >> 6) & 1, (w[0] >> 24) & 7
            two = t == 4 and col == 2 and (off or vol) and lt not in (1, 3)
            if t == 5:
                kind, vsize = 'spr', 16
            elif lt in (1, 3):
                kind, vsize = 'mod', 16
            else:
                kind = 'poly'
                vsize = 16 if tex and (col == 1 or vol) else 8
                vclass = 'v64' if vsize == 16 else ('v32t' if tex else 'v32') + ('', 'f', 'i', 'i')[col]
            if w[0] >> 23 & 1:
                slen = (1, 2, 4, 6)[w[0] >> 18 & 3]
            c['hdr64' if two else 'hdr'] += 1
            c['lines'] += 2 if two else 1
            i += 2 if two else 1
            strip = []
            continue
        if t == 7:
            k = vsize // 8
            last = min(i + k - 1, n - 1)
            c = out[last // SMALL]
            for j in range(i, last + 1):
                out[j // SMALL]['lines'] += 1
            if kind == 'spr':
                pts = [(f32(w[1]), f32(w[2])), (f32(w[4]), f32(w[5])), (f32(w[7]), f32(lines[i + 1][0]))]
                c['spr'] += 1
                c['spr_tiles'] += box(pts)[0]
            elif kind == 'mod':
                pts = [(f32(w[1]), f32(w[2])), (f32(w[4]), f32(w[5])), (f32(w[7]), f32(lines[i + 1][0]))]
                c['mod'] += 1
                c['mod_tiles'] += box(pts)[0]
            else:
                c[vclass] += 1
                strip.append((f32(w[1]), f32(w[2])))
                if w[0] >> 28 & 1:
                    end_strip(c)
                    strip = []
            i += k
            continue
        c['lines'] += 1
        if t == 0:
            c['eol'] += 1
        i += 1
    return out


def tc(path):
    """The TC records' chunk end times, by repeat."""
    reps = []
    for l in open(path, errors='replace'):
        if l.startswith('TC '):
            reps.append([int(x) for x in l.split('t=')[1].split(',')])
    return reps


def median(v):
    v = sorted(v)
    return v[(len(v) - 1) // 2]


def deltas(reps):
    k = min(len(r) for r in reps)
    m = [median([r[j] for r in reps]) for j in range(k)]
    return [m[0]] + [m[j] - m[j - 1] for j in range(1, k)]


def lstsq(A, y):
    """Least squares by the normal equations (a handful of columns)."""
    n = len(A[0])
    M = [[sum(r[i] * r[j] for r in A) for j in range(n)] + [sum(r[i] * v for r, v in zip(A, y))] for i in range(n)]
    for c in range(n):
        p = max(range(c, n), key=lambda r: abs(M[r][c]))
        M[c], M[p] = M[p], M[c]
        if abs(M[c][c]) < 1e-9:
            continue
        for r in range(n):
            if r != c:
                f = M[r][c] / M[c][c]
                M[r] = [a - f * b for a, b in zip(M[r], M[c])]
    return [M[i][n] / M[i][i] if abs(M[i][i]) > 1e-9 else 0.0 for i in range(n)]


def main():
    d = sys.argv[1]
    names = sys.argv[2:] or sorted(os.path.basename(p)[:-5] for p in glob.glob(f'{d}/*.pack'))
    X, yc, ye, who = [], [], [], []
    for name in names:
        hw = sum((tc(p) for p in sorted(glob.glob(f'{d}/{name}_hw*.txt'))), [])
        emu_p = f'{d}/{name}_emu.txt'
        if not hw or not os.path.exists(emu_p):
            continue
        emu = tc(emu_p)
        f = features(lines_of(f'{d}/{name}.pack'))
        c, e = deltas(hw), deltas(emu)
        k = min(len(f), len(c), len(e))
        each = [deltas([r]) for r in hw]
        spread = [max(d[j] for d in each) - min(d[j] for d in each) for j in range(k)]
        print(f'{name}: {k} chunks, console {sum(c[:k]):.0f} emulator {sum(e[:k]):.0f} '
              f'({100 * (sum(e[:k]) / sum(c[:k]) - 1):+.1f}%), repeat spread median {median(spread):.0f}')
        # (The first chunk carries the start; the last a part chunk.)
        for j in range(1, k - 1):
            f[j]['more_parts'] = f[j]['parts'] - f[j]['strips']
            X.append([f[j][x] for x in FIT])
            yc.append(c[j])
            ye.append(e[j])
            who.append((name, j))
    used = [i for i, x in enumerate(FIT) if any(r[i] for r in X)]
    # (No constant: a chunk is 64 lines, so it would only trade with the vertices' costs.)
    A = [[r[i] for i in used] for r in X]
    names_used = [FIT[i] for i in used]
    diff = [b - a for a, b in zip(yc, ye)]
    coefs = {}
    for label, y in (('console', yc), ('emulator', ye), ('emu - console', diff)):
        coef = lstsq(A, y)
        coefs[label] = coef
        r = [v - sum(a * b for a, b in zip(row, coef)) for row, v in zip(A, y)]
        rms = (sum(x * x for x in r) / len(r)) ** 0.5
        print(f'{label}: rms residual {rms:.1f} of mean {sum(abs(v) for v in y) / len(y):.1f} cycles a chunk')
    print(f'\n{"":11s} {"console":>9s} {"emulator":>9s} {"emu-con":>9s}   (cycles each)')
    for j, nm in enumerate(names_used):
        print(f'  {nm:11s} ' + ' '.join(f'{coefs[l][j]:9.2f}' for l in ('console', 'emulator', 'emu - console')))
    n = len(X)
    print(f'\nchunks {n}; feature means:', ' '.join(f'{FIT[i]}={sum(r[i] for r in X) / n:.1f}' for i in used))


if __name__ == '__main__':
    main()
