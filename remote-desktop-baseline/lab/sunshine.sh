#!/usr/bin/env bash
# Start the lab host desktop (:2, as in the PoC) and Sunshine inside the rdb-host namespace.
# Usage: lab/sunshine.sh [key=value ...]   extra Sunshine config overrides, e.g. lan_encryption_mode=2
# Env: SUNSHINE_USER / SUNSHINE_PASS for the web UI credentials (default: generated, stored in
# /tmp/rdb-lab/sunshine/webui-credentials).
set -euo pipefail
LAB=$(cd "$(dirname "$0")" && pwd)
RUN=/tmp/rdb-lab/sunshine
mkdir -p "$RUN"
export XDG_RUNTIME_DIR=/tmp/rdb-lab/xdg
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"

# Host desktop: Xvfb + xfwm4 without compositor, as in remote-desktop-poc.
if [ ! -S /tmp/.X11-unix/X2 ]; then
  Xvfb :2 -screen 0 1920x1080x24 -nolisten tcp > /tmp/rdb-lab/xvfb2.log 2>&1 &
  sleep 1
  DISPLAY=:2 dbus-run-session xfwm4 --compositor=off > /tmp/rdb-lab/xfwm4-2.log 2>&1 &
  DISPLAY=:2 xsetroot -solid '#2e3440' 2>/dev/null || true
fi
# Sunshine wants an audio sink; a null sink keeps it happy without sound hardware.
if ! pactl info >/dev/null 2>&1; then
  pulseaudio --daemonize=yes --exit-idle-time=-1 --disallow-exit -n \
    --load="module-native-protocol-unix" --load="module-null-sink sink_name=rdb_null" 2>/dev/null || true
fi

CONF=$RUN/sunshine.conf
cp "$LAB/sunshine.conf" "$CONF"
cat >> "$CONF" <<EOF
file_apps = $RUN/apps.json
credentials_file = $RUN/sunshine_state_creds.json
file_state = $RUN/sunshine_state.json
pkey = $RUN/credentials/cakey.pem
cert = $RUN/credentials/cacert.pem
log_path = $RUN/sunshine.log
EOF
for kv in "$@"; do
  k=${kv%%=*}
  sed -i "/^$k *=/d" "$CONF"
  echo "$kv" >> "$CONF"
done
[ -f "$RUN/apps.json" ] || printf '{"env":{},"apps":[{"name":"Desktop","image-path":"desktop.png"}]}\n' > "$RUN/apps.json"

if [ ! -f "$RUN/webui-credentials" ]; then
  echo "${SUNSHINE_USER:-admin} ${SUNSHINE_PASS:-$(openssl rand -base64 18)}" > "$RUN/webui-credentials"
  chmod 600 "$RUN/webui-credentials"
fi
read -r WU WP < "$RUN/webui-credentials"
sunshine "$CONF" --creds "$WU" "$WP" > /dev/null 2>&1 || true

pkill -f "sunshine $CONF" 2>/dev/null && sleep 1 || true
sudo ip netns exec rdb-host sudo -u "$(id -un)" env DISPLAY=:2 HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
  PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native" \
  nohup sunshine "$CONF" > "$RUN/stdout.log" 2>&1 &
for _ in $(seq 50); do
  sudo ip netns exec rdb-host curl -sk --max-time 1 -o /dev/null "https://100.64.0.1:47990" 2>/dev/null && break
  sleep 0.2
done
echo "sunshine up (pid $(pgrep -f "sunshine $CONF" | head -1)); web UI https://100.64.0.1:47990 user $WU"
