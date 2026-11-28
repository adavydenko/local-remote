# Remote desktop Phase 0 baseline: Headscale + Tailscale + Sunshine + Moonlight

The off-the-shelf stack from the research report (Option A / "measure a free baseline before
writing any code"), assembled from open-source components only and benchmarked with the same
method as the PoC on branch `cursor/remote-desktop-poc-0611` (`remote-desktop-poc/`). The custom
build has to beat these numbers.

- **Overlay:** self-hosted Headscale v0.29.7 with its embedded DERP relay; Tailscale v1.104.7 on
  host and client. The host exposes no public port; the Headscale policy only lets
  `tag:rd-client` reach the Moonlight ports and `tag:rd-admin` the Sunshine web UI.
- **Streaming:** Sunshine v2026.914.233613 (Linux X11 capture, software x264) and moonlight-qt
  6.2.0, paired by PIN. Wolf was tried as well ([docs/wolf-feasibility.md](docs/wolf-feasibility.md)),
  and TigerVNC was benchmarked as a comparison point.
- **For real machines:** `deploy/` (docker-compose for Headscale/DERP, host install scripts for
  Windows and Linux, client scripts) and the runbook [docs/runbook.md](docs/runbook.md).

![Moonlight (windowed, stats overlay) streaming the host desktop over the tailnet](docs/img/baseline-screenshot.png)

## Architecture

```mermaid
flowchart LR
  subgraph VPS["VPS (public)"]
    HS["Headscale v0.29.7<br/>control :443, embedded DERP :443, STUN :3478/udp<br/>policy.hujson (grants + tests)"]
  end
  subgraph HOST["Host (Windows primary; Linux in the lab) - no public port"]
    SUN["Sunshine<br/>bind_address = tailnet IP<br/>47984/47989/48010 tcp, 47998-48000 udp<br/>web UI 47990 (rd-admin only)"]
    TSH["tailscaled tag:rd-host"]
    SUN --- TSH
  end
  subgraph CLIENT["Client (Windows / macOS / Linux / iOS / Android)"]
    ML["Moonlight"]
    TSC["tailscaled tag:rd-client (+ rd-admin on the admin device)"]
    ML --- TSC
  end
  TSH -. "control (Noise over HTTPS)" .-> HS
  TSC -. "control" .-> HS
  TSC == "WireGuard UDP 41641, direct P2P" ==> TSH
  TSC -. "fallback: WireGuard over DERP (TLS/TCP)" .-> HS -.-> TSH
```

Lab topology in this VM (`lab/up.sh`): there is no `tc netem` in this kernel, so the Linux
network namespaces hang off a bridge and the WAN path goes through the PoC's userspace netem
proxy.

```
root ns: bridge rdb-br0 10.99.0.1   headscale.lab:8443 (+DERP, STUN :3478)   netem :41000 -> 10.99.0.2:41641
  ├─ ns rdb-host   10.99.0.2  tailscaled tag:rd-host   100.64.0.1  Sunshine, X display :2 (Xvfb + xfwm4)
  ├─ ns rdb-client 10.99.0.3  tailscaled tag:rd-client 100.64.0.2  Moonlight -> X display :3 (bench) / :1 (demo)
  └─ ns rdb-other  10.99.0.4  tailscaled tag:rd-other  100.64.0.3  negative ACL tests
```

The host advertises the netem proxy as an extra endpoint (`TS_DEBUG_PRETENDPOINT`), and
`bench/net.sh` picks the path by blocking UDP in the client namespace:

- `lan`: direct path.
- `wan`: netem only; 30 ms RTT, 1 % loss each way, 10 Mbit/s, the same model as the PoC.
- `derp`: all UDP blocked, so traffic falls back to the embedded DERP relay.

## How to run

All commands below run from `remote-desktop-baseline/` and need root (network namespaces). Install these first:

- `headscale` 0.29.7 and `tailscale`/`tailscaled` 1.104.x on `PATH`.
- `sunshine` (the .deb).
- moonlight-qt 6.2.0 at `/opt/moonlight-qt`, i.e. the extracted AppImage.
- Xvfb, xfwm4, xfce4-terminal, pulseaudio, iproute2, iptables, tcpdump, ImageMagick.
- Rust ≥ 1.85 for `tools/`.

```sh
(cd tools && cargo build --release)     # pattern, probe, netem (pattern/netem/barcode = PoC copies)
sudo lab/up.sh                          # bridge + namespaces, local CA, headscale, 3 tagged tailscaled
sudo lab/acl-test.sh                    # 15 policy checks -> bench/results/acl-test.txt
sudo lab/sunshine.sh                    # Sunshine on :2 inside rdb-host, creds in /tmp/rdb-lab/sunshine/
sudo lab/moonlight.sh pair              # Moonlight pair --pin, PIN approved through Sunshine's API
sudo bench/net.sh lan|wan|derp          # choose the WireGuard path
sudo bench/run.sh typing lan 20         # one run -> bench/results/<scenario>-<net>.json
sudo bench/matrix.sh                    # everything in the tables below (about 25 min)
sudo bench/vnc.sh                       # TigerVNC comparison (temporarily grants tcp:5900)
sudo bench/encryption_check.sh          # pcap inside/outside WireGuard, lan_encryption_mode 0 vs 2
sudo bench/text_sharpness.sh            # 4:2:0 vs 4:4:4 crops + PSNR
python3 bench/summarize.py              # Markdown tables
sudo lab/demo.sh host|client|stream|stop  # the visual demo used for the recording
sudo lab/down.sh [--purge]
```

### Measurement method (same as the PoC)

The PoC's `pattern` window on the host draws a 32-bit millisecond timestamp barcode at 47 Hz,
optionally with a full-motion area. On the client, `tools/src/bin/probe.rs` reads Moonlight's
output from the client X display via MIT-SHM about every 1 ms and decodes the barcode.
glass→client latency is the probe's clock minus the barcode value. The probe measures up to the
client framebuffer (the PoC's "glass→present"); the monitor scan-out (about 8 ms more) is not
included.

The probe was calibrated on the PoC client. The PoC's own counter read 21/28 ms and the probe
read 22/29 ms on the same run, so the probe adds about 1 ms. "fps" is barcode updates seen,
capped at 47 by the pattern. Moonlight's own overlay reported 60 fps received and rendered.

Each scenario runs for 20 s at 1920x1080, H.264, software decode, V-Sync and frame pacing off, 8 Mbit/s unless stated, with a 12 s warm-up:

- `typing`: a small changing area (the barcode only).
- `scroll`: a full-screen coloured terminal scrolling `ls -la`.
- `motion`: a 640x400 full-motion area.
- `idle`: a static desktop.

CPU is % of one core of the 4-vCPU VM. Variance between two matrix runs was about ±5 ms.

## Results

### Baseline vs PoC vs targets (glass→client p50 / p95 ms)

The PoC's published numbers were measured on an earlier VM. On today's VM, its openh264 encoder
needed 28 ms per motion frame instead of 13 ms (the result held in three repeats and on two
displays). The like-for-like comparison is therefore the **PoC re-run on this same VM**, made
with the PoC's own `bench/run.sh` (raw files in `bench/results/poc-rerun/`).

| Scenario | Target (report §2) | Moonlight + Sunshine | PoC re-run, same VM | PoC published | TigerVNC (comparison) |
|---|---|---|---|---|---|
| typing LAN | ≤ 30 / ≤ 50 | **26 / 36** | 21 / 29 | 24 / 35 | 7 / 11 |
| scroll LAN | ≤ 30 / ≤ 50 | 39 / 55 | 29 / 92 (26 fps) | 38 / 62 (38 fps) | 12 / 24 (36.6 Mbit/s) |
| motion LAN | ≤ 30 / ≤ 50 | **25 / 35** | 46 / 62 (34 fps) | 29 / 39 | 12 / 16 ¹ |
| typing WAN | ≤ 60 / ≤ 100 | **45 / 53** | 37 / 46 | 40 / 49 | 25 / 27 |
| scroll WAN | ≤ 60 / ≤ 100 | 74 / 88 (8 Mbit/s), **54 / 66 (5 Mbit/s)** | 52 / 149 (23 fps) | 54 / 96 | **654 / 1054 (2 fps)** |
| motion WAN | ≤ 60 / ≤ 100 | 58 / 76 (8 Mbit/s), **45 / 54 (5 Mbit/s)** | 68 / 87 | 52 / 62 | 32 / 75 |
| freezes > 500 ms (WAN) | none | **none** (longest 65 ms) | 1.6 s (scroll) | 3.7 s (scroll) | 23 (scroll, longest 1.0 s) |
| fps | 60 | 60 (overlay), 47/47 barcode in every run | 23–47 | 26–47 | 2–47 |
| idle bitrate | < 100 kbit/s, ≈ 0 fps | **1.77 Mbit/s, 60 fps** | 5 kbit/s ² | 5 kbit/s | 0 |
| active bitrate (1080p desktop) | 2–8 Mbit/s | 1.8 (typing) / 5.1–5.4 (motion, scroll) | 0.05 / 1.8–3.1 | 0.05 / 2.9–4.5 | 0.05 / 1.8–36.6 |
| host CPU (% of a core) | ≤ 5 % HW; 1–2 cores SW 1080p30 | **80–112 % even idle**, + tailscaled 3–5 % | 42–99 %, idle 6 % ² | 46–87 %, idle 6 % | 0.2 idle, 1–12 active |
| client CPU | – | Moonlight 75–109 % (software decode + llvmpipe GL) | – | – | – |
| text PSNR vs host (4:2:0) | sharp text | 34.9 dB; **4:4:4: 48.9 dB** | 32.6 dB | – | not measured |

¹ The flat-colour synthetic motion pattern compresses well with VNC's encodings; real video
would not.
² Taken from the PoC's published table; the idle run was not repeated.

### Moonlight variants

| Variant | Run | p50 / p95 ms | Tunnel kbit/s | Sunshine CPU |
|---|---|---|---|---|
| 5 Mbit/s over WAN | typing / scroll / motion | 44/53, 54/66, 45/54 | 1789 / 3896 / 3795 | 85–94 % |
| DERP relay (no impairment) | typing / motion | 22/30, 25/32 | 1802 / 5223 | 73–93 % |
| mandatory encryption (`lan_encryption_mode=2`) | typing LAN / motion LAN / motion WAN | 23/31, 25/32, 53/64 | 1773 / 5140 / 5242 | 71–94 % |
| YUV 4:4:4 (yuv444p negotiated) | typing / scroll / motion LAN | 61/68, 89/106, 70/82 | 1772 / 5325 / 4752 | 101–128 % |

Moonlight's overlay during the demo (scroll + motion + `top` on the host) reported:

- host processing (capture + encode): 7.0 / 19.5 / 11.7 ms (min / max / avg);
- decode: 1.5 ms;
- network latency: 1 ms;
- no dropped frames.

Per-run JSON (CPU, bytes, path, probe summary), per-update CSVs and client logs are in
`bench/results/`. The full table comes from `python3 bench/summarize.py`.

### Text sharpness (4:2:0 vs 4:4:4)

![Host vs Moonlight 4:2:0 vs Moonlight 4:4:4 vs PoC, 300 % zoom](docs/img/text-sharpness-zoom.png)

The image compares a 900x400 crop of a static coloured terminal (`bench/text_sharpness.sh`;
the full-size montage is `docs/img/text-sharpness.png`). At 4:2:0, coloured glyphs (blue
directory names, green executables) bleed and lose contrast; at 4:4:4 the stream is almost
indistinguishable from the host (48.9 dB). With a software encoder, 4:4:4 costs latency: about
+35 ms p50 for typing and +50 ms for scrolling, and +10–30 % host CPU. GPU encoders that support
4:4:4 (NVENC, Quick Sync) should not pay that.

### What Moonlight encrypts

Checked with pcaps (`bench/encryption_check.sh`, summary in
`bench/results/encryption/summary.txt`):

- **Always encrypted by Sunshine:** pairing (TLS with pinned certificates after the PIN), the
  RTSP and ENet control stream (AES-GCM), input (part of control), and audio (AES-CBC).
- **Video depends on the encryption mode.** Sunshine classifies 100.64.0.0/10 and fc00::/7 as
  LAN, so tailnet clients get `lan_encryption_mode`, which defaults to 0. With mode 0, all 429
  video packets inside WireGuard were plaintext RTP, and 428 had readable H.264 NAL headers.
  With mode 2 they were opaque. Outside the tunnel (`eth0`) only WireGuard UDP 41641 is visible
  in both modes.
- **Cost:** mode 2 made no measurable latency or CPU difference (23/31 vs 26/36 ms typing,
  25/32 vs 25/35 ms motion). `deploy/` therefore sets `lan_encryption_mode = 2` and
  `wan_encryption_mode = 2` for defence in depth (another process on the host, or a
  mis-routed packet). The lab keeps mode 0 to match the default.

## Security notes

- **No public port on the host.**
  - Sunshine runs with `bind_address = <tailnet IP>`, `upnp = disabled` and
    `origin_web_ui_allowed = lan`.
  - The deploy scripts add a host firewall that drops Sunshine ports from non-tailnet sources:
    Windows rule group `RemoteDesktopBaseline`, which replaces the installer's allow-any rule;
    Linux nftables table `inet rdb_sunshine`.
  - In the lab, the LAN address 10.99.0.2 refuses all Sunshine ports.
- **ACLs** are a Headscale grants policy (`deploy/headscale/config/policy.hujson`, lab copy in
  `lab/headscale/`):
  - `tag:rd-client → tag:rd-host` on tcp 47984, 47989, 48010 and udp 47998–48000.
  - `tag:rd-admin → tag:rd-host` on tcp 47990 (web UI).
  - Nothing else; untagged nodes get no grants.
  - The `tests` block makes Headscale reject a policy edit that breaks these.
  - `lab/acl-test.sh` checks the policy from three places: the client, a tailnet node tagged
    `tag:rd-other` (no grants), and the host's LAN address. It confirms that the granted
    Moonlight ports are open. It also confirms that these are closed: the web UI from a
    non-admin client, other host services (tcp 8000, udp 5353), every Sunshine port from the
    other node, and Sunshine on the LAN address. Result: **15/15 pass**
    (`bench/results/acl-test.txt`). UDP checks use iptables counters on the host, because UDP
    has no handshake to probe.
- **Credentials:**
  - Tagged single-use pre-auth keys with a 1 h expiry, passed as `file:` and never on argv. Note
    that `--advertise-tags` together with a key is rejected by Headscale 0.29.
  - The Sunshine web UI password is 16+ characters, set with `sunshine --creds`.
  - Headscale admin is only via the unix socket (`docker compose exec`); gRPC and metrics stay on
    loopback.
  - Tagged nodes never expire, so delete lost devices (`headscale nodes delete`) and unpair them
    in Sunshine.
- **Pairing in Sunshine 2026.9 is per request.**
  - `GET /api/pin` lists pending pairings with the client's address. A PIN is approved for one
    specific `pairing_id`, so check the address before you approve it.
  - API clients without an `Origin` header skip the CSRF check, so the credentials and the
    rd-admin grant are the only protection of the web UI.
- **Encryption:** WireGuard encrypts everything on the wire. Set `lan_encryption_mode = 2` as
  well (see above).
- **DERP:**
  - `derp.urls: []` keeps relayed traffic on your own VPS, at the cost of a single point of
    failure.
  - The relay sees only WireGuard ciphertext.
  - In the lab, relay latency was about the same as direct because the relay was local.

## Wolf

Wolf runs in this VM, but only with three undocumented changes:

- `WOLF_RENDER_NODE=software`;
- `WOLF_SKIP_WAYLAND_SOCKET_WAIT=TRUE`;
- an x264 `video_params` section in `config.toml`.

With those it paired with Moonlight 6.2.0 and streamed Sway + Firefox at 720p60 with working
keyboard and mouse (through the compositor; gamepads need uinput). The Wolf container used
32–81 % of a core. Details and exact errors are in
[docs/wolf-feasibility.md](docs/wolf-feasibility.md).

Wolf is not a candidate for the primary host: it is Linux-only and streams new virtual Wayland
sessions, not the existing Windows desktop. It only makes sense on a headless Linux box with a GPU.

## What could not be validated in this GPU-less VM

- **Hardware encode** (NVENC, Quick Sync, AMF, VA-API), and so the report's "≤ 5 % host CPU" and
  "≤ 6 ms encode" targets. All numbers here use software x264 (`superfast`/`zerolatency`) on
  4 vCPUs.
- **A Windows host:** DXGI/WGC capture, the Sunshine service on the secure desktop or UAC,
  virtual display drivers, and `install-host.ps1` itself. The script was reviewed but not run.
- **Idle behaviour on Windows.** Sunshine's X11 capture has no damage tracking, so it encodes 60
  fps of an unchanged screen: 1.77 Mbit/s and about 85 % of a core while idle. On Windows, DXGI
  only produces frames on change, and Sunshine repeats frames down to `minimum_fps_target`. The
  idle bitrate there is expected to be much lower, but is unmeasured.
- **Input:** the VM kernel has no `uinput` (`CONFIG_INPUT_UINPUT` not set), so Sunshine logs "No
  gamepad input is available" and mouse and keyboard injection could not be tested. As a result
  there are no input→photon numbers; the PoC's input path remains the only measured one.
- **Real networks:** NAT traversal, Wi-Fi jitter and a real VPS with Let's Encrypt. Also not
  covered: DERP under WAN impairment, since the netem proxy is UDP-only.
- **Hardware decode and display scan-out** on the client. The client used FFmpeg software decode
  and llvmpipe GL; the probe stops at the framebuffer.
- **HEVC/AV1:** software HEVC was not used; Moonlight was pinned to H.264 to match the PoC.

## Findings and recommendations

- **Good enough for daily use? Yes on LAN and same-region WAN, provided the host has a GPU.**
  - Even with software x264 on a VM, Moonlight + Sunshine meets the LAN target for typing and
    motion (26/36 and 25/35 ms) and the WAN target for every scenario at 5 Mbit/s (≤ 54/66 ms).
  - It ran at 60 fps with **zero freezes > 500 ms at 1 % loss**: the PoC froze 1.6–3.7 s and VNC
    collapsed to 2 fps on the scrolling-text WAN run. Sunshine's FEC at 20 % and its fixed
    bitrate did that job.
  - Pairing, the tailnet-only exposure and the ACLs all worked.
- **Settings to use:**
  - 5–10 Mbit/s over WAN; the default 8 Mbit/s added queueing on the 10 Mbit/s link, giving
    scroll 74/88 ms instead of 54/66.
  - `lan_encryption_mode = 2`.
  - YUV 4:4:4 only with a GPU encoder that supports it.
- **Where the custom build must beat it:**
  1. **Idle cost.** Variable frame rate and dirty rectangles: Sunshine on X11 sends 1.77 Mbit/s
     and burns a core at idle, against a target of < 100 kbit/s. The PoC already does 5 kbit/s;
     on Windows this needs re-measuring.
  2. **Text quality per bit.** 4:2:0 text measures 34.9 dB and visibly bleeds colour. The 4:4:4
     path costs +35–50 ms with software encode and needs a GPU that supports it. A text-aware
     path (4:4:4 or lossless refinement of static regions) is the main quality differentiator.
  3. **Scrolling text latency.** It is the worst case for both (39/55 ms on LAN, above the
     ≤ 30/50 target). This needs hardware encode plus scroll/motion-aware encoding.
  4. **Adaptive bitrate.** Moonlight's bitrate is fixed and set by the user. A delay-based
     controller would have picked the 5 Mbit/s operating point by itself.
  5. **Freeze resistance.** This is the bar to match: the PoC must lose its multi-second freezes
     on large frames under loss (FEC sizing, intra refresh instead of IDR) before it competes.
  6. **Secure desktop, local cursor and a desktop-oriented UX** (no game-launcher model, file and
     clipboard features). Sunshine has the secure desktop on Windows, but nothing else here.
- **Surprises:**
  - The tailnet counts as LAN for Sunshine, so video is unencrypted by default (inside WireGuard).
  - Sunshine 2026.9 changed the PIN API to per-request `pairing_id`.
  - `moonlight pair` never exits.
  - The Docker sidecar's legacy iptables FORWARD DROP silently pushed the tailnet onto DERP until
    the bridge was allowed.
  - The DERP relay was not slower than direct here (local relay, no impairment).
  - TigerVNC is excellent on LAN (7–12 ms, nearly free when idle) and unusable for dense updates
    under loss.

## Layout

| Path | Contents |
|---|---|
| `lab/` | VM lab: namespaces, Headscale config and policy, Sunshine/Moonlight wrappers, ACL test, demo |
| `bench/` | `run.sh`, `matrix.sh`, `net.sh`, `vnc.sh`, encryption and text checks, `summarize.py`, `results/` |
| `tools/` | Rust: `pattern`, `netem` (from the PoC; netem binds non-loopback upstreams correctly), `probe` |
| `deploy/` | Real-machine kit: `headscale/` (compose, config, policy), `host/windows`, `host/linux`, `client/` |
| `docs/` | [runbook.md](docs/runbook.md), [wolf-feasibility.md](docs/wolf-feasibility.md), images |

Demo recording: `baseline-demo.mp4` (58 s). It shows the client's tailnet status (direct path),
`tailscale ping`, the ACL test, and then a windowed Moonlight session with the stats overlay
streaming the host's scrolling terminal, `top` and the motion pattern. In the demo's `top`, the
`ffmpeg` process is the screen recorder.
