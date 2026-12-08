#!/bin/bash
# One interop run, inside `unshare -rn` (a user and network namespace of its own: no host
# port, address or route is touched, and nothing here needs root on the host).
#
# This namespace is the "PC": the throwaway desk, the `tailscale serve` stand-in and the
# test agent. A second network namespace is the "iPad": Chrome. A veth pair joins them with
# tailnet-range addresses, so the page's tailnet check, the agent's allowlist and real ICE
# (an ICE-lite agent, a peer-reflexive browser address) run as they do on the tailnet.
#
#   iPad ns  Chrome -> https://localhost:18481 -> forward.py ---veth---+
#   PC ns    serve.py on 100.64.0.1:18481 (TLS, owner header) <--------+
#              -> desk on 127.0.0.1:18480 <- desk link <- test agent on 100.64.0.1:48446
#   Chrome 100.64.0.2 <================ WebRTC over the veth ================> agent
#
# usage: inside.sh <python> <run-dir> <agent-bin> <chrome> [dev-none]
set -u
PY=$1 RUN=$2 AGENT=$3 CHROME=$4 AUTH=${5-}
H=$(cd "$(dirname "$0")" && pwd)
export INTEROP_RUN=$RUN

pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done; wait 2>/dev/null; }
trap cleanup EXIT

ip link set lo up
unshare -n sleep 100000 & # holds the iPad's namespace
IPAD=$!
pids+=("$IPAD")
for _ in $(seq 50); do [ "$(readlink /proc/$IPAD/ns/net)" != "$(readlink /proc/$$/ns/net)" ] && break; sleep 0.05; done
IN_IPAD=(nsenter "--net=/proc/$IPAD/ns/net")
ip link add pc0 type veth peer name ipad0
ip link set ipad0 netns "/proc/$IPAD/ns/net"
ip addr add 100.64.0.1/32 dev pc0
ip link set pc0 up
ip route add 100.64.0.2/32 dev pc0
# Chrome gathers a host candidate only from a network with a route out.
"${IN_IPAD[@]}" sh -c 'ip link set lo up && ip addr add 100.64.0.2/32 dev ipad0 &&
  ip link set ipad0 up && ip route add 100.64.0.1/32 dev ipad0 &&
  ip route add default dev ipad0 src 100.64.0.2' || exit 1

env HIVE_GATEWAY_PORT=18480 HIVE_GATEWAY_ORIGIN=https://localhost:18481 \
  HIVE_GATEWAY_OWNER=owner@example.test HIVE_GATEWAY_DATA_DIR="$RUN/data" \
  HIVE_GATEWAY_FM_HOME="$RUN/fmhome" HIVE_GATEWAY_DESKTOP=on \
  HIVE_GATEWAY_DESKTOP_ROOT="$RUN/root" HIVE_GATEWAY_DESKTOP_SC="$H/fake_sc" \
  HIVE_GATEWAY_DESKTOP_AUTH="$AUTH" HIVE_GATEWAY_POWERSHELL=off HIVE_GATEWAY_SYSTEMCTL=off \
  HIVE_GATEWAY_FLEET_UP=off HIVE_GATEWAY_HERDR=off HIVE_GATEWAY_LAVISH_STATE=off \
  HIVE_GATEWAY_LAVISH_AXI=off HIVE_GATEWAY_QUOTA_AXI=off HIVE_GATEWAY_ADMIN_HELPER=off \
  HIVE_GATEWAY_SCHTASKS=off HIVE_GATEWAY_CLAUDE_REACH=off HIVE_GATEWAY_TAILSCALE=off \
  "$PY" "$H/desk.py" >"$RUN/desk.log" 2>&1 &
pids+=($!)
"$PY" "$H/serve.py" 100.64.0.1 18481 127.0.0.1:18480 owner@example.test \
  "$RUN/tls.pem" "$RUN/tls.key" >"$RUN/serve.log" 2>&1 &
pids+=($!)
"${IN_IPAD[@]}" "$PY" "$H/forward.py" 127.0.0.1:18481 100.64.0.1:18481 >"$RUN/forward.log" 2>&1 &
pids+=($!)
for _ in $(seq 100); do curl -s -o /dev/null http://127.0.0.1:18480/ && break; sleep 0.2; done
"$AGENT" "$RUN/config.json" >"$RUN/agent.log" 2>&1 &
pids+=($!)
"${IN_IPAD[@]}" "$CHROME" --headless=new --no-sandbox --no-first-run \
  --no-default-browser-check --user-data-dir="$RUN/chrome" --remote-debugging-port=9333 \
  --window-size=1440,900 --ignore-certificate-errors-spki-list="$(cat "$RUN/tls.spki")" \
  --disable-features=WebRtcHideLocalIpsWithMdns --autoplay-policy=no-user-gesture-required \
  about:blank >"$RUN/chrome.log" 2>&1 &
pids+=($!)
for _ in $(seq 100); do
  "${IN_IPAD[@]}" curl -s -o /dev/null http://127.0.0.1:9333/json/version && break
  sleep 0.2
done
"${IN_IPAD[@]}" "$PY" "$H/drive.py" "$RUN" "$AUTH"
