#!/usr/bin/env bash
# Upload and run a probe ELF on the console, its output to <log>, and return as soon as the
# probe is finished. Probes print "T done" and then reboot the console (arch_reboot), but
# dc-tool-ip keeps waiting after that; this stops it once either line is in the log, or
# after the timeout (then the console may need hil/tools/dcload_reboot.py).
#
#   hil/tools/run_probe.sh <elf> <log> [timeout secs, default 1500]
#
# Exit status: 0 finished ("T done" seen), 1 not finished (timeout or dc-tool ended early).
set -uo pipefail
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
ELF=$1 LOG=$2 TIMEOUT=${3:-1500}
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
"$DEPS/toolchains/dc/bin/dc-tool-ip" -t "$IP" -x "$ELF" > "$LOG" 2>&1 &
pid=$!
end=$((SECONDS + TIMEOUT))
while kill -0 "$pid" 2>/dev/null; do
    if grep -aq -e '^T done' -e '^arch: rebooting' "$LOG"; then
        # Let the last lines arrive, then stop dc-tool.
        sleep 2
        kill "$pid" 2>/dev/null
        break
    fi
    if [ $SECONDS -ge $end ]; then
        kill "$pid" 2>/dev/null
        break
    fi
    sleep 2
done
wait "$pid" 2>/dev/null
grep -aq '^T done' "$LOG"
