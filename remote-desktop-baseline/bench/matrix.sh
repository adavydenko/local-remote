#!/usr/bin/env bash
# Full benchmark matrix used for the README table (about 20 min). Usage: bench/matrix.sh [seconds]
set -euo pipefail
cd "$(dirname "$0")/.."
DUR=${1:-20}

# Default Sunshine config (video unencrypted inside WireGuard), 8 Mbit/s like the PoC's max.
lab/sunshine.sh lan_encryption_mode=0 > /dev/null
for net in lan wan; do
  for s in idle typing scroll motion; do bench/run.sh $s $net "$DUR"; done
done
# What a user would actually pick for a 10 Mbit/s link: 5 Mbit/s (+20 % FEC + WireGuard fits).
for s in typing scroll motion; do TAG=5m- ML_ARGS="--bitrate 5000" bench/run.sh $s wan "$DUR"; done
# Relayed through the embedded DERP (WireGuard over TLS/TCP), no impairment.
for s in typing motion; do TAG=derp- bench/run.sh $s derp "$DUR"; done
# YUV 4:4:4 (sharper coloured text), software x264 High 4:4:4.
for s in typing scroll motion; do TAG=yuv444- ML_ARGS="--bitrate 8000 --yuv444" bench/run.sh $s lan "$DUR"; done

# Mandatory stream encryption (tailnet counts as LAN for Sunshine, so lan_encryption_mode applies).
lab/sunshine.sh lan_encryption_mode=2 > /dev/null
for s in typing motion; do TAG=enc- bench/run.sh $s lan "$DUR"; done
TAG=enc- bench/run.sh motion wan "$DUR"
lab/sunshine.sh lan_encryption_mode=0 > /dev/null
sudo bench/net.sh lan > /dev/null
