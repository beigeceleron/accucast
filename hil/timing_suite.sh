#!/usr/bin/env bash
# Builds hil/tests/timing_suite, runs it on the console (or with EMU=1 on the emulator)
# and leaves hil/out/timing_suite/timing_out.txt.
#   hil/timing_suite.sh [name prefix...]
# With prefixes only the scenarios beginning with one of them run, and the interrupt, bus
# and video probes only if `+specials` is among them.
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
cd "$(dirname "$0")/.."
OUT=hil/out/timing_suite
mkdir -p "$OUT"
rm -f "$OUT/timing_out.txt" "$OUT/filter.txt"
if [ $# -gt 0 ]; then
    printf '%s\n' "$@" > "$OUT/filter.txt"
fi
set +u  # KOS's environ scripts read unset variables
source "${KOS_ENVIRON:-$DEPS/kos/environ.sh}" >/dev/null 2>&1
set -u
export PATH="$DEPS/toolchains/dc/sh-elf/bin:$PATH"
make -C hil/tests/timing_suite HIL_OUT_DIR="$PWD/$OUT" >/dev/null
if [ -n "${EMU:-}" ]; then
    cargo run -q --release -p accucast -- run --max-steps 20000000000 --pc-root / hil/tests/timing_suite/timing_suite.elf 2>&1 | grep -E '^TS!|stopped'
else
    hil/run_classified.sh hil/tests/timing_suite/timing_suite.elf "$OUT/console.log" "${TIMEOUT:-300}"
    grep '^TS' "$OUT/console.log" || true
fi
wc -l "$OUT/timing_out.txt"
