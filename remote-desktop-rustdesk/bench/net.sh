#!/usr/bin/env bash
# Path / impairment control for the RustDesk lab.
#
#   bench/net.sh lan          clear netem_tcp + iptables REDIRECT (LAN, any mode)
#   bench/net.sh wan-direct   TCP to host 10.99.0.2 via netem_tcp (client REDIRECT)
#   bench/net.sh wan-relay    TCP to hbbr :21117 via netem_tcp (server REDIRECT)
#
# Model (matches Sunshine/PoC WAN): 15 ms each way, 1 % loss, 10 Mbit/s, 50 ms queue.
#
# Chunk-loss semantics (important):
#   Kernel sch_netem / NFQUEUE are unavailable here. netem_tcp drops *proxy write
#   chunks* (up to 32 KiB reads), not IP packets. TCP recovers via retransmit, so
#   the same nominal 1 % is typically harsher than UDP datagram loss with FEC.
#   Bidirectional pump applies delay/rate/loss on both halves of each connection.
#
# Optional: set UDP_NETEM=1 to also run the UDP netem helper (rare for RustDesk
# media on this lab; wan-direct drops host↔client UDP by default so media stays
# on the TCP proxy path).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
MODE=${1:?lan|wan-direct|wan-relay}
LAB=/tmp/rdk-lab
T=$ROOT/tools/target/release
NETEM_TCP=${NETEM_TCP:-$T/netem_tcp}
NETEM_UDP=${NETEM_UDP:-$T/netem}
HOST=10.99.0.2
SRV=10.99.0.4
LISTEN_DIRECT=41999
LISTEN_RELAY=41117

mkdir -p "$LAB"
[[ -x $NETEM_TCP ]] || { echo "missing $NETEM_TCP (build tools first)" >&2; exit 1; }

clear_client_redirects() {
  sudo ip netns exec rdk-client bash -c '
    iptables -t nat -F OUTPUT 2>/dev/null || true
    while iptables -D OUTPUT -d '"$HOST"' -p udp -j DROP 2>/dev/null; do :; done
    while iptables -D INPUT -s '"$HOST"' -p udp -j DROP 2>/dev/null; do :; done
  '
}
clear_server_redirects() {
  sudo ip netns exec rdk-server bash -c '
    iptables -t nat -F PREROUTING 2>/dev/null || true
  ' 2>/dev/null || true
}
stop_netem() {
  sudo pkill -f "$NETEM_TCP" 2>/dev/null || true
  sudo pkill -f "$NETEM_UDP" 2>/dev/null || true
  sleep 0.2
}

host_tcp_port() {
  # RustDesk --server listens on one TCP port for hole-punch / direct.
  # Prefer matching the process name; fall back to any high LISTEN port on the
  # host address (ss under netns sometimes omits the users:() column).
  local p
  p=$(sudo ip netns exec rdk-host ss -H -tlnp 2>/dev/null \
    | awk '/rustdesk/{print $4}' | sed -n 's/.*:\([0-9]*\)$/\1/p' | head -1)
  if [[ -z ${p:-} ]]; then
    p=$(sudo ip netns exec rdk-host ss -H -tln 2>/dev/null \
      | awk '$4 ~ /10\.99\.0\.2:/ {
          split($4,a,":"); port=a[length(a)];
          if (port+0 > 1024) { print port; exit }
        }')
  fi
  printf '%s' "$p"
}

clear_client_redirects
clear_server_redirects
stop_netem

case $MODE in
  lan)
    echo "lan: no impairment (direct TCP hole-punch or hbbr :21117 as selected by connect.sh)"
    ;;
  wan-direct)
    # RustDesk opens a new ephemeral listen port per direct session, so REDIRECT
    # every TCP to the host through a local netem_tcp (SO_ORIGINAL_DST). The
    # proxy sets SO_MARK before connect; a matching RETURN rule prevents a loop.
    sudo ip netns exec rdk-client bash -c "
      nohup '$NETEM_TCP' \
        --listen 127.0.0.1:$LISTEN_DIRECT \
        --use-original-dst \
        --so-mark $((0x7264)) \
        --delay-ms 15 --loss-pct 1 --rate-mbit 10 --queue-ms 50 \
        >'$LAB/netem-direct.log' 2>&1 &
      echo \$! >'$LAB/netem-direct.pid'
      iptables -I OUTPUT -d $HOST -p udp -j DROP
      iptables -I INPUT -s $HOST -p udp -j DROP
      iptables -t nat -A OUTPUT -p tcp -d $HOST \
        -m mark --mark $((0x7264)) -j RETURN
      iptables -t nat -A OUTPUT -p tcp -d $HOST \
        -j REDIRECT --to-ports $LISTEN_DIRECT
    "
    echo "wan-direct: REDIRECT all tcp->$HOST via 127.0.0.1:$LISTEN_DIRECT (SO_ORIGINAL_DST + SO_MARK-before-connect, chunk-loss 15ms/1%/10mbit)"
    ;;
  wan-relay)
    # Incoming TCP :21117 in rdk-server is REDIRECTed to netem_tcp, which dials
    # the real hbbr on 127.0.0.1:21117. Clients still dial relay-server:21117.
    sudo ip netns exec rdk-server bash -c "
      nohup '$NETEM_TCP' \
        --listen 127.0.0.1:$LISTEN_RELAY \
        --upstream 127.0.0.1:21117 \
        --delay-ms 15 --loss-pct 1 --rate-mbit 10 --queue-ms 50 \
        >'$LAB/netem-relay.log' 2>&1 &
      echo \$! >'$LAB/netem-relay.pid'
      iptables -t nat -A PREROUTING -p tcp --dport 21117 \
        -j REDIRECT --to-ports $LISTEN_RELAY
    "
    echo "wan-relay: netem_tcp 127.0.0.1:$LISTEN_RELAY in front of hbbr :21117 (chunk-loss)"
    ;;
  *)
    echo "unknown mode $MODE (want lan|wan-direct|wan-relay)" >&2
    exit 1
    ;;
esac
