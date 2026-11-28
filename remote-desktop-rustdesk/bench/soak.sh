#!/usr/bin/env bash
# 30-minute connection soak: poll every 10s for disconnects / freezes.
#   bench/soak.sh [direct|relay] [minutes]
#
# Writes bench/results/soak.json summarizing disconnect count, reconnect
# attempts, and probe freezes.
set -euo pipefail
cd "$(dirname "$0")/.."
MODE=${1:-direct}
MINUTES=${2:-30}
LAB=/tmp/rdk-lab
T=tools/target/release
OUT=bench/results/soak
mkdir -p bench/results
INTERVAL=10
END=$((MINUTES * 60))

[[ -f $LAB/host.id ]] || lab/up.sh
sudo bench/net.sh lan >/dev/null
lab/connect.sh start "$MODE" >/dev/null
sleep 5

disconnects=0
reconnects=0
freeze_events=0
samples=0
: >"$OUT.events.log"
t0=$(date +%s)

while true; do
  now=$(date +%s)
  elapsed=$((now - t0))
  [[ $elapsed -ge $END ]] && break
  samples=$((samples + 1))

  host_ok=0; client_ok=0; tcp_ok=0
  sudo ip netns exec rdk-host pgrep -f 'rustdesk --server' >/dev/null && host_ok=1
  sudo ip netns exec rdk-client pgrep -f 'rustdesk --connect' >/dev/null && client_ok=1
  if sudo ip netns exec rdk-client ss -tn 2>/dev/null | grep -qE '10\.99\.0\.(2|4):'; then
    tcp_ok=1
  fi

  freeze_ms=0
  if [[ $client_ok -eq 1 && -x $T/probe ]]; then
    if DISPLAY=:13 timeout 8 "$T/probe" --duration-s 3 --wait-s 4 \
      --summary "$OUT.probe-sample.json" >/dev/null 2>&1; then
      freeze_ms=$(python3 -c 'import json; print(json.load(open("'"$OUT"'.probe-sample.json")).get("longest_freeze_ms") or 0)')
      if python3 -c 'import json,sys; sys.exit(0 if (json.load(open("'"$OUT"'.probe-sample.json")).get("longest_freeze_ms") or 0) > 500 else 1)'; then
        freeze_events=$((freeze_events + 1))
      fi
    else
      # Probe failed — treat as possible stall / disconnect symptom.
      freeze_events=$((freeze_events + 1))
      freeze_ms=-1
    fi
  fi

  status=ok
  if [[ $host_ok -eq 0 || $client_ok -eq 0 || $tcp_ok -eq 0 ]]; then
    status=disconnect
    disconnects=$((disconnects + 1))
    echo "$(date -Is) disconnect host=$host_ok client=$client_ok tcp=$tcp_ok" | tee -a "$OUT.events.log"
    lab/connect.sh start "$MODE" >/dev/null || true
    reconnects=$((reconnects + 1))
    sleep 5
  else
    echo "$(date -Is) ok freeze_ms=$freeze_ms elapsed=${elapsed}s" >>"$OUT.events.log"
  fi

  sleep "$INTERVAL"
done

lab/connect.sh stop >/dev/null 2>&1 || true

python3 - "$OUT" "$MODE" "$MINUTES" "$samples" "$disconnects" "$reconnects" "$freeze_events" <<'EOF'
import json, sys, os
out, mode, minutes, samples, disc, recon, freezes = sys.argv[1:]
res = {
    "run": "soak",
    "mode": mode,
    "minutes": int(minutes),
    "samples": int(samples),
    "disconnect_count": int(disc),
    "reconnect_attempts": int(recon),
    "freezes_detected": int(freezes),
    "poll_interval_s": 10,
    "events_log": out + ".events.log",
}
json.dump(res, open(out + ".json", "w"), indent=1)
print(json.dumps(res, indent=1))
EOF
echo "soak done -> ${OUT}.json"
