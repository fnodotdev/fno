#!/usr/bin/env bash
# test_pretool_gate_no_binary_fallback.sh - when no fno-agent binary can
# answer, pretool-gate.sh must still run worktree-write-protect.sh and
# plan-location-guard.sh directly (lead finding, x-7d0d review point 3):
# hooks.json no longer registers either guard on its own for Claude, so with
# no binary at all `fno-agent hook gate` never runs and neither would the
# guards it folds in, without this fallback.
#
# Hermetic: a fake `fno` stands in for the real CLI (same device
# test_plan_location_guard.sh uses) so the plan guard's plans-dir probe
# never touches this machine's real config. `fno-agent` itself stays off
# PATH throughout - that absence is the scenario under test.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
GATE="${REPO_ROOT}/hooks/pretool-gate.sh"

PASS=0; FAIL=0
pass() { PASS=$((PASS+1)); printf '[pgnb] PASS: %s\n' "$*"; }
fail() { FAIL=$((FAIL+1)); printf '[pgnb] FAIL: %s\n' "$*" >&2; }

[[ -f "$GATE" ]] || { fail "gate not found at $GATE"; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

CANON="$TMP/canon"
PLANS="$TMP/plans"
mkdir -p "$CANON/src" "$PLANS"
git init -q -b main "$CANON"
git -C "$CANON" config user.email t@t
git -C "$CANON" config user.name t
printf 'x = 1\n' > "$CANON/src/app.py"
git -C "$CANON" add src/app.py
git -C "$CANON" commit -q -m init

# A fake `fno`: only `do plan path --slug X` is used, by the plan guard's
# plans-dir resolver (same contract test_plan_location_guard.sh's stub
# pins). `fno-agent` is deliberately absent from this PATH entirely.
FAKEBIN="$TMP/bin"
mkdir -p "$FAKEBIN"
cat > "$FAKEBIN/fno" <<EOF
#!/usr/bin/env bash
[[ "\$1" == "do" ]] || exit 1
shift
if [[ "\$1" == "plan" && "\$2" == "path" ]]; then
  echo "$PLANS/20260730-x.md"
  exit 0
fi
exit 1
EOF
chmod +x "$FAKEBIN/fno"

# A PATH with no fno-agent anywhere, no FNO_AGENT_BIN/FRONT, and a cwd with
# no target/release or target/debug binary either: pretool-gate.sh's own
# resolver must exhaust every candidate and fall to the bash guards. jq is
# load-bearing: both bash guards read their payload with it and fail OPEN
# (approve) without one, which would read as a pass for the wrong reason -
# block-cases would go green with the fallback never truly firing.
NO_AGENT_PATH="$FAKEBIN:$(dirname "$(command -v bash)"):$(dirname "$(command -v git)"):$(dirname "$(command -v jq)"):/usr/bin:/bin"

# cwd is $TMP itself (no crates/fno-agent/target/* under it), so the
# gate's own last-resort PWD-relative candidates cannot accidentally find a
# real build sitting in the developer's checkout.
run_no_binary() {
    (cd "$TMP" && printf '%s' "$1" \
        | env -u FNO_AGENT_BIN -u FNO_AGENT_FRONT PATH="$NO_AGENT_PATH" bash "$GATE")
}

TRACKED_WRITE="$(jq -nc --arg p "$CANON/src/app.py" --arg cwd "$CANON" '{
    cwd: $cwd, tool_name: "Write",
    tool_input: {file_path: $p, content: "y = 2\n"}
}')"
OUT="$(run_no_binary "$TRACKED_WRITE")"
if printf '%s' "$OUT" | jq -e '.decision == "block"' >/dev/null 2>&1; then
    pass "no-binary fallback blocks a tracked write on canonical main"
else
    fail "no-binary fallback did not block: $OUT"
fi

# Lead finding: with no fno-agent, the fallback must stay out of the way of
# a tool that carries no write target. Read, Glob and a plain Bash `ls` all
# carry a `file_path`/`command` the guards' own unrecognized-payload
# fallback would otherwise misread as "no object named, judge the whole
# cwd" - which blocks on canonical main exactly like a real edit.
READ_MAIN="$(jq -nc --arg p "$CANON/src/app.py" --arg cwd "$CANON" '{
    cwd: $cwd, tool_name: "Read",
    tool_input: {file_path: $p}
}')"
OUT_READ="$(run_no_binary "$READ_MAIN")"
if printf '%s' "$OUT_READ" | jq -e 'type == "object" and length == 0' >/dev/null 2>&1; then
    pass "no-binary fallback allows a Read on canonical main"
else
    fail "no-binary fallback blocked a Read: $OUT_READ"
fi

GLOB_MAIN="$(jq -nc --arg cwd "$CANON" '{
    cwd: $cwd, tool_name: "Glob",
    tool_input: {pattern: "**/*.py"}
}')"
OUT_GLOB="$(run_no_binary "$GLOB_MAIN")"
if printf '%s' "$OUT_GLOB" | jq -e 'type == "object" and length == 0' >/dev/null 2>&1; then
    pass "no-binary fallback allows a Glob on canonical main"
else
    fail "no-binary fallback blocked a Glob: $OUT_GLOB"
fi

LS_MAIN="$(jq -nc --arg cwd "$CANON" '{
    cwd: $cwd, tool_name: "Bash",
    tool_input: {command: "ls"}
}')"
OUT_LS="$(run_no_binary "$LS_MAIN")"
if printf '%s' "$OUT_LS" | jq -e 'type == "object" and length == 0' >/dev/null 2>&1; then
    pass "no-binary fallback allows a plain ls (Bash) on canonical main"
else
    fail "no-binary fallback blocked ls: $OUT_LS"
fi

PLAN_FM='---\nnode: x-1\nslug: s\ntype: feature\n---\n\n# Plan\n'
PLAN_OUTSIDE="$(jq -nc --arg p "$CANON/docs/my-plan.md" --arg cwd "$CANON" --arg c "$PLAN_FM" '{
    cwd: $cwd, tool_name: "Write",
    tool_input: {file_path: $p, content: $c}
}')"
OUT2="$(run_no_binary "$PLAN_OUTSIDE")"
if printf '%s' "$OUT2" | jq -e '.decision == "block"' >/dev/null 2>&1; then
    pass "no-binary fallback blocks a plan write outside the plans dir"
else
    fail "no-binary fallback did not block the plan write: $OUT2"
fi

HARMLESS="$(jq -nc --arg p "$CANON/scratch/note.md" --arg cwd "$CANON" '{
    cwd: $cwd, tool_name: "Write",
    tool_input: {file_path: $p, content: "note\n"}
}')"
printf '.gitignore\nscratch/\n' > "$CANON/.gitignore"
git -C "$CANON" add .gitignore
git -C "$CANON" commit -q -m ignore
OUT3="$(run_no_binary "$HARMLESS")"
if printf '%s' "$OUT3" | jq -e 'type == "object" and length == 0' >/dev/null 2>&1; then
    pass "no-binary fallback allows an ignored, non-plan write"
else
    fail "no-binary fallback did not allow the harmless write: $OUT3"
fi

printf '\n[pgnb] %d passed, %d failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
