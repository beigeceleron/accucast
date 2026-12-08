#!/usr/bin/env python3
"""Per-copy costs from a timing_suite result file (hil/hw/timing_suite.txt).

For each scenario and loop alignment, the difference between the 2R and the R kernel
divided by N * R: cycles, instructions issued, two-instruction issues, pipeline freeze
cycles by cause and so on per copy of the body in steady state.

    hil/timing_report.py [file] [name prefix...]
"""
import os
import re
import sys
from collections import defaultdict

MODES = ["23", "13", "14", "27", "28", "29", "24", "25", "10", "11", "0e", "0f"]
HEAD = {"23": "cyc", "13": "ins", "14": "par", "27": "fbr", "28": "freg", "29": "ffpu", "24": "fic", "25": "fdc",
        "10": "br", "11": "tk", "0e": "opacc", "0f": "ocmiss"}


def load(path):
    runs = defaultdict(dict)   # (name, align) -> {reps: fields}
    order = []
    for line in open(path):
        m = re.match(r"TS (\S+) a(\d) L(\d+) R(\d+) N(\d+) (.*)", line)
        if not m:
            continue
        name, align, length, reps, n, rest = m.group(1), int(m.group(2)), int(m.group(3)), int(m.group(4)), int(m.group(5)), m.group(6)
        warm, _, cold = rest.partition("|")
        f = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", warm)}
        f["cold"] = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", cold)}
        f["L"], f["N"] = length, n
        if (name, align) not in runs:
            order.append((name, align))
        runs[(name, align)][reps] = f
    return runs, order


def per_copy(pair):
    (r1, a), (r2, b) = sorted(pair.items())
    copies = a["N"] * (r2 - r1)
    out = {m: (b[m] - a[m]) / copies for m in MODES}
    out["e"] = (b["e"] - a["e"]) / copies
    out["j"] = max(a["j"], b["j"])
    out["L"] = a["L"]
    return out


def main():
    args = sys.argv[1:]
    path = args.pop(0) if args and os.path.isfile(args[0]) else "hil/hw/timing_suite.txt"
    runs, order = load(path)
    print(f"{'scenario':22} a  L {'cyc':>7} {'ins':>5} {'par':>5} {'fbr':>5} {'freg':>5} {'ffpu':>6} {'fdc':>6} {'br':>4} {'tk':>4} {'opacc':>5} {'ocmis':>5}  jit")
    for name, align in order:
        if args and not any(name.startswith(p) for p in args):
            continue
        pair = runs[(name, align)]
        if len(pair) != 2:
            continue
        c = per_copy(pair)
        g = lambda k: f"{c[k]:.3f}".rstrip("0").rstrip(".")
        print(f"{name:22} {align} {c['L']:2} {g('e'):>7} {g('13'):>5} {g('14'):>5} {g('27'):>5} {g('28'):>5} {g('29'):>6} {g('25'):>6} {g('10'):>4} {g('11'):>4} {g('0e'):>5} {g('0f'):>5}  {c['j']}")


if __name__ == "__main__":
    main()
