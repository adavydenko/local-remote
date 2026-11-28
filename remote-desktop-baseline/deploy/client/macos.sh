#!/usr/bin/env bash
# macOS Moonlight client: Tailscale (standalone app, joined to Headscale) + Moonlight.
# Usage: ./macos.sh https://headscale.example.com
# Needs Homebrew. Approve the Tailscale system/network extension when macOS asks
# (System Settings -> Privacy & Security), then re-run if `tailscale up` failed.
set -euo pipefail
LOGIN_SERVER=${1:?usage: $0 https://headscale.example.com}

# "tailscale-app" is the standalone Tailscale.app (the "tailscale" formula is CLI/daemon only).
brew install --cask tailscale-app moonlight
open -a Tailscale

TS=$(command -v tailscale || echo /Applications/Tailscale.app/Contents/MacOS/Tailscale)
read -rsp "Tagged pre-auth key (tag:rd-client): " key; echo
keyfile=$(mktemp)
trap 'rm -f "$keyfile"' EXIT
printf '%s' "$key" >"$keyfile"
unset key
# No --advertise-tags: the tag comes from the key (headscale rejects both together).
"$TS" up --login-server="$LOGIN_SERVER" --auth-key="file:$keyfile" --timeout=120s
"$TS" status
echo "Next: open Moonlight -> Add PC manually -> <host tailnet IP>, then pair with the PIN."
