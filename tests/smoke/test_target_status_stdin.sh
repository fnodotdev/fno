#!/usr/bin/env bash
# Smoke test: `target-status` renders the report whatever stdin holds. An
# agent's shell keeps stdin open and silent, so a door that reads it waits
# forever; an empty pipe must not read as a bad request either.
# Exit: 0 pass, 1 fail, 77 skip (no fno-agent binary resolvable).

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

fail() { printf '[status-stdin] FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf '[status-stdin] PASS: %s\n' "$*"; }
skip() { printf '[status-stdin] SKIP: %s\n' "$*" >&2; exit 77; }

# Resolve the binary most-local first, same as the hooks do.
source "$REPO_ROOT/hooks/lib/agents-bin.sh" 2>/dev/null || true
BIN="$(fno_agent_bin "$REPO_ROOT")"
[[ -n "$BIN" ]] || skip "no fno-agent binary resolvable"

# Stage an isolated world: FNO_REPO_ROOT at an empty temp dir keeps the
# manifest read at none, so the report renders its degraded lines.
WORLD=$(mktemp -d)
trap 'rm -rf "$WORLD"' EXIT

mkfifo "$WORLD/open"
exec 9<>"$WORLD/open"

FNO_REPO_ROOT="$WORLD" HOME="$WORLD/home" "$BIN" target-status \
  <&9 >"$WORLD/stdout.txt" 2>"$WORLD/stderr.txt" &
PID=$!
for _ in $(seq 1 100); do
  kill -0 "$PID" 2>/dev/null || break
  sleep 0.1
done
if kill -0 "$PID" 2>/dev/null; then
  kill "$PID"
  fail "an open, silent stdin held the report for 10s"
fi
wait "$PID" || fail "an open stdin exited $? ($(cat "$WORLD/stderr.txt"))"
grep -q "next:" "$WORLD/stdout.txt" || fail "an open stdin rendered no report"
pass "an open, silent stdin renders the report"

FNO_REPO_ROOT="$WORLD" HOME="$WORLD/home" "$BIN" target-status \
  </dev/null >"$WORLD/stdout.txt" 2>"$WORLD/stderr.txt" \
  || fail "an empty stdin exited $? ($(cat "$WORLD/stderr.txt"))"
grep -q "next:" "$WORLD/stdout.txt" || fail "an empty stdin rendered no report"
pass "an empty stdin renders the report"

echo "[status-stdin] all rows green"
exit 0
