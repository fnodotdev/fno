#!/bin/bash
# Load sampler and drain switch for one Run 0 job (Amendment 19).
#   bash loadguard.sh <job name> [ceiling USD]
# While $WS/logs/drain exists, the footnote adapter holds new trials. Stop with `touch $WS/logs/stop`.
WS="${HARNESS_FIT_WS:-$HOME/evals-workspace/harness-fit}"
JOB="${1:?job name}"
LIMIT="${2:-10}"
DRAIN="$WS/logs/drain"
high=0
calm=0
event() {
  printf '{"at": "%s", "event": "%s", "load5": %s, "usd": %s}\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" "$load5" "$usd" >> "$WS/logs/guard.jsonl"
}
while [ ! -f "$WS/logs/stop" ]; do
  read -r _ load1 load5 load15 _ <<< "$(sysctl -n vm.loadavg)"
  printf '{"at": "%s", "load1": %s, "load5": %s, "load15": %s}\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$load1" "$load5" "$load15" >> "$WS/logs/load.jsonl"
  usd="$(python3 -I - "$WS/runs/$JOB" <<'PY'
import json, pathlib, sys
total = 0.0
for f in pathlib.Path(sys.argv[1]).glob("*/result.json"):
    a = json.loads(f.read_text() or "{}").get("agent_result") or {}
    tin, cache, out = (a.get(k) or 0 for k in ("n_input_tokens", "n_cache_tokens", "n_output_tokens"))
    total += (max(tin - cache, 0) * 0.15 + cache * 0.03 + out * 0.5) / 1e6
print(round(total, 4))
PY
)"
  if awk "BEGIN{exit !($load5 > 40)}"; then high=$((high + 1)); calm=0; else calm=$((calm + 1)); high=0; fi
  if awk "BEGIN{exit !($usd >= $LIMIT - 0.5)}"; then
    [ -f "$WS/logs/drain-ceiling" ] || { touch "$DRAIN" "$WS/logs/drain-ceiling"; event ceiling; }
  elif [ "$high" -ge 10 ] && [ ! -f "$DRAIN" ]; then
    touch "$DRAIN"; event drain
  elif [ "$calm" -ge 5 ] && [ -f "$DRAIN" ] && [ ! -f "$WS/logs/drain-ceiling" ]; then
    rm -f "$DRAIN"; event lift
  fi
  sleep 60
done
