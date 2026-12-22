#!/usr/bin/env bash
# Run hil/tests/bba_time (or bba_wire) on the console and fetch its log.
#   hil/tools/bba_time.sh <elf> <out.txt> [seconds to wait, default 200]
# dcload is deaf while the probe has the adapter, and the first system call after it is handed
# back is sometimes lost (dcload sends a request once), so this does not wait for the program's
# last line: once the console answers ping again after having been deaf, dcload is restarted
# (hil/tools/dcload_reboot.py) and the log, still in RAM, downloaded.
set -uo pipefail
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
ELF=$1 OUT=$2 WAIT=${3:-200}
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
TOOL=$DEPS/toolchains/dc/bin/dc-tool-ip
up() { ping -c 1 -W 1 "$IP" > /dev/null; }
"$TOOL" -t "$IP" -x "$ELF" > "$OUT.log" 2>&1 &
pid=$!
end=$((SECONDS + WAIT)) deaf=0 ok=0
while [ $SECONDS -lt $end ] && [ $ok -lt 8 ]; do
    if ! grep -aq ': chip taken over' "$OUT.log"; then :
    elif up; then [ $deaf -ge 2 ] && ok=$((ok + 1))
    else deaf=$((deaf + 1)) ok=0; fi
    grep -aq '^T done' "$OUT.log" && break
    sleep 1
done
kill $pid 2> /dev/null
wait $pid 2> /dev/null
grep -aq '^T done' "$OUT.log" || python3 "$(dirname "$0")/dcload_reboot.py" "$IP"
sleep 6
read -r ADDR LEN < <(grep -a '^D ' "$OUT.log" | tr -d '\r' | awk '{print $2, $3}')
[ -n "${ADDR:-}" ] || { echo "the probe did not start"; exit 1; }
timeout 60 "$TOOL" -t "$IP" -n -d "$OUT.bin" -a "0x$ADDR" -s "$LEN" > /dev/null || exit 1
tr -d '\0' < "$OUT.bin" > "$OUT" && rm "$OUT.bin"
grep -q '^I log complete' "$OUT"
