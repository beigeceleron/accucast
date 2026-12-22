#!/usr/bin/env python3
"""Compare a bba_time log from the emulator with the console's captures.

    hil/tools/bba_compare.py <emulator log>... [--all]

For every line of numbers (A, M, L, W, R, T; the B, P and Q traces are left out: read those by
eye) the emulator's value against the range of the three captures
in hil/hw/bba_time*.txt: how far outside it is. The state lines (E, O, F) must be the same.
"""
import glob
import re
import sys

args = [a for a in sys.argv[1:] if not a.startswith("--")]
every = "--all" in sys.argv


def lines(path):
    n, out = {}, {}
    for l in open(path):
        w = l.split()
        if not w or w[0] not in "AMLWRTEOF":
            continue
        nums = [int(x) for x in w if re.fullmatch(r"\d+", x)]
        words = re.sub(r"\b\d+\b", "#", l.strip())
        if w[0] in "AMLW":
            # The case's own numbers (sizes, counts) are part of its name.
            keep = {"A": 3, "M": 4, "L": 3, "W": 3}[w[0]]
            key = " ".join(w[:keep])
            vals = [int(x) for x in w[keep:] if x.isdigit()]
        elif w[0] in "RT":
            key, vals = words, nums
        else:
            key, vals = w[0], [l.strip()]
        n[key] = n.get(key, 0) + 1
        out[f"{key} ({n[key]})"] = vals
    return out


hw = [lines(p) for p in sorted(glob.glob("hil/hw/bba_time*.txt"))]
emu = {}
for a in args:
    emu.update(lines(a))
worst = {}
bad = 0
for key, vals in emu.items():
    runs = [h.get(key) for h in hw]
    if None in runs:
        print("not on the console:", key)
        continue
    if key[0] in "EOF":
        # Left out: the bad frame an underrun in loopback leaves (ISR bit 1, ERSR bit 2: not
        # modelled), and CBR where the log read it while a copy was going on.
        if " cmd " in vals[0]:
            def clean(s):
                s = re.sub(r"isr (\w{4}) ", lambda m: f"isr {int(m[1], 16) & ~2:04x} ", s)
                s = re.sub(r"ersr (\w\w)", lambda m: f"ersr {int(m[1], 16) & ~4:02x}", s)
                return re.sub(r"cbr \w+", "", s) if "isr cleared" in s else s
        else:
            clean = lambda s: re.sub(r"\b(?!deadbeef)[0-9a-fx]{8}(?= |$)", "*", s)
        if clean(vals[0]) != clean(runs[0][0]):
            bad += 1
            print(f"  console {runs[0][0]}\n  here    {vals[0]}")
        continue
    # Repeats of one case go together.
    pair = key[0] in "L"
    out = []
    for i, v in enumerate(vals):
        js = range(i // 3 * 3, i // 3 * 3 + 3) if pair else [i]
        xs = [r[j] for r in runs for j in js if j < len(r)]
        lo, hi = min(xs), max(xs)
        d = v - hi if v > hi else v - lo if v < lo else 0
        out.append(d)
        k = " ".join(key.split()[:2])
        worst.setdefault(k, []).append((d, v, lo, hi))
    if every or any(abs(d) > 100 and abs(d) > 0.02 * v for d, v in zip(out, vals)):
        print(f"{key}: here {vals}, console {runs[0]}, outside by {out}")
print(f"{bad} of {sum(k[0] in 'EOF' for k in emu)} state lines differ")
if not emu:
    sys.exit("no lines to compare")
for k, v in worst.items():
    d = max(v, key=lambda x: abs(x[0]))
    print(f"{k:28} {len(v):4} values, worst {d[0]:+6} ({d[1]} for {d[2]}-{d[3]})")
