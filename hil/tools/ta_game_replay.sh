#!/usr/bin/env bash
# Replay recordings of a game's input to the TA on the console (hil/tests/ta_game_replay): pack
# each (hil/tools/ta_game_replay_pack.py), build its ELFs, run it RUNS times (default 3) and keep
# the records as <dir>/<name>_hw.txt, _hw_2.txt, ...
#   ACCUCAST_TA_RECORD=hil/out/ta_game_replay:N,M accucast boot ...   (the recordings)
#   hil/tools/ta_game_replay.sh hil/out/ta_game_replay/ta_N.bin ...
# Recordings come from a game's disc: they, the ELFs and the records stay in hil/out.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
DEPS=${ACCUCAST_DEPS:-$(cd "$ROOT/.." && pwd)}
RUNS=${RUNS:-3}
for BIN in "$@"; do
  BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
  DIR=$(dirname "$BIN") NAME=$(basename "$BIN" .bin)
  python3 "$HERE/ta_game_replay_pack.py" "$BIN" "$DIR/$NAME.pack" || exit 1
  bash -c "source '$DEPS/kos/environ.sh' && make -s -C '$ROOT/hil/tests/ta_game_replay' PACK='$DIR/$NAME.pack' OUT='$DIR'" || exit 1
  for r in $(seq 1 "$RUNS"); do
    SUF=$([ "$r" = 1 ] && echo "" || echo "_$r")
    "$HERE/spg_fetch.sh" "$DIR/$NAME.elf" "$DIR/${NAME}_log$SUF.txt" "$DIR/${NAME}_out$SUF.bin" > /dev/null 2>&1
    grep -a '^T[RBC] ' "$DIR/${NAME}_out$SUF.bin" > "$DIR/${NAME}_hw$SUF.txt"
    echo "$NAME run $r: $(wc -l < "$DIR/${NAME}_hw$SUF.txt") records"
  done
done
