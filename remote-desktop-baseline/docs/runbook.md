# Runbook: Phase 0 remote desktop on real machines

Self-hosted Headscale v0.29.7 (with embedded DERP relay) on a small VPS, Tailscale v1.104.x on
every device, Sunshine v2026.914.233613 on the host (Windows primary), Moonlight (moonlight-qt
6.2.0 / iOS / Android / Apple TV) on clients. The host has **no public port**: Moonlight reaches
Sunshine only through the WireGuard tunnel, and the Headscale policy decides who may reach which
port.

Files: `deploy/headscale/` (VPS), `deploy/host/{windows,linux}/` (host),
`deploy/client/` (clients). A VM-validated version of the same topology (same policy grants, same
Sunshine bind/origin settings, local CA instead of Let's Encrypt) lives in `lab/`
(`sudo lab/up.sh`, ACL checks in `lab/acl-test.sh`).

| Where | Port | Exposed to |
|---|---|---|
| VPS | 80/tcp (ACME HTTP-01), 443/tcp (control + DERP), 3478/udp (STUN) | internet |
| VPS | 9090 metrics, 50443 gRPC | loopback only |
| Host | 47984, 47989, 48010/tcp; 47998-48000/udp (Moonlight) | `tag:rd-client` over the tailnet |
| Host | 47990/tcp (Sunshine web UI) | `tag:rd-admin` over the tailnet |
| Host | 41641/udp (Tailscale WireGuard, outbound-initiated) | optional router forward for direct paths |

## 1. VPS, DNS, Headscale

1. VPS with a public IPv4 (IPv6 optional), Docker + compose plugin. Firewall: allow only
   80/tcp, 443/tcp, 3478/udp (+ your SSH).
2. DNS: `A headscale.example.com -> <VPS IPv4>` (and `AAAA` if used). Must resolve before first
   start or the Let's Encrypt order fails.
3. Start:
   ```sh
   cd remote-desktop-baseline/deploy/headscale
   cp .env.example .env && $EDITOR .env          # HEADSCALE_DOMAIN, PUBLIC_IPV4, ...
   mkdir -p data
   docker compose up -d && docker compose logs -f
   curl -fsS https://headscale.example.com/health
   ```
   If your Headscale username is not `aleksandr`, change `aleksandr@` in
   `config/policy.hujson` first.
4. User and keys (tagged keys need no `--user`; `--user` takes the numeric ID and is only for
   personal keys; keys are single-use and valid 1h unless `--reusable` / `-e` are given):
   ```sh
   alias hs='docker compose exec headscale headscale'
   hs users create aleksandr
   hs preauthkeys create --tags tag:rd-host   -e 1h   # each host
   hs preauthkeys create --tags tag:rd-client -e 1h   # each client
   hs preauthkeys create --tags tag:rd-client,tag:rd-admin -e 1h   # admin laptop
   hs nodes list                                      # Tags column must be set on every node
   ```
   Never pass `--advertise-tags` together with a pre-auth key: Headscale v0.29 rejects the
   registration ("requested tags ... are invalid or not permitted").
5. Policy changes: edit `config/policy.hujson`, then
   `hs policy check -f /etc/headscale/policy.hujson` and `docker compose kill -s HUP headscale`.
   The `tests` block runs on every reload and **rejects** the new policy if an assertion fails
   (the old one stays active). Each test's `src` tag needs at least one enrolled node; at first
   boot Headscale only logs "policy tests failed at boot" until host, client and admin exist.
6. TLS choice: Headscale's built-in ACME keeps it to one container, and the embedded DERP must
   share the HTTPS listener anyway. If 443 is shared with other sites, run Caddy in front
   (Headscale docs `ref/integration/reverse-proxy.md`): set `listen_addr: 127.0.0.1:8080`,
   `trusted_proxies: ["127.0.0.1/32"]`, remove `HEADSCALE_TLS_LETSENCRYPT_HOSTNAME` from
   `docker-compose.yml` (env overrides config.yaml), keep 3478/udp direct.
   Cloudflare proxy/tunnel does not work (no WebSocket POST).
7. DERP: `derp.urls: []` means your VPS is the only relay (relayed traffic never touches
   Tailscale Inc., but the VPS is a single point of failure for nodes without a direct path).
   Adding `https://controlplane.tailscale.com/derpmap/default` gives redundancy; traffic stays
   end-to-end encrypted. Headscale will not start with an empty DERP map, so keep
   `derp.server.enabled: true` while `urls` is empty.

## 2. Hosts

### Windows (primary)

Prerequisites: Windows 10/11 x64, current GPU driver, winget ("App Installer"), a display
(monitor, HDMI dummy plug, or virtual display driver). In an elevated PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File .\deploy\host\windows\install-host.ps1 `
  -LoginServer https://headscale.example.com [-InstallVirtualDisplay] [-NoBind]
```

It installs `Tailscale.Tailscale` and `LizardByte.Sunshine` (pinned 2026.914.233613), joins
with the `tag:rd-host` key in unattended mode, merges into
`%ProgramFiles%\Sunshine\config\sunshine.conf`: `upnp = disabled`,
`lan_encryption_mode = 2`, `wan_encryption_mode = 2`, `address_family = ipv4`,
`bind_address = <tailnet IP>`, `origin_web_ui_allowed = lan`; sets web UI credentials with
`sunshine.exe --creds`; replaces the installer's allow-any `Sunshine` firewall rule with group
`RemoteDesktopBaseline` (allow tailnet sources, block all others); disables sleep on AC.
Re-run after every Sunshine upgrade (the installer re-adds its rule) or if the tailnet IP changes.

- `bind_address` applies to all Sunshine listeners, including the web UI: it is then at
  `https://<tailnet-ip>:47990`, not localhost. `-NoBind` instead listens everywhere (firewall
  still blocks non-tailnet sources) with the web UI limited to localhost (`origin_web_ui_allowed = pc`).
- Encryption: Sunshine classifies `100.64.0.0/10` and `fc00::/7` as LAN, so tailnet clients get
  `lan_encryption_mode` (default 0 = unencrypted video inside WireGuard). Mode 2 rejects clients
  that cannot encrypt video+audio; current Moonlight clients can. The lab keeps 0 for benchmarks.
- Encoders: Sunshine picks NVENC (NVIDIA), Quick Sync (Intel) or AMF (AMD) automatically
  (`encoder = ...` forces one). `hevc_mode`/`av1_mode` default 0 = advertise what the GPU can do;
  AV1 encode needs a recent GPU generation. YUV 4:4:4 (sharp text): enable "Enable YUV 4:4:4" in
  Moonlight; on the Sunshine side only NVENC, Quick Sync and software encoders carry 4:4:4 support
  in this version (not AMF/VA-API/Vulkan), and the GPU must support it.
- Headless: Windows Desktop Duplication needs an active display on the GPU that encodes. Use an
  HDMI/DP dummy plug or `VirtualDrivers.Virtual-Display-Driver` (`-InstallVirtualDisplay`,
  reboot), optionally with `dd_configuration_option = ensure_only_display` and `output_name`
  pointing at it. SudoVDA is the virtual display used by the Apollo fork.
- Login screen / UAC: the Sunshine service launches `sunshine.exe` as SYSTEM in the console
  session and follows the input desktop, so it can stream the lock screen and UAC secure desktop.
  Keep the service (not the portable build) and the default `ddx` capture (`wgc` is not
  compatible with the service). Auto-login is not needed; it trades convenience for physical-access
  risk. Do not RDP into the host: RDP takes the session off the console and Sunshine restarts.
- Power and Wake-on-LAN: a sleeping host drops off the tailnet, and Moonlight's own WoL broadcast
  does not cross it. Use an always-on node on the same LAN (Pi, NAS, router) tagged `tag:rd-wol`,
  uncomment the optional grant, then `ssh <wol-node> wakeonlan <host-MAC>`. Enable WoL in
  firmware and the NIC driver; disable Windows Fast Startup if wake from shutdown fails.

### Linux (Ubuntu 22.04/24.04/26.04/26.10, Debian trixie)

```sh
sudo deploy/host/linux/install-host.sh --login-server https://headscale.example.com --user <desktop-user>
```

Installs Tailscale (official script) and the Sunshine `.deb` (SHA-256 checked against the GitHub
release), adds the user to `input` (the package's udev rule grants `/dev/uinput`/`/dev/uhid`),
merges `deploy/host/linux/sunshine.conf` into `~/.config/sunshine/sunshine.conf`, sets
credentials, enables the `app-dev.lizardbyte.app.Sunshine` user service (with a drop-in that
waits for the tailnet IP), and loads nftables table `inet rdb_sunshine` that drops Sunshine
ports on every interface except `lo` and `tailscale0`. Tailnet traffic is accepted by
tailscaled's own `ts-input` chain before ufw sees it, so the Headscale policy is what filters it.

- Capture: KMS works on X11 and Wayland and is required for HDR; it needs `cap_sys_admin`,
  which the `.deb` postinst sets (Flatpak/AppImage cannot do KMS). Alternatives: `nvfbc` (NVIDIA,
  X11 only), `wlr` (wlroots), `kwin` (KDE), `x11`. NVIDIA + KMS black screen: kernel parameter
  `nvidia_drm.modeset=1`.
- Sunshine needs a running graphical session for the user (the unit is wanted by
  `graphical-session.target`): enable desktop auto-login on a headless box. Log out/in once after
  install for the `input` group.

### macOS

Sunshine on macOS is experimental (no gamepads, Command key not forwarded). Prefer the built-in
Screen Sharing (VNC, 5900/tcp) over the tailnet: System Settings > General > Sharing > Screen
Sharing, enroll the Mac with a separate tag (e.g. `tag:rd-mac`) and add a grant
`tag:rd-client -> tag:rd-mac` on `tcp:5900`; connect with `vnc://<tailnet-ip>`.

## 3. Clients

See `deploy/client/README.md`: Windows (`windows.ps1`), macOS (`macos.sh`, brew casks
`tailscale-app` + `moonlight`), Linux (`linux.sh`, Flatpak `com.moonlight_stream.Moonlight`),
Android (alternate server + auth key in the Tailscale app), iOS/Apple TV (custom coordination
server, then `headscale auth register` + `headscale nodes tag -i <ID> -t tag:rd-client`).

## 4. Pairing

1. Moonlight: **Add PC manually** > host tailnet IP (or `<host>.rd.internal`). Moonlight shows a
   4-digit PIN.
2. On the admin device open `https://<host-tailnet-ip>:47990` (self-signed certificate warning is
   expected), log in, **PIN** tab, enter PIN and a device name. With `-NoBind`/`--no-bind` do this
   in a browser on the host at `https://localhost:47990`.
3. Revoke a lost device: `hs nodes delete -i <ID>` (cuts it off the tailnet) and unpair it in the
   Sunshine web UI.

## 5. Moonlight settings for desktop work

| Setting | Value |
|---|---|
| Resolution / FPS | client's native resolution, 60 FPS |
| Video bitrate | 10-20 Mbps on LAN, 5-10 Mbps over WAN/DERP (1080p60; raise for 1440p/4K) |
| Video codec | HEVC (or AV1 if both ends have hardware support); H.264 for old/weak clients |
| Enable YUV 4:4:4 | on for text-heavy work (needs more bitrate; Moonlight raises its default) |
| V-Sync / Frame pacing | V-Sync off; frame pacing on (smoother) or off (lowest latency) |
| Optimize mouse for remote desktop instead of games | on |
| Capture system keyboard shortcuts | in fullscreen (Alt+Tab, Win key go to the host) |

Hotkeys (Ctrl+Alt+Shift +): Q quit, S stats overlay (check codec, decode time, network drops),
Z release mouse, X fullscreen, M mouse mode. Sunshine: Ctrl+Alt+Shift+N hides the host cursor.

## 6. Hardening checklist

- [ ] No router port forward or UPnP for Sunshine (`upnp = disabled`); host reachable only via tailnet.
- [ ] `policy.hujson` deployed; `hs policy check` prints "Policy is valid" with the `tests` block active.
- [ ] Every node tagged (`hs nodes list`); untagged devices have no grants and should not linger.
- [ ] Sunshine bound to the tailnet IP, `origin_web_ui_allowed = lan`, 47990 granted to `tag:rd-admin` only.
- [ ] Host firewall: Windows `Get-NetFirewallRule -Group RemoteDesktopBaseline` (5 rules) and no
      rule named `Sunshine`; Linux `nft list table inet rdb_sunshine`.
- [ ] Sunshine web UI password: unique, 16+ characters. `lan_encryption_mode = 2`, `wan_encryption_mode = 2`.
- [ ] Pre-auth keys single-use with short expiry; `hs preauthkeys list`, `hs preauthkeys expire -i <ID>`.
- [ ] Tagged nodes never expire: review `hs nodes list` regularly, `hs nodes delete -i <ID>` for lost devices.
- [ ] DERP decision made (`urls: []` vs default map); `verify_clients: true` stays on.
- [ ] Headscale admin only via `docker compose exec` (unix socket). gRPC 50443 and metrics 9090 stay
      on loopback. Avoid API keys; if needed `hs apikeys create -e 24h` and `hs apikeys expire --prefix <p>`.
- [ ] Back up `deploy/headscale/data/` (db.sqlite, noise and DERP private keys, ACME cache).
- [ ] Updates: bump the Headscale image tag after reading `docs/setup/upgrade.md`; keep clients
      >= v1.80 (Headscale rejects older); `winget upgrade` Sunshine, then re-run the host script.
- [ ] Logs: `docker compose logs headscale` (policy reload errors appear here), `tailscale status`,
      Sunshine log (`%ProgramFiles%\Sunshine\config\sunshine.log`, `~/.config/sunshine/sunshine.log`,
      web UI Troubleshooting tab). `logtail.enabled: false`; clients can also run tailscaled with
      `--no-logs-no-support`.

## 7. Verification

From a `tag:rd-client` device:

```sh
tailscale status                       # host listed, online
tailscale ping <host-ip>               # "via <ip>:<port>" = direct, "via DERP(headscale)" = relayed
tailscale netcheck                     # UDP: true; nearest DERP: headscale
tailscale debug derp headscale         # embedded relay reachable
nc -vz -w3 <host-ip> 47989             # succeeds
nc -vz -w3 <host-ip> 47990             # fails unless this device is tag:rd-admin
nc -vz -w3 <host-ip> 3389              # fails (not granted)
```

Windows: `Test-NetConnection <host-ip> -Port 47989` (TcpTestSucceeded True), same for 47990/3389
(False). Negative checks: from a node without `tag:rd-client` (e.g. a second host, or a device
before `nodes tag`) port 47989 must time out; from a LAN machine to the host's LAN IP, 47989
must be refused (bound to the tailnet IP) or time out (firewall). UDP 47998-48000 has no
handshake to probe: a Moonlight stream that starts, plus the stats overlay, proves it. Policy
changes reach nodes within ~20 s.

## 8. Troubleshooting

- **Relayed via DERP instead of direct**: `tailscale netcheck` shows the NAT type (hard NAT /
  "MappingVariesByDestIP" or blocked UDP force DERP). Fixes: forward UDP 41641 on the host's
  router to the host (only WireGuard, Sunshine stays closed), avoid double NAT/CGNAT, use IPv6.
  The embedded DERP has no throughput optimizations: expect extra latency and cap bitrate at
  5-10 Mbps while relayed.
- **Moonlight shows the PC offline**: `tailscale status` on both ends; host lacks `tag:rd-host`
  or client lacks `tag:rd-client` (`hs nodes list`); last policy reload rejected by `tests` (see
  Headscale logs); Sunshine log "Couldn't start http server" after the tailnet IP changed: re-run
  the host script.
- **Web UI unreachable**: device is not `tag:rd-admin`, or `origin_web_ui_allowed = pc` while
  bound to the tailnet IP (use `lan`).
- **Stream rejected right after pairing**: Sunshine log "Rejecting client that cannot comply with
  mandatory encryption requirement": update the client or set `lan_encryption_mode = 1`.
- **Black screen**: no active display (dummy plug or virtual display), encoding GPU is not the one
  driving the display (hybrid laptops: set `adapter_name`/`output_name`), host is in an RDP
  session, Linux KMS without capabilities (Flatpak/AppImage) or NVIDIA without
  `nvidia_drm.modeset=1`.
- **No hardware encoder**: update the GPU driver; remove a wrong forced `encoder`; Linux needs
  VA-API drivers (Intel/AMD) or the proprietary NVIDIA driver. Software fallback shows as high CPU.
- **No audio**: a headless Windows host still needs an audio output device (Sunshine can install
  Steam Streaming Speakers, `install_steam_audio_drivers`); Linux needs PulseAudio or
  PipeWire-pulse in the user session (`audio_sink` to pick a device).
- **No input (Linux)**: user not yet in `input` (log out/in), udev rule missing (reinstall `.deb`).
- **Packet loss / stutter over the tailnet**: Tailscale's MTU is 1280; try `packetsize = 1236`
  in sunshine.conf (1280 - 28 - 16, per Sunshine's `packetsize` guidance) and lower bitrate.
