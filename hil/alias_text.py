#!/usr/bin/env python3
"""Turn the console's sw_alias records (hil/out/exc_suite/sw_alias.bin, see hil/exc/exc.S)
into hil/hw/exc_suite/sw_alias.txt: one line per opcode, then what each of the four runs
changed against its own starting state, '-' for nothing:

    4130 r1=59c60d00 | r1=59c61300 t=0 | r1=b86dd8cf | r1=ffffffff t=0

Names: r0..r15, t (SR.T), sr (the rest of SR, when it changed), mach macl gbr pr fpul
fpscr, fr0..15 xf0..15, scr=<index>:<value>/<count> (scratch words changed), and
exc=<EXPEVT>,<SPC>,<TEA> when the run did not simply fall through to the TRAPA after the
opcode. crates/accucast-core/tests/sw_alias.rs checks accucast-core against it.

    python3 hil/alias_text.py [records.bin] [out.txt] [descriptor]

The descriptor (alias_desc for sw_alias, fpu_desc for sw_fpu) gives each pass's
registers and FPSCR; fpscr is reported against that pass's starting value.
"""
import struct
import sys

ROOT = __file__.rsplit('/hil/', 1)[0]
src = sys.argv[1] if len(sys.argv) > 1 else ROOT + '/hil/out/exc_suite/sw_alias.bin'
dst = sys.argv[2] if len(sys.argv) > 2 else ROOT + '/hil/hw/exc_suite/sw_alias.txt'
desc_name = sys.argv[3] if len(sys.argv) > 3 else 'alias_desc'
recs = open(src, 'rb').read()
code = open(ROOT + '/hil/exc/exc.bin', 'rb').read()
sym = {l.split()[2]: int(l.split()[0], 16) for l in open(ROOT + '/hil/exc/exc.sym') if len(l.split()) == 3}
word = lambda off: struct.unpack('<I', code[off:off + 4])[0]
desc = sym[desc_name] - 0xACE00000
regs = (word(desc + 8) & 0xFFFFFF) - 0xE00000  # P2 or P0 address of the table
fpscrs = [word(desc + 12 + 4 * p) for p in range(4)]
init, stride = word(desc + 28) - 0xACE00000, word(desc + 32)
SLOT, SR, GBR, LAND = (word(desc + 36 + 4 * i) for i in range(4))


def start(p):
    s = {'r%d' % i: word(regs + 64 * p + 4 * i) for i in range(16)}
    f = init + stride * p
    s.update(mach=word(f), macl=word(f + 4), gbr=GBR, pr=LAND, fpul=word(f + 8), fpscr=fpscrs[p])
    for i in range(16):
        s['fr%d' % i] = word(f + 12 + 4 * i)
        s['xf%d' % i] = word(f + 76 + 4 * i)
    return s


def effect(w):
    p = w[0] >> 16
    out = []
    if w[1] != 1 or w[2] != 0x160 or w[5] != SLOT + 4:
        out.append('exc=%03x,%08x,%08x' % (w[2] if w[1] else 0, w[5], w[4]))
    if (w[6] & 1) != (p & 1):
        out.append('t=%d' % (w[6] & 1))
    if w[6] & ~1 != SR:
        out.append('sr=%08x' % (w[6] & ~1))
    got = {'r%d' % i: w[7 + i] for i in range(16)}
    got.update(zip(['mach', 'macl', 'gbr', 'pr', 'fpul', 'fpscr'], w[23:29]))
    for i in range(16):
        got['fr%d' % i] = w[32 + i]
        got['xf%d' % i] = w[48 + i]
    s = start(p)
    out += ['%s=%08x' % (k, got[k]) for k in got if got[k] != s[k]]
    if w[29]:
        out.append('scr=%d:%08x/%d' % (w[30], w[31], w[29]))
    return ' '.join(out) or '-'


lines = []
for k in range(len(recs) // 1024):
    ws = [struct.unpack('<64I', recs[(4 * k + p) * 256:(4 * k + p + 1) * 256]) for p in range(4)]
    assert all(w[0] >> 16 == p and w[0] & 0xFFFF == ws[0][0] & 0xFFFF for p, w in enumerate(ws))
    lines.append('%04x %s' % (ws[0][0] & 0xFFFF, ' | '.join(effect(w) for w in ws)))
open(dst, 'w').write('\n'.join(lines) + '\n')
print('%d opcodes -> %s' % (len(lines), dst))
