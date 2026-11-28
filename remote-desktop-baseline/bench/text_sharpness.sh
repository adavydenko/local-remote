#!/usr/bin/env bash
# Text sharpness: static coloured terminal text on the host (:2), streamed to the client (:3).
# Compares the same 900x400 crop on host and client (PSNR, ImageMagick) for
# Moonlight 4:2:0, Moonlight 4:4:4 and (if POC_DIR is set) the remote-desktop-poc client.
# Output: bench/results/text/{host,ml420,ml444,poc}.png, sharpness.txt, docs/img/text-sharpness.png
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=bench/results/text; mkdir -p "$OUT" docs/img
CROP=900x400+210+70
pkill -f "xfce4-terminal --disable-server --geometry 120x40" 2>/dev/null || true
DISPLAY=:2 xfce4-terminal --disable-server --geometry 120x40+200+60 --hide-menubar \
  -x bash -c 'clear; ls --color=always -la /usr/lib/x86_64-linux-gnu | head -18;
              printf "\e[31mred error text\e[0m \e[34mblue keyword\e[0m \e[32mgreen string\e[0m \e[35mmagenta 0x7f3a\e[0m\n";
              python3 -c "print(open(\"/etc/services\").read()[:600])"; sleep 3600' &
TERM_PID=$!
trap 'kill $TERM_PID 2>/dev/null; pkill -f "moonlight stream 100.64.0.1" 2>/dev/null; pkill -f "release/client --connect" 2>/dev/null' EXIT
sleep 3
DISPLAY=:2 import -window root -crop $CROP +repage "$OUT/host.png"

grab_client() { # name
  sleep 10   # static screen: let the encoder converge
  DISPLAY=:3 import -window root -crop $CROP +repage "$OUT/$1.png"
  # compare exits 1 when the images differ, which is the point here
  psnr=$( (compare -metric PSNR "$OUT/host.png" "$OUT/$1.png" null: 2>&1 || true) | awk '{print $1}')
  echo "$1 PSNR vs host: $psnr dB" | tee -a "$OUT/sharpness.txt"
}
: > "$OUT/sharpness.txt"
sudo bench/net.sh lan > /dev/null
for mode in 420 444; do
  extra=""; [ $mode = 444 ] && extra="--yuv444"
  SDL_AUDIODRIVER=dummy timeout 40 lab/moonlight.sh stream --bitrate 8000 $extra > "$OUT/ml$mode.client.log" 2>&1 &
  sleep 6
  grab_client ml$mode
  pkill -f "moonlight stream 100.64.0.1" || true
  sleep 3
done
grep -h -m2 -E "Reinit context to 1920" "$OUT"/ml4*.client.log | sed 's/^.*Reinit/Reinit/' | tee -a "$OUT/sharpness.txt"
if [ -n "${POC_DIR:-}" ]; then
  (cd "$POC_DIR" && DISPLAY=:2 target/release/host --once > /dev/null 2>&1 &)
  sleep 1
  (cd "$POC_DIR" && DISPLAY=:3 target/release/client --connect 127.0.0.1:4433 --duration-s 20 > /dev/null 2>&1 &)
  grab_client poc
  pkill -f "release/client --connect" || true
fi
montage -label '%t' "$OUT/host.png" "$OUT/ml420.png" "$OUT/ml444.png" ${POC_DIR:+"$OUT/poc.png"} \
  -tile 1x -geometry +0+6 -pointsize 18 docs/img/text-sharpness.png
cat "$OUT/sharpness.txt"
