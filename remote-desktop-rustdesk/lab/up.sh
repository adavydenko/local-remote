#!/usr/bin/env bash
# Bring up the RustDesk lab (idempotent):
#
#   rdk-br0          L2 bridge only — no IPv4 (namespaces cannot reach a bridge IP)
#   rdk-host         10.99.0.2  rustdesk --server  (HOME=/tmp/rdk-lab/cfg-host, DISPLAY=:12)
#   rdk-client       10.99.0.3  viewer / probe     (DISPLAY=:13)
#   rdk-server       10.99.0.4  hbbs -r 10.99.0.4 -k _ , hbbr -k _
#
# Password is written only under /tmp/rdk-lab (not the repo).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
LAB=/tmp/rdk-lab
STATE=$LAB/server
PASS=${RDK_PASSWORD:-BenchPass-RustDesk-32chars!!}
SRV=10.99.0.4
HOST=10.99.0.2
CLIENT=10.99.0.3

mkdir -p "$LAB" "$STATE" \
  "$LAB/cfg-host/.config/rustdesk" "$LAB/cfg-client/.config/rustdesk" \
  "$LAB/xdg-host" "$LAB/xdg-client"
chmod 1777 "$LAB" "$LAB/xdg-host" "$LAB/xdg-client"

need() { command -v "$1" >/dev/null || { echo "missing $1" >&2; exit 1; }; }
need hbbs; need hbbr; need rustdesk; need ip; need Xvfb

# --- bridge (L2 only) -----------------------------------------------------------------
if ! ip link show rdk-br0 >/dev/null 2>&1; then
  sudo ip link add rdk-br0 type bridge
fi
# Drop any IPv4 on the bridge — a /24 here is unreachable from the namespaces and
# breaks mental models ("server is on the bridge IP").
sudo ip -4 addr flush dev rdk-br0 2>/dev/null || true
sudo ip link set rdk-br0 up

# Docker/br_netfilter can DROP bridged FORWARD; accept rdk-br0 in both backends + nft.
for ipt in iptables iptables-legacy; do
  command -v "$ipt" >/dev/null || continue
  sudo "$ipt" -C FORWARD -i rdk-br0 -o rdk-br0 -j ACCEPT 2>/dev/null \
    || sudo "$ipt" -I FORWARD -i rdk-br0 -o rdk-br0 -j ACCEPT
  sudo "$ipt" -C FORWARD -i rdk-br0 -j ACCEPT 2>/dev/null \
    || sudo "$ipt" -I FORWARD -i rdk-br0 -j ACCEPT
  sudo "$ipt" -C FORWARD -o rdk-br0 -j ACCEPT 2>/dev/null \
    || sudo "$ipt" -I FORWARD -o rdk-br0 -j ACCEPT
done
if command -v nft >/dev/null && sudo nft list chain ip filter FORWARD >/dev/null 2>&1; then
  sudo nft list chain ip filter FORWARD | grep -q 'iifname "rdk-br0"' \
    || sudo nft insert rule ip filter FORWARD iifname "rdk-br0" accept
  sudo nft list chain ip filter FORWARD | grep -q 'oifname "rdk-br0"' \
    || sudo nft insert rule ip filter FORWARD oifname "rdk-br0" accept
fi

setup_ns() {
  local ns=$1 addr=$2
  if ip netns list | grep -qE "^${ns}([[:space:]]|$)"; then
    return
  fi
  sudo ip netns add "$ns"
  sudo ip link add "veth-$ns" type veth peer name "veth0"
  sudo ip link set "veth-$ns" master rdk-br0 up
  sudo ip link set "veth0" netns "$ns"
  sudo ip netns exec "$ns" bash -c "
    ip link set lo up
    ip link set veth0 name eth0
    ip addr add $addr/24 dev eth0
    ip link set eth0 up
  "
}
setup_ns rdk-host "$HOST"
setup_ns rdk-client "$CLIENT"
setup_ns rdk-server "$SRV"

# --- hbbs / hbbr inside rdk-server ----------------------------------------------------
if ! sudo ip netns exec rdk-server pgrep -x hbbs >/dev/null 2>&1; then
  sudo ip netns exec rdk-server bash -c "
    cd '$STATE'
    nohup hbbs -r $SRV -k _ >'$LAB/hbbs.log' 2>&1 &
    nohup hbbr -k _ >'$LAB/hbbr.log' 2>&1 &
  "
  for _ in $(seq 40); do
    [[ -f $STATE/id_ed25519.pub ]] && break
    sleep 0.2
  done
fi
[[ -f $STATE/id_ed25519.pub ]] || { echo "hbbs did not write id_ed25519.pub" >&2; exit 1; }
KEY=$(tr -d '\n' <"$STATE/id_ed25519.pub")
printf '%s\n' "$KEY" >"$LAB/server.key"
echo "hbbs key: $KEY"

write_cfg() {
  local dir=$1 lip=$2
  local cfg
  for cfg in "$dir/RustDesk2.toml" "$dir/.config/rustdesk/RustDesk2.toml"; do
    mkdir -p "$(dirname "$cfg")"
    cat >"$cfg" <<EOF
rendezvous_server = '$SRV:21116'
nat_type = 1
serial = 0

[options]
custom-rendezvous-server = '$SRV'
relay-server = '$SRV'
key = '$KEY'
local-ip-addr = '$lip'
verification-method = 'use-permanent-password'
allow-linux-headless = 'Y'
enable-audio = 'N'
enable-clipboard = 'N'
enable-file-transfer = 'N'
enable-abr = 'N'
av1-test = 'Y'
EOF
  done
  touch "$dir/RustDesk.toml" "$dir/.config/rustdesk/RustDesk.toml"
}
write_cfg "$LAB/cfg-host" "$HOST"
write_cfg "$LAB/cfg-client" "$CLIENT"

# --- X displays in root ns (shared /tmp/.X11-unix) ------------------------------------
if ! pgrep -f 'Xvfb :12 ' >/dev/null; then
  nohup Xvfb :12 -screen 0 1920x1080x24 -nolisten tcp >"$LAB/xvfb-host.log" 2>&1 &
  sleep 0.4
  DISPLAY=:12 nohup xfwm4 --compositor=off >"$LAB/xfwm.log" 2>&1 &
fi
if ! pgrep -f 'Xvfb :13 ' >/dev/null; then
  nohup Xvfb :13 -screen 0 1920x1080x24 -nolisten tcp >"$LAB/xvfb-client.log" 2>&1 &
fi

# --- rustdesk --server in rdk-host ----------------------------------------------------
if ! sudo ip netns exec rdk-host pgrep -f 'rustdesk --server' >/dev/null 2>&1; then
  sudo ip netns exec rdk-host bash -c "
    export HOME=$LAB/cfg-host DISPLAY=:12 XDG_RUNTIME_DIR=$LAB/xdg-host
    export RUSTDESK_LOGGING=debug
    cd \$HOME
    nohup rustdesk --server >$LAB/rustdesk-host.log 2>&1 &
  "
  sleep 2
fi

sudo ip netns exec rdk-host bash -c "
  export HOME=$LAB/cfg-host DISPLAY=:12 XDG_RUNTIME_DIR=$LAB/xdg-host
  rustdesk --password '$PASS'
  rustdesk --option custom-rendezvous-server $SRV
  rustdesk --option relay-server $SRV
  rustdesk --option key '$KEY'
  rustdesk --option local-ip-addr $HOST
  rustdesk --option verification-method use-permanent-password
  rustdesk --option allow-linux-headless Y
" >/dev/null

HID=""
for _ in $(seq 1 40); do
  HID=$(sudo ip netns exec rdk-host bash -c \
    "export HOME=$LAB/cfg-host XDG_RUNTIME_DIR=$LAB/xdg-host; rustdesk --get-id" \
    2>/dev/null | tr -d '\r\n' | tail -1 || true)
  [[ "$HID" =~ ^[0-9]{6,}$ ]] && break
  sleep 0.5
done
[[ "$HID" =~ ^[0-9]{6,}$ ]] || {
  echo "failed to get host id; see $LAB/rustdesk-host.log / $LAB/hbbs.log" >&2
  tail -40 "$LAB/rustdesk-host.log" "$LAB/hbbs.log" >&2 || true
  exit 1
}
printf '%s\n' "$HID" >"$LAB/host.id"
printf '%s\n' "$PASS" >"$LAB/host.password"
chmod 644 "$LAB/host.id" "$LAB/host.password" "$LAB/server.key" 2>/dev/null || true
# Default GPU-less client prefs: VP8 (AV1 software encode freezes 1080p here), abr off.
sudo python3 - <<'PY'
from pathlib import Path
import re
for who in ("host", "client"):
    p = Path(f"/tmp/rdk-lab/cfg-{who}/.config/rustdesk/RustDesk2.toml")
    if not p.exists():
        continue
    text = p.read_text()
    for k, v in [("codec-preference", "'vp8'"), ("av1-test", "'N'"), ("enable-abr", "'N'")]:
        if re.search(rf"^{k}\s*=", text, re.M):
            text = re.sub(rf"^{k}\s*=.*$", f"{k} = {v}", text, flags=re.M)
        else:
            text = text.replace("[options]", f"[options]\n{k} = {v}", 1)
    p.write_text(text)
PY
chmod 600 "$LAB/host.password"
echo "host id: $HID"
echo "lab up: bridge rdk-br0 (L2)  host $HOST  client $CLIENT  server $SRV"
echo "tools: $ROOT/tools/target/release/{pattern,probe,netem,netem_tcp}"
