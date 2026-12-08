"""Pack extract.py samples into the binary format uvsearch reads.

Usage: python3 tobin.py <in.pkl> <out.bin>

Little-endian: b'UVB2', u32 polygon count; per polygon u32 vertex count
(3 or 4), that many vertices of 5 f32 (x, y, z, u, v), u32 su, u32 sv,
f32 off (see extract.py: the hardware index is floor(u*su - off) mod su) and
u32 sample count; per sample f32 X, f32 Y, f64 exact u*su - off, f64 exact
v*sv - off, u16 hardware u index, u16 hardware v index.
"""
import sys, pickle, struct
polys = pickle.load(open(sys.argv[1], 'rb'))
with open(sys.argv[2], 'wb') as f:
    f.write(b'UVB2' + struct.pack('<I', len(polys)))
    for t, px, m in polys:
        f.write(struct.pack('<I', len(t)))
        f.write(struct.pack(f'<{5 * len(t)}f', *[c for v in t for c in v[:5]]))
        f.write(struct.pack('<IIfI', m['su'], m['sv'], m['off'], len(px)))
        for X, Y, ue, ve, (hu, hv) in px:
            f.write(struct.pack('<ffddHH', X, Y, float(ue), float(ve), hu, hv))
