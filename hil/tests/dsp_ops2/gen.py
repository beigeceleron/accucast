#!/usr/bin/env python3
"""dsp_ops2's tests: writes tests.h (for the probe) and tests.txt (for the Rust test)."""
import json


def stp(tra=0, twt=0, twa=0, xsel=0, ysel=0, ira=0, iwt=0, iwa=0, table=0, mwt=0, mrd=0, ewt=0, ewa=0, adrl=0, frcl=0,
        shift=0, yrl=0, negb=0, zero=0, bsel=0, nofl=0, masa=0, adreb=0, nxadr=0):
    return (tra << 9 | twt << 8 | twa << 1, xsel << 15 | ysel << 13 | ira << 7 | iwt << 6 | iwa << 1,
            table << 15 | mwt << 14 | mrd << 13 | ewt << 12 | ewa << 8 | adrl << 7 | frcl << 6 | shift << 4 | yrl << 3
            | negb << 2 | zero << 1 | bsel,
            nofl << 15 | masa << 9 | adreb << 8 | nxadr << 7)


T = []


def test(name, steps, coef=None, temp=0, mems=(0, 0, 0, 0), slot=(0, 0), ring=None):
    T.append(dict(name=name, steps=steps, coef=coef or [0] * len(steps), temp=temp & 0xFFFFFF,
                  mems=[m & 0xFFFFFF for m in mems], slot=slot, ring=ring or []))


vals = [0, 1, 2, -1, -2, 0x100, -0x100, 0x7FFFFF, -0x800000, 0x123456, -0x123456, 0x7FF, -0x800]
# 1. B = TEMP, negated or not (X x COEF 0 = 0).
for v in vals:
    test('B=TEMP %x' % (v & 0xFFFFFF), [stp(ysel=1)], temp=v)
    test('B=-TEMP %x' % (v & 0xFFFFFF), [stp(ysel=1, negb=1)], temp=v)
# 2. B = ACC negated: ACC0 = TEMP; ACC1 = -ACC0.
for v in vals:
    test('B=-ACC %x' % (v & 0xFFFFFF), [stp(ysel=1), stp(ysel=1, bsel=1, negb=1)], temp=v)
# 3. Sums past 24 bits.
for v, c in [(0x7FFFFF, 0xFFF), (-0x800000, 0xFFF), (0x400000, 0xFFF), (-0x400000, 0x1000), (0x7FFFFF, 0x1000), (0x600000, 0x800)]:
    test('X*Y+B %x %x' % (v & 0xFFFFFF, c), [stp(ysel=1)], coef=[c], temp=v)
    test('X*Y+B x3 %x %x' % (v & 0xFFFFFF, c), [stp(ysel=1), stp(ysel=1, bsel=1), stp(ysel=1, bsel=1)], coef=[c, c, c], temp=v)
    test('X*Y+B x6 %x %x' % (v & 0xFFFFFF, c), [stp(ysel=1)] + [stp(ysel=1, bsel=1)] * 5, coef=[c] * 6, temp=v)
# 4. Y_REG: YRL from MEMS0, then X = TEMP (0x1000: exact) x YSEL 2 / 3.
for m in [0x123456, -0x123456, 0x7FFFFF, -0x800000, 0x000FFF, 0x00F00F, -1]:
    test('YSEL2 %x' % (m & 0xFFFFFF), [stp(xsel=1, ira=0, yrl=1, zero=1), stp(zero=1), stp(ysel=2, zero=1)], temp=0x1000, mems=(m, 0, 0, 0))
    test('YSEL3 %x' % (m & 0xFFFFFF), [stp(xsel=1, ira=0, yrl=1, zero=1), stp(zero=1), stp(ysel=3, zero=1)], temp=0x1000, mems=(m, 0, 0, 0))
    test('YRL then YSEL2 same step %x' % (m & 0xFFFFFF), [stp(xsel=1, ira=0, yrl=1, zero=1), stp(ysel=2, zero=1)], temp=0x1000, mems=(m, 0, 0, 0))
# 5. FRC: ACC0 = TEMP; FRCL with SHIFT s; then X = MEMS1 (0x1000) x FRC.
for v in [0x123456, -0x123456, 0x7FFFFF, -0x800000, 0x0007FF, 0x3FF800]:
    for s in range(4):
        test('FRC shift%d %x' % (s, v & 0xFFFFFF), [stp(ysel=1), stp(ysel=1, bsel=1, frcl=1, shift=s), stp(xsel=1, ira=1, ysel=0, zero=1)], temp=v, mems=(0, 0x1000, 0, 0))
# 7. INPUTS: MIXS from the slot and EXTS, through Y_REG.
for sv in [0x1234, -0x1234, 0x7FFF, -0x8000]:
    test('MIXS3 YSEL2 %x' % (sv & 0xFFFF), [stp(xsel=1, ira=0x23, yrl=1, zero=1), stp(zero=1), stp(ysel=2, zero=1)], temp=0x1000, slot=(sv, 3))
    test('MIXS3 YSEL3 %x' % (sv & 0xFFFF), [stp(xsel=1, ira=0x23, yrl=1, zero=1), stp(zero=1), stp(ysel=3, zero=1)], temp=0x1000, slot=(sv, 3))
test('EXTS0 YSEL2', [stp(xsel=1, ira=0x30, yrl=1, zero=1), stp(zero=1), stp(ysel=2, zero=1)], temp=0x1000)
# 8. X = INPUTS (MEMS0) x COEF.
for m in [0x123456, -0x123456, 0x7FFFFF, -0x800000]:
    for c in [0xFFF, 0x1000, 0x1FFF, 0x001]:
        test('X=MEMS %x Y=%x' % (m & 0xFFFFFF, c), [stp(xsel=1, ira=0, ysel=1, zero=1)], coef=[c], mems=(m, 0, 0, 0))
# 9. MRD/IWT timing and NOFL.
rw = [0x1234, 0x5678]
test('MRD1 IWT2-5', [stp(), stp(mrd=1, table=1, masa=0), stp(iwt=1, iwa=0), stp(iwt=1, iwa=1), stp(iwt=1, iwa=2), stp(iwt=1, iwa=3)], ring=rw)
test('MRD1 MRD3 IWT3-6', [stp(), stp(mrd=1, table=1, masa=0), stp(), stp(mrd=1, table=1, masa=1, iwt=1, iwa=0), stp(iwt=1, iwa=1), stp(iwt=1, iwa=2), stp(iwt=1, iwa=3)], ring=rw)
test('MRD1 nofl, arrive nofl', [stp(), stp(mrd=1, table=1, masa=0, nofl=1), stp(nofl=1), stp(iwt=1, iwa=0, nofl=1), stp(iwt=1, iwa=1)], ring=rw)
test('MRD1 nofl, arrive plain', [stp(), stp(mrd=1, table=1, masa=0, nofl=1), stp(), stp(iwt=1, iwa=0), stp(iwt=1, iwa=1, nofl=1)], ring=rw)
test('MRD1 plain, arrive nofl', [stp(), stp(mrd=1, table=1, masa=0), stp(nofl=1), stp(iwt=1, iwa=0, nofl=1)], ring=rw)
# 10. MWT then MRD of the same word.
test('MWT1 MRD3 same', [stp(ysel=1), stp(mwt=1, table=1, masa=2, ysel=1, bsel=1), stp(ysel=1, bsel=1), stp(mrd=1, table=1, masa=2, ysel=1, bsel=1), stp(), stp(iwt=1, iwa=0)], temp=0x123456, ring=rw)
test('MRD1 MWT1 same step', [stp(ysel=1), stp(mrd=1, mwt=1, table=1, masa=2, ysel=1, bsel=1), stp(), stp(iwt=1, iwa=0)], temp=0x123456, ring=rw)
# 11. TEMP written and read in one sample, and the next sample's offset.
for (twa, tra) in [(5, 5), (5, 6), (5, 4), (127, 0), (0, 127)]:
    test('TWT%d TRA%d' % (twa, tra), [stp(ysel=1, zero=1, xsel=1, ira=0, yrl=0), stp(twt=1, twa=twa, ysel=1, zero=1), stp(), stp(tra=tra, ysel=1)], coef=[0xFFF, 0, 0, 0], mems=(0x400000, 0, 0, 0), temp=0x111111)
# 12. ADRS (ADRL, then MRD ADREB) and NXADR.
ring_idx = [(0x100 + i) & 0xFFFF for i in range(64)]
for m in [0x050000, 0x3F0000, -0x010000]:
    test('ADRL inputs %x' % (m & 0xFFFFFF), [stp(xsel=1, ira=0, adrl=1), stp(), stp(), stp(mrd=1, table=1, masa=0, adreb=1), stp(), stp(iwt=1, iwa=0)], mems=(m, 0, 0, 0), ring=ring_idx)
for v in [0x005000, 0x03F000, 0x7FF000]:
    test('ADRL shifted %x' % v, [stp(ysel=1), stp(ysel=1, bsel=1, adrl=1, shift=3), stp(), stp(mrd=1, table=1, masa=0, adreb=1), stp(), stp(iwt=1, iwa=0)], temp=v, ring=ring_idx)
test('NXADR', [stp(), stp(mrd=1, table=1, masa=0, nxadr=1), stp(), stp(iwt=1, iwa=0)], ring=ring_idx)

L = ['/* Generated by gen.py: the tests. */', 'static const struct t {', '    const char *name; int n; uint16_t step[12][4]; uint16_t coef[12];',
     '    uint32_t temp, mems[4]; int16_t slot_v; uint8_t isel; int nring; uint16_t ring[64];', '} tests[] = {']
for t in T:
    st = ',\n        '.join('{0x%04X, 0x%04X, 0x%04X, 0x%04X}' % s for s in t['steps'])
    co = ', '.join('0x%04X' % ((c & 0x1FFF) << 3) for c in t['coef'])
    rg = ', '.join('0x%04X' % w for w in t['ring']) or '0'
    L.append('    {"%s", %d, {%s}, {%s}, 0x%06X, {0x%06X, 0x%06X, 0x%06X, 0x%06X}, %d, %d, %d, {%s}},' % (
        t['name'], len(t['steps']), st, co, t['temp'], *t['mems'], t['slot'][0], t['slot'][1], len(t['ring']), rg))
L.append('};')
open('tests.h', 'w').write('\n'.join(L) + '\n')
with open('tests.txt', 'w') as f:
    f.write('# dsp_ops2 tests (gen.py): name | steps (4 hex words each) | COEF (13-bit) | TEMP | MEMS0-3 | slot value | ISEL | ring words\n')
    for t in T:
        f.write('%s | %s | %s | %06x | %s | %d | %d | %s\n' % (
            t['name'], ' '.join('%04x.%04x.%04x.%04x' % tuple(s) for s in t['steps']), ' '.join('%04x' % (c & 0x1FFF) for c in t['coef']),
            t['temp'], ' '.join('%06x' % m for m in t['mems']), t['slot'][0], t['slot'][1], ' '.join('%04x' % w for w in t['ring'])))
print(len(T), 'tests')
