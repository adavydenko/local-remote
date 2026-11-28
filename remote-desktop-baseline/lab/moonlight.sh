#!/usr/bin/env bash
# Moonlight (moonlight-qt 6.2.0, extracted AppImage at /opt/moonlight-qt) inside the rdb-client namespace.
#   lab/moonlight.sh pair                  PIN-pair with the lab host (PIN submitted via Sunshine's API)
#   lab/moonlight.sh stream [moonlight args...]   stream "Desktop" on CLIENT_DISPLAY (default :3),
#                                   fullscreen unless ML_DISPLAY_MODE=windowed|borderless
#   lab/moonlight.sh list
set -euo pipefail
HOST=${HOST:-100.64.0.1}
CLIENT_DISPLAY=${CLIENT_DISPLAY:-:3}
ML=/opt/moonlight-qt/AppRun
export XDG_RUNTIME_DIR=/tmp/rdb-lab/xdg-client
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"

if [ "$CLIENT_DISPLAY" = :3 ] && [ ! -S /tmp/.X11-unix/X3 ]; then
  Xvfb :3 -screen 0 1920x1080x24 -nolisten tcp > /tmp/rdb-lab/xvfb3.log 2>&1 &
  sleep 1
fi

in_client() {
  sudo ip netns exec rdb-client sudo -u "$(id -un)" env DISPLAY="$CLIENT_DISPLAY" HOME="$HOME" \
    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" "$@"
}

case ${1:-} in
  pair)
    # The PIN is entered on the host side (here: Sunshine's API on its tailnet address, as the
    # admin would in the web UI). Non-browser clients are exempt from Sunshine's CSRF check.
    # Sunshine >= 2026.9 lists pending requests with the requester's address; approve only ours.
    read -r WU WP < /tmp/rdb-lab/sunshine/webui-credentials
    api() { sudo ip netns exec rdb-host curl -sk -u "$WU:$WP" "$@"; }
    for stale in $(api "https://$HOST:47990/api/pin" | python3 -c \
      'import json,sys; print(" ".join(p["id"] for p in json.load(sys.stdin)["pairings"]))'); do
      api -X DELETE "https://$HOST:47990/api/pin" -H 'Content-Type: application/json' \
        -d "{\"pairing_id\":\"$stale\"}" >/dev/null
    done
    PIN=$(printf "%04d" $((RANDOM % 10000)))
    in_client timeout 60 "$ML" pair "$HOST" --pin "$PIN" > /tmp/rdb-lab/moonlight-pair.log 2>&1 &
    pair_pid=$!
    sleep 3
    ID=$(api "https://$HOST:47990/api/pin" | python3 -c \
      'import json,sys; print([p["id"] for p in json.load(sys.stdin)["pairings"] if p["address"]=="100.64.0.2"][0])')
    api -X POST "https://$HOST:47990/api/pin" -H 'Content-Type: application/json' \
      -d "{\"pairing_id\":\"$ID\",\"pin\":\"$PIN\",\"name\":\"rd-client\"}"
    echo
    # moonlight-qt's `pair` keeps its (hidden) window open after success; confirm on the host side.
    for _ in $(seq 30); do
      grep -q "phrase=pairchallenge" /tmp/rdb-lab/moonlight-pair.log && \
        api "https://$HOST:47990/api/clients/list" | grep -q '"rd-client"' && break
      sleep 1
    done
    pkill -f "moonlight pair $HOST" 2>/dev/null || true
    wait $pair_pid 2>/dev/null || true
    api "https://$HOST:47990/api/clients/list" | grep -q '"rd-client"' && echo "paired (PIN $PIN)" || {
      tail -20 /tmp/rdb-lab/moonlight-pair.log; exit 1; }
    ;;
  list) in_client "$ML" list "$HOST" ;;
  stream)
    shift
    in_client "$ML" stream "$HOST" Desktop --resolution 1920x1080 --fps 60 --display-mode "${ML_DISPLAY_MODE:-fullscreen}" \
      --video-codec H.264 --video-decoder software --no-vsync --no-frame-pacing --absolute-mouse \
      --audio-on-host --quit-after "$@"
    ;;
  *) echo "usage: $0 pair|list|stream [args]"; exit 1 ;;
esac
