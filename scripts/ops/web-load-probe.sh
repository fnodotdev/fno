#!/usr/bin/env bash
# Time the first read of each loading view against its bound: web HQ,
# HQ decisions, the backlog list, and the mux Messages door. Starts its
# own loopback bridge on a free port and stops only that bridge.
# Prints `view=<v> ms=<n> bytes=<n> rows=<n>` per view; exits 1 past a bound.
#
# Usage: scripts/ops/web-load-probe.sh [--session <name>]
set -u

session=main
while [ $# -gt 0 ]; do
  case "$1" in
    --session) session=$2; shift 2 ;;
    *) echo "usage: $0 [--session <name>]" >&2; exit 2 ;;
  esac
done

port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
work=$(mktemp -d)
fno mux serve --web --session "$session" --bind 127.0.0.1 --port "$port" >"$work/bridge.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; rm -rf "$work"' EXIT

token=""
for _ in $(seq 1 150); do
  token=$(grep -oE 't=[A-Za-z0-9_-]+' "$work/bridge.log" | head -1 | cut -c3-)
  [ -n "$token" ] && break
  kill -0 "$pid" 2>/dev/null || break
  sleep 0.2
done
if [ -z "$token" ]; then
  echo "web-load-probe: the bridge on port $port did not start:" >&2
  cat "$work/bridge.log" >&2
  exit 1
fi

fail=0
base="http://127.0.0.1:$port"

# check <view> <ms> <bytes> <rows> <max ms> <max bytes> <max rows>
check() {
  echo "view=$1 ms=$2 bytes=$3 rows=$4"
  if [ "$2" -gt "$5" ] || [ "$3" -gt "$6" ] || [ "$4" -gt "$7" ]; then
    echo "  over the bound: ms<=$5 bytes<=$6 rows<=$7" >&2
    fail=1
  fi
}

# fetch <path> <rows jq>: prints `<ms> <bytes> <rows>`.
fetch() {
  local timing
  timing=$(curl -s --max-time 60 -o "$work/body" -w '%{time_starttransfer} %{size_download}' "$base$1")
  local rows
  rows=$(jq "$2" "$work/body" 2>/dev/null || echo 999999)
  awk -v t="$timing" -v r="$rows" 'BEGIN { split(t, a, " "); printf "%d %d %d\n", a[1] * 1000, a[2], r }'
}

if curl -s --max-time 10 "$base/hq?t=$token" | grep -q fnoLoading; then
  echo "view=hq_page loader=yes"
else
  echo "view=hq_page loader=no" >&2
  fail=1
fi
# shellcheck disable=SC2046
check hq_model $(fetch "/hq/model.json?t=$token" '0') 6000 999999999 0
# shellcheck disable=SC2046
check hq_decisions $(fetch "/hq/decisions.json?t=$token" '.decisions | length') 6000 999999999 100
# shellcheck disable=SC2046
check backlog_list $(fetch "/backlog/model.json?t=$token&view=list" '[.lanes[].cells[].cards | length] | add // 0') 6000 614400 200

start=$(python3 -c 'import time; print(int(time.time() * 1000))')
fno agent internal mail threads --format json >"$work/mail" 2>/dev/null
end=$(python3 -c 'import time; print(int(time.time() * 1000))')
check messages $((end - start)) "$(wc -c <"$work/mail" | tr -d ' ')" "$(jq '.threads | length' "$work/mail" 2>/dev/null || echo 0)" 5000 999999999 999999

exit "$fail"
