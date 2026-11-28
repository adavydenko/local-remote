#!/usr/bin/env bash
# Text sharpness: static coloured terminal on host (:12), streamed to client (:13).
# Captures the same crop on host and client, PSNR via ImageMagick compare.
# Output: bench/results/text/{host,client,client-vp9}.png, sharpness.txt
#         docs/img/text-sharpness.png
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=bench/results/text
mkdir -p "$OUT" docs/img
LAB=/tmp/rdk-lab
CROP=900x400+210+70

[[ -f $LAB/host.id ]] || lab/up.sh
pkill -f 'xfce4-terminal --disable-server --geometry 120x40' 2>/dev/null || true
lab/connect.sh stop >/dev/null 2>&1 || true

DISPLAY=:12 xfce4-terminal --disable-server --geometry 120x40+200+60 --hide-menubar \
  -x bash -c 'clear; ls --color=always -la /usr/lib/x86_64-linux-gnu | head -18;
              printf "\e[31mred error text\e[0m \e[34mblue keyword\e[0m \e[32mgreen string\e[0m \e[35mmagenta 0x7f3a\e[0m\n";
              python3 -c "print(open(\"/etc/services\").read()[:600])"; sleep 3600' &
TERM_PID=$!
trap 'kill $TERM_PID 2>/dev/null || true; lab/connect.sh stop >/dev/null 2>&1 || true' EXIT
sleep 3
DISPLAY=:12 import -window root -crop "$CROP" +repage "$OUT/host.png"

grab_client() {
  local name=$1
  sleep 10
  DISPLAY=:13 import -window root -crop "$CROP" +repage "$OUT/$name.png"
  local psnr
  psnr=$( (compare -metric PSNR "$OUT/host.png" "$OUT/$name.png" null: 2>&1 || true) | awk '{print $1}')
  echo "$name PSNR vs host: $psnr dB" | tee -a "$OUT/sharpness.txt"
}

: >"$OUT/sharpness.txt"
sudo bench/net.sh lan >/dev/null

# Default codec path
lab/connect.sh start direct >/dev/null
sleep 6
grab_client client
lab/connect.sh stop >/dev/null

# VP9 + i444 (true color) when available
for cfg in "$LAB/cfg-client/RustDesk2.toml" "$LAB/cfg-client/.config/rustdesk/RustDesk2.toml"; do
  [[ -f $cfg ]] || continue
  if grep -q '^codec-preference' "$cfg"; then
    sudo sed -i "s/^codec-preference.*/codec-preference = 'vp9'/" "$cfg"
  else
    sudo sed -i "/^\[options\]/a codec-preference = 'vp9'" "$cfg"
  fi
  if grep -q '^i444' "$cfg"; then
    sudo sed -i "s/^i444.*/i444 = 'Y'/" "$cfg"
  else
    sudo sed -i "/^\[options\]/a i444 = 'Y'" "$cfg"
  fi
done
lab/connect.sh start direct >/dev/null
sleep 6
grab_client client-vp9
lab/connect.sh stop >/dev/null

montage -label '%t' "$OUT/host.png" "$OUT/client.png" "$OUT/client-vp9.png" \
  -tile 1x -geometry +0+6 -pointsize 18 docs/img/text-sharpness.png
cat "$OUT/sharpness.txt"
