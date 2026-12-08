#!/usr/bin/env bash
# Run hil/tests/spg_time on the console and fetch the records it leaves in RAM.
#   hil/tools/spg_fetch.sh <elf> <log> <out.bin>
set -uo pipefail
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
ELF=$1 LOG=$2 OUT=$3
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
"$(dirname "$0")/run_probe.sh" "$ELF" "$LOG" 600 || { echo "probe did not finish"; exit 1; }
read -r ADDR LEN < <(grep -a '^D ' "$LOG" | tr -d '\r' | awk '{print $2, $3}')
[ -n "${ADDR:-}" ] || { echo "no D line"; exit 1; }
sleep 2
"$DEPS/toolchains/dc/bin/dc-tool-ip" -t "$IP" -n -d "$OUT" -a "0x$ADDR" -s "$LEN"
