#!/usr/bin/env bash
# Builds hil/player/player.bin (flat image for 0x8C001000) and prints `done`'s offset.
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
cd "$(dirname "$0")"
TC=${TOOLCHAIN:-$DEPS/toolchains/dc/sh-elf/bin}
"$TC/sh-elf-gcc" -ml -m4-single-only -nostdlib -nostartfiles -Wl,-Ttext=0x8C001000 -Wl,-e,_start -o player.elf player.S
"$TC/sh-elf-objcopy" -j .text -O binary player.elf player.bin
"$TC/sh-elf-nm" player.elf | grep -E " (_start|done)$"
ls -l player.bin
