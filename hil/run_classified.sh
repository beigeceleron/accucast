#!/usr/bin/env bash
# Upload and run an ELF on the console and say how it ended, as one line:
#
#   OUTCOME exit                     the program returned to dcload
#   OUTCOME dcload-exception <code>  an exception reached dcload's handler (register dump)
#   OUTCOME reset <secs>             the console rebooted: after the timeout it came back
#                                    with dcload's disc loader at 0x8C010000 (the boot ROM
#                                    loads 1ST_READ.BIN there), <secs> after the run began
#   OUTCOME running                  it answers but the loader is not there and the program
#                                    did not finish (still running, or dcload regained
#                                    control some other way)
#   OUTCOME lockup                   no answer within POLL seconds: needs a controller reset
#                                    (A+B+X+Y+Start) or a power cycle
#
# The console always boots into dcload-ip, so a reset is recoverable and distinguishable
# from a lock-up; nothing in RAM survives either, so a program that may crash must stream
# its progress to the host. The emulator has the same outcomes (accucast_core::machine::Stop:
# Exit/Returned, DcloadException, ManualReset); they should agree test by test.
#
#   hil/run_classified.sh <elf> <log> [timeout secs]      (POLL=300 by default)
set -uo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
ELF=$1 LOG=$2 TIMEOUT=${3:-120} POLL=${POLL:-300}
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
TOOL=$DEPS/toolchains/dc/bin/dc-tool-ip
# The first word of dcload-ip's 1st_read loader (target-src/1st_read/loader.s:
# mov.l init_sr,r0; ldc r0,sr).
LOADER=400ed00f
start=$(date +%s)
cd "$(dirname "$0")/.."
timeout "$TIMEOUT" "$TOOL" -t "$IP" -x "$ELF" > "$LOG" 2>&1
rc=$?
if grep -q '^R0B0: 0x' "$LOG"; then
    code=$(grep -m1 -i -o 'expevt[^0-9a-fx]*0x[0-9a-f]*' "$LOG" || true)
    echo "OUTCOME dcload-exception ${code:-?}"
    exit 0
fi
if [ $rc -eq 0 ]; then
    echo "OUTCOME exit"
    exit 0
fi
# Timed out: wait for the console, then see what it is running.
while [ $(( $(date +%s) - start )) -lt $(( TIMEOUT + POLL )) ]; do
    if ping -c 1 -W 1 "$IP" >/dev/null 2>&1; then
        m=$(mktemp)
        if timeout 20 "$TOOL" -t "$IP" -n -d "$m" -a 0xAC010000 -s 0x10 >/dev/null 2>&1; then
            w=$(od -A n -t x4 -N 4 "$m" | tr -d ' ')
            rm -f "$m"
            if [ "$w" = "$LOADER" ]; then
                echo "OUTCOME reset $(( $(date +%s) - start ))"
            else
                echo "OUTCOME running"
            fi
            exit 0
        fi
        rm -f "$m"
    fi
    sleep 2
done
echo "OUTCOME lockup"
