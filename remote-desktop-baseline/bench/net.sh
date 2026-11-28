#!/usr/bin/env bash
# Select the WireGuard path between rdb-client and rdb-host:
#   bench/net.sh lan    direct UDP 10.99.0.3 <-> 10.99.0.2:41641 (no impairment)
#   bench/net.sh wan    direct path blocked; only the netem proxy 10.99.0.1:41000 (advertised by
#                       the host via TS_DEBUG_PRETENDPOINT) works: 30 ms RTT, 1 % loss each way,
#                       10 Mbit/s, 50 ms drop-tail queue - the same model as the PoC's WAN runs.
#   bench/net.sh derp   all client<->host UDP blocked; tailscale falls back to the embedded DERP
#                       relay (WireGuard over TLS/TCP via headscale.lab:8443), no impairment.
#                       DERP under WAN impairment is not covered: the netem proxy is UDP-only.
# Prints the path tailscale ends up using.
set -euo pipefail
MODE=${1:?lan|wan|derp}
NETEM=${NETEM:-$(cd "$(dirname "$0")/.." && pwd)/tools/target/release/netem}
C="ip netns exec rdb-client"
LOG=/tmp/rdb-lab

$C iptables -D OUTPUT -d 10.99.0.2 -p udp -j DROP 2>/dev/null || true
$C iptables -D INPUT -s 10.99.0.2 -p udp -j DROP 2>/dev/null || true
$C iptables -D OUTPUT -d 10.99.0.1 -p udp --dport 41000 -j DROP 2>/dev/null || true
pkill -f "$NETEM" 2>/dev/null || true

case $MODE in
  lan) want="via 10.99.0.2:41641" ;;
  wan)
    nohup "$NETEM" --listen 10.99.0.1:41000 --upstream 10.99.0.2:41641 \
      --delay-ms 15 --loss-pct 1 --rate-mbit 10 --queue-ms 50 > "$LOG/netem.log" 2>&1 &
    $C iptables -I OUTPUT -d 10.99.0.2 -p udp -j DROP
    $C iptables -I INPUT -s 10.99.0.2 -p udp -j DROP
    want="via 10.99.0.1:41000" ;;
  derp)
    $C iptables -I OUTPUT -d 10.99.0.2 -p udp -j DROP
    $C iptables -I INPUT -s 10.99.0.2 -p udp -j DROP
    $C iptables -I OUTPUT -d 10.99.0.1 -p udp --dport 41000 -j DROP
    want="via DERP" ;;
  *) echo "unknown mode $MODE"; exit 1 ;;
esac

# Re-run path discovery until tailscale settles on the expected path.
for i in $(seq 60); do
  out=$(tailscale --socket=/run/rdb-ts/client.sock ping -c 1 --until-direct=false 100.64.0.1 2>&1 || true)
  if echo "$out" | grep -q "$want"; then
    echo "$MODE: $out"
    exit 0
  fi
  sleep 1
done
echo "path did not settle on '$want' (last: $out)" >&2
exit 1
