#!/usr/bin/env bash
# Builds hil/tests/fp_sweep, runs it on the console over hil/out/fp_sweep/sweep_in.bin
# (written by hil/fp_sweep.py emit ...) and leaves sweep_out.bin next to it.
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
cd "$(dirname "$0")/.."
OUT=hil/out/fp_sweep
rm -f "$OUT/sweep_out.bin"
set +u  # KOS's environ scripts read unset variables
source "${KOS_ENVIRON:-$DEPS/kos/environ.sh}" >/dev/null 2>&1
set -u
export PATH="$DEPS/toolchains/dc/sh-elf/bin:$PATH"
make -C hil/tests/fp_sweep clean >/dev/null
make -C hil/tests/fp_sweep HIL_OUT_DIR="$PWD/$OUT" >/dev/null
cargo run -q -p accucast-hil -- run hil/tests/fp_sweep/fp_sweep.elf --timeout "${TIMEOUT:-300}"
ls -l "$OUT/sweep_out.bin"
