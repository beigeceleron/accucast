#!/usr/bin/env bash
# Replay generated renders (examples/framegen: hil/out/gen/frame_N) on the console, each
# tile alone and eight times over (hil/tests/frame_replay with TILES):
#   DC_IP=... hil/tools/gen_replay.sh N [N ...]
# Builds hil/out/frame_replay/gen_N.elf and leaves the records in gen_N_hw.txt, where
# hil/tools/texfit_data.py finds them. The probe is built with PROGRESS (a line printed
# every ten tiles: without it the console stalls on heavy frames) and without the
# prefix renders (they stall some frames at a prefix); each frame is tried three times
# from a reboot.
set -uo pipefail
cd "$(dirname "$0")/../.."
: "${DC_IP:?set DC_IP to the IP address of the Dreamcast}"
out=hil/out/frame_replay
for n in "$@"; do
    touch hil/tests/frame_replay/main.c
    make -s -C hil/tests/frame_replay FRAME="$PWD/hil/out/gen/frame_$n" NAME="gen_$n" EXTRA="-DPROGRESS -DPREFIX=0" 2>&1 | grep -iE "error" | head -3
    for try in 1 2 3; do
        python3 hil/tools/dcload_reboot.py "$DC_IP" > /dev/null 2>&1
        sleep 12
        if hil/tools/frame_replay.sh "hil/out/gen/frame_$n" "$out/gen_$n.elf" "$out/gen_${n}_hw" > "$out/gen_${n}_hw.replay.log" 2>&1 \
            && [ "$(grep -ac '^T ' "$out/gen_${n}_hw.txt")" -ge 600 ]; then
            echo "gen_$n: $(grep -ac '^T ' "$out/gen_${n}_hw.txt") tile records (try $try)"
            break
        fi
        echo "gen_$n: try $try failed: $(tail -1 "$out/gen_${n}_hw.replay.log")"
    done
done
