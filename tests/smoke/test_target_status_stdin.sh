#!/usr/bin/env bash
# Smoke test: the `target-status` door's stdin routing at the command
# boundary. A bare non-TTY call (every agent shell) inherits an empty pipe;
# the shipped door parsed those zero bytes and refused every agent's
# `fno do target status` with `bad payload: EOF` at exit 3, while a human
# terminal (argv mode) worked. The empty pipe must render the argv report;
# a payload with bytes keeps the transport contract.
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

# Door probe: the door answers every shape without a manifest, so there is
# no binary vintage to skip on - a pre-fix binary fails the first row and
# that red is the regression test doing its job.

run_status() {
  local payload="$1"
  printf '%s' "$payload" | FNO_REPO_ROOT="$WORLD" HOME="$WORLD/home" \
    "$BIN" target-status 2>"$WORLD/stderr.txt" >"$WORLD/stdout.txt"
  echo $?
}

CODE=$(run_status "")
[[ "$CODE" -eq 0 ]] || fail "empty pipe exited $CODE ($(cat "$WORLD/stderr.txt"))"
grep -q "bad payload" "$WORLD/stderr.txt" && fail "empty pipe read a parse refusal: $(cat "$WORLD/stderr.txt")"
grep -q "node:" "$WORLD/stdout.txt" || fail "empty pipe rendered no report: $(cat "$WORLD/stdout.txt")"
pass "empty pipe renders the argv report"

CODE=$(run_status "  ")
[[ "$CODE" -eq 0 ]] || fail "whitespace pipe exited $CODE"
grep -q "node:" "$WORLD/stdout.txt" || fail "whitespace pipe rendered no report"
pass "whitespace pipe renders the argv report"

CODE=$(run_status '{"root": "/"}')
[[ "$CODE" -eq 0 ]] || fail "transport payload exited $CODE"
grep -q '"lines"' "$WORLD/stdout.txt" || fail "transport payload answered no lines JSON: $(cat "$WORLD/stdout.txt")"
pass "transport payload answers the lines JSON"

CODE=$(run_status "not json")
[[ "$CODE" -eq 3 ]] || fail "non-JSON payload exited $CODE, want 3"
grep -q "bad payload" "$WORLD/stderr.txt" || fail "non-JSON payload named no parse error"
pass "non-JSON payload refuses with the parse error"

echo "[status-stdin] all rows green"
exit 0
