#!/usr/bin/env bash
# Single-VM lab: Headscale (+ embedded DERP/STUN, TLS) in the root namespace and
# three tailnet nodes in their own network namespaces:
#
#   root ns  10.99.0.1  rdb-br0  headscale.lab:8443 (control + DERP), STUN :3478, netem proxy :41000
#   rdb-host    10.99.0.2  tailscaled (tag:rd-host)   + Sunshine (lab/sunshine.sh)
#   rdb-client  10.99.0.3  tailscaled (tag:rd-client) + Moonlight (lab/moonlight.sh)
#   rdb-other   10.99.0.4  tailscaled (tag:rd-other)  - an untrusted tailnet node for ACL tests
#
# Nodes have no route anywhere except the bridge, so "no public port" holds by construction:
# the only way client -> host is the WireGuard tunnel (direct, via the netem proxy, or via DERP).
# Usage: sudo lab/up.sh    (idempotent-ish; lab/down.sh tears everything down)
set -euo pipefail
LAB=$(cd "$(dirname "$0")" && pwd)
STATE=/var/lib/rdb-headscale
TS=/var/lib/rdb-ts
LOG=/tmp/rdb-lab
mkdir -p "$STATE/tls" "$TS" /run/rdb-ts /var/run/rdb-headscale "$LOG"
chmod 1777 "$LOG"

# --- network namespaces on one bridge -------------------------------------------------
if ! ip link show rdb-br0 >/dev/null 2>&1; then
  ip link add rdb-br0 type bridge
  ip addr add 10.99.0.1/24 dev rdb-br0
  ip link set rdb-br0 up
fi
i=2
for n in host client other; do
  ns=rdb-$n
  if ! ip netns list | grep -qw "$ns"; then
    ip netns add "$ns"
    ip link add "rdb-$n-v" type veth peer name eth0 netns "$ns"
    ip link set "rdb-$n-v" master rdb-br0 up
    ip -n "$ns" addr add "10.99.0.$i/24" dev eth0
    ip -n "$ns" link set eth0 up
    ip -n "$ns" link set lo up
    ip -n "$ns" route add default via 10.99.0.1
  fi
  i=$((i + 1))
done
grep -q "headscale.lab" /etc/hosts || echo "10.99.0.1 headscale.lab" >> /etc/hosts
# Docker (if installed) sets FORWARD policy DROP and, with br_netfilter, that also hits
# bridged traffic between the namespaces. Let the lab bridge forward in both iptables backends.
for ipt in iptables iptables-legacy; do
  command -v $ipt >/dev/null || continue
  $ipt -C FORWARD -i rdb-br0 -o rdb-br0 -j ACCEPT 2>/dev/null || $ipt -I FORWARD -i rdb-br0 -o rdb-br0 -j ACCEPT
done

# --- local CA + server cert (a real deployment uses Let's Encrypt) ---------------------
if [ ! -f "$STATE/tls/headscale.lab.crt" ]; then
  cd "$STATE/tls"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 \
    -subj "/CN=rdb-lab-ca" -keyout ca.key -out ca.crt 2>/dev/null
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -subj "/CN=headscale.lab" -keyout headscale.lab.key -out hs.csr 2>/dev/null
  printf "subjectAltName=DNS:headscale.lab,IP:10.99.0.1\n" > san.ext
  openssl x509 -req -in hs.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 30 \
    -extfile san.ext -out headscale.lab.crt 2>/dev/null
  cp ca.crt /usr/local/share/ca-certificates/rdb-lab-ca.crt
  update-ca-certificates >/dev/null
  cd - >/dev/null
fi

# --- headscale --------------------------------------------------------------------------
cp "$LAB/headscale/policy.hujson" "$STATE/policy.hujson"
HS="headscale -c $LAB/headscale/config.yaml"
if ! pgrep -f "headscale -c $LAB/headscale/config.yaml serve" >/dev/null; then
  nohup $HS serve > "$LOG/headscale.log" 2>&1 &
  for _ in $(seq 50); do curl -fsS https://headscale.lab:8443/health >/dev/null 2>&1 && break; sleep 0.2; done
fi
$HS users list -o json | grep -q '"aleksandr"' || $HS users create aleksandr >/dev/null
UID_=$($HS users list -o json | python3 -c 'import json,sys; print([u["id"] for u in json.load(sys.stdin) if u["name"]=="aleksandr"][0])')

# --- tailscaled per namespace (kernel TUN + in-kernel WireGuard) -------------------------
start_node() {
  local n=$1 tag=$2 extra_env=${3:-}
  local ns=rdb-$n sock=/run/rdb-ts/$n.sock
  mkdir -p "$TS/$n"
  if ! pgrep -f "tailscaled.*$sock" >/dev/null; then
    ip netns exec "$ns" env $extra_env TS_NO_LOGS_NO_SUPPORT=true \
      nohup tailscaled --statedir="$TS/$n" --socket="$sock" --tun="ts-$n" --port=41641 \
      > "$LOG/tailscaled-$n.log" 2>&1 &
    for _ in $(seq 50); do [ -S "$sock" ] && break; sleep 0.2; done
  fi
  if ! tailscale --socket="$sock" status >/dev/null 2>&1; then
    local key
    key=$($HS preauthkeys create -u "$UID_" --tags "$tag" -e 1h -o json | python3 -c 'import json,sys; print(json.load(sys.stdin)["key"])')
    tailscale --socket="$sock" up --login-server https://headscale.lab:8443 --authkey "$key" \
      --hostname "rd-$n" --accept-dns=false --timeout 60s
  fi
}
# The host also advertises the netem proxy as an extra endpoint, so WAN runs can force
# the WireGuard path through it (bench/wan.sh blocks the direct path).
start_node host tag:rd-host "TS_DEBUG_PRETENDPOINT=10.99.0.1:41000"
start_node client tag:rd-client
start_node other tag:rd-other

$HS nodes list
for n in host client other; do
  echo "$n: $(tailscale --socket=/run/rdb-ts/$n.sock ip -4)"
done
