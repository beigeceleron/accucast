#!/usr/bin/env bash
# Time every pvr_suite scene's render on the console (pvr_suite "@render": hil_time_render,
# 8 runs with the display on and 4 with its reads off) in one upload, into <out>
# (hil/hw/pvr_render_times_<n>.txt; run it several times: runs differ, see
# docs/development.md "Scoring the renderer").
#
#   DC_IP=... hil/tools/render_times.sh <out> [scene ...]   (default: every scene but
#   region_noflush_last, whose render never ends, and rtt)
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
DEPS=${ACCUCAST_DEPS:-$(cd "$ROOT/.." && pwd)}
IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
OUT=$1; shift
DIR="$ROOT/hil/out/pvr_suite_times"
mkdir -p "$DIR"
set +u
source "$DEPS/kos/environ.sh"
set -u
make -s -B -C "$ROOT/hil/tests/pvr_suite" HIL_OUT_DIR="$DIR" >/dev/null
ELF="$ROOT/hil/tests/pvr_suite/pvr_suite.elf"
if [ $# -eq 0 ]; then
    printf '@list\n' > "$DIR/scenes.txt"
    rm -f "$DIR/scene_names.txt"
    timeout 120 "$DEPS/toolchains/dc/bin/dc-tool-ip" -t "$IP" -x "$ELF" > "$DIR/list.log" 2>&1 || true
    set -- $(grep -v -x -e region_noflush_last -e rtt "$DIR/scene_names.txt")
fi
{ printf '@render\n@only\n'; printf '%s\n' "$@"; } > "$DIR/scenes.txt"
rm -f "$DIR/render_cycles.txt"
LOG="$DIR/run.log"
"$DEPS/toolchains/dc/bin/dc-tool-ip" -t "$IP" -x "$ELF" > "$LOG" 2>&1 &
pid=$!
end=$((SECONDS + 3600))
while kill -0 "$pid" 2>/dev/null; do
    if grep -aq '^HIL: done' "$LOG"; then sleep 2; kill "$pid" 2>/dev/null; break; fi
    if [ $SECONDS -ge $end ]; then kill "$pid" 2>/dev/null; echo "timed out" >&2; exit 1; fi
    sleep 3
done
wait "$pid" 2>/dev/null || true
[ -s "$DIR/render_cycles.txt" ] || { echo "no render_cycles.txt; see $LOG" >&2; exit 1; }
cp "$DIR/render_cycles.txt" "$OUT"
echo "$(grep -c '^HIL: render' "$OUT") records, $(grep -c '^HIL: begin\|^HIL: render .* 0 video' "$OUT") scenes -> $OUT"
