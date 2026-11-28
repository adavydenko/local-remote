#!/usr/bin/env bash
# Full RustDesk matrix (do not start from an agent unless asked — long).
# Default: all 4 scenarios × lan-direct + wan-direct + lan-relay + wan-relay
# (idle once per path), then codec variants vp8/av1 for typing+motion on lan-direct.
#
# Usage: bench/matrix.sh [seconds]
# Env: WARMUP (default 8)
set -euo pipefail
cd "$(dirname "$0")/.."
DUR=${1:-16}
export WARMUP=${WARMUP:-8}

[[ -f /tmp/rdk-lab/host.id ]] || lab/up.sh

# Default path matrix uses VP8: AV1 software encode of 1080p freezes on this 4-vCPU VM.
export CODEC=${CODEC:-vp8}

for path in lan-direct wan-direct lan-relay wan-relay; do
  bench/run.sh idle "$path" "$DUR"
  for s in typing scroll motion; do
    bench/run.sh "$s" "$path" "$DUR"
  done
done

# Codec variants on lan-direct (VP8 / AV1; H.264 encode unavailable on this GPU-less VM).
for c in vp8 av1; do
  TAG="${c}-" CODEC="$c" bench/run.sh typing lan-direct "$DUR"
  TAG="${c}-" CODEC="$c" bench/run.sh motion lan-direct "$DUR"
done

# Restore LAN and default codec preference.
sudo bench/net.sh lan >/dev/null || true
echo "matrix done — see bench/results/*.json ; summarize with bench/summarize.py"
