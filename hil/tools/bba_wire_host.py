#!/usr/bin/env python3
"""The host's side of hil/tests/bba_wire: sends the bursts of datagrams the console asks for.

    DC_IP=... hil/tools/bba_wire_host.py [seconds, default 240]

A request is "BBAQ", a sequence number, a count and the frames' sizes (without FCS). The host
speaks first, every second until it is asked something: a firewall then lets the console in.
"""
import os
import socket
import struct
import sys
import time

console = (os.environ["DC_IP"], 40000)
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("0.0.0.0", 47000))
s.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1 << 20)
s.settimeout(1)
end = time.time() + float(sys.argv[1] if len(sys.argv) > 1 else 240)
asked = 0
last = 0.0
while time.time() < end:
    try:
        d, who = s.recvfrom(2048)
    except (TimeoutError, OSError):
        if time.time() - last > 3:
            try:
                s.sendto(b"hello", console)
            except OSError:
                pass
        continue
    if who[0] != console[0] or d[:4] != b"BBAQ":
        continue
    seq, n = struct.unpack(">IH", d[4:10])
    out = [struct.pack(">IH", seq, i).ljust(z - 42, b"\x55") for i, z in enumerate(struct.unpack(f">{n}H", d[10:10 + 2 * n]))]
    for p in out:
        s.sendto(p, who)
    asked += 1
    last = time.time()
print(f"{asked} bursts sent")
