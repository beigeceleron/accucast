#!/usr/bin/env bash
# Replay a captured frame on the console (hil/tests/frame_replay): upload its VRAM and
# registers to where the probe reads them, run the probe, fetch its records.
#   hil/tools/frame_replay.sh <frame prefix (…/frame_N)> <probe elf> <out prefix>
# Writes <out>.log (dc-tool's) and <out>.txt (the records).
set -uo pipefail
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
FRAME=$1 ELF=$2 OUT=$3
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
TOOL="$DEPS/toolchains/dc/bin/dc-tool-ip"
# (dc-tool-ip's status after an upload is not 0 even when it worked: its "Transferred" line is.)
timeout 90 "$TOOL" -t "$IP" -n -u "$FRAME.vram" -a 0x0c700000 > "$OUT.log" 2>&1
timeout 30 "$TOOL" -t "$IP" -n -u "$FRAME.regs" -a 0x0c6fe000 >> "$OUT.log" 2>&1
[ "$(grep -ac '^Transferred' "$OUT.log")" = 2 ] || { echo "upload failed"; exit 1; }
"$(dirname "$0")/spg_fetch.sh" "$ELF" "$OUT.run.log" "$OUT.txt"
