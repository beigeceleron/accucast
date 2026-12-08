#!/usr/bin/env bash
# Builds the exception/interrupt scenarios: exc.bin (code at 0xACE00000), exc.sym, exc.list
# (scenario name and address, one per line) for the console and for the model.
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
cd "$(dirname "$0")"
TC=${TOOLCHAIN:-$DEPS/toolchains/dc/sh-elf/bin}
"$TC/sh-elf-gcc" -ml -m4-single-only -nostdlib -nostartfiles -Wl,-Ttext=0xACE00000 -Wl,-e,_start -o exc.elf exc.S
"$TC/sh-elf-objcopy" -j .text -O binary exc.elf exc.bin
"$TC/sh-elf-nm" exc.elf > exc.sym
grep -E " T (sc|sw)_" exc.sym | sort | awk '{print $3, "0x" $1}' | sort -k2 > exc.list
grep -E " exc_run$" exc.sym
wc -l exc.list; ls -l exc.bin
