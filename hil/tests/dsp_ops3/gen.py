#!/usr/bin/env python3
"""dsp_ops3's tests: writes tests.h (for the probe) and tests.txt (for the Rust test)."""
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


# 1. SHIFT 0-3 into EFREG4-7, and into TEMP (read back through B), for sums in and past 24 bits.
for v, c in [(0x7FFFFF, 0), (0x400000, 0), (0x3FFFFF, 0), (-0x400000, 0), (-0x400001, 0), (0x123456, 0), (-0x123456, 0), (0x7FFFFF, 0xFFF), (-0x800000, 0xFFF)]:
    test('EWT shifts %x %x' % (v & 0xFFFFFF, c), [stp(ysel=1), stp(ysel=1, bsel=1, ewt=1, ewa=4, shift=0), stp(ysel=1, bsel=1, ewt=1, ewa=5, shift=1),
         stp(ysel=1, bsel=1, ewt=1, ewa=6, shift=2), stp(ysel=1, bsel=1, ewt=1, ewa=7, shift=3), stp(ysel=1, bsel=1)], coef=[c, 0, 0, 0, 0, 0], temp=v)
    # The value comes from MEMS0 (x 0xFFF, plus itself again for sums past 24 bits), not from TEMP: TWT
    # rewrites a different TEMP entry each sample, so a TEMP source would feed back.
    for s in range(4):
        test('TWT shift%d %x %x' % (s, v & 0xFFFFFF, c), [stp(xsel=1, ira=0, ysel=1, zero=1), stp(xsel=1, ira=0, ysel=1, bsel=1),
             stp(ysel=1, bsel=1, twt=1, twa=9, shift=s), stp(ysel=1, zero=1), stp(tra=9, ysel=1)], coef=[0xFFF, 0xFFF if c else 0, 0, 0, 0], mems=(v, 0, 0, 0))
# 2. ADRL at SHIFT 1 and 2 (and 0, 3), from an ACC and from INPUTS, then MRD ADREB.
ring_idx = [(0x100 + i) & 0xFFFF for i in range(64)]
for v in [0x005000, 0x03F000, 0x7FF000, -0x005000]:
    for s in range(4):
        test('ADRL shift%d %x' % (s, v & 0xFFFFFF), [stp(xsel=1, ira=0, ysel=1), stp(ysel=1, bsel=1, adrl=1, shift=s), stp(), stp(mrd=1, table=1, masa=0, adreb=1), stp(), stp(iwt=1, iwa=0), stp(ysel=1, zero=1)], temp=v, mems=(0x050000, 0, 0, 0), ring=ring_idx)
# 3. Ring addressing through MDEC_CT (TABLE 0): MWT at MADRS 10 each sample (value from TEMP); MRD at 10 (same
#    sample), 11 and 9 -> IWT into MEMS 0, 1, 2. The ring is cleared before each test, and a test is under a turn.
for nofl in (0, 1):
    test('ring MWT10 MRD10/11/9 nofl%d' % nofl, [stp(ysel=1), stp(mwt=1, masa=10, ysel=1, bsel=1, nofl=nofl), stp(nofl=nofl), stp(mrd=1, masa=10, nofl=nofl),
         stp(nofl=nofl), stp(mrd=1, masa=11, iwt=1, iwa=0, nofl=nofl), stp(nofl=nofl), stp(mrd=1, masa=9, iwt=1, iwa=1, nofl=nofl), stp(nofl=nofl),
         stp(iwt=1, iwa=2, nofl=nofl), stp(ysel=1, zero=1, nofl=nofl)], temp=0x123456)
# RBL wrap (RBL 0: 8K words): MADRS60 = 8192 and MADRS61 = 8191 + NXADR read what MWT wrote at MADRS62 = 0.
test('ring wrap 8192 vs 0', [stp(ysel=1), stp(mwt=1, masa=62, ysel=1, bsel=1), stp(), stp(mrd=1, masa=60), stp(), stp(iwt=1, iwa=0), stp(ysel=1, zero=1)], temp=0x345678)
test('ring wrap 8191+NXADR vs 0', [stp(ysel=1), stp(mwt=1, masa=62, ysel=1, bsel=1), stp(), stp(mrd=1, masa=61, nxadr=1), stp(), stp(iwt=1, iwa=0), stp(ysel=1, zero=1)], temp=0x345678)
# 4. One entry written and read in one step.
test('IWT and INPUTS same step', [stp(), stp(mrd=1, table=1, masa=0), stp(), stp(iwt=1, iwa=0, xsel=1, ira=0, yrl=1, zero=1), stp(zero=1), stp(ysel=2, zero=1)], temp=0x1000, mems=(0x7FF000, 0, 0, 0), ring=[0x1234])
test('IWT and INPUTS next step', [stp(), stp(mrd=1, table=1, masa=0), stp(), stp(iwt=1, iwa=0), stp(xsel=1, ira=0, yrl=1, zero=1), stp(zero=1), stp(ysel=2, zero=1)], temp=0x1000, mems=(0x7FF000, 0, 0, 0), ring=[0x1234])
test('TWT and TRA same step', [stp(xsel=1, ira=0, ysel=1, zero=1), stp(twt=1, twa=7, tra=7, ysel=1, shift=3), stp(ysel=1, bsel=1)], coef=[0xFFF, 0, 0], mems=(0x400000, 0, 0, 0), temp=0x111111)
# 5. Redesigned: MWT then MRD of one word, ending on a step with a known ACC.
rw = [0x1234, 0x5678]
test('MWT1 MRD3 same', [stp(ysel=1), stp(mwt=1, table=1, masa=2, ysel=1, bsel=1), stp(ysel=1, bsel=1), stp(mrd=1, table=1, masa=2, ysel=1, bsel=1), stp(), stp(iwt=1, iwa=0), stp(ysel=1, zero=1)], temp=0x123456, ring=rw)
test('MRD1 MWT1 same step', [stp(ysel=1), stp(mrd=1, mwt=1, table=1, masa=2, ysel=1, bsel=1), stp(), stp(iwt=1, iwa=0), stp(ysel=1, zero=1)], temp=0x123456, ring=rw)
# 6. TEMP direction (raw, read by hand): a counter through TEMP. Step 0: ACC = TEMP[r] + 1 (X = MEMS0 0x1000 x COEF 1);
#    step 1: TWT TEMP[9]. Every TEMP entry starts 0. The count says how often the chain went round.
for r in (8, 9, 10):
    test('RAW counter TRA%d TWA9' % r, [stp(tra=r, xsel=1, ira=0, ysel=1), stp(twt=1, twa=9, shift=3, ysel=1, bsel=1), stp(ysel=1, zero=1), stp(tra=9, ysel=1)], coef=[1, 0, 0, 0], mems=(0x1000, 0, 0, 0), temp=0)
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
