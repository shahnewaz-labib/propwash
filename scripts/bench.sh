#!/bin/sh
# Performance benchmark: fly every map along a fixed path and compare with the saved baseline.
#
#   scripts/bench.sh                 # digital video, every map, against bench/baseline-digital.toml
#   VIDEO=gopro scripts/bench.sh     # another video system (analog, digital, gopro)
#   scripts/bench.sh --maps maps/kobuleti.toml,maps/cumulus.toml
#   scripts/bench.sh --save          # make this run the new baseline
#
# Exit code 2 = a map got slower than the baseline (beyond the tolerance) or is unplayable
# (95th percentile frame over 25 ms); 3 = a map failed to run (then nothing is saved). Results go to bench/latest-<video>.toml. Baselines are
# per machine: the report says which GPU and resolution it was measured on.
set -e
cd "$(dirname "$0")/.."
VIDEO=${VIDEO:-digital}
SAVE=0
ARGS=""
for a in "$@"; do
    if [ "$a" = "--save" ]; then SAVE=1; else ARGS="$ARGS $a"; fi
done
cargo build --release
# it needs a window: from a shell without one (cron, ssh), use the local X display
if [ -z "$DISPLAY" ] && [ -z "$WAYLAND_DISPLAY" ]; then export DISPLAY=:0; fi
mkdir -p bench
BASE=bench/baseline-$VIDEO.toml
OUT=bench/latest-$VIDEO.toml
CMP=""
[ -f "$BASE" ] && [ "$SAVE" = 0 ] && CMP="--baseline $BASE"
set +e
# shellcheck disable=SC2086
./target/release/fpv-sim --bench "$OUT" --video "$VIDEO" --seconds "${BENCH_SECONDS:-25}" --repeat "${BENCH_REPEAT:-2}" $CMP $ARGS
status=$?
set -e
if [ "$SAVE" = 1 ] && [ -f "$OUT" ] && [ "$status" != 3 ]; then
    cp "$OUT" "$BASE"
    echo "saved $BASE"
elif [ "$SAVE" = 1 ]; then
    echo "not saved: maps failed to run"
fi
exit $status
