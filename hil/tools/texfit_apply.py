#!/usr/bin/env python3
"""Copy a fit's terms (examples/texfit: hil/out/texfit/scalars.txt, or the file given, and
the tables its output ends with, if that is given too) into accucast_pvr::timing's COSTS.
   hil/tools/texfit_apply.py [scalars.txt] [texfit's output]"""
import os, re, sys
root = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..')
path = os.path.join(root, 'crates/accucast-pvr/src/timing.rs')
s = open(path).read()
vals = {}
for l in open(sys.argv[1] if len(sys.argv) > 1 else os.path.join(root, 'hil/out/texfit/scalars.txt')):
    k, v = l.split(None, 1)
    vals[k] = v.strip()
def num(x, nd=4):
    t = f'{float(x):.{nd}f}'.rstrip('0')
    return t + '0' if t.endswith('.') else t
def field(name, text):
    global s
    s, n = re.subn(rf'(\n    {name}: )[^\n]*,\n', lambda m: m.group(1) + text + ',\n', s, count=1)
    assert n == 1, name
def const(name, text):
    global s
    s, n = re.subn(rf'(\nconst {name}: [^=]*= )[^\n]*;\n', lambda m: m.group(1) + text + ';\n', s, count=1)
    assert n == 1, name
def arr(text):
    return '[' + ', '.join(num(x) for x in text.strip('[]').split(',')) + ']'
consts = {'ss': 'SS_PX', 'presort_tr': 'PRESORT_TR', 'pal32_px': 'PAL32_PX', 'run_slack': 'RUN_SLACK', 'fixed': 'FIXED'}
skip = {'isp_ahead', 'mem_stage', 'isp_hide', 'overlap', 'fixed'}
groups = {}
for k, v in vals.items():
    m = re.fullmatch(r'(bus_vis|tex_round)_(\d+)', k)
    if m:
        groups.setdefault(m.group(1), {})[int(m.group(2))] = v
    elif k in ('isp_mod_entry_op', 'isp_mod_entry_tr', 'isp_mod_tri_op', 'isp_mod_tri_tr'):
        groups.setdefault(k[:-3], {})[0 if k.endswith('op') else 1] = v
    elif k in ('ss_point', 'ss_bilinear'):
        groups.setdefault('ss', {})[0 if k == 'ss_point' else 1] = v
    elif k == 'run_cost':
        const('RUN_COST', arr(v))
    elif k == 'size':
        field('size', arr(v))
    elif k in consts:
        const(consts[k], num(v))
    elif k in skip:
        continue
    else:
        field(k, num(v))
for g, d in groups.items():
    text = '[' + ', '.join(num(d[i]) for i in sorted(d)) + ']'
    if g in consts:
        const(consts[g], text)
    else:
        field(g, text)
# The tables, from the fit's output.
if len(sys.argv) > 2:
    out = open(sys.argv[2]).read()
    for name in ('TEX_COST', 'VQ_SCATTER'):
        m = re.search(rf'#\[rustfmt::skip\]\nconst {name}:.*?\n\];\n', out, re.S)
        assert m, name
        s, n = re.subn(rf'#\[rustfmt::skip\]\nconst {name}:.*?\n\];\n', lambda _: m.group(0), s, count=1, flags=re.S)
        assert n == 1, name
open(path, 'w').write(s)
print('applied', len(vals), 'terms')
