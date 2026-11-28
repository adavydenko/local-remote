#!/usr/bin/env bash
# Start/stop the RustDesk viewer in rdk-client.
#   lab/connect.sh start [direct|relay]
#   lab/connect.sh stop
#
# relay: sets force-always-relay=Y in the client RustDesk2.toml before connect.
# Pidfile: /tmp/rdk-lab/connect.pid
set -euo pipefail
LAB=/tmp/rdk-lab
CMD=${1:?start|stop}
MODE=${2:-direct}
PIDF=$LAB/connect.pid
LOG=$LAB/rustdesk-client.log

set_relay() {
  local want=$1 cfg
  for cfg in \
    "$LAB/cfg-client/RustDesk2.toml" \
    "$LAB/cfg-client/.config/rustdesk/RustDesk2.toml"; do
    sudo test -f "$cfg" || continue
    if sudo grep -q "^force-always-relay" "$cfg"; then
      sudo sed -i "s/^force-always-relay.*/force-always-relay = '$want'/" "$cfg"
    else
      sudo sed -i "/^\[options\]/a force-always-relay = '$want'" "$cfg"
    fi
  done
}

case $CMD in
  stop)
    if [[ -f $PIDF ]]; then
      kill "$(cat "$PIDF")" 2>/dev/null || true
      rm -f "$PIDF"
    fi
    sudo pkill -f 'rustdesk --connect' 2>/dev/null || true
    set_relay N
    echo "viewer stopped"
    ;;
  start)
    [[ -f $LAB/host.id && -f $LAB/host.password ]] || {
      echo "lab not up (missing host.id / host.password)" >&2
      exit 1
    }
    # Stop any previous viewer first.
    "$0" stop >/dev/null || true
    case $MODE in
      relay) set_relay Y ;;
      direct) set_relay N ;;
      *) echo "mode must be direct|relay" >&2; exit 1 ;;
    esac
    HID=$(sudo tr -d '\r\n' <"$LAB/host.id")
    PASS=$(sudo tr -d '\r\n' <"$LAB/host.password")
    sudo ip netns exec rdk-client bash -c "
      export HOME=$LAB/cfg-client DISPLAY=:13 XDG_RUNTIME_DIR=$LAB/xdg-client
      export RUSTDESK_LOGGING=debug
      cd \$HOME
      nohup rustdesk --connect '$HID' --password '$PASS' >'$LOG' 2>&1 &
      echo \$! | tee '$PIDF' >/dev/null
      chmod 666 '$PIDF' '$LOG' 2>/dev/null || true
    "
    # rustdesk may re-exec; record the connect process from the ns.
    sleep 1
    CPID=$(sudo ip netns exec rdk-client pgrep -f 'rustdesk --connect' | head -1 || true)
    if [[ -n ${CPID:-} ]]; then
      echo "$CPID" | sudo tee "$PIDF" >/dev/null
      sudo chmod 666 "$PIDF"
    fi
    # Wait for the remote-desktop window, then size it to the client display so
    # the probe sees the barcode at scale ≈ 1 (window chrome still offsets y).
    for _ in $(seq 1 30); do
      WID=$(DISPLAY=:13 xdotool search --name 'Remote Desktop' 2>/dev/null | head -1 || true)
      [[ -n ${WID:-} ]] && break
      sleep 0.5
    done
    if [[ -n ${WID:-} ]]; then
      DISPLAY=:13 xdotool windowsize "$WID" 1920 1080 2>/dev/null || true
      DISPLAY=:13 xdotool windowmove "$WID" 0 0 2>/dev/null || true
    fi
    echo "viewer started ($MODE) pid=$(sudo cat "$PIDF") id=$HID"
    ;;
  *)
    echo "usage: $0 start|stop [direct|relay]" >&2
    exit 1
    ;;
esac
