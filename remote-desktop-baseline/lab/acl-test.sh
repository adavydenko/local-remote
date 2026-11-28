#!/usr/bin/env bash
# Verify the tailnet policy end to end (run after lab/up.sh and lab/sunshine.sh).
# Expected: rd-client reaches only the Moonlight ports; rd-other (untrusted tailnet node) reaches
# nothing; nothing outside the tailnet reaches Sunshine (it only binds 100.64.0.1).
set -uo pipefail
HOST=100.64.0.1
pass=0; fail=0
check() { # name expect(open|closed) ns proto port [addr]
  local name=$1 expect=$2 ns=$3 proto=$4 port=$5 addr=${6:-$HOST} got
  if [ "$proto" = tcp ]; then
    ip netns exec "$ns" nc -z -w 2 "$addr" "$port" 2>/dev/null && got=open || got=closed
  else
    # UDP: Sunshine answers nothing until RTSP setup, so check the host-side packet counter.
    local before after
    before=$(ip netns exec rdb-host iptables -L INPUT -v -x -n 2>/dev/null | awk -v p="dpt:$port" '$0 ~ p {print $1}' | head -1)
    ip netns exec "$ns" bash -c "echo probe > /dev/udp/$addr/$port" 2>/dev/null
    sleep 0.5
    after=$(ip netns exec rdb-host iptables -L INPUT -v -x -n 2>/dev/null | awk -v p="dpt:$port" '$0 ~ p {print $1}' | head -1)
    [ "${after:-0}" -gt "${before:-0}" ] && got=open || got=closed
  fi
  if [ "$got" = "$expect" ]; then pass=$((pass + 1)); r=PASS; else fail=$((fail + 1)); r=FAIL; fi
  printf "%-4s %-44s expect %-6s got %s\n" "$r" "$name" "$expect" "$got"
}

# Host-side counters for UDP checks, and a non-Moonlight service on the host to prove it is filtered.
for p in 47998 47999 48000 5353; do
  ip netns exec rdb-host iptables -C INPUT -i ts-host -p udp --dport $p 2>/dev/null ||
    ip netns exec rdb-host iptables -I INPUT -i ts-host -p udp --dport $p
done
ip netns exec rdb-host python3 -m http.server 8000 --bind $HOST >/dev/null 2>&1 &
web=$!
sleep 1

check "client -> host tcp/47984 (pairing HTTPS)"  open   rdb-client tcp 47984
check "client -> host tcp/47989 (serverinfo)"     open   rdb-client tcp 47989
check "client -> host tcp/48010 (RTSP)"           open   rdb-client tcp 48010
check "client -> host udp/47998 (video)"          open   rdb-client udp 47998
check "client -> host udp/48000 (audio)"          open   rdb-client udp 48000
check "client -> host tcp/47990 (web UI)"         closed rdb-client tcp 47990
check "client -> host tcp/8000 (other service)"   closed rdb-client tcp 8000
check "client -> host udp/5353 (other service)"   closed rdb-client udp 5353
check "other  -> host tcp/47984"                  closed rdb-other  tcp 47984
check "other  -> host tcp/47989"                  closed rdb-other  tcp 47989
check "other  -> host tcp/48010"                  closed rdb-other  tcp 48010
check "other  -> host udp/47998"                  closed rdb-other  udp 47998
check "other  -> host tcp/47990 (web UI)"         closed rdb-other  tcp 47990
check "LAN 10.99.0.3 -> host 10.99.0.2 tcp/47989" closed rdb-client tcp 47989 10.99.0.2
check "LAN 10.99.0.3 -> host 10.99.0.2 tcp/47990" closed rdb-client tcp 47990 10.99.0.2

kill $web 2>/dev/null
echo "acl-test: $pass passed, $fail failed"
[ $fail -eq 0 ]
