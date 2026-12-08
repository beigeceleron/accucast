#!/usr/bin/env bash
# Builds the bare-metal hwprobe/hwreset ELFs against dcload-ip's example crt.
set -euo pipefail
# Toolchains, KallistiOS and dcload-ip: in ACCUCAST_DEPS, by default the folder holding the repository.
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../../.." && pwd)}
cd "$(dirname "$0")"
E=${DCLOAD_SRC:-$DEPS/dcload-ip}/example-src
CC=${KOS_CC_BASE:-$DEPS/toolchains/dc/sh-elf}/bin/sh-elf-gcc
CF=(-Os -ml -m4-single-only -ffreestanding -fno-zero-initialized-in-bss -fomit-frame-pointer
    -fno-strict-aliasing -std=gnu11 -I"$E" -I"$E/../target-inc")
SRC=("$E/crt0.S" "$E/startup_support.c" "$E/dcload-syscall.s" "$E/dcload-syscalls.c" "$E/memcpy.S" hwreset.c)
LD=(-Wl,-T"$E/dc4.x" -nostartfiles -nostdlib -static)
"$CC" "${CF[@]}" "${SRC[@]}" "${LD[@]}" -o hwprobe.elf -lgcc
"$CC" "${CF[@]}" -DDO_RESET "${SRC[@]}" "${LD[@]}" -o hwreset.elf -lgcc
