#!/usr/bin/env bash
# What is encrypted on the wire? Captures 8 s of a Moonlight stream twice (Sunshine
# lan_encryption_mode=0 and =2) on the host's tailscale interface (inside WireGuard) and on its
# eth0 (outside WireGuard), then inspects Sunshine video packets with bench/pcap_video.py.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=bench/results/encryption; mkdir -p "$OUT"
: > "$OUT/summary.txt"
sudo bench/net.sh lan > /dev/null
DISPLAY=:2 tools/target/release/pattern --motion 1280x640 & PAT=$!
trap 'kill $PAT 2>/dev/null; pkill -f "moonlight stream 100.64.0.1" 2>/dev/null' EXIT
for mode in 0 2; do
  lab/sunshine.sh lan_encryption_mode=$mode > /dev/null
  SDL_AUDIODRIVER=dummy timeout 30 lab/moonlight.sh stream --bitrate 8000 > "$OUT/mode$mode.client.log" 2>&1 &
  sleep 12
  sudo ip netns exec rdb-host timeout 8 tcpdump -i ts-host -s 200 -w "$OUT/mode$mode-tunnel.pcap" udp 2>/dev/null || true
  sudo ip netns exec rdb-host timeout 3 tcpdump -i eth0 -s 200 -c 2000 -w "$OUT/mode$mode-wire.pcap" udp 2>/dev/null || true
  pkill -f "moonlight stream 100.64.0.1" || true
  sleep 3
  {
    echo "== lan_encryption_mode=$mode, inside WireGuard (ts-host):"
    python3 bench/pcap_video.py "$OUT/mode$mode-tunnel.pcap"
    echo "== lan_encryption_mode=$mode, outside WireGuard (eth0): UDP packets by port"
    sudo tcpdump -nn -r "$OUT/mode$mode-wire.pcap" 2>/dev/null | awk '{print $3" > "$5}' | sed -E 's/\.[0-9]+ > / > /' | sort | uniq -c | sort -rn | head -3
    python3 bench/pcap_video.py "$OUT/mode$mode-wire.pcap"
  } | tee -a "$OUT/summary.txt"
  sudo chown "$(id -un)" "$OUT"/*.pcap
done
lab/sunshine.sh lan_encryption_mode=0 > /dev/null
rm -f "$OUT"/*-wire.pcap
