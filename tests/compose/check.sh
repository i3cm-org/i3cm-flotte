#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The compose check of the CI: starts deploy/compose.example.yaml with a kernel stand-in and
# shows that the pane host reaches the kernel through the relay, enrols an agent and registers its
# pane that way, and reaches nothing else; then that the drone starts as the example runs it. Needs
# Docker with Compose, sudo, and both images built under the names the example gives them for the
# version of this tree. Run from the repository root.
set -eu

ROOT=$(pwd)
export CI_DIR="$ROOT/tests/compose"
export KERNEL_HOST=kernel.flotte.test KERNEL_PORT=8080
export KERNEL_URL="http://$KERNEL_HOST:$KERNEL_PORT"
export KERNEL_UPSTREAM=kernel-mock:8080
export ACCOUNT_ID=0000000a-0000-4000-8000-00000000000a
export SESSION_ID=0000000b-0000-4000-8000-00000000000b
export PANEHOST_MAX_AGENTS=2
# the example's own names, so that a wrong one there fails
unset PANEHOST_IMAGE DRONE_IMAGE
VERSION=$(sed -n 's/^__version__ = "\(.*\)"$/\1/p' panehost/__init__.py)
export MOCK_IMAGE="localhost/i3cm-flotte-panehost:$VERSION"
if [ ! -e deploy/secrets/drone-token ]; then
  echo "ci-drone-token-not-secret" > /tmp/drone-token
  sudo install -D -o 10001 -m 600 /tmp/drone-token deploy/secrets/drone-token
fi

dc() { docker compose -f deploy/compose.example.yaml -f tests/compose/compose.ci.yaml "$@"; }
inph() { dc exec -T panehost /usr/bin/python3 -I - "$@" < tests/compose/in_panehost.py; }
cleanup() {
  status=$?
  if [ "$status" -ne 0 ]; then dc logs --no-color || true; fi
  dc down -v --remove-orphans || true
  exit "$status"
}
trap cleanup EXIT

echo "== the resolved configuration"
docker compose -f deploy/compose.example.yaml config --format json | python3 -I tests/compose/check_config.py

echo "== start the pane host, the relay and the kernel stand-in"
dc up -d --wait --wait-timeout 120 panehost relay kernel-mock
for i in $(seq 1 30); do
  inph call GET /v1/health >/dev/null 2>&1 && break
  sleep 1
done

echo "== the kernel through the relay"
inph reach "$KERNEL_URL/health"

echo "== nothing else"
mock_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$(dc ps -q kernel-mock)" | awk '{print $1}')
relay_ip_out=$(docker inspect -f '{{range $k, $v := .NetworkSettings.Networks}}{{if eq $k "flotte_default"}}{{$v.IPAddress}}{{end}}{{end}}' "$(dc ps -q relay)")
gateway=$(docker network inspect -f '{{range .IPAM.Config}}{{.Gateway}} {{end}}' flotte_panehost | awk '{print $1}')
subnet=$(docker network inspect -f '{{range .IPAM.Config}}{{.Subnet}} {{end}}' flotte_panehost | awk '{print $1}')
# the address a gateway of the pane host's network would have, whether or not one is listed
first=$(python3 -I -c 'import ipaddress, sys; print(next(ipaddress.ip_network(sys.argv[1]).hosts()))' "$subnet")
outer_gateway=$(docker network inspect -f '{{range .IPAM.Config}}{{.Gateway}} {{end}}' flotte_default | awk '{print $1}')
host_ip=$(hostname -I | awk '{print $1}')
# a listener on the runner itself, on every address
python3 -I -m http.server 18081 --bind 0.0.0.0 >/dev/null 2>&1 &
listener=$!
sleep 1
echo "kernel stand-in $mock_ip, relay outside $relay_ip_out, network $subnet, gateway ${gateway:-none}, first address $first, outer gateway $outer_gateway, runner $host_ip"
targets="kernel-mock:8080 $mock_ip:8080 $relay_ip_out:8080 $KERNEL_HOST:22 $KERNEL_HOST:18081 1.1.1.1:443 8.8.8.8:53 140.82.112.3:443 $host_ip:18081 $host_ip:22 $first:18081 $first:22 $outer_gateway:18081 $outer_gateway:22 172.17.0.1:18081"
[ -n "$gateway" ] && targets="$targets $gateway:18081 $gateway:22"
rc=0
inph blocked $targets || rc=1
inph noresolve github.com example.com kernel-mock drone || rc=1
kill "$listener" 2>/dev/null || true
[ "$rc" -eq 0 ] || { echo "the pane host reaches more than the kernel"; exit 1; }

echo "== enrol an agent and register its pane through the relay"
start='{"agent": "alpha", "slot": 0, "profile": "shell", "session": "'"$SESSION_ID"'", "account": "'"$ACCOUNT_ID"'"}'
inph call POST /v1/sessions "$start" | tee /tmp/start1.json
grep -q '"no_token"' /tmp/start1.json
inph call DELETE /v1/sessions/alpha
echo "inv-ci-code" | dc exec -T panehost i3cm-flotte-enroll --agent alpha --account "$ACCOUNT_ID"
dc exec -T panehost test -s /home/agents/alpha/.config/i3cm/token
inph call POST /v1/sessions "$start" | tee /tmp/start2.json
grep -q '"registered": true' /tmp/start2.json
seen=$(dc exec -T kernel-mock /usr/bin/python3 -I -c 'import urllib.request; print(urllib.request.urlopen("http://127.0.0.1:8080/seen").read().decode())')
echo "the kernel stand-in saw: $seen"
echo "$seen" | grep -q '"/v1/invitations/redeem": 1'
echo "$seen" | grep -q '"/v1/orders": 1'

echo "== the drone, as the example runs it"
dc run --rm --no-deps -T drone --version | tee /tmp/drone-version
grep -qx "i3cm-flotte-drone $VERSION" /tmp/drone-version
dc run --rm --no-deps -T --entrypoint /usr/bin/test drone -w /run/i3cm-flotte/panehost.sock
dc up -d --no-deps drone
# it reads its token file and asks the kernel who it is; the stand-in knows no fleet
asked=""
for i in $(seq 1 30); do
  seen=$(dc exec -T kernel-mock /usr/bin/python3 -I -c 'import urllib.request; print(urllib.request.urlopen("http://127.0.0.1:8080/seen").read().decode())')
  if echo "$seen" | grep -q '"/v1/drones/me"'; then asked=yes; break; fi
  sleep 1
done
dc logs --no-color drone
[ -n "$asked" ] || { echo "the drone did not reach the kernel stand-in"; exit 1; }
echo "== passed"
