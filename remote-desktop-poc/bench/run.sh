#!/usr/bin/env bash
# Run one benchmark: bench/run.sh <idle|typing|scroll|motion> <lan|wan> [seconds] [extra host args...]
#
# Host captures HOST_DISPLAY (default :2, an Xvfb desktop), client renders on
# CLIENT_DISPLAY (default :1). "wan" routes QUIC through tools/netem
# (30 ms RTT, 1% loss each way, 10 Mbit/s bottleneck, 50 ms queue).
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}; NET=${2:?lan|wan}; DUR=${3:-20}; shift 3 || true
HOST_DISPLAY=${HOST_DISPLAY:-:2}; CLIENT_DISPLAY=${CLIENT_DISPLAY:-:1}
BIN=target/release; OUT=bench/results/${TAG:-}${SCEN}-${NET}; mkdir -p bench/results
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

case $SCEN in
  idle) ;;
  typing) DISPLAY=$HOST_DISPLAY $BIN/pattern ${PATTERN_ARGS:-} & pids+=($!) ;;
  scroll)
    DISPLAY=$HOST_DISPLAY $BIN/pattern & pids+=($!)
    DISPLAY=$HOST_DISPLAY xfce4-terminal --disable-server --geometry 180x50+200+60 -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' & pids+=($!) ;;
  motion) DISPLAY=$HOST_DISPLAY $BIN/pattern --motion 1280x640 ${PATTERN_ARGS:-} & pids+=($!) ;;
  *) echo "unknown scenario $SCEN"; exit 1 ;;
esac
sleep 1

DISPLAY=$HOST_DISPLAY $BIN/host --once "$@" > "$OUT.host.jsonl" 2> "$OUT.host.log" & pids+=($!)
PORT=4433
if [ "$NET" = wan ]; then
  $BIN/netem --delay-ms 15 --loss-pct 1 --rate-mbit 10 --queue-ms 50 2> "$OUT.netem.log" & pids+=($!)
  PORT=5433
fi
sleep 0.5
DISPLAY=$CLIENT_DISPLAY $BIN/client --connect 127.0.0.1:$PORT --duration-s "$DUR" --auto-input \
  --metrics "$OUT.frames.csv" --summary "$OUT.json" 2> "$OUT.client.log"
sleep 1
grep -E "input events" "$OUT.host.log" || true
cat "$OUT.json"; echo
