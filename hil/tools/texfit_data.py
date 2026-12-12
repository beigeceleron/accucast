#!/usr/bin/env python3
"""The texture-cost fit's data (examples/texfit): one line a measurement,
   <frame prefix> <mask> <console TSP cycles, display off> <tag>
mask: region-array list words left out (bit k: word k; 0x18 no_tr, 0x26 no_op, 0x3E none).
- pvr_timing rounds 1-7: the emulator's dump of each scene (ACCUCAST_FRAME_DUMP=...:off-runs,
  hil/out/synth/rN/), the console's median at line 40 (hil/hw/pvr_timing*.txt);
- replayed game frames (hil/out/frame_replay/*_hw.txt): whole and the three variants,
  the console's median at the game's start line.
Writes hil/out/texfit/data.txt."""
import os, re, statistics as st, glob
root = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..')
os.chdir(root)
out = []
def medians(path, line):
    g = {}
    for l in open(path, errors='replace'):
        f = l.split()
        if len(f) == 8 and f[0] == 'R' and f[2] == '0' and (line is None or f[3] == str(line)):
            g.setdefault(f[1], []).append(int(f[7]))
    return {k: st.median(v) for k, v in g.items() if all(v)}
for r in range(1, 13):
    log = f'hil/out/synth/r{r}.log'
    if not os.path.exists(log):
        continue
    scenes, sweep = [], set()
    dumps = []
    for l in open(log, errors='replace'):
        if l.startswith('S '):
            scenes.append(l.split()[1])
        elif l.startswith('R '):
            f = l.split()
            if f[3] != '40':
                sweep.add(f[1])
        m = re.match(r'frame dump: render (\d+) to (\S+)', l)
        if m:
            dumps.append(f'{m.group(2)}/frame_{m.group(1)}')
    hw = medians(f'hil/hw/pvr_timing{"" if r == 1 else r}.txt', 40)
    i = 0
    for s in scenes:
        if i >= len(dumps):
            break
        d = dumps[i]
        i += 2 if s in sweep else 1
        if s in hw:
            out.append(f'{d} 0 {hw[s]:.0f} r{r}:{s}')
# Each tile's steady time (frame_replay's TILES records, T <entry> <x> <y> <reps> <video>
# <isp> <tsp>: a repeat's time), its frame where the replay's frame is; and the generated
# renders (examples/framegen, hil/out/gen).
TILE_DIRS = {'doa2': ['hil/out/doa2/frames', 'hil/out/doa2/frames2'], 'jgr': ['hil/out/jgr/frames'],
             'doa2t8': ['hil/out/texfit/patched/doa2t8'], 'jgrt8': ['hil/out/texfit/patched/jgrt8'],
             'gen': ['hil/out/gen']}
# Generated frames' tiles the model is not of (tile numbers in region order). 34: the
# textured tiles whose parameters share an SDRAM bank with the texture (the first 2 MB;
# ~130-230 cycles a tile more). 35, 36: the same tile with its parameters across the
# banks and chips. 41-46 (the texture cache's sheets on 8-bit, 4-bit and non-twiddled
# textures): their bilinear tiles, whose reads the cache's model does not have right.
SHEET1_BIL = set(range(81, 162)) | set(range(190, 215)) | set(range(228, 240)) | set(range(265, 290))
SHEET2_BIL = set(range(0, 16)) | set(range(27, 38)) | set(range(42, 46)) | set(range(76, 79))
GEN_OUT = {34: set(range(16, 75)), 35: range(300), 36: range(300),
           41: SHEET1_BIL, 43: SHEET1_BIL, 45: SHEET1_BIL, 42: SHEET2_BIL, 44: SHEET2_BIL, 46: SHEET2_BIL}
# Each tile's cost inside its frame: the frame's first k region entries (P records:
# P <k> <video> <isp> <tsp>) less its first k-1 (the first tile has none before it).
for hwf in sorted(glob.glob('hil/out/frame_replay/px_*_hw.txt')):
    name = os.path.basename(hwf)[:-7]
    game, n = name.removeprefix('px_').rsplit('_', 1)
    prefix = next((d for d in TILE_DIRS[game] if os.path.exists(f'{d}/frame_{n}.vram')), None)
    if prefix is None:
        continue
    xy, pre = {}, {}
    for l in open(hwf, errors='replace'):
        f = l.split()
        if not f or not all(x.isdigit() for x in f[1:]):
            continue
        if f[0] == 'T' and len(f) == 8:
            xy[int(f[1])] = (int(f[2]), int(f[3]))
        elif f[0] == 'P' and len(f) == 5:
            pre[int(f[1])] = int(f[4])
    for k in sorted(pre):
        if k - 1 in pre and pre[k - 1] > 0 and pre[k] > pre[k - 1] and k - 1 in xy:
            x, y = xy[k - 1]
            out.append(f'{prefix}/frame_{n} frame:{x},{y} {pre[k] - pre[k - 1]} f{game}:{n}:{x},{y}')
for hwf in sorted(glob.glob('hil/out/frame_replay/tl_*_hw.txt')) + sorted(glob.glob('hil/out/frame_replay/gen_*_hw.txt')):
    name = os.path.basename(hwf)[:-7]
    game, n = name.removeprefix('tl_').rsplit('_', 1)
    dirs = TILE_DIRS[game]
    prefix = next((d for d in dirs if os.path.exists(f'{d}/frame_{n}.vram')), None)
    if prefix is None:
        continue
    # (Only renders with the span sorter as games set it, by tag then offset: the model
    # is of that; hil/gen's frames 22-24 are the same tiles with it off or changed.)
    with open(f'{prefix}/frame_{n}.regs', 'rb') as rf:
        rf.seek(0x30)
        if int.from_bytes(rf.read(4), 'little') != 0x101:
            continue
    reps, isp = {}, {}
    out_of_fit = GEN_OUT.get(int(n), ()) if game == 'gen' else ()
    for l in open(hwf, errors='replace'):
        f = l.split()
        if len(f) != 8 or f[0] != 'T' or not all(x.isdigit() for x in f[1:]):
            continue
        if int(f[1]) - 1 in out_of_fit:
            continue
        reps.setdefault((int(f[2]), int(f[3])), {})[int(f[4])] = int(f[7])
        if f[4] == '1' and int(f[6]) > 0:
            isp[(int(f[2]), int(f[3]))] = int(f[6])
    # The ISP's time for the tile alone (from the start to ISP done), its own measurement.
    for (x, y), v in sorted(isp.items()):
        out.append(f'{prefix}/frame_{n} isp:{x},{y} {v} i{game}:{n}:{x},{y}')
    # And its TSP done alone (5137, its ISP work, then its TSP work).
    for (x, y), r in sorted(reps.items()):
        if 1 in r and r[1] > 0:
            out.append(f'{prefix}/frame_{n} alone:{x},{y} {r[1]} a{game}:{n}:{x},{y}')
    for (x, y), r in sorted(reps.items()):
        if 1 in r and len(r) == 2:
            k = max(r)
            steady = (r[k] - r[1]) / (k - 1)
            if steady > 0:
                out.append(f'{prefix}/frame_{n} tile:{x},{y} {steady:.1f} t{game}:{n}:{x},{y}')
for hwf in sorted(glob.glob('hil/out/frame_replay/*_hw.txt')):
    name = os.path.basename(hwf)[:-7]
    if name.startswith(('tl_', 'tiles_', 'gen_', 'px_')):
        continue
    game, n = name.rsplit('_', 1)
    # Where each group's frames are (the *t8 groups: framepatch tex8 copies).
    dirs = {'doa2': ['hil/out/doa2/frames', 'hil/out/doa2/frames2'], 'jgr': ['hil/out/jgr/frames'],
            'doa2t8': ['hil/out/texfit/patched/doa2t8'], 'jgrt8': ['hil/out/texfit/patched/jgrt8']}[game]
    prefix = next((d for d in dirs if os.path.exists(f'{d}/frame_{n}.vram')), dirs[0])
    lines = [l.split()[3] for l in open(hwf, errors='replace') if l.startswith('R ') and l.split()[1] == name and l.split()[3] != '40']
    line = max(set(lines), key=lines.count) if lines else '521'
    hw = medians(hwf, line)
    for var, mask in (('', 0), ('_no_tr', 0x18), ('_no_op', 0x26), ('_none', 0x3E)):
        if name + var in hw:
            out.append(f'{prefix}/frame_{n} {mask} {hw[name + var]:.0f} {game}:{n}{var or "_full"}')
# pvr_suite's scenes (the fixtures), timed by hil/tools/render_times.sh into
# hil/hw/pvr_render_times_*.txt: the median of the display-off runs over every run; each
# fixture's VRAM and registers unpacked to hil/out/texfit/suite/<name>.{vram,regs}.
import subprocess
suite = {}
for path in sorted(glob.glob('hil/hw/pvr_render_times_*.txt')):
    for l in open(path, errors='replace'):
        f = l.split()
        if len(f) >= 9 and f[1] == 'render' and f[7] == 'disp=0':
            t = int(f[6].removeprefix('tsp='))
            if t:
                suite.setdefault(f[2], []).append(t)
os.makedirs('hil/out/texfit/suite', exist_ok=True)
for name, ts in sorted(suite.items()):
    fx = f'fixtures/{name}'
    if not os.path.exists(f'{fx}/vram_pre.bin.zst'):
        continue
    pre = f'hil/out/texfit/suite/{name}'
    for src, dst in (('vram_pre.bin.zst', 'vram'), ('pvr_regs.bin.zst', 'regs')):
        if not os.path.exists(f'{pre}.{dst}'):
            subprocess.run(['zstd', '-qdf', f'{fx}/{src}', '-o', f'{pre}.{dst}'], check=True)
    out.append(f'{pre} 0 {st.median(ts):.0f} suite:{name}')
open('hil/out/texfit/data.txt', 'w').write('\n'.join(out) + '\n')
print(len(out), 'measurements')
