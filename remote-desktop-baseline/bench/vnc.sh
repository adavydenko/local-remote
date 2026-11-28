#!/usr/bin/env bash
# Desktop-protocol comparison point: TigerVNC (x0vncserver scraping :2, Tight encoding) over the
# same tailnet path, measured with the same probe.   bench/vnc.sh <typing|scroll|motion|idle> <lan|wan> [s]
# The ACL is widened to tcp:5900 for the duration of the run and restored afterwards.
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}; NET=${2:?lan|wan}; DUR=${3:-20}; WARMUP=${WARMUP:-6}
T=tools/target/release
OUT=bench/results/vnc-${SCEN}-${NET}
POL=/var/lib/rdb-headscale/policy.hujson
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  sudo pkill -f "X0tigervnc" 2>/dev/null || true
  pkill -f "xtigervncviewer 100.64.0.1" 2>/dev/null || true
  pkill -f "xfce4-terminal --disable-server --geometry 180x50" 2>/dev/null || true
  sudo cp lab/headscale/policy.hujson "$POL" && sudo pkill -HUP -f "headscale -c .*config.yaml serve" || true
}
trap cleanup EXIT

sudo sed 's/"udp:47998-48000"\]/"udp:47998-48000", "tcp:5900"]/' lab/headscale/policy.hujson | sudo tee "$POL" > /dev/null
sudo pkill -HUP -f "headscale -c .*config.yaml serve"
sleep 2
sudo bench/net.sh "$NET" > "$OUT.path.txt"

case $SCEN in
  idle) ;;
  typing) DISPLAY=:2 $T/pattern & pids+=($!) ;;
  scroll)
    DISPLAY=:2 $T/pattern & pids+=($!)
    DISPLAY=:2 xfce4-terminal --disable-server --geometry 180x50+200+60 \
      -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' & pids+=($!) ;;
  motion) DISPLAY=:2 $T/pattern --motion 1280x640 & pids+=($!) ;;
esac

PW=/tmp/rdb-lab/vncpasswd
[ -f $PW ] || { openssl rand -hex 8 | vncpasswd -f > $PW; chmod 600 $PW; }
sudo ip netns exec rdb-host sudo -u "$(id -un)" x0vncserver -display :2 -rfbport 5900 \
  -interface 100.64.0.1 -localhost=0 -SecurityTypes VncAuth -PasswordFile $PW -FrameRate 60 > "$OUT.server.log" 2>&1 &
sleep 1
sudo ip netns exec rdb-client sudo -u "$(id -un)" env DISPLAY=:3 xtigervncviewer 100.64.0.1::5900 \
  -FullScreen -SecurityTypes VncAuth -passwd $PW -AutoSelect=1 > "$OUT.client.log" 2>&1 &
sleep "$WARMUP"

srv=$(pgrep -f "X0tigervnc" | head -1)
tsh=$(pgrep -f "tailscaled.*rdb-ts/host.sock" | head -1)
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
rx() { sudo ip netns exec rdb-client cat "/sys/class/net/$1/statistics/rx_bytes"; }
s0=$(ticks "$srv"); t0=$(ticks "$tsh"); r0=$(rx ts-client); ts=$(date +%s.%N)
if [ "$SCEN" = idle ]; then sleep "$DUR"; echo '{}' > "$OUT.probe.json"
else DISPLAY=:3 $T/probe --duration-s "$DUR" --csv "$OUT.probe.csv" --summary "$OUT.probe.json" > /dev/null; fi
s1=$(ticks "$srv"); t1=$(ticks "$tsh"); r1=$(rx ts-client); te=$(date +%s.%N)

python3 - "$OUT" "$SCEN" "$NET" "$ts" "$te" "$s0" "$s1" "$t0" "$t1" "$r0" "$r1" <<'EOF'
import json, os, sys
out, scen, net = sys.argv[1:4]
ts, te, s0, s1, t0, t1, r0, r1 = map(float, sys.argv[4:])
dt, hz = te - ts, os.sysconf("SC_CLK_TCK")
res = {"run": os.path.basename(out), "scenario": scen, "net": net, "moonlight_args": "n/a (TigerVNC)",
       "seconds": round(dt, 2),
       "host_cpu_pct_core_sunshine": round((s1 - s0) / hz / dt * 100, 1),
       "host_cpu_pct_core_tailscaled": round((t1 - t0) / hz / dt * 100, 1),
       "rx_kbps_tunnel": round((r1 - r0) * 8 / dt / 1000),
       "path": open(out + ".path.txt").read().strip(),
       "probe": json.load(open(out + ".probe.json"))}
json.dump(res, open(out + ".json", "w"), indent=1)
p = res["probe"]
print(f'{res["run"]}: glass p50/p95 {p.get("glass_p50_ms")}/{p.get("glass_p95_ms")} ms, fps {round(p.get("fps_barcode", 0), 1)}, '
      f'freeze {round(p.get("longest_freeze_ms", 0))} ms, {res["rx_kbps_tunnel"]} kbps, x0vncserver {res["host_cpu_pct_core_sunshine"]}%')
EOF
rm -f "$OUT.probe.json" "$OUT.path.txt"
