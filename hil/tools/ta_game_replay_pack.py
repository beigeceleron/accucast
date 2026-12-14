#!/usr/bin/env python3
"""Pack a recording of the TA's input (ACCUCAST_TA_RECORD's ta_N.bin, the format in
accucast-pvr's system.rs, `TaRecord`) for hil/tests/ta_game_replay:

    hil/tools/ta_game_replay_pack.py <ta_N.bin> <out.pack>

The pack, little-endian u32s: `TRPK`, the events' count, the lines' count, the SPG line of
the list init and the cycles into it, the registers' count; the registers to set before
the list init (offset, value); the events, four words each: the cycle from the list init
the game sent it, the cycle the TA took it (its last line), kind << 24 | a, b; then, from a
multiple of 32 bytes, the lines. Kinds: 1 a run of b lines from line a that the CPU sent
less than GAP cycles apart each (the probe sends it by CH2-DMA: the CPU cannot read lines
from RAM as fast as the game made them); 2 a word by the CPU, b; 3 a CH2-DMA of b bytes
from line a; 4 a PVR register written, offset a, value b.
"""
import struct
import sys

# What the list init and the display read: TA_GLOB_TILE_CLIP, TA_ALLOC_CTRL, TA_OL_BASE,
# TA_ISP_BASE, TA_OL_LIMIT, TA_ISP_LIMIT, TA_NEXT_OPB_INIT, FPU_CULL_VAL; FB_R_CTRL,
# FB_R_SOF1, FB_R_SOF2, FB_R_SIZE.
REGS = [0x13C, 0x140, 0x124, 0x128, 0x12C, 0x130, 0x164, 0x078, 0x044, 0x050, 0x054, 0x05C]
# A gap between the CPU's lines (cycles from one sent to the next) that ends a run.
GAP = 64


def main():
    src, out = sys.argv[1], sys.argv[2]
    b = open(src, 'rb').read()
    magic, ver, line, into, n = struct.unpack_from('<4sIIII', b, 0)
    assert magic == b'TARP' and ver == 2, 'not a TA recording (version 2)'
    regs = b[20:20 + 0x2000]
    reg = lambda o: struct.unpack_from('<I', regs, o)[0]
    events, lines, sent = [], [], 0
    at = 20 + 0x2000
    for i in range(n):
        e = struct.unpack_from('<11I', b, at + 44 * i)
        t, taken, kind, w = e[0], e[1], e[2], e[3:]
        if kind == 0:
            last = events[-1] if events else None
            if last and last[2] >> 24 == 1 and t - sent < GAP and last[2] & 0xFFFFFF == len(lines) - last[3]:
                events[-1] = (last[0], taken, last[2], last[3] + 1)
            else:
                events.append((t, taken, 1 << 24 | len(lines), 1))
            sent = t
            lines.append(w)
        elif kind == 1:
            # The game's CH2-DMA: taken when its last line is.
            k = max(j for j, e in enumerate(events[-4:], len(events) - min(4, len(events))) if e[2] >> 24 == 3)
            events[k] = (events[k][0], taken, events[k][2], events[k][3])
            lines.append(w)
        elif kind == 2:
            events.append((t, taken, 2 << 24, w[0]))
        elif kind == 3:
            events.append((t, taken, 3 << 24 | len(lines), w[0]))
        elif kind == 4:
            events.append((t, taken, 4 << 24 | w[0], w[1]))
    head = struct.pack('<4sIIIII', b'TRPK', len(events), len(lines), line, into, len(REGS))
    head += b''.join(struct.pack('<II', o, reg(o)) for o in REGS)
    head += b''.join(struct.pack('<4I', *e) for e in events)
    head += b'\0' * (-len(head) % 32)
    body = b''.join(struct.pack('<8I', *w) for w in lines)
    open(out, 'wb').write(head + body)
    dma = sum(1 for e in events if e[2] >> 24 == 3)
    runs = sum(1 for e in events if e[2] >> 24 == 1)
    print(f'{out}: {len(events)} events, {runs} runs of the CPU\'s lines, {len(lines)} lines, {dma} CH2-DMAs, line {line} +{into} cycles')


if __name__ == '__main__':
    main()
