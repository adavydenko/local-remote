# Clients

Every client joins the tailnet as a **tagged** node (`tag:rd-client`); only
that tag may reach Sunshine (see `../headscale/config/policy.hujson`). The
device you use to open the Sunshine web UI (PIN pairing) also gets
`tag:rd-admin`. Keys are created on the VPS:

```sh
cd deploy/headscale
docker compose exec headscale headscale preauthkeys create --tags tag:rd-client --expiration 1h
docker compose exec headscale headscale preauthkeys create --tags tag:rd-client,tag:rd-admin --expiration 1h
```

Keys are single-use and expire after 1h by default. Never combine a tagged key
with `--advertise-tags`: headscale v0.29 rejects the registration.

| Platform | Script / steps | Packages |
|---|---|---|
| Windows | `windows.ps1 -LoginServer https://<headscale>` (admin PowerShell) | winget `Tailscale.Tailscale`, `MoonlightGameStreamingProject.Moonlight` |
| macOS | `macos.sh https://<headscale>` | brew cask `tailscale-app`, cask `moonlight` |
| Linux | `sudo linux.sh https://<headscale>` | tailscale.com/install.sh, Flatpak `com.moonlight_stream.Moonlight` |
| Android | steps below | Play/F-Droid `com.tailscale.ipn`, Moonlight (`com.limelight`) |
| iOS / iPadOS | steps below | App Store "Tailscale", "Moonlight Game Streaming" |
| Apple TV | steps below | App Store "Tailscale", "Moonlight Game Streaming" |

## Android

1. Tailscale app: Settings (upper right) > Accounts > kebab menu > **Use an alternate server** >
   `https://<headscale>`. Close the login page if it opens.
2. Settings > Accounts > kebab menu > **Use an auth key** > paste a `tag:rd-client` key > Log in.
3. Install Moonlight, tap **+**, enter the host's tailnet IP.

## iOS / iPadOS

The iOS app has no auth-key field, so register via web login and tag the node afterwards.

1. Tailscale app: account icon > **Log in...** > options menu (upper right) >
   **Use custom coordination server** > `https://<headscale>`.
2. The browser page shows a command with an auth ID. On the VPS:
   ```sh
   docker compose exec headscale headscale auth register --user aleksandr --auth-id <AUTH_ID>
   docker compose exec headscale headscale nodes list            # note the new node's ID
   docker compose exec headscale headscale nodes tag -i <ID> -t tag:rd-client
   ```
   Until it is tagged the device is an untagged `aleksandr` node and the policy gives it no access.
   The new tag can take ~20 s to reach the host.
3. Install Moonlight, tap **+**, enter the host's tailnet IP.

## Apple TV

Do not sign in before setting the server: open Tailscale, **Install VPN configuration** > Allow,
then tvOS Settings > Apps > Tailscale > **Alternate coordination server URL** > `https://<headscale>`.
Reopen Tailscale, scan the QR code, then register and tag it as for iOS.

## After joining

- `tailscale status` lists the host; `tailscale ping <host-ip>` should report `via <ip>:<port>`
  (direct) rather than `via DERP(headscale)`.
- In Moonlight use the IP (or MagicDNS name `<host>.rd.internal`); LAN auto-discovery (mDNS)
  does not cross the tailnet.
