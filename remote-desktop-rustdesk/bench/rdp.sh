#!/usr/bin/env bash
# Desktop-protocol comparison: xrdp on the RustDesk host ns + xfreerdp from client.
#
#   bench/rdp.sh <idle|typing|scroll|motion> <lan|wan> [seconds]
#
# Settings (documented):
#   - xrdp listens on tcp://10.99.0.2:3389 inside rdk-host (custom config under
#     /tmp/rdk-lab/xrdp/, not the system unit).
#   - Local user `rdpbench` (password only in /tmp/rdk-lab/rdp.password).
#   - xfreerdp: /bpp:24 /network:lan /gfx +clipboard:off /audio-mode:1
#     (GFX pipeline, 24-bit, LAN network type; no clipboard/audio noise).
#   - WAN: netem_tcp in front of 3389 (same 15 ms / 1 % chunk-loss / 10 Mbit model;
#     see bench/net.sh for chunk-loss semantics).
#   - Content (pattern / terminal) runs inside the RDP session via startwm hook;
#     probe reads the xfreerdp window on DISPLAY=:13.
#
# Output: bench/results/rdp-<scenario>-<lan|wan>.json
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}
NET=${2:?lan|wan}
DUR=${3:-18}
WARMUP=${WARMUP:-8}
LAB=/tmp/rdk-lab
T=tools/target/release
OUT=bench/results/rdp-${SCEN}-${NET}
XRDP_CFG=$LAB/xrdp
HOST=10.99.0.2
USER=rdpbench
PASS_FILE=$LAB/rdp.password
mkdir -p bench/results "$XRDP_CFG" "$LAB/rdp-scen"

pids=()
cleanup() {
  for p in "${pids[@]:-}"; do kill "$p" 2>/dev/null || true; done
  sudo pkill -f 'xfreerdp ' 2>/dev/null || true
  sudo ip netns exec rdk-client iptables -t nat -F OUTPUT 2>/dev/null || true
  sudo pkill -f "$T/netem_tcp" 2>/dev/null || true
  # Leave xrdp up across runs unless RDP_STOP=1.
  if [[ ${RDP_STOP:-0} == 1 ]]; then
    sudo pkill -f 'xrdp --nodaemon' 2>/dev/null || true
    sudo pkill -f 'xrdp-sesman' 2>/dev/null || true
  fi
  rm -f "$LAB/rdp-scen/current"
}
trap cleanup EXIT

[[ -f $LAB/host.id ]] || lab/up.sh
need() { command -v "$1" >/dev/null || { echo "missing $1" >&2; exit 1; }; }
need xrdp; need xrdp-sesman; need xfreerdp
[[ -x $T/probe && -x $T/pattern ]] || { echo "build tools first" >&2; exit 1; }

# --- local user -----------------------------------------------------------------------
if ! id "$USER" >/dev/null 2>&1; then
  sudo useradd -m -s /bin/bash "$USER"
fi
if [[ ! -f $PASS_FILE ]]; then
  # Lab-only credential; never commit.
  openssl rand -base64 18 | tr -d '\n' >"$PASS_FILE"
  chmod 600 "$PASS_FILE"
fi
RDP_PASS=$(cat "$PASS_FILE")
echo "${USER}:${RDP_PASS}" | sudo chpasswd

# --- custom xrdp config (bind host ns address only) -----------------------------------
if [[ ! -f $XRDP_CFG/xrdp.ini ]]; then
  sudo cp -a /etc/xrdp/. "$XRDP_CFG/"
  sudo chown -R root:root "$XRDP_CFG"
fi
sudo sed -i 's|^port=.*|port=tcp://'"$HOST"':3389|' "$XRDP_CFG/xrdp.ini"
# sesman LogFile under lab dir
sudo sed -i "s|^LogFile=.*|LogFile=$LAB/xrdp-sesman.log|" "$XRDP_CFG/sesman.ini" || true

# startwm: run scenario content on the session display, then a light WM.
sudo tee "$XRDP_CFG/startwm-bench.sh" >/dev/null <<'EOS'
#!/bin/sh
SCEN_FILE=/tmp/rdk-lab/rdp-scen/current
PATTERN=/agent/repos/cursor-cloud-sandbox/remote-desktop-rustdesk/tools/target/release/pattern
if [ -f "$SCEN_FILE" ]; then
  SCEN=$(cat "$SCEN_FILE")
  case "$SCEN" in
    typing)  "$PATTERN" & ;;
    scroll)
      "$PATTERN" &
      xfce4-terminal --disable-server --geometry 180x50+200+60 \
        -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' &
      ;;
    motion)  "$PATTERN" --motion 1280x640 & ;;
    *) ;;
  esac
fi
if [ -r /etc/xrdp/startwm.sh ]; then
  . /etc/xrdp/startwm.sh
else
  xterm || sleep infinity
fi
EOS
sudo chmod 755 "$XRDP_CFG/startwm-bench.sh"
# Point sesman SessionProg / use startwm — Ubuntu xrdp uses /etc/xrdp/startwm.sh via pam.
# Install a drop-in wrapper the session will source via ~/.xsession for rdpbench.
sudo tee /home/"$USER"/.xsession >/dev/null <<EOS
#!/bin/sh
exec $XRDP_CFG/startwm-bench.sh
EOS
sudo chmod 755 /home/"$USER"/.xsession
sudo chown "$USER:$USER" /home/"$USER"/.xsession

# --- start xrdp inside rdk-host -------------------------------------------------------
if ! sudo ip netns exec rdk-host pgrep -f 'xrdp --nodaemon' >/dev/null 2>&1; then
  sudo ip netns exec rdk-host bash -c "
    nohup xrdp-sesman --nodaemon -c $XRDP_CFG/sesman.ini >$LAB/xrdp-sesman.log 2>&1 &
    sleep 0.5
    nohup xrdp --nodaemon -c $XRDP_CFG/xrdp.ini >$LAB/xrdp.log 2>&1 &
  "
  sleep 1
fi

# --- WAN impairment on 3389 -----------------------------------------------------------
sudo ip netns exec rdk-client iptables -t nat -F OUTPUT 2>/dev/null || true
sudo pkill -f "$T/netem_tcp" 2>/dev/null || true
PATH_TXT="lan: direct TCP $HOST:3389"
if [[ $NET == wan ]]; then
  sudo ip netns exec rdk-client bash -c "
    nohup '$T/netem_tcp' \
      --listen 127.0.0.1:43389 \
      --upstream $HOST:3389 \
      --delay-ms 15 --loss-pct 1 --rate-mbit 10 --queue-ms 50 \
      >'$LAB/netem-rdp.log' 2>&1 &
    iptables -t nat -A OUTPUT -p tcp -d $HOST --dport 3389 -j REDIRECT --to-ports 43389
  "
  PATH_TXT="wan: netem_tcp -> $HOST:3389 (chunk-loss 15ms/1%/10mbit)"
fi
printf '%s\n' "$PATH_TXT" >"$OUT.path.txt"

echo "$SCEN" >"$LAB/rdp-scen/current"

# --- client ---------------------------------------------------------------------------
# shellcheck disable=SC2024
sudo ip netns exec rdk-client bash -c "
  export DISPLAY=:13
  # xfreerdp reads password from stdin with - from a file via /p
  nohup xfreerdp /v:$HOST /u:$USER /p:'$RDP_PASS' /size:1920x1080 \
    /bpp:24 /network:lan /gfx /audio-mode:1 -clipboard -grab-keyboard \
    /cert:ignore \
    >'$OUT.client.log' 2>&1 &
  echo \$! >'$LAB/rdp-client.pid'
"
sleep 2
pids+=("$(cat "$LAB/rdp-client.pid")")
sleep "$WARMUP"

xrdp_pid=$(sudo ip netns exec rdk-host pgrep -f 'xrdp --nodaemon' | head -1 || true)
client_pid=$(cat "$LAB/rdp-client.pid" 2>/dev/null || true)
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
rx() { sudo ip netns exec rdk-client cat /sys/class/net/eth0/statistics/rx_bytes; }

h0=$(ticks "${xrdp_pid:-0}"); c0=$(ticks "${client_pid:-0}")
r0=$(rx); t_start=$(date +%s.%N)

if [[ $SCEN == idle ]]; then
  sleep "$DUR"
  echo '{}' >"$OUT.probe.json"
else
  DISPLAY=:13 $T/probe --duration-s "$DUR" --wait-s 25 \
    --csv "$OUT.probe.csv" --summary "$OUT.probe.json" >/dev/null
fi

h1=$(ticks "${xrdp_pid:-0}"); c1=$(ticks "${client_pid:-0}")
r1=$(rx); t_end=$(date +%s.%N)
[[ -f $LAB/netem-rdp.log ]] && cp "$LAB/netem-rdp.log" "$OUT.netem.log" || true

python3 - "$OUT" "$SCEN" "$NET" "$t_start" "$t_end" "$h0" "$h1" "$c0" "$c1" "$r0" "$r1" <<'EOF'
import json, os, sys
out, scen, net = sys.argv[1:4]
t0, t1, h0, h1, c0, c1, r0, r1 = map(float, sys.argv[4:])
dt = max(t1 - t0, 1e-6)
hz = os.sysconf("SC_CLK_TCK")
pct = lambda a, b: round((b - a) / hz / dt * 100, 1)
probe = json.load(open(out + ".probe.json"))
host_cpu, client_cpu = pct(h0, h1), pct(c0, c1)
rx_kbps = round((r1 - r0) * 8 / dt / 1000)
res = {
    "run": os.path.basename(out),
    "scenario": scen,
    "net": net,
    "path": f"rdp-{net}",
    "codec": "rdp-gfx",
    "seconds": round(dt, 2),
    "host_cpu": host_cpu,
    "client_cpu": client_cpu,
    "rx_kbps": rx_kbps,
    "rx_kbps_wire": rx_kbps,
    "glass_p50": probe.get("glass_p50_ms"),
    "glass_p95": probe.get("glass_p95_ms"),
    "fps_barcode": probe.get("fps_barcode"),
    "longest_freeze_ms": probe.get("longest_freeze_ms"),
    "freezes_over_500ms": probe.get("freezes_over_500ms"),
    "path_detail": open(out + ".path.txt").read().strip(),
    "rdp_client": "/bpp:24 /network:lan /gfx",
    "probe": probe,
}
json.dump(res, open(out + ".json", "w"), indent=1)
p = probe
print(
    f'{res["run"]}: glass p50/p95 {p.get("glass_p50_ms")}/{p.get("glass_p95_ms")} ms, '
    f'fps {round(p.get("fps_barcode") or 0, 1)}, {rx_kbps} kbps, '
    f'xrdp {host_cpu}% xfreerdp {client_cpu}%'
)
EOF
rm -f "$OUT.probe.json" "$OUT.path.txt"
