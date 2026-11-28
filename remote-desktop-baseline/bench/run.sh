#!/usr/bin/env bash
# One Moonlight/Sunshine benchmark over the lab tailnet, same scenarios as remote-desktop-poc/bench/run.sh:
#   bench/run.sh <idle|typing|scroll|motion> <lan|wan|derp> [seconds]
# Env: ML_ARGS   extra moonlight args (default "--bitrate 8000", the PoC's max bitrate)
#      TAG       result-name prefix;  WARMUP  seconds before measuring (default 12)
# Needs: lab/up.sh, lab/sunshine.sh, lab/moonlight.sh pair, tools built.
# Output: bench/results/<TAG><scenario>-<net>.{json,probe.csv,client.log}
set -euo pipefail
cd "$(dirname "$0")/.."
SCEN=${1:?scenario}; NET=${2:?lan|wan|derp}; DUR=${3:-20}
WARMUP=${WARMUP:-12}; ML_ARGS=${ML_ARGS:---bitrate 8000}
T=tools/target/release
OUT=bench/results/${TAG:-}${SCEN}-${NET}; mkdir -p bench/results
pids=()
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  pkill -f "moonlight stream 100.64.0.1" 2>/dev/null || true
  pkill -f "xfce4-terminal --disable-server --geometry 180x50" 2>/dev/null || true
}
trap cleanup EXIT

sudo bench/net.sh "$NET" > "$OUT.path.txt"

case $SCEN in
  idle) ;;
  typing) DISPLAY=:2 $T/pattern & pids+=($!) ;;
  scroll)
    DISPLAY=:2 $T/pattern & pids+=($!)
    DISPLAY=:2 xfce4-terminal --disable-server --geometry 180x50+200+60 \
      -x bash -c 'while :; do ls -la /usr/lib/x86_64-linux-gnu; done' & pids+=($!) ;;
  motion) DISPLAY=:2 $T/pattern --motion 1280x640 & pids+=($!) ;;
  *) echo "unknown scenario $SCEN"; exit 1 ;;
esac

# shellcheck disable=SC2086
SDL_AUDIODRIVER=dummy timeout $((WARMUP + DUR + 15)) lab/moonlight.sh stream $ML_ARGS > "$OUT.client.log" 2>&1 &
pids+=($!)
sleep "$WARMUP"

sun=$(pgrep -f "^sunshine /tmp/rdb-lab/sunshine/sunshine.conf" | head -1)
tsh=$(pgrep -f "tailscaled.*rdb-ts/host.sock" | head -1)
mlc=$(pgrep -f "moonlight stream 100.64.0.1" | tail -1)
ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
rx() { sudo ip netns exec rdb-client cat "/sys/class/net/$1/statistics/rx_bytes"; }
s0=$(ticks "$sun"); t0=$(ticks "$tsh"); m0=$(ticks "$mlc"); r0=$(rx ts-client); w0=$(rx eth0); t_start=$(date +%s.%N)

if [ "$SCEN" = idle ]; then
  sleep "$DUR"
  echo '{}' > "$OUT.probe.json"
else
  DISPLAY=:3 $T/probe --duration-s "$DUR" --csv "$OUT.probe.csv" --summary "$OUT.probe.json" > /dev/null
fi

s1=$(ticks "$sun"); t1=$(ticks "$tsh"); m1=$(ticks "$mlc"); r1=$(rx ts-client); w1=$(rx eth0); t_end=$(date +%s.%N)
[ "$NET" = wan ] && cp /tmp/rdb-lab/netem.log "$OUT.netem.log"

python3 - "$OUT" "$SCEN" "$NET" "$ML_ARGS" "$t_start" "$t_end" "$s0" "$s1" "$t0" "$t1" "$m0" "$m1" "$r0" "$r1" "$w0" "$w1" <<'EOF'
import json, sys, os
out, scen, net, ml_args = sys.argv[1:5]
t0, t1, s0, s1, ts0, ts1, m0, m1, r0, r1, w0, w1 = map(float, sys.argv[5:])
dt = t1 - t0
hz = os.sysconf("SC_CLK_TCK")
pct = lambda a, b: round((b - a) / hz / dt * 100, 1)
res = {
    "run": os.path.basename(out), "scenario": scen, "net": net, "moonlight_args": ml_args,
    "seconds": round(dt, 2),
    "host_cpu_pct_core_sunshine": pct(s0, s1),
    "host_cpu_pct_core_tailscaled": pct(ts0, ts1),
    "client_cpu_pct_core_moonlight": pct(m0, m1),
    "rx_kbps_tunnel": round((r1 - r0) * 8 / dt / 1000),
    "rx_kbps_wire": round((w1 - w0) * 8 / dt / 1000),
    "path": open(out + ".path.txt").read().strip(),
    "probe": json.load(open(out + ".probe.json")),
}
if os.path.exists(out + ".netem.log"):
    res["netem_last"] = [l.strip() for l in open(out + ".netem.log") if l.startswith("[")][-2:]
json.dump(res, open(out + ".json", "w"), indent=1)
p = res["probe"]
print(f'{res["run"]}: glass p50/p95 {p.get("glass_p50_ms")}/{p.get("glass_p95_ms")} ms, '
      f'fps {round(p.get("fps_barcode", 0), 1)}, freeze {round(p.get("longest_freeze_ms", 0))} ms, '
      f'{res["rx_kbps_tunnel"]} kbps, sunshine {res["host_cpu_pct_core_sunshine"]}% '
      f'tailscaled {res["host_cpu_pct_core_tailscaled"]}%')
EOF
rm -f "$OUT.probe.json" "$OUT.path.txt"
