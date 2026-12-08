#!/usr/bin/env bash
# Runs refdiff's random instruction cases on the console and compares the result
# with accucast-core. Needs the console at the dcload-ip prompt (its address in $DC_IP,
# required) and KOS's environment (KOS_ENVIRON, default kos/environ.sh in ACCUCAST_DEPS).
#
#   hil/insn_fuzz.sh [--single N] [--seq N] [--len L] [--seed S] [--show K]
#
# Steps: build refsim/template_hw; refdiff --emit hil/out/insn_fuzz (cases.bin,
# template_hw.bin, ours.bin); build hil/tests/insn_fuzz and run it on the console
# (it writes hw.bin); refdiff --compare. A console that hangs on a case leaves a short
# hw.bin; the comparison names the first missing case (reset with `accucast-hil reset`, then
# rerun with another --seed).
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
cd "$(dirname "$0")/.."
OUT=hil/out/insn_fuzz
EMIT=(); SHOW=6
while [ $# -gt 0 ]; do
  case "$1" in
    --show) SHOW=$2; shift 2;;
    *) EMIT+=("$1"); shift;;
  esac
done
refsim/build.sh hw >/dev/null
cargo run -q --release -p accucast-core --example refdiff -- --emit "$OUT" "${EMIT[@]}"
rm -f "$OUT/hw.bin"
# shellcheck disable=SC1090
set +u  # KOS's environ scripts read unset variables
source "${KOS_ENVIRON:-$DEPS/kos/environ.sh}" >/dev/null 2>&1
set -u
export PATH="$DEPS/toolchains/dc/sh-elf/bin:$PATH"
make -C hil/tests/insn_fuzz clean >/dev/null
make -C hil/tests/insn_fuzz HIL_OUT_DIR="$PWD/$OUT" >/dev/null
cargo run -q -p accucast-hil -- run hil/tests/insn_fuzz/insn_fuzz.elf --timeout 900
cargo run -q --release -p accucast-core --example refdiff -- --compare "$OUT" --fpscr-flags --show "$SHOW"
