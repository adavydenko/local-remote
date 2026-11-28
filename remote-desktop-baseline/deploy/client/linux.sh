#!/usr/bin/env bash
# Linux Moonlight client: Tailscale (joined to Headscale) + Moonlight (Flatpak).
# Usage: sudo ./linux.sh https://headscale.example.com
set -euo pipefail
LOGIN_SERVER=${1:?usage: $0 https://headscale.example.com}
[ "$(id -u)" -eq 0 ] || { echo "run as root (sudo)" >&2; exit 1; }

command -v tailscale >/dev/null || curl -fsSL https://tailscale.com/install.sh | sh
systemctl enable --now tailscaled

read -rsp "Tagged pre-auth key (tag:rd-client): " key; echo
keyfile=$(mktemp)
trap 'rm -f "$keyfile"' EXIT
printf '%s' "$key" >"$keyfile"
unset key
# No --advertise-tags: the tag comes from the key (headscale rejects both together).
# --operator lets the desktop user run `tailscale` without sudo.
tailscale up --login-server="$LOGIN_SERVER" --auth-key="file:$keyfile" \
  --operator="${SUDO_USER:-root}" --timeout=120s
tailscale status

# Moonlight from Flathub (system-wide). AppImage alternative:
#   https://github.com/moonlight-stream/moonlight-qt/releases/download/v6.2.0/Moonlight-6.2.0-x86_64.AppImage
if ! command -v flatpak >/dev/null; then
  apt-get update && apt-get install -y flatpak
fi
flatpak remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install -y --system flathub com.moonlight_stream.Moonlight
echo "Next: flatpak run com.moonlight_stream.Moonlight -> Add PC manually -> <host tailnet IP>, then pair."
