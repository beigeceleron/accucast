#!/usr/bin/env python3
"""Writes hil/out/fp_sweep/sweep_in.bin for hil/tests/fp_sweep (see its main.c).

  hil/fp_sweep.py fsca [fpscr]
  hil/fp_sweep.py fsrra N [seed] [fpscr]     N random floats plus structured ones
  hil/fp_sweep.py fsrra_range EXP MANT0 COUNT [STEP]   consecutive mantissas of one exponent
  hil/fp_sweep.py fipr N [seed] [fpscr]      random vectors, finite
  hil/fp_sweep.py ftrv N [seed] [fpscr]
  hil/fp_sweep.py fmac N [seed] [fpscr]
"""
import os, random, struct, sys

OPS = {"fsca": 0, "fsrra": 1, "fipr": 2, "ftrv": 3, "fmac": 4}
WORDS = {"fsca": 1, "fsrra": 1, "fipr": 8, "ftrv": 20, "fmac": 3}

def rfloat(rng):
    """A random finite float: random exponent in a useful range, random mantissa."""
    e = rng.randrange(100, 160)
    return rng.getrandbits(1) << 31 | e << 23 | rng.getrandbits(23)

def main():
    op = sys.argv[1]
    args = sys.argv[2:]
    if op == "fsrra_range":
        e, m0, cnt = int(args[0], 0), int(args[1], 0), int(args[2], 0)
        step = int(args[3], 0) if len(args) > 3 else 1
        data = [[e << 23 | (m0 + k * step)] for k in range(cnt)]
        fpscr = 0
        op = "fsrra"
    elif op == "fsca":
        fpscr = int(args[0], 0) if args else 0
        data = [[a] for a in range(65536)]
    else:
        n = int(args[0])
        seed = int(args[1]) if len(args) > 1 else 1
        fpscr = int(args[2], 0) if len(args) > 2 else 0
        rng = random.Random(seed)
        data = []
        if op == "fsrra":
            # every exponent parity with the top mantissa bits swept, then random
            for e in (127, 128, 126, 129):
                for m in range(0, 1 << 23, 1 << 9):
                    data.append([e << 23 | m])
            while len(data) < n:
                data.append([abs(rfloat(rng)) & 0x7FFFFFFF])
            data = data[:max(n, 0)] if n < len(data) else data
        else:
            for _ in range(n):
                data.append([rfloat(rng) for _ in range(WORDS[op])])
    outdir = "hil/out/fp_sweep"
    os.makedirs(outdir, exist_ok=True)
    with open(f"{outdir}/sweep_in.bin", "wb") as f:
        f.write(struct.pack("<3I", OPS[op], len(data), fpscr))
        for row in data:
            f.write(struct.pack(f"<{len(row)}I", *row))
    print(f"{op}: {len(data)} inputs, fpscr {fpscr:#x}")

main()
