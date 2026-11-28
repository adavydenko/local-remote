#!/usr/bin/env bash
# Whole-frame H.264 vs. changed-tile encoding on the same captured frames.
# Usage: bench/tilestudy.sh <typing|barcode|scroll|drag|motion> [seconds]
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}; DUR=${2:-15}
export DISPLAY=${HOST_DISPLAY:-:2}
BIN=target/release; mkdir -p bench/results/tiles
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT
case $SCEN in
  typing)
    W=$(xdotool search --name Mousepad | tail -1); xdotool windowactivate --sync "$W" 2>/dev/null || true
    (while :; do xdotool type --delay 120 "The quick brown fox jumps over the lazy dog. "; xdotool key Return; done) & pids+=($!) ;;
  barcode) $BIN/pattern & pids+=($!) ;;
  scroll)
    xfce4-terminal --disable-server --geometry 180x50+200+60 -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' & pids+=($!) ;;
  drag)
    W=$(xdotool search --name Mousepad | tail -1)
    (i=0; while :; do x=$((200 + (i*13) % 900)); y=$((100 + (i*7) % 400)); xdotool windowmove "$W" $x $y; i=$((i+1)); sleep 0.016; done) & pids+=($!) ;;
  motion) $BIN/pattern --motion 1280x640 & pids+=($!) ;;
  *) echo "unknown scenario"; exit 1 ;;
esac
sleep 1
$BIN/tilestudy --seconds "$DUR" 2>/dev/null | tee "bench/results/tiles/$SCEN.json"
