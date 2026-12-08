#!/usr/bin/env bash
# Builds hil/exc, runs hil/tests/exc_suite on the console and leaves hil/out/exc_suite/exc_out.txt.
#   hil/exc_suite.sh
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
cd "$(dirname "$0")/.."
OUT=hil/out/exc_suite
mkdir -p "$OUT"
hil/exc/build.sh >/dev/null
cp hil/exc/exc.bin hil/exc/exc.list "$OUT/"
rm -f "$OUT/exc_out.txt"
set +u  # KOS's environ scripts read unset variables
source "${KOS_ENVIRON:-$DEPS/kos/environ.sh}" >/dev/null 2>&1
set -u
export PATH="$DEPS/toolchains/dc/sh-elf/bin:$PATH"
make -C hil/tests/exc_suite clean >/dev/null
make -C hil/tests/exc_suite HIL_OUT_DIR="$PWD/$OUT" >/dev/null
cargo run -q -p accucast-hil -- run hil/tests/exc_suite/exc_suite.elf --timeout "${TIMEOUT:-120}" || true
ls -l "$OUT/exc_out.txt"
