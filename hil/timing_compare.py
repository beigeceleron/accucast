#!/usr/bin/env python3
"""Compare two timing_suite result files, scenario by scenario.

    hil/timing_compare.py [-a] [-c] [-l] [console file] [other file] [name prefix...]

With two files: every scenario whose per-copy costs differ (cycles or any counter), as
`console/other`, then how many agree. `-a` lists the ones that agree as well, `-c`
compares cycles only, `-l` compares the lines themselves (every count of every kernel,
the cold runs too) and lists the fields that differ. With one file: its per-copy costs.
Each row carries the scenario's instructions, disassembled from the built ELF when
`sh-elf-objdump` is to be found (hil/tests/timing_suite/timing_suite.elf).

The defaults are hil/hw/timing_suite.txt and hil/out/timing_suite/timing_out.txt.
"""
import os
import re
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import timing_report as tr

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ELF = os.path.join(ROOT, "hil/tests/timing_suite/timing_suite.elf")
TOOLS = os.path.join(os.environ.get("ACCUCAST_DEPS", os.path.dirname(ROOT)), "toolchains/dc/sh-elf/bin")
COLS = [("e", "cyc"), ("13", "ins"), ("14", "par"), ("27", "fbr"), ("28", "freg"), ("29", "ffpu"), ("24", "fic"),
        ("25", "fdc"), ("10", "br"), ("11", "tk"), ("0e", "opacc"), ("0f", "ocmis")]
# Counts that come from the external bus vary from run to run on the console.
BUS = {"e", "24", "25"}


def bodies():
    """Scenario name -> its instructions, from the ELF's symbols and disassembly."""
    nm = shutil.which("sh-elf-nm") or os.path.join(TOOLS, "sh-elf-nm")
    objdump = shutil.which("sh-elf-objdump") or os.path.join(TOOLS, "sh-elf-objdump")
    if not (os.path.exists(ELF) and os.path.exists(nm) and os.path.exists(objdump)):
        return {}
    start, end = {}, {}
    for line in subprocess.run([nm, ELF], capture_output=True, text=True).stdout.splitlines():
        m = re.match(r"([0-9a-f]+) \S (ts_([se])_(\S+))$", line)
        if m:
            (start if m.group(3) == "s" else end)[m.group(4)] = int(m.group(1), 16)
    if not start:
        return {}
    lo, hi = min(start.values()), max(end.values())
    text = subprocess.run([objdump, "-d", f"--start-address={lo:#x}", f"--stop-address={hi:#x}", ELF],
                          capture_output=True, text=True).stdout
    insn = {}
    for line in text.splitlines():
        m = re.match(r"\s*([0-9a-f]+):\s+([0-9a-f]{2}) ([0-9a-f]{2})\s+(.*)$", line)
        if m:
            asm = re.sub(r"\s+", " ", m.group(4).split("!")[0].split("\t!")[0].strip())
            asm = re.sub(r"\s*<.*?>", "", asm)
            insn[int(m.group(1), 16)] = asm
    return {n: [insn.get(a, "?") for a in range(start[n], end.get(n, start[n]), 2)] for n in start}


def fmt(v):
    return f"{v:.3f}".rstrip("0").rstrip(".")


def lines(path):
    """Kernel lines as (name, align, reps) -> {field: value}, cold fields prefixed."""
    out = {}
    for line in open(path):
        m = re.match(r"TS (\S+) a(\d) L\d+ R(\d+) N\d+ (.*)", line)
        if not m:
            continue
        warm, _, cold = m.group(4).partition("|")
        f = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", warm)}
        f.update({"cold_" + k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", cold)})
        out[(m.group(1), int(m.group(2)), int(m.group(3)))] = f
    return out


def main():
    args = sys.argv[1:]
    flags = {a for a in args if a in ("-a", "-c", "-l")}
    args = [a for a in args if a not in flags]
    files = []
    while args and os.path.isfile(args[0]):
        files.append(args.pop(0))
    if not files:
        files = [os.path.join(ROOT, "hil/hw/timing_suite.txt"), os.path.join(ROOT, "hil/out/timing_suite/timing_out.txt")]
    asm = bodies()
    want = lambda name: not args or any(name.startswith(p) for p in args)
    text = lambda name: "; ".join(asm.get(name, []))[:150]

    if "-l" in flags and len(files) == 2:
        a, b = lines(files[0]), lines(files[1])
        same = total = 0
        fields = {}
        for key in a:
            if key not in b or not want(key[0]):
                continue
            total += 1
            diff = [k for k in a[key] if k != "j" and a[key][k] != b[key].get(k)]
            same += not diff
            for k in diff:
                fields[k] = fields.get(k, 0) + 1
            if diff:
                print(f"{key[0]:22} a{key[1]} R{key[2]:<4} " + " ".join(f"{k}={a[key][k]}/{b[key].get(k)}" for k in diff))
        print(f"{same} of {total} kernels identical; fields that differ: " + " ".join(f"{k}:{n}" for k, n in sorted(fields.items())))
        return

    runs = [tr.load(f) for f in files]
    order = runs[0][1]
    cols = COLS[:1] if "-c" in flags else COLS
    agree = agree_cyc = total = 0
    for name, align in order:
        if not want(name):
            continue
        pairs = [r[0].get((name, align), {}) for r in runs]
        if any(len(p) != 2 for p in pairs):
            continue
        c = [tr.per_copy(p) for p in pairs]
        total += 1
        if len(c) == 1:
            print(f"{name:22} {align} " + " ".join(f"{h}={fmt(c[0][k])}" for k, h in COLS if c[0][k]) + f"   | {text(name)}")
            continue
        # Where the bus is involved the console's counts carry the refresh timer and
        # Holly's own clocks: a few hundredths of a cycle a copy for RAM, more for the
        # slow devices. Elsewhere the only
        # noise is a count or two a run that the large kernels pick up (their code shares
        # instruction-cache entries with the harness).
        bus = c[0]["24"] > 0.03 or c[0]["25"] > 0.03
        tol = lambda k: max(0.06, 0.006 * c[0][k]) if k in BUS and bus else 0.002
        diff = [(k, h) for k, h in cols if abs(c[0][k] - c[1][k]) > tol(k)]
        agree += not diff
        agree_cyc += abs(c[0]["e"] - c[1]["e"]) <= tol("e")
        if abs(c[0]["e"] - c[1]["e"]) > tol("e") and ("e", "cyc") not in diff:
            diff.insert(0, ("e", "cyc"))
        if diff or "-a" in flags:
            print(f"{name:22} {align} " + (" ".join(f"{h}={fmt(c[0][k])}/{fmt(c[1][k])}" for k, h in diff) or "same")
                  + f"   | {text(name)}")
    if len(runs) == 2:
        print(f"{agree} of {total} scenario kernels agree in every count, {agree_cyc} in cycles")


if __name__ == "__main__":
    main()
