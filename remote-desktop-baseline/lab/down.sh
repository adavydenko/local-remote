#!/usr/bin/env bash
# Tear down everything lab/up.sh, lab/sunshine.sh and bench/ started. Usage: sudo lab/down.sh [--purge]
set -uo pipefail
pkill -f "sunshine /tmp/rdb-lab" 2>/dev/null
pkill -f "baseline-tools/.*netem|target/release/netem" 2>/dev/null
for n in host client other; do
  tailscale --socket=/run/rdb-ts/$n.sock down 2>/dev/null
  pkill -f "tailscaled.*rdb-ts/$n.sock" 2>/dev/null
done
pkill -f "headscale -c .*lab/headscale/config.yaml serve" 2>/dev/null
sleep 1
for n in host client other; do ip netns del rdb-$n 2>/dev/null; done
ip link del rdb-br0 2>/dev/null
if [ "${1:-}" = --purge ]; then
  rm -rf /var/lib/rdb-headscale /var/lib/rdb-ts /run/rdb-ts /tmp/rdb-lab
  rm -f /usr/local/share/ca-certificates/rdb-lab-ca.crt && update-ca-certificates --fresh >/dev/null
  sed -i '/headscale.lab/d' /etc/hosts
fi
echo "lab down"
