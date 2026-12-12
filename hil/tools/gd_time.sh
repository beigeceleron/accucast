#!/usr/bin/env bash
# Run hil/tests/gd_time (or gd_time_swap) and write its log as text: what it printed, then
# the log it left in RAM (its "D <addr> <bytes>" line says where).
#
#   hil/tools/gd_time.sh console <elf> <out.txt>
#       on the console at $DC_IP; dc-tool fetches the log
#   hil/tools/gd_time.sh emu <elf> <out.txt> [accucast run options...]
#       on accucast (`accucast run <elf> --rom-boot --dump-ram ...`), e.g.
#       --disc GAME.gdi --drive katana; run from where the boot ROM is found
set -uo pipefail
DEPS=${ACCUCAST_DEPS:-$(cd "$(dirname "$0")/../../.." && pwd)}
MODE=$1 ELF=$2 OUT=$3
shift 3
RAW=$OUT.raw BIN=$OUT.bin
case $MODE in
console)
    IP=${DC_IP:?set DC_IP to the IP address of the Dreamcast}
    "$(dirname "$0")/run_probe.sh" "$ELF" "$RAW" 3000 || { echo "probe did not finish"; exit 1; }
    read -r ADDR LEN < <(grep -a '^D ' "$RAW" | tr -d '\r' | awk '{print $2, $3}')
    [ -n "${ADDR:-}" ] || { echo "no D line"; exit 1; }
    sleep 2
    "$DEPS/toolchains/dc/bin/dc-tool-ip" -t "$IP" -n -d "$BIN" -a "0x$ADDR" -s "$LEN" > /dev/null || exit 1
    ;;
emu)
    ACCUCAST=${ACCUCAST:-$(dirname "$0")/../../target/release/accucast}
    RAM=$OUT.ram
    "$ACCUCAST" run "$ELF" --rom-boot --dump-ram "$RAM" --max-steps 1000000000000 "$@" > "$RAW" 2> "$OUT.err" || { echo "accucast failed: $(tail -3 "$OUT.err")"; exit 1; }
    read -r ADDR LEN < <(grep -a '^D ' "$RAW" | tr -d '\r' | awk '{print $2, $3}')
    [ -n "${ADDR:-}" ] || { echo "no D line"; exit 1; }
    dd if="$RAM" of="$BIN" bs=65536 iflag=skip_bytes,count_bytes skip=$((0x$ADDR - 0x8C000000)) count="$LEN" status=none
    rm -f "$RAM"
    ;;
*)
    echo "usage: $0 console|emu <elf> <out.txt> [accucast run options]"; exit 2 ;;
esac
{ tr -d '\r' < "$RAW"; cat "$BIN"; } > "$OUT"
rm -f "$BIN"
echo "$OUT: $(grep -c '^R ' "$OUT") results"
