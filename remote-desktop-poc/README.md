# remote-desktop-poc

A small, measurable spike that de-risks the stack recommended in the remote-desktop research report
(§7.1 "Option B": Rust, H.264, QUIC via quinn, pinned device keys). It is **not** a product. It shows the
pipeline end to end, measures it against the report's targets, and lists what is still unproven.

```
 host (Linux X11 now; Windows scaffold)                            client
 ┌──────────────────────────────────────────┐       QUIC / TLS 1.3 (mutual, pinned Ed25519)    ┌──────────────────────────────┐
 │ Capturer ── X11 MIT-SHM │ DXGI DD (win)  │  ── datagrams: H.264 shards + RS parity ──────▶ │ Reassembler (+FEC, drop-to-IDR)│
 │   │ VFR: skip unchanged frames            │                                                  │   │                          │
 │ VideoEncoder ── openh264 (screen RT mode)│  ◀── reliable stream: input, IDR requests ────── │ openh264 decode → XRGB       │
 │   │ latest-wins: skip if send queue full  │  ── reliable stream: cursor shape/pos, stats ──▶ │ winit + softbuffer present   │
 │ fragment + RS FEC → quinn datagrams       │                                                  │ local cursor overlay         │
 │ Injector ── XTest │ SendInput (win)       │                                                  │ keyboard (HID codes) / mouse │
 │ ABR: delay-based, live SetOption bitrate  │                                                  │ per-frame metrics CSV        │
 └──────────────────────────────────────────┘                                                  └──────────────────────────────┘
```

| Crate | What it holds |
|---|---|
| `proto` | Wire protocol: datagram header + fragmentation + Reed–Solomon FEC + reassembly (`frag.rs`), stream messages (`msg.rs`), pinned mutual TLS and quinn configs (`tls.rs`), USB HID → evdev / Windows scancode table (`keys.rs`), timestamp barcode. |
| `host` | `Capturer` trait (`capture/x11.rs`, `capture/dxgi.rs` behind `cfg(windows)`), `VideoEncoder` trait (`encode.rs`, openh264), `Injector` trait (`input/xtest.rs`, `input/sendinput.rs` behind `cfg(windows)`), session loop, ABR, CPU meter. |
| `client` | QUIC session (`net.rs`), decode thread (`decode.rs`), window, render, cursor and input (`main.rs`), winit → HID map (`keymap.rs`). |
| `tools` | `netem`: userspace UDP impairment proxy (delay, loss, rate cap with a drop-tail queue). `pattern`: always-on-top test window that draws a timestamp barcode, with an optional full-motion area. |
| `bench` | `run.sh <idle\|typing\|scroll\|motion> <lan\|wan>` and `summarize.py`; raw results are in `bench/results/`. |

## How to run

Prerequisites on Ubuntu 24.04: Rust stable (tested on 1.100), plus
`sudo apt install g++ libstdc++-14-dev libxkbcommon-dev libxkbcommon-x11-dev gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64`.
The `cc` crate uses clang here, and clang picks GCC 14's library directory, so `libstdc++-14-dev` is needed for openh264's C++ to link.

```bash
cd remote-desktop-poc
cargo build --release
cargo test -p proto                       # fragmentation / FEC / loss handling unit tests

# A headless "remote" desktop to capture (any X11 display works):
Xvfb :2 -screen 0 1920x1080x24 & DISPLAY=:2 dbus-run-session xfwm4 --compositor=off &
DISPLAY=:2 xfce4-terminal &

# First run: pair. The host prints a 6-digit PIN; the client pins the host key (TOFU).
DISPLAY=:2 target/release/host --pair            # prints "PIN: 123456"
DISPLAY=:1 target/release/client --pin 123456    # window on your desktop; mouse/keyboard go to :2
# Later runs need no PIN: both sides check pinned fingerprints in state/{host,client}/.

# Benchmarks (host on :2, client on :1). "wan" = 30 ms RTT, 1 % loss each way, 10 Mbit/s, 50 ms queue:
bench/run.sh motion lan 20
bench/run.sh scroll wan 20 --fec-pct 0           # extra args go to the host
python3 bench/summarize.py

# Windows backends (DXGI Desktop Duplication + SendInput) cross-compile and link:
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu -p host -p client
cargo build --release --target x86_64-pc-windows-gnu -p host -p client   # produces host.exe / client.exe
```

Host flags: `--fps`, `--bitrate-kbps` (start and max), `--min-bitrate-kbps`, `--no-abr`, `--fec-pct` (default 10),
`--cc bbr|cubic`, `--threads`, `--pair`, `--once`. Client flags: `--connect`, `--pin`, `--metrics frames.csv`,
`--summary summary.json`, `--duration-s`, `--auto-input` (a 60 Hz synthetic mouse stream for input-latency stats).

## What is implemented (vs. report §7.2 Phase 1/2)

- **Capture**: X11 root window through a server-allocated MIT-SHM segment (about 0.7 ms per 1080p frame). The cursor is captured separately through XFixes, so it never appears in the video and there is no double cursor. DXGI Desktop Duplication is behind `cfg(windows)` and has not been run.
- **Encode**: openh264 in `ScreenContentRealTime` mode, constrained baseline (no B-frames), infinite GOP with IDRs only on request, bitrate rate control, and live bitrate changes through `SetOption`. Variable frame rate: an unchanged screen (by `memcmp`) is never encoded.
- **Transport**: quinn with **BBR**. Video goes in **datagrams** with a 32-byte header (frame id, shard index/count, keyframe flag, capture and encode timestamps). Each frame gets **10 % Reed–Solomon parity** (`reed-solomon-simd`). The client rebuilds frames from any *k* of *k+m* shards. On an unrecoverable loss it drops delta frames until the next keyframe and requests an IDR at most once per RTT. **Latest frame wins**: the host skips capture while more than 32 KB of video is still queued. Input, IDR requests, cursor shape/position and stats use **one reliable bidirectional stream**.
- **Security**: each device generates an Ed25519 self-signed certificate. TLS is 1.3 only, mutual, with no CA. The host accepts only client fingerprints in `authorized_clients`, checked inside the TLS verifier before any application data is parsed, except during a 120 s `--pair` window that requires a 6-digit PIN. The client pins the host fingerprint in `known_hosts` on pairing, and an unknown host is rejected afterwards.
- **Client**: openh264 decode on its own thread, then winit + softbuffer (CPU blit, nearest-neighbour scaling). It presents as soon as a frame is decoded (no jitter buffer) and draws the host's cursor bitmap locally at the local mouse position. Keyboard input is sent as USB HID usage codes; the mouse uses absolute coordinates normalised to 0..65535, plus buttons and wheel. Focus loss and disconnect send `ReleaseAll`.
- **Input injection**: XTest (HID → evdev + 8). `SendInput` with `KEYEVENTF_SCANCODE` and the extended flag, and `MOUSEEVENTF_ABSOLUTE | VIRTUALDESK`, is behind `cfg(windows)`.
- **ABR**: delay-based. Bitrate × 0.8 if RTT − min RTT > 20 ms or the send queue backs up; otherwise × 1.05, clamped. Random loss is deliberately not treated as congestion (see findings).

## How it was measured

- **Glass → present**: the `pattern` tool draws a 32-bit millisecond timestamp barcode (with a complement row as a validity check) at (0,0) on the host screen. The client decodes it from each received picture and compares it with the wall clock right after `present()`. This covers everything from "pixels changed on the host screen" to "frame handed to the client's X server". Display scan-out is excluded: on a real monitor add about 8 ms on average at 60 Hz. The pattern draws at 47 Hz so it samples every phase of the host's 60 Hz capture clock; at 60/60 the two clocks lock to a fixed offset and the number is meaningless.
- **Capture → present**: from the timestamp in the datagram header. Per-stage breakdowns are in each `*.json`.
- Host and client run on the same VM, so they share one clock and no clock sync is needed. Host CPU comes from `/proc/self/stat`, as a percentage of **one** core of a 4-vCPU Xeon VM with no GPU, at 1920x1080.
- Each WAN run goes through `tools/netem` because this VM's kernel has **no qdisc modules** (`tc qdisc add … netem` and `tbf` both return "unknown qdisc"). The proxy applies independent 1 % loss each way, a 10 Mbit/s bottleneck with a 50 ms drop-tail queue, and 15 ms one-way delay.
- Scenarios: **idle** (static desktop; only the cursor moves), **typing** (barcode only: a small changing region, like typing or a clock), **scroll** (a terminal scrolling `ls -la` continuously: dense text, the hardest case for the encoder), and **motion** (a 1280x640 animated area).

## Results (20 s runs, 1920x1080; regenerate with `python3 bench/summarize.py`)

| run | fps | glass→present p50/p95 ms | capture→present p50/p95 ms | recv kbps | host CPU % of 1 core | encode ms | lost / FEC-rebuilt / IDR req | input send→inject p50/p95 ms | longest freeze ms |
|---|---|---|---|---|---|---|---|---|---|
| idle-lan | 0 | – / – | – | 5 | 6 | – | 0 / 0 / 0 | – | – |
| typing-lan | 47 | **24 / 35** | 15 / 23 | 53 | 48 | 7.8 | 0 / 0 / 0 | – | 47 |
| scroll-lan | 38 | 38 / 62 | 26 / 50 | 4469 | 87 | 20.8 | 0 / 0 / 0 | 0.17 / 1.91 | 76 |
| motion-lan | 47 | **29 / 39** | 21 / 28 | 2861 | 72 | 13.0 | 0 / 0 / 0 | 0.17 / 0.59 | 46 |
| motion-lan, 60 Hz content | 53 | (phase-locked) | 19 / 23 | 3106 | 70 | 11.3 | 0 / 0 / 0 | 0.25 / 0.61 | 44 |
| typing-lan, xfwm4 compositor **on** | 48 | 40 / 48 | 13 / 16 | 56 | 39 | 6.2 | 0 / 0 / 0 | 0.18 / 0.57 | 39 |
| idle-wan | 0 | – / – | – | 5 | 6 | – | 0 / 0 / 0 | 16.30 / 17.35 | – |
| typing-wan | 46 | **40 / 49** | 31 / 37 | 81 | 46 | 7.5 | 5 / 0 / 5 | 16.24 / 17.33 | 125 |
| scroll-wan | 26 | 54 / 96 | 41 / 87 | 3608 | 56 | 14.0 | 32 / 33 / 30 | 16.24 / 20.56 | **3726** |
| motion-wan | 46 | **52 / 62** | 44 / 50 | 2812 | 77 | 14.2 | 2 / 39 / 2 | 16.24 / 18.00 | 124 |
| scroll-wan, FEC off | 4 | 78 / 165 | 66 / 161 | 4416 | 40 | 16.2 | 122 / 0 / 117 | 16.23 / 18.18 | 3066 |
| motion-wan, FEC off | 38 | 55 / 72 | 45 / 58 | 2295 | 84 | 16.3 | 41 / 0 / 38 | 16.24 / 20.36 | 137 |
| scroll-wan, Cubic | 0 | – | – | 3970 | 12 | 15.8 | 87 / 0 / 87 | 16.24 / 18.13 | – |

The idle rows show only the initial keyframe; with no content change, nothing more is encoded. "–" for input latency means the host was stopped before it printed its summary; the per-second averages are in `*.host.jsonl`.

### Against the report's targets

| Target (report §2) | Measured | Verdict |
|---|---|---|
| LAN glass-to-glass ≤ 30 ms p50 / ≤ 50 ms p95 | 24/35 (small changes), 29/39 (full motion), 38/62 (dense scrolling text); add about 8 ms for scan-out | Met for typing and motion with a **software** encoder; scrolling misses because openh264 takes about 21 ms per frame. HW encode (≤ 6 ms) should close the gap, but that is unvalidated. |
| WAN ≤ 60 / ≤ 100 ms (RTT 30 ms) | 40/49 typing, 52/62 motion, 54/96 scroll | Met at the p50 level. |
| 60 fps | 53 fps at 1080p full motion (software, 2 threads) | Close; limited by CPU. |
| Idle < 100 kbps, ≈ 0 fps | 5 kbps, 0 fps; the cursor moves at 0 video bytes | Met. |
| Office work 1–5 Mbps | 3.6–4.5 Mbps (dense scrolling), 50–80 kbps (typing) | Met. |
| Host CPU ≤ 5 % (HW) / about 1–2 cores (SW 1080p30) | 46–87 % of one core while streaming; **6 % idle** | SW figure matches the report. Idle misses ≈ 0 % because X11 offers no damage-free poll (needs XDamage, or DXGI's own dirty info). HW unvalidated. |
| Input receipt → inject ≤ 1 ms | 0.17 ms p50 (LAN; includes the loopback network) | Met. |
| No freezes > 500 ms at a few % loss | 124–137 ms for typing and motion; **3.7 s for scrolling text** | **Not met** for large-frame content; see below. |

## Findings

**Worked as the report predicted**
- Rust + quinn + openh264 + winit/softbuffer came together quickly, about 2.8k lines of Rust in total. Datagrams for video and a reliable stream for control is a clean split.
- Pinned mutual TLS 1.3 over self-signed Ed25519 certificates works with stock rustls + ring. Unpaired clients fail the TLS handshake before any application parsing.
- Variable frame rate, a separate cursor channel and latest-wins dropping give near-zero idle bandwidth and a cursor that feels instant even at 30 ms RTT.
- Every Windows host backend (DXGI DD capture, SendInput) and the client **compile and link** for `x86_64-pc-windows-gnu` with mingw.

**Failed or surprised**
1. **IDR-on-loss alone collapses under 1 % random loss.** A 1080p text keyframe is about 100 KB, or around 85 datagrams, so P(intact) ≈ 0.99^85 ≈ 43 %, and every retry has the same odds. Scrolling over WAN dropped to **4 fps** with 117 IDR requests in 20 s.
2. **10 % Reed–Solomon FEC fixes random loss** (scroll 4 → 26 fps; motion 38 → 46 fps; 33–39 frames rebuilt per run). It does **not** fix **bottleneck tail-drop of IDR bursts**: 819 queue drops at the 10 Mbit/s link in scroll-wan caused a 3.7 s freeze. A 100 KB IDR is a burst the queue cannot absorb. The fix should come from the encoder side: **intra refresh or long-term-reference/RPI recovery instead of full IDRs**, plus pacing keyframes below the link rate.
3. **QUIC coalesces small datagrams into one UDP packet**, so the parity shard of a one-shard frame usually travels in the same packet as the data and dies with it (typing-wan: 5 losses, 0 rebuilt). Parity needs to go into *separate* packets, for example interleaved across frames or padded.
4. **Cubic is unusable here**: with 1 % random loss its window collapses and no keyframe ever completes (0 fps). Use BBR, keep app-level rate control below its estimate, and never back off on random loss. The first ABR version did back off on loss and drove bitrate to the 500 kbps floor.
5. **The compositor adds latency**: xfwm4 compositing added about 16 ms glass-to-present (40 vs. 24 ms). Expect the same class of cost from DWM on Windows; budget for it.
6. openh264 needs `skip_frames(true)` or it ignores the bitrate target. A skipped frame must be retried on the next tick, or the last screen change is never sent. Its screen-content mode also undershoots the target bitrate on motion (about 1.1–3 Mbps against an 8 Mbps cap), and the result shows visible blocking. That is acceptable for a fallback, not for the main path.
7. **This VM has no `sch_netem` or `tbf`**, so WAN tests use a userspace proxy. It models independent loss, rate and queueing, but not jitter, reordering or burst loss.

## Experiment: send changed tiles instead of H.264?

`tilestudy` captures 15 s of each scenario on `:2` and runs two paths on the same frame pairs. The first is the host's own whole-frame H.264 path (openh264, 8 Mbps cap, frame skipping on). The second splits each frame into 128x128 tiles, keeps only the tiles that differ from the previous frame (an 8-byte header each) and compresses them with zstd-1 (raw pixels, or XOR against the previous frame), with PNG (fast), or with JPEG q80. Frames with no change are excluded from both. Run it with `bench/tilestudy.sh <typing|barcode|scroll|drag|motion>`; the raw output is in `bench/results/tiles/`.

| Scenario | Changed fps | Dirty tiles / frame (of 135) | Dirty area at 128 px / 64 px | H.264 kbps | zstd raw | zstd XOR | PNG | JPEG q80 | H.264 ms/frame | Tile diff + zstd ms/frame |
|---|---|---|---|---|---|---|---|---|---|---|
| typing (xdotool into mousepad) | 16 | 1.3 | 1.0 % / 0.3 % | **16** | 326 | 28 | 786 | 513 | 7.8 | 0.6 |
| barcode strip | 47 | 1.1 | 0.9 % / 0.4 % | **13** | 102 | 96 | 322 | 407 | 6.8 | 0.5 |
| scroll (terminal) | 11 | 67 | 50 % / 37 % | **1425** | 5280 | 11526 | 45017 | 26723 | 21.0 | 2.4 |
| window drag | 46 | 25 | 20 % / 13 % | **932** | 4388 | 6715 | 22785 | 18528 | 6.0 | 0.8 |
| full motion (1280x640) | 22 | 60 | 47 % / 43 % | **705** | 2343 | 5820 | 7581 | 21366 | 12.7 | 1.6 |

**Conclusion:**
- **Bandwidth:** H.264 needs 1.8–30x fewer bits than the best tile codec in every scenario. H.264 already skips unchanged 16x16 macroblocks almost for free, so a coarser 128 px tile map has nothing left to save. Its motion search also handles scrolling and dragging, while tiles resend every pixel that moved. Lossless tiles are only near H.264 for typing (28 vs. 16 kbps), where both are negligible.
- **CPU:** tiles cost 5–15x less per frame, because diff plus zstd stays below about 2.5 ms on one core against 6–21 ms for software H.264.
- **What to build:** keep H.264 as the transport, and use dirty regions to decide *whether* and *where* to encode. That means skipping unchanged frames (done), damage-driven capture, and on hardware encoders the ROI/dirty-rect hints (NVENC and DXGI both expose them). A lossless tile layer is worth considering only as an optional "text sharpening" refinement on top of an idle H.264 frame, not as the main video path.
- **Caveats:** H.264 here is lossy (it shows blocking on motion, see finding 6) and the tile variants are lossless apart from JPEG. Even JPEG q80, the lossy tile option, is 10–30x larger than H.264. In the scroll run, 32 of 165 frames were skipped by openh264's rate control. Those frames count as 0 bytes, which flatters H.264 slightly there.

## Recommended stack changes (feed back into the report)

- Keep Rust, quinn, H.264 and pinned Ed25519 mutual TLS. Nothing here argues against them.
- **Require BBR** in quinn, with an app-level, delay-based ABR. Treat random loss as a FEC problem, not a congestion signal.
- Move **FEC + intra refresh / LTR recovery** from Phase 3 into the Phase 2 walking skeleton. On any WAN, IDR-only recovery is the main source of freezes, not a corner case. Prefer an encoder API that exposes intra refresh and reference invalidation (NVENC SDK directly, or FFmpeg `*_nvenc` with `intra-refresh`), and pace IDRs.
- Send FEC parity in separate packets: interleave it across frames or force it into its own QUIC packet.
- Use damage-driven capture (DXGI dirty rects or move rects; XDamage on X11) to get idle CPU to ≈ 0 %. Polling plus `memcmp` costs about 6 % of a core.
- Client rendering: softbuffer CPU blit was 1 ms at 1080p and is fine for a spike. Move to wgpu with an NV12 shader and hardware decode once hardware decode is in place.

## Not validated here

- **Windows at runtime**: DXGI Desktop Duplication, `SendInput`, and the service + session-agent model. Secure desktop (Winlogon login, Win+L lock screen, UAC) needs a SYSTEM agent and `OpenInputDesktop` switching, plus the 24H2+ restrictions. `DXGI_ERROR_ACCESS_LOST` on mode change, the DXGI pointer shape, Ctrl+Alt+Del via `SendSAS`, UIPI for elevated windows, and Pause/AltGr/IME edge cases. The code compiles; none of it has run.
- **Hardware encode and decode** (NVENC/QSV/AMF, D3D11VA/VideoToolbox), zero-copy GPU colour conversion, and HEVC/AV1/4:4:4. This VM has no GPU.
- **Real networks**: NAT traversal, Tailscale/WireGuard overlay overhead, Wi-Fi jitter, burst loss, reordering, connection migration and reconnect.
- **Real glass-to-glass** with a camera, including display scan-out and the client OS compositor; physical keyboard layouts (EN/RU); multi-monitor; HiDPI; clipboard; audio.
- **Pairing security**: a PIN sent over a TOFU-pinned TLS channel is open to an active man-in-the-middle at first pairing. Production needs a PAKE (SPAKE2) or a SAS comparison, and keys in the OS keystore.
- Long sessions (memory over 24 h), fuzzing of the datagram/message parsers, and macOS / Wayland capture.
