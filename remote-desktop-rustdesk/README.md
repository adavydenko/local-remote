# RustDesk head-to-head benchmark (Phase 0 follow-up)

Self-hosted **RustDesk 1.5.3** (host + client) with **hbbs/hbbr 1.1.16**
(`-k _` / ENCRYPTED_ONLY), measured with the same barcode + X11 probe method as
the Sunshine baseline and the custom PoC, on the same GPU-less 4-vCPU VM.

**Plain verdict:** RustDesk is **not** better than Sunshine/Moonlight or the
custom PoC for interactive desktop work on this hardware. It wins hard on
**idle cost** (≈1 kbps / 2% CPU vs Sunshine’s 1.77 Mbps / 85% on X11) and has a
usable self-hosted control plane, but LAN glass→client latency is roughly
**2–3× worse** than Sunshine (70/88 ms typing vs 26/36), FPS caps near 30, the
Flutter client burns **2+ cores**, and under simulated WAN with TCP chunk-loss
it **freezes for >1 s** where Sunshine stayed under 65 ms. Prefer Sunshine (or
the custom build) when latency matters; keep RustDesk only if idle bandwidth and
“works everywhere” matter more than snappiness.

## Architecture

```mermaid
flowchart LR
  subgraph SRV["rdk-server 10.99.0.4"]
    HBBS["hbbs -k _ :21115-21116/21118"]
    HBBR["hbbr -k _ :21117/21119"]
  end
  subgraph HOST["rdk-host 10.99.0.2"]
    RDS["rustdesk --server\nDISPLAY=:12 Xvfb"]
  end
  subgraph CLIENT["rdk-client 10.99.0.3"]
    RDC["rustdesk --connect\nDISPLAY=:13 / :1"]
  end
  RDS -. register .-> HBBS
  RDC -. punch / relay .-> HBBS
  RDC == "direct TCP hole-punch" ==> RDS
  RDC -. "force-always-relay" .-> HBBR -.-> RDS
```

Bridge `rdk-br0` is **L2-only** (no IPv4 on the bridge — namespaces cannot reach
a bridge IP on this kernel). WAN impairment uses userspace `netem_tcp` (this
kernel has neither `sch_netem` nor `NFQUEUE` / `xt_owner`).

| Mode | How impairment is applied |
|---|---|
| `lan-direct` / `lan-relay` | No impairment |
| `wan-direct` | Client OUTPUT REDIRECT of all TCP to host → local `netem_tcp` with `SO_ORIGINAL_DST` + `SO_MARK` before connect (avoids redirect loop). UDP to host dropped so media stays on TCP. |
| `wan-relay` | `force-always-relay=Y`; PREROUTING REDIRECT of `:21117` in the server ns → `netem_tcp` → hbbr |

**Chunk-loss semantics:** `netem_tcp` drops proxy write chunks (≤32 KiB), not IP
packets. TCP recovers via retransmit, so the same nominal 1% is typically
**harsher** than the PoC/Sunshine UDP+FEC model. Delay (15 ms each way) and
rate (10 Mbit/s) match.

## How to run

```sh
(cd tools && cargo +stable build --release)
sudo lab/up.sh                 # namespaces, hbbs/hbbr -k _, rustdesk --server, print host id
lab/connect.sh start direct    # or relay
sudo bench/net.sh lan|wan-direct|wan-relay
sudo CODEC=vp8 bench/run.sh typing lan-direct 16
sudo CODEC=vp8 bench/matrix.sh 16
sudo bench/soak.sh direct 30
bash bench/text_sharpness.sh
sudo bench/rdp.sh typing lan 16   # xrdp + xfreerdp comparison (partial on this VM)
python3 bench/summarize.py
sudo lab/down.sh [--purge]
```

Default GPU-less settings applied by `lab/up.sh`: `codec-preference=vp8`,
`av1-test=N`, `enable-abr=N`, `verification-method=use-permanent-password`.
AV1 software encode of 1080p on this VM freezes / lags badly; H.264 encode is
not offered (`h264: false` in peer encoding).

## Results vs Sunshine vs PoC vs targets

Glass→client = X11 probe on the client display (same barcode as the PoC;
calibrated ≈+1 ms). Targets from the research report §2: LAN ≤30/50 ms,
WAN ≤60/100 ms, idle <100 kbps, 60 fps, no freezes >500 ms.

### Headline comparison (1080p, VP8 for RustDesk, software x264 for Sunshine)

| Scenario | Target | RustDesk direct | RustDesk relay | Sunshine/Moonlight | PoC (same-VM re-run) | RDP (xrdp/FreeRDP) |
|---|---|---|---|---|---|---|
| typing LAN | ≤30/50 | **70/88** @29 fps | 93/122 @23 | **26/36** @47 | **21/29** @47 | 106/143 @20 |
| motion LAN | ≤30/50 | 80/97 @29 | 92/114 @24 | **25/35** @47 | 46/62 @34 | – (unstable here) |
| scroll LAN | ≤30/50 | 83/117 @12 | 100/145 @10 | **39/55** @47 | 29/92 @26 | – |
| typing WAN | ≤60/100 | 96/119 @16, **1.3 s freeze** | 86/112 @25 | **45/53** @47 | 37/46 | – |
| motion WAN | ≤60/100 | 134/171 @12, **1.4 s freeze** | 90/109 @25 | **58/76** @47 | 68/87 | – |
| scroll WAN | ≤60/100 | unmeasurable (barcode destroyed) | 96/127 @10 | **74/88** @47 | 52/149, 1.6 s freeze | – |
| freezes >500 ms (WAN) | none | **4** (direct typing/motion) | **0** | **0** | 1.6 s (scroll) | – |
| idle bitrate / host CPU | <100 kbps / ≤5% HW | **1 kbps / 2.4%** | 1 kbps / 6–8% | 1772 kbps / 85% | 5 kbps / 6% | 0 kbps |
| client CPU | – | **120–255%** of a core | 100–220% | 75–109% | – | – |

### Codec options (LAN direct)

| Codec | typing p50/p95 | motion p50/p95 | notes |
|---|---|---|---|
| VP8 (recommended) | 70–86 / 88–113 | 80–87 / 97–107 | Best software path here |
| AV1 (libaom) | 93/145 | **131/171** | Higher host CPU (66% motion); feels laggy |
| VP9 | text PSNR ≈ VP8 | – | `i444=Y` negotiated for chroma; PSNR still poor vs host crop (chrome offset) |
| H.264 | n/a | n/a | Encoder not available on this GPU-less peer |

### Text sharpness

Crops and zoom strips are in `docs/img/text-sharpness{,-zoom}.png`. Absolute
PSNR vs the host crop is low (~11 dB) because the RustDesk window chrome offsets
the client crop; treat the images as qualitative. Coloured terminal text is
readable on VP8 but softer than Sunshine 4:4:4 (48.9 dB in the baseline).

### Stability (soak)

`bench/soak.sh` polls every 10 s for process death, missing TCP, and probe
freezes >500 ms. Instrumented **10-minute LAN-direct soak**
(`bench/results/soak.json`): **0 disconnects**, **0 reconnects**, **0 probe
freezes >500 ms** across 46 samples. Separately, the multi-path matrix (~20+
minutes of connect/stop cycles) also saw **no spontaneous disconnects** on LAN
direct/relay. Under `wan-direct` with 1% TCP chunk-loss, probe freezes of
**1.3–1.4 s** appeared within 16 s runs (4 freezes >500 ms per run). Relay+WAN
was much smoother (no >500 ms freezes in the matrix rows).

### Best GPU-less RustDesk settings (from this lab)

1. `codec-preference = vp8` (not auto/AV1)
2. `av1-test = N`, `enable-abr = N`
3. Peer `image_quality = best`, `custom-fps = 60`
4. Prefer **direct** on LAN; on lossy WAN prefer **relay** through your own hbbr
   (direct+chunk-loss freezes badly here)
5. `hbbs`/`hbbr` with `-k _` and matching client `key`
6. Bound server ports only on the overlay / private net (this lab: 10.99.0.4)

## Security notes

- `ENCRYPTED_ONLY` (`-k _`): clients without the public key cannot use the
  server; key lives in `id_ed25519.pub` / `/tmp/rdk-lab/server.key` (lab only).
- Permanent password set via `rustdesk --password` (lab password only under
  `/tmp/rdk-lab/`, never committed).
- No public host port in the intended deploy story; this lab uses a private
  bridge. For real machines, put hbbs/hbbr on a VPS and keep the desktop host
  offline to the public Internet (same posture as the Sunshine baseline).

## What could not be validated

- Hardware encode/decode (no GPU / no `/dev/dri`)
- Windows / macOS clients and hosts
- True IP-packet loss (no NFQUEUE); TCP chunk-loss is documented above
- `scroll-wan-direct` latency (barcode not recoverable under loss + dense scroll)
- Full RDP matrix: only `rdp-typing-lan` completed reliably (106/143 ms);
  later xrdp/sesman sessions hung during MCS in this namespace lab
- Input→photon (not instrumented for RustDesk)

## Layout

| Path | Contents |
|---|---|
| `lab/` | `up.sh` / `down.sh` / `connect.sh` |
| `bench/` | `run.sh`, `matrix.sh`, `net.sh`, `codec.sh`, `soak.sh`, `text_sharpness.sh`, `rdp.sh`, `summarize.py`, `results/` |
| `tools/` | `pattern`, `probe`, `netem`, `netem_tcp` |
| `docs/img/` | text-sharpness montages |

Demo: `rustdesk-demo.mp4` / `rustdesk-screenshot.png` in the project store
`media/` (also under `/opt/cursor/artifacts/`).
