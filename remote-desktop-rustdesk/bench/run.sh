#!/usr/bin/env bash
# One RustDesk benchmark run.
#   bench/run.sh <idle|typing|scroll|motion> <lan-direct|lan-relay|wan-direct|wan-relay> [seconds]
#
# Env: TAG  result-name prefix
#      WARMUP  seconds before measuring (default 8)
#      CODEC   optional codec-preference to apply on the client before connect (vp8|av1|vp9)
#
# Output: bench/results/<TAG><scenario>-<path>.{json,probe.csv,client.log}
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}
PATH_NAME=${2:?lan-direct|lan-relay|wan-direct|wan-relay}
DUR=${3:-18}
WARMUP=${WARMUP:-8}
LAB=/tmp/rdk-lab
T=tools/target/release
OUT=bench/results/${TAG:-}${SCEN}-${PATH_NAME}
mkdir -p bench/results

case $PATH_NAME in
  lan-direct)  NET=lan;        CONN=direct ;;
  lan-relay)   NET=lan;        CONN=relay ;;
  wan-direct)  NET=wan-direct; CONN=direct ;;
  wan-relay)   NET=wan-relay;  CONN=relay ;;
  *) echo "unknown path $PATH_NAME" >&2; exit 1 ;;
esac

pids=()
cleanup() {
  for p in "${pids[@]:-}"; do kill "$p" 2>/dev/null || true; done
  lab/connect.sh stop >/dev/null 2>&1 || true
  pkill -f 'xfce4-terminal --disable-server --geometry 180x50' 2>/dev/null || true
  pkill -f 'tools/target/release/pattern' 2>/dev/null || true
}
trap cleanup EXIT

[[ -x $T/probe && -x $T/pattern ]] || { echo "build tools first" >&2; exit 1; }
[[ -f $LAB/host.id ]] || { echo "run lab/up.sh first" >&2; exit 1; }

# Optional codec preference (also used by bench/codec.sh / matrix).
CODEC_VAL=${CODEC:-}
if [[ -n $CODEC_VAL ]]; then
  for cfg in "$LAB/cfg-client/RustDesk2.toml" "$LAB/cfg-client/.config/rustdesk/RustDesk2.toml"; do
    sudo test -f "$cfg" || continue
    if sudo grep -q '^codec-preference' "$cfg"; then
      sudo sed -i "s/^codec-preference.*/codec-preference = '$CODEC_VAL'/" "$cfg"
    else
      sudo sed -i "/^\[options\]/a codec-preference = '$CODEC_VAL'" "$cfg"
    fi
  done
  # Peer override (wins over global for an already-paired ID).
  PEER=$(sudo ls "$LAB/cfg-client/.config/rustdesk/peers/"*.toml 2>/dev/null | head -1 || true)
  if [[ -n ${PEER:-} ]]; then
    if sudo grep -q '^codec-preference' "$PEER"; then
      sudo sed -i "s/^codec-preference.*/codec-preference = '$CODEC_VAL'/" "$PEER"
    else
      sudo sed -i "/^\[options\]/a codec-preference = '$CODEC_VAL'" "$PEER"
    fi
  fi
fi

sudo bench/net.sh "$NET" | tee "$OUT.path.txt"

case $SCEN in
  idle) ;;
  typing)
    DISPLAY=:12 $T/pattern & pids+=($!)
    ;;
  scroll)
    DISPLAY=:12 $T/pattern & pids+=($!)
    DISPLAY=:12 xfce4-terminal --disable-server --geometry 180x50+200+60 \
      -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' & pids+=($!)
    ;;
  motion)
    DISPLAY=:12 $T/pattern --motion 1280x640 & pids+=($!)
    ;;
  *) echo "unknown scenario $SCEN" >&2; exit 1 ;;
esac

lab/connect.sh start "$CONN" | tee -a "$OUT.path.txt"
# Give the stream a moment before the formal warmup clock (first-frame negotiation).
sleep 2
# Wait until the barcode is visible on the client display (stream up), then warmup.
if [[ $SCEN != idle ]]; then
  for _ in $(seq 1 40); do
    if DISPLAY=:13 timeout 2 "$T/probe" --duration-s 0.5 --wait-s 1.5 \
      --summary /tmp/rdk-lab/probe-wait.json >/dev/null 2>&1; then
      break
    fi
    sleep 1
  done
fi
sleep "$WARMUP"

host_pid=$(sudo ip netns exec rdk-host pgrep -f 'rustdesk --server' | head -1 || true)
client_pid=$(sudo ip netns exec rdk-client pgrep -f 'rustdesk --connect' | head -1 || true)
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
rx() { sudo ip netns exec rdk-client cat /sys/class/net/eth0/statistics/rx_bytes; }

h0=$(ticks "${host_pid:-0}"); c0=$(ticks "${client_pid:-0}")
r0=$(rx); t_start=$(date +%s.%N)

if [[ $SCEN == idle ]]; then
  sleep "$DUR"
  echo '{}' >"$OUT.probe.json"
else
  DISPLAY=:13 $T/probe --duration-s "$DUR" --wait-s 20 \
    --csv "$OUT.probe.csv" --summary "$OUT.probe.json" >/dev/null
fi

h1=$(ticks "${host_pid:-0}"); c1=$(ticks "${client_pid:-0}")
r1=$(rx); t_end=$(date +%s.%N)

cp "$LAB/rustdesk-client.log" "$OUT.client.log" 2>/dev/null || true
[[ -f $LAB/netem-direct.log ]] && cp "$LAB/netem-direct.log" "$OUT.netem.log" || true
[[ -f $LAB/netem-relay.log ]] && cp "$LAB/netem-relay.log" "$OUT.netem.log" || true

python3 - "$OUT" "$SCEN" "$PATH_NAME" "$NET" "$CONN" "${CODEC_VAL:-auto}" \
  "$t_start" "$t_end" "$h0" "$h1" "$c0" "$c1" "$r0" "$r1" <<'EOF'
import json, os, sys
out, scen, path, net, conn, codec = sys.argv[1:7]
t0, t1, h0, h1, c0, c1, r0, r1 = map(float, sys.argv[7:])
dt = max(t1 - t0, 1e-6)
hz = os.sysconf("SC_CLK_TCK")
pct = lambda a, b: round((b - a) / hz / dt * 100, 1)
probe = json.load(open(out + ".probe.json"))
host_cpu = pct(h0, h1)
client_cpu = pct(c0, c1)
rx_kbps = round((r1 - r0) * 8 / dt / 1000)
path_txt = open(out + ".path.txt").read().strip()
res = {
    "run": os.path.basename(out),
    "scenario": scen,
    "net": net,
    "path": path,
    "conn": conn,
    "codec": codec,
    "seconds": round(dt, 2),
    "host_cpu": host_cpu,
    "client_cpu": client_cpu,
    "host_cpu_pct_core_rustdesk": host_cpu,
    "client_cpu_pct_core_rustdesk": client_cpu,
    "rx_kbps": rx_kbps,
    "rx_kbps_wire": rx_kbps,
    "glass_p50": probe.get("glass_p50_ms"),
    "glass_p95": probe.get("glass_p95_ms"),
    "fps_barcode": probe.get("fps_barcode"),
    "longest_freeze_ms": probe.get("longest_freeze_ms"),
    "freezes_over_500ms": probe.get("freezes_over_500ms"),
    "path_detail": path_txt,
    "probe": probe,
}
if os.path.exists(out + ".netem.log"):
    res["netem_last"] = [l.strip() for l in open(out + ".netem.log") if "[" in l][-4:]
json.dump(res, open(out + ".json", "w"), indent=1)
p = probe
print(
    f'{res["run"]}: glass p50/p95 {p.get("glass_p50_ms")}/{p.get("glass_p95_ms")} ms, '
    f'fps {round(p.get("fps_barcode") or 0, 1)}, freeze {round(p.get("longest_freeze_ms") or 0)} ms, '
    f'{rx_kbps} kbps, host {host_cpu}% client {client_cpu}%, codec {codec}, path {path}'
)
EOF
rm -f "$OUT.probe.json" "$OUT.path.txt"
sudo bench/net.sh lan >/dev/null || true
