#!/usr/bin/env bash
# Tear down lab/up.sh, lab/connect.sh, and bench helpers.
# Usage: lab/down.sh [--purge]   # --purge also removes /tmp/rdk-lab
set -euo pipefail
LAB=/tmp/rdk-lab

sudo pkill -f 'rustdesk --server' 2>/dev/null || true
sudo pkill -f 'rustdesk --connect' 2>/dev/null || true
sudo pkill -f 'rustdesk --tray' 2>/dev/null || true
sudo pkill -f 'netem_tcp' 2>/dev/null || true
sudo pkill -f '/release/netem ' 2>/dev/null || true
sudo pkill -f 'tools/target/release/netem' 2>/dev/null || true
sudo pkill -f 'tools/target/release/pattern' 2>/dev/null || true
sudo pkill -x hbbs 2>/dev/null || true
sudo pkill -x hbbr 2>/dev/null || true
sudo pkill -f 'Xvfb :12' 2>/dev/null || true
sudo pkill -f 'Xvfb :13' 2>/dev/null || true
sudo pkill -f 'xfwm4' 2>/dev/null || true
sudo pkill -f 'xfce4-terminal --disable-server' 2>/dev/null || true
# RDP helpers (bench/rdp.sh)
sudo pkill -f 'xrdp --nodaemon' 2>/dev/null || true
sudo pkill -f 'xrdp-sesman' 2>/dev/null || true
sudo pkill -f 'xfreerdp ' 2>/dev/null || true

for ns in rdk-host rdk-client rdk-server; do
  # Clear NAT redirects left by bench/net.sh before deleting the ns.
  sudo ip netns exec "$ns" iptables -t nat -F OUTPUT 2>/dev/null || true
  sudo ip netns exec "$ns" iptables -t nat -F PREROUTING 2>/dev/null || true
  sudo ip netns del "$ns" 2>/dev/null || true
done
sudo ip link del rdk-br0 2>/dev/null || true

if [[ ${1:-} == --purge ]]; then
  rm -rf "$LAB"
fi
echo "lab down"
