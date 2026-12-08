#!/usr/bin/env bash
# Time a whole console boot: run hil/tests/reboot_time (a jump to the boot ROM's reset
# vector), then poll dcload-ip until it answers. Prints the seconds from the program's
# "REBOOT" line to dcload-ip answering. DC_IP picks the console (or 127.0.0.2, the emulator).
set -uo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
cd "$(dirname "$0")/.."
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
TOOL=$DEPS/toolchains/dc/bin/dc-tool-ip
OUT=$(mktemp -d)
stdbuf -oL -eL "$TOOL" -t "$IP" -x tests/reboot_time/reboot_time.elf > "$OUT/log" 2>&1 &
pid=$!
until grep -q '^REBOOT' "$OUT/log"; do sleep 0.05; done
t0=$(date +%s.%N)
# Give the reboot a moment to start so the old dcload-ip does not answer.
sleep 0.5
until timeout 2 "$TOOL" -t "$IP" -n -d "$OUT/m" -a 0x8C004000 -s 0x20 >/dev/null 2>&1; do :; done
t1=$(date +%s.%N)
kill $pid 2>/dev/null
echo "boot to dcload-ip answering: $(echo "$t1 - $t0" | bc) s"
rm -rf "$OUT"
