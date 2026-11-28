# Wolf (games-on-whales) feasibility in the GPU-less sandbox VM

**Result: Wolf ran, paired with Moonlight 6.2.0, and streamed a Sway + Firefox desktop with working keyboard/mouse. It needed no GPU and no uinput.** The documented quickstart fails outright here. Getting it to run took three off-doc changes, listed under "What made it work". Tested 2026-11-25 with `ghcr.io/games-on-whales/wolf:stable` (built 2026-11-01, rev `db709cf`, the v2026.11 release).

## What Wolf is, compared with Sunshine
- Sunshine captures the **existing** desktop (Windows DXGI, Linux KMS/X11/Wayland/NvFBC): one host screen, one session.
- Wolf creates a **headless virtual Wayland compositor per Moonlight client** (`gst-wayland-display`, built on smithay). Each app runs in its **own Docker container** (Sway or Gamescope nested inside that compositor). Several users can stream different apps at once, at any resolution or FPS, with no dummy plug.
- Wolf does **not** mirror your physical desktop. The docs say: "general purpose streaming solution? Try out Sunshine!" Wolf is Linux plus Docker/Podman only.
- Config lives in `/etc/wolf/cfg/config.toml`: profiles, apps (`docker` or `process` runners) and GStreamer pipelines. At startup Wolf picks the first encoder that works: nvcodec, then VA-API, then QSV, then **x264/x265/aom**.
- Wolf UI is the in-stream launcher app. [Wolf Den](https://github.com/games-on-whales/wolf-den) is a separate web UI that manages Wolf over its UNIX socket.

## Environment notes
- No systemd, so there is no local dockerd. A Docker 29.1.4 **sidecar daemon** (Debian 12) is reachable at `tcp://127.0.0.1:2375`. It shares the VM network namespace but has its own filesystem, so bind paths resolve there and the socket is `/run/docker.sock`. I used it with a static docker CLI (`/usr/local/bin/docker`) and did not start a second dockerd.
- Neither the VM nor the sidecar has `/dev/dri`, `/dev/uinput` or `/dev/uhid`.

## What I tried, with the exact errors
1. **Quickstart, Intel/AMD variant** (`--device /dev/dri/ --device /dev/uinput --device /dev/uhid -v /dev:/dev ...`), then the documented "unprivileged" variant (`--device /dev/dri/` only). Both fail at `docker run`:
   `docker: Error response from daemon: error gathering device information while adding custom device "/dev/dri": no such file or directory`
2. **No `--device` flags.** Wolf starts and falls back to software encoding:
   `WARN | /dev/dri/renderD128 doesn't exists, automatic vendor recognition failed` → `INFO | Using h264 encoder: x264` / `x265` / `av1 encoder: aom` (AV1 is not advertised, because it is a software encoder).
   I moved the ports off 47984–48010 to avoid clashing with Sunshine: `WOLF_HTTP_PORT=57989 WOLF_HTTPS_PORT=57984 WOLF_CONTROL_PORT=57999 WOLF_RTSP_SETUP_PORT=58010 WOLF_VIDEO_PING_PORT=58100 WOLF_AUDIO_PING_PORT=58200`.
   Pairing worked with `HOME=/tmp/wolf-moonlight-home moonlight pair 127.0.0.1:57989 --pin 1234`. Wolf logged `Insert pin at http://127.0.0.1:57989/pin/#<secret>`. I then ran `curl -X POST .../pin/ -d '{"pin":"1234","secret":"<secret>"}'` and got `Succesfully paired`. `moonlight list` showed `Wolf UI` and `Test ball`.
3. **Streaming the stock `Test ball` app failed after 5 s.** The cause is a v2026.11 bug for apps with `start_virtual_compositor=false`, independent of the GPU:
   `ERROR | Wayland endpoint /run/user/wolf/ exists but is not a socket (mode=40755)` / `[STREAM_SESSION] Wayland socket  was not ready, aborting runner startup`
   The default config also lacks a `[gstreamer.video.defaults.x264]` section, so the pipeline contains `! !` and logs `Pipeline parse error (recovered): syntax error`. Without uinput, the process runner also logs `Failed to create mouse/keyboard: No such file or directory`.

## What made it work
- `-e WOLF_SKIP_WAYLAND_SOCKET_WAIT=TRUE` (undocumented; see `sessions/common.hpp`). This fixed `Test ball`, which then streamed 1280x720@60 H.264 to Moonlight.
- Added a `video_params` section for x264 to `config.toml`:
  `[gstreamer.video.defaults.x264] video_params = 'videoconvertscale ! video/x-raw, width={width}, height={height}, chroma-site={color_range}, format=I420, colorimetry={color_space}, pixel-aspect-ratio=1/1'`
- `-e WOLF_RENDER_NODE=software`. The compositor then runs on Mesa llvmpipe (`waylanddisplaysrc render_node=software`, documented in the gst-wayland-display README) and logs `Wayland display ready, listening on: wayland-1`.
- Used a copy of the stock Firefox app (`ghcr.io/games-on-whales/firefox:fedora`, `RUN_SWAY=1`), plus `WLR_RENDERER=pixman LIBGL_ALWAYS_SOFTWARE=1 WLR_NO_HARDWARE_CURSORS=1`. It showed the Sway desktop with Firefox. Typing and clicking with `xdotool` through Moonlight reached Firefox (see the screenshot). In compositor apps, Wolf injects keyboard/mouse through the Wayland compositor, not uinput. **Gamepads still need `/dev/uinput` and `/dev/uhid`.**
- I did not determine whether the first two fixes are needed for compositor apps; they were set for all runs.

The final command (run on the sidecar; the patched config was copied into `/etc/wolf/cfg/` before start):
```
docker run -d --name wolf-feas --network=host -v /etc/wolf:/etc/wolf:rw -v /run/docker.sock:/var/run/docker.sock:rw \
  -e WOLF_RENDER_NODE=software -e WOLF_SKIP_WAYLAND_SOCKET_WAIT=TRUE -e WOLF_HTTP_PORT=57989 ... ghcr.io/games-on-whales/wolf:stable
```

![Wolf streaming Sway+Firefox to Moonlight, text typed via Moonlight input](img/wolf-screenshot.png)

**CPU** (% of one core on the 4 vCPU VM, 1280x720@60, `docker stats`/`top`; noisy because the main benchmark was running at the same time):

| App | Wolf container | Other |
| --- | --- | --- |
| Test ball | 32–36% | Moonlight client 40–50% |
| Empty compositor | ~43% | |
| Sway + Firefox | 73–81% | Firefox container 1–17%, Moonlight client 50–60% |

After the client disconnects, Wolf keeps the session and idles at about 42% until the session is stopped. Each stream lasted 16–30 s.

## What a real GPU Linux box needs
- **Intel/AMD:** `--device /dev/dri/ --device /dev/uinput --device /dev/uhid -v /dev:/dev:rw -v /run/udev:/run/udev:rw --device-cgroup-rule "c 13:* rmw" --network=host -v /etc/wolf:/etc/wolf -v /var/run/docker.sock:/var/run/docker.sock`, plus the host udev rules (`85-wolf.rules`). The encoder is VA-API or QSV with a zero-copy pipeline.
- **NVIDIA:** the same flags plus Container Toolkit ≥1.16 (`--gpus=all -e NVIDIA_DRIVER_CAPABILITIES=all`) or the manual `nvidia-driver-vol` with `/dev/nvidia*` devices. It also needs driver ≥530.30.02 and `nvidia-drm.modeset=1`. The encoder is NVENC. Use `WOLF_RENDER_NODE` on multi-GPU hosts.
- **Ports:** TCP 47984, 47989, 48010 and UDP 47999, 48100, 48200.

## Recommendation for this project
- Use **Sunshine (or a fork like Apollo) on the Windows primary host.** Wolf is Linux-only and streams new virtual sessions, not the existing Windows desktop.
- Wolf is worth it only for a second, headless **Linux** box: per-user containerised desktops or games, or several people sharing one GPU. Give that box a real GPU. The software path proven here is a demo, not a daily driver: x264 plus llvmpipe at 720p60 already takes about 0.75 core, and the quickstart doesn't cover it.
- As a Phase 0 alternative host in this VM, Wolf is usable for protocol and latency comparisons only with the three fixes above.

Docs used: [quickstart](https://games-on-whales.github.io/wolf/stable/user/quickstart.html), [configuration](https://games-on-whales.github.io/wolf/stable/user/configuration.html), [gstreamer](https://games-on-whales.github.io/wolf/stable/user/gstreamer.html), [gst-wayland-display README (software render node)](https://github.com/games-on-whales/gst-wayland-display), [wolf-den](https://github.com/games-on-whales/wolf-den), and source [`sessions/moonlight.cpp`](https://github.com/games-on-whales/wolf/blob/db709cfd3f0f49dfd7d00495940119309692b535/src/moonlight-server/sessions/moonlight.cpp) / [`sessions/common.hpp`](https://github.com/games-on-whales/wolf/blob/db709cfd3f0f49dfd7d00495940119309692b535/src/moonlight-server/sessions/common.hpp).

Cleanup: the containers, their anonymous volumes and the sidecar's `/etc/wolf` were removed, and Xvfb `:7` was stopped. The pulled images `wolf:stable` (3.2 GB) and `firefox:fedora` (1.9 GB) remain on the sidecar; remove them with `docker rmi`.
