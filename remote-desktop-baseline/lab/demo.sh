#!/usr/bin/env bash
# Visual demo used for the recording: host desktop content on :2, and on the visible client
# desktop (:1) a terminal with the tailnet/ACL state followed by a windowed Moonlight session with
# the performance overlay.   lab/demo.sh host|client|stream|stop
set -euo pipefail
LAB=$(cd "$(dirname "$0")" && pwd)
T=$LAB/../tools/target/release
case ${1:-} in
  host)
    DISPLAY=:2 xfce4-terminal --disable-server --geometry 100x30+700+40 --hide-menubar \
      -T "rd-host: top" -x top -d 1 &
    DISPLAY=:2 xfce4-terminal --disable-server --geometry 100x28+700+560 --hide-menubar \
      -T "rd-host: scrolling text" -x bash -c \
      'while :; do ls --color=always -la /usr/lib/x86_64-linux-gnu | head -60; sleep 0.25; done' &
    DISPLAY=:2 "$T/pattern" --motion 640x400 &
    ;;
  client)
    DISPLAY=:1 xfce4-terminal --disable-server --geometry 110x42+40+40 -T "rd-client (100.64.0.2)" -x bash -c "
      cd $LAB/..; set -x
      sudo tailscale --socket=/run/rdb-ts/client.sock status
      sudo tailscale --socket=/run/rdb-ts/client.sock ping -c 2 rd-host
      sudo lab/acl-test.sh | tail -9
      { set +x; } 2>/dev/null; sleep 600" &
    ;;
  stream)
    CLIENT_DISPLAY=:1 ML_DISPLAY_MODE=windowed SDL_AUDIODRIVER=dummy \
      "$LAB/moonlight.sh" stream --bitrate 8000 --performance-overlay > /tmp/rdb-lab/demo-stream.log 2>&1 &
    ;;
  stop)
    pkill -f "moonlight stream 100.64.0.1" || true
    pkill -f "xfce4-terminal --disable-server" || true
    pkill -f "release/pattern" || true
    ;;
esac
