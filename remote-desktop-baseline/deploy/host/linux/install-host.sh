#!/usr/bin/env bash
# Ubuntu/Debian remote-desktop host: Tailscale (joined to Headscale) + Sunshine,
# reachable only over the tailnet. Idempotent; re-run after upgrades or if the
# host's tailnet IP changes.
#
# Usage:
#   sudo ./install-host.sh --login-server https://headscale.example.com \
#        [--auth-key-file FILE] [--user DESKTOP_USER] [--web-user NAME] [--no-bind]
#
#   --auth-key-file  file holding a tagged key (headscale preauthkeys create --tags tag:rd-host);
#                    prompted for if omitted and the node is not logged in yet
#   --user           account that owns the graphical session (default: $SUDO_USER)
#   --web-user       Sunshine web UI login name (default: aleksandr)
#   --no-bind        listen on all interfaces (nftables still drops non-tailnet
#                    traffic) and restrict the web UI to localhost
set -euo pipefail

SUNSHINE_VERSION=2026.914.233613
HERE=$(cd "$(dirname "$0")" && pwd)
UNIT=app-dev.lizardbyte.app.Sunshine
NFT_FILE=/etc/remote-desktop-baseline/sunshine-tailnet-only.nft
FW_UNIT=rdb-sunshine-firewall.service

LOGIN_SERVER=""
AUTH_KEY_FILE=""
DESKTOP_USER=${SUDO_USER:-}
WEB_USER=aleksandr
NO_BIND=0

die() { echo "error: $*" >&2; exit 1; }
step() { printf '==> %s\n' "$*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --login-server) LOGIN_SERVER=${2:?}; shift 2 ;;
    --auth-key-file) AUTH_KEY_FILE=${2:?}; shift 2 ;;
    --user) DESKTOP_USER=${2:?}; shift 2 ;;
    --web-user) WEB_USER=${2:?}; shift 2 ;;
    --no-bind) NO_BIND=1; shift ;;
    -h | --help) sed -n '2,16p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

[ "$(id -u)" -eq 0 ] || die "run as root (sudo)"
[ -n "$LOGIN_SERVER" ] || die "--login-server is required"
[ -n "$DESKTOP_USER" ] && [ "$DESKTOP_USER" != root ] || die "--user DESKTOP_USER is required"
id "$DESKTOP_USER" >/dev/null 2>&1 || die "no such user: $DESKTOP_USER"
USER_HOME=$(getent passwd "$DESKTOP_USER" | cut -d: -f6)
as_user() { sudo -u "$DESKTOP_USER" -H "$@"; }

# --- 1. Tailscale -------------------------------------------------------------
step "Tailscale"
command -v tailscale >/dev/null || curl -fsSL https://tailscale.com/install.sh | sh
systemctl enable --now tailscaled
if ! tailscale status --json 2>/dev/null | grep -Eq '"BackendState": *"Running"'; then
  if [ -z "$AUTH_KEY_FILE" ]; then
    read -rsp "Tagged pre-auth key (tag:rd-host): " key; echo
    AUTH_KEY_FILE=$(mktemp)
    trap 'rm -f "$AUTH_KEY_FILE"' EXIT
    printf '%s' "$key" >"$AUTH_KEY_FILE"
    unset key
  fi
  # No --advertise-tags: headscale v0.29 rejects it together with an auth key;
  # the tag comes from the key itself.
  tailscale up --login-server="$LOGIN_SERVER" --auth-key="file:$AUTH_KEY_FILE" --timeout=120s
fi
TS_IP=""
for _ in $(seq 60); do
  TS_IP=$(tailscale ip -4 2>/dev/null | head -n1) && [ -n "$TS_IP" ] && break
  sleep 2
done
[ -n "$TS_IP" ] || die "no tailnet IPv4 address"
echo "    tailnet IPv4: $TS_IP"

# --- 2. Sunshine package ------------------------------------------------------
step "Sunshine $SUNSHINE_VERSION"
# shellcheck source=/dev/null
. /etc/os-release
case "$ID:${VERSION_ID:-}:${VERSION_CODENAME:-}" in
  ubuntu:22.04:* | ubuntu:24.04:* | ubuntu:26.04:* | ubuntu:26.10:*) DISTRO="ubuntu$VERSION_ID" ;;
  debian:*:trixie) DISTRO=debiantrixie ;;
  *) die "no Sunshine .deb for $PRETTY_NAME (see https://github.com/LizardByte/Sunshine/releases)" ;;
esac
ARCH=$(dpkg --print-architecture)
DEB="sunshine_${SUNSHINE_VERSION}-1+${DISTRO}_${ARCH}.deb"
installed=$(dpkg-query -W -f='${Version}' sunshine 2>/dev/null || true)
if [ "${installed%%-*}" != "$SUNSHINE_VERSION" ]; then
  tmp=$(mktemp -d)
  curl -fL --retry 3 -o "$tmp/$DEB" \
    "https://github.com/LizardByte/Sunshine/releases/download/v${SUNSHINE_VERSION}/${DEB}"
  if command -v python3 >/dev/null; then
    # SHA-256 that GitHub records for the release asset.
    want=$(curl -fsSL "https://api.github.com/repos/LizardByte/Sunshine/releases/tags/v${SUNSHINE_VERSION}" |
      python3 -c 'import sys,json; n=sys.argv[1]; print(next(a["digest"] for a in json.load(sys.stdin)["assets"] if a["name"]==n).split(":",1)[1])' "$DEB")
    echo "$want  $tmp/$DEB" | sha256sum -c -
  else
    echo "warning: python3 not found, skipping checksum check" >&2
  fi
  apt-get update
  # postinst installs the uinput/uhid udev rules and sets cap_sys_admin for KMS capture.
  apt-get install -y "$tmp/$DEB"
  rm -rf "$tmp"
fi
usermod -aG input "$DESKTOP_USER"

# --- 3. Sunshine config -------------------------------------------------------
step "Hardening ~$DESKTOP_USER/.config/sunshine/sunshine.conf"
CONF_DIR="$USER_HOME/.config/sunshine"
CONF="$CONF_DIR/sunshine.conf"
as_user mkdir -p "$CONF_DIR"
if [ -f "$CONF" ]; then cp -p "$CONF" "$CONF.bak-$(date +%Y%m%d%H%M%S)"; else as_user touch "$CONF"; fi
set_kv() {
  sed -i -E "/^[[:space:]]*$1[[:space:]]*=/d" "$CONF"
  [ -z "$2" ] || printf '%s = %s\n' "$1" "$2" >>"$CONF"
}
while IFS= read -r line; do
  case "$line" in '' | '#'*) continue ;; esac
  k=$(printf '%s' "${line%%=*}" | tr -d '[:space:]')
  v=$(printf '%s' "${line#*=}" | sed -E 's/^[[:space:]]+//; s/[[:space:]]+$//')
  set_kv "$k" "${v//TAILSCALE_IPV4/$TS_IP}"
done <"$HERE/sunshine.conf"
if [ "$NO_BIND" = 1 ]; then
  set_kv bind_address ""
  set_kv origin_web_ui_allowed pc
fi
chown "$DESKTOP_USER": "$CONF"
chmod 600 "$CONF"

# --- 4. Web UI credentials ----------------------------------------------------
step "Sunshine web UI credentials for '$WEB_USER'"
while :; do
  read -rsp "New password (min 16 chars): " p1; echo
  read -rsp "Repeat: " p2; echo
  [ "$p1" = "$p2" ] || { echo "passwords differ"; continue; }
  [ "${#p1}" -ge 16 ] || { echo "use at least 16 characters"; continue; }
  break
done
as_user sunshine --creds "$WEB_USER" "$p1" >/dev/null
unset p1 p2

# --- 5. systemd --user service ------------------------------------------------
step "systemd user service $UNIT"
DROPIN="$USER_HOME/.config/systemd/user/$UNIT.service.d"
if [ "$NO_BIND" = 0 ]; then
  as_user mkdir -p "$DROPIN"
  # bind_address fails if the tailnet IP is not up yet; wait for it.
  cat >"$DROPIN/10-wait-tailnet.conf" <<EOF
[Service]
TimeoutStartSec=240
ExecStartPre=/usr/bin/timeout 180 /bin/sh -c 'until ip -4 -o addr show dev tailscale0 2>/dev/null | grep -q "inet $TS_IP/"; do sleep 2; done'
EOF
  chown "$DESKTOP_USER": "$DROPIN/10-wait-tailnet.conf"
else
  rm -f "$DROPIN/10-wait-tailnet.conf"
fi
ucs() { systemctl --user --machine="$DESKTOP_USER@" "$@"; }
if ucs daemon-reload 2>/dev/null; then
  ucs enable "$UNIT"
  ucs restart "$UNIT" || echo "    (service starts with the next graphical login)"
else
  echo "    user manager not running; as $DESKTOP_USER in the desktop session run:"
  echo "    systemctl --user daemon-reload && systemctl --user enable --now $UNIT"
fi

# --- 6. Firewall --------------------------------------------------------------
step "nftables: Sunshine ports only via tailscale0"
command -v nft >/dev/null || apt-get install -y nftables
install -d -m 755 "$(dirname "$NFT_FILE")"
cat >"$NFT_FILE" <<'EOF'
#!/usr/sbin/nft -f
# Drop Sunshine ports on every interface except loopback and tailscale0.
# Own table, so it coexists with ufw/iptables-nft and tailscaled's rules
# (a drop in any base chain is final). Tailnet traffic is filtered by the
# Headscale ACL inside tailscaled.
table inet rdb_sunshine
delete table inet rdb_sunshine
table inet rdb_sunshine {
  chain input {
    type filter hook input priority filter - 10; policy accept;
    iifname { "lo", "tailscale0" } accept
    tcp dport { 47984, 47989, 47990, 48010 } drop
    udp dport 47998-48000 drop
  }
}
EOF
cat >"/etc/systemd/system/$FW_UNIT" <<EOF
[Unit]
Description=Drop Sunshine ports outside the tailnet
Wants=network-pre.target
Before=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f $NFT_FILE
ExecStop=/usr/sbin/nft delete table inet rdb_sunshine

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable "$FW_UNIT"
systemctl restart "$FW_UNIT"
if command -v ufw >/dev/null && ufw status | grep -q 'Status: active'; then
  echo "    ufw is active: no Sunshine rules needed (tailscale0 traffic is accepted by tailscaled's ts-input chain)"
fi

ui="https://$TS_IP:47990 (from the tag:rd-admin device)"
[ "$NO_BIND" = 0 ] || ui="https://localhost:47990 (on this machine only)"
cat <<EOF

Done. Host tailnet IP: $TS_IP
  Moonlight: Add PC manually -> $TS_IP
  Web UI (PIN pairing): $ui
  Log out and back in once so the 'input' group applies to $DESKTOP_USER.
  Check: tailscale status; journalctl --user -u $UNIT (as $DESKTOP_USER); nft list table inet rdb_sunshine
EOF
