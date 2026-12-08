#!/usr/bin/env python3
"""Restart dcload-ip on the console when a program has been left running.

    hil/tools/dcload_reboot.py [ip]

When a run is cut off (hil/run_classified.sh says `OUTCOME running`) the program is
usually waiting inside a dcload system call for a host that has gone. dcload still
answers uploads then but ignores the command to execute, so every later run stalls after
"Transferred". Its reboot command gets it back; `dc-tool-ip -r` is meant to send it but
fails ("Socket operation on non-socket": it never opens its socket), so this does:
"RBOT" and two zero words, by UDP to port 53535. It only works while dcload has control;
a program spinning with interrupts off needs the controller reset (A+B+X+Y+Start).
"""
import os
import socket
import struct
import sys

ip = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("DC_IP")
if not ip:
    sys.exit("dcload_reboot.py: give the Dreamcast's IP as the argument or in DC_IP")
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("0.0.0.0", 53535))
s.sendto(b"RBOT" + struct.pack(">II", 0, 0), (ip, 53535))
