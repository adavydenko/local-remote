#!/usr/bin/env bash
# Set client codec-preference, reconnect, run typing + motion on lan-direct.
#   bench/codec.sh <vp8|av1|vp9> [seconds]
#
# Notes (GPU-less VM):
#   - VP8 / AV1: software encode available
#   - H.264: peer encoding reports h264:false — skip
#   - VP9: used for i444 / true-color text paths
set -euo pipefail
cd "$(dirname "$0")/.."
CODEC=${1:?vp8|av1|vp9}
DUR=${2:-16}
export WARMUP=${WARMUP:-8}
LAB=/tmp/rdk-lab

case $CODEC in
  vp8|av1|vp9) ;;
  *) echo "codec must be vp8|av1|vp9" >&2; exit 1 ;;
esac

[[ -f $LAB/host.id ]] || lab/up.sh

for cfg in "$LAB/cfg-client/RustDesk2.toml" "$LAB/cfg-client/.config/rustdesk/RustDesk2.toml"; do
  [[ -f $cfg ]] || continue
  if grep -q '^codec-preference' "$cfg"; then
    sudo sed -i "s/^codec-preference.*/codec-preference = '$CODEC'/" "$cfg"
  else
    sudo sed -i "/^\[options\]/a codec-preference = '$CODEC'" "$cfg"
  fi
  # VP9 + true color for text sharpness style runs.
  if [[ $CODEC == vp9 ]]; then
    if grep -q '^i444' "$cfg"; then
      sudo sed -i "s/^i444.*/i444 = 'Y'/" "$cfg"
    else
      sudo sed -i "/^\[options\]/a i444 = 'Y'" "$cfg"
    fi
  fi
done

lab/connect.sh stop >/dev/null 2>&1 || true
TAG="${CODEC}-" CODEC="$CODEC" bench/run.sh typing lan-direct "$DUR"
TAG="${CODEC}-" CODEC="$CODEC" bench/run.sh motion lan-direct "$DUR"
echo "codec $CODEC done"
