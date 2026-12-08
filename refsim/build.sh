#!/usr/bin/env bash
# Builds the differential-test template.
#   build.sh        template.{elf,bin,sym}: for the GNU simulator and accucast-core (code at 0x1000)
#   build.sh hw     template_hw.{elf,bin,sym}: for the console, everything in uncached RAM
#                   (code 0xACE00000, case 0xACE10000, output 0xACE10400, save word 0xACE10F00)
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../.." && pwd)}
cd "$(dirname "$0")"
TC=${TOOLCHAIN:-$DEPS/toolchains/dc/sh-elf/bin}
CC=("$TC/sh-elf-gcc" -ml -m4-single-only -nostdlib -nostartfiles)
if [ "${1:-}" = hw ]; then
  "${CC[@]}" -Wa,--defsym,CASE=0xACE10000 -Wa,--defsym,OUT=0xACE10400 -Wa,--defsym,SAVE=0xACE10F00 \
     -Wl,-Ttext=0xACE00000 -Wl,-e,run_case -o template_hw.elf template.S
  "$TC/sh-elf-objcopy" -j .text -O binary template_hw.elf template_hw.bin
  "$TC/sh-elf-nm" template_hw.elf > template_hw.sym
  grep -E " (run_case|L_exec_start)$" template_hw.sym || true
  ls -l template_hw.bin
else
  "${CC[@]}" -Wl,-Ttext=0x1000 -Wl,-e,_start -o template.elf template.S
  "$TC/sh-elf-objcopy" -j .text -O binary template.elf template.bin
  "$TC/sh-elf-nm" template.elf > template.sym
  grep -E " (run_case|_start|L_exec_start)$" template.sym || true
  ls -l template.bin
fi
