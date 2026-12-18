#!/bin/bash
# tests/visual-log-reader-ensure.sh
#
# Verdict contract of skills/visual-log-reader/scripts/ensure-reader.sh.
# The probe is how any session checks the fleet-owned Visual Log tap
# reader: exit 0 when the registry row exists and its served last activity
# is inside the freshness bound; exit 1 with a repair line otherwise. Every
# case here runs the script through --status-file, so no live roster and no
# reader session is needed. The spawn-mode case stubs `fno` on PATH and
# asserts the recorded argv, which pins the spawn line's shape.

set -euo pipefail
cd "$(dirname "$0")/.."

SCRIPT="skills/visual-log-reader/scripts/ensure-reader.sh"
if [[ ! -f "$SCRIPT" ]]; then
    echo "FAIL: $SCRIPT does not exist"
    exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

fixture() {
    # fixture <path> <json>
    printf '%s' "$2" > "$1"
}

FRESH_FIXTURE="$TMP/fresh.json"
fixture "$FRESH_FIXTURE" '{"agents": [{"name": "visual-log-reader", "last_activity_age_s": 120}]}'

STALE_FIXTURE="$TMP/stale.json"
fixture "$STALE_FIXTURE" '{"agents": [{"name": "visual-log-reader", "last_activity_age_s": 3600}]}'

ABSENT_FIXTURE="$TMP/absent.json"
fixture "$ABSENT_FIXTURE" '{"agents": [{"name": "other-worker", "last_activity_age_s": 10}]}'

UNKNOWN_AGE_FIXTURE="$TMP/unknown-age.json"
fixture "$UNKNOWN_AGE_FIXTURE" '{"agents": [{"name": "visual-log-reader", "last_activity_age_s": null}]}'

FLOAT_AGE_FIXTURE="$TMP/float-age.json"
fixture "$FLOAT_AGE_FIXTURE" '{"agents": [{"name": "visual-log-reader", "last_activity_age_s": 120.5}]}'

EMPTY_FIXTURE="$TMP/empty.json"
: > "$EMPTY_FIXTURE"

TRUNCATED_FIXTURE="$TMP/truncated.json"
fixture "$TRUNCATED_FIXTURE" '{"agents": [{"name": "visual-log-reader", "last_activity_age_s": 42'

fail_count=0
expect() {
    # expect <desc> <want_exit> <want_output_pattern> <cmd...>
    local desc="$1" want_exit="$2" want_pattern="$3"
    shift 3
    local out rc=0
    out="$("$@" 2>&1)" || rc=$?
    if [[ "$rc" != "$want_exit" ]]; then
        echo "FAIL: $desc: exit $rc, want $want_exit"
        echo "  output: $out"
        fail_count=$((fail_count + 1))
        return 0
    fi
    if [[ -n "$want_pattern" ]] && ! grep -q "$want_pattern" <<< "$out"; then
        echo "FAIL: $desc: output misses pattern '$want_pattern'"
        echo "  output: $out"
        fail_count=$((fail_count + 1))
        return 0
    fi
    echo "ok: $desc"
}

expect "fresh reader exits 0" 0 "" \
    bash "$SCRIPT" check --status-file "$FRESH_FIXTURE"
expect "stale reader exits 1 with resume repair" 1 "resume visual-log-reader" \
    bash "$SCRIPT" check --status-file "$STALE_FIXTURE"
expect "absent reader exits 1 with spawn repair" 1 "fno agent spawn --as thread --name visual-log-reader" \
    bash "$SCRIPT" check --status-file "$ABSENT_FIXTURE"
expect "absent repair names the thread lane" 1 "\\-\\-as thread" \
    bash "$SCRIPT" check --status-file "$ABSENT_FIXTURE"
expect "unknown last activity exits 1" 1 "" \
    bash "$SCRIPT" check --status-file "$UNKNOWN_AGE_FIXTURE"
expect "float age floors to an integer and reads fresh" 0 "" \
    bash "$SCRIPT" check --status-file "$FLOAT_AGE_FIXTURE"
expect "an empty registry read is unreadable, never present" 1 "registry unreadable: empty read" \
    bash "$SCRIPT" check --status-file "$EMPTY_FIXTURE"
expect "a truncated registry exits 1 with jq's error kept in the verdict" 1 "registry unreadable" \
    bash "$SCRIPT" check --status-file "$TRUNCATED_FIXTURE"
expect "a truncated registry verdict names the jq parse error" 1 "parse error" \
    bash "$SCRIPT" check --status-file "$TRUNCATED_FIXTURE"
expect "freshness bound is overridable" 1 "" \
    bash "$SCRIPT" check --status-file "$FRESH_FIXTURE" --fresh-seconds 60

# spawn mode: stub `fno` so no real spawn fires; the check inside spawn mode
# reads the absent fixture, so the stub must record the spawn argv.
STUB_BIN="$TMP/bin"
mkdir -p "$STUB_BIN"
cat > "$STUB_BIN/fno" << 'STUB'
#!/bin/bash
printf '%s\n' "$*" >> "$FNO_STUB_LOG"
exit 0
STUB
chmod +x "$STUB_BIN/fno"
STUB_LOG="$TMP/fno-argv.log"
expect "spawn mode fires the thread spawn on an absent row" 0 "spawned visual-log-reader" \
    env PATH="$STUB_BIN:$PATH" FNO_STUB_LOG="$STUB_LOG" \
    bash "$SCRIPT" spawn --status-file "$ABSENT_FIXTURE"
if ! grep -q -- "--as thread" "$STUB_LOG"; then
    echo "FAIL: spawn argv lost the thread lane flag"
    fail_count=$((fail_count + 1))
else
    echo "ok: spawn argv carries --as thread"
fi
if ! grep -q -- "--name visual-log-reader" "$STUB_LOG"; then
    echo "FAIL: spawn argv lost the --name form (the parser takes one positional, the prompt)"
    fail_count=$((fail_count + 1))
else
    echo "ok: spawn argv carries --name visual-log-reader"
fi

# spawn mode on a fresh reader must not spawn again.
: > "$STUB_LOG"
expect "spawn mode on a fresh reader spawns nothing" 0 "already" \
    env PATH="$STUB_BIN:$PATH" FNO_STUB_LOG="$STUB_LOG" \
    bash "$SCRIPT" spawn --status-file "$FRESH_FIXTURE"
if [[ -s "$STUB_LOG" ]]; then
    echo "FAIL: fresh spawn mode still called fno with: $(cat "$STUB_LOG")"
    fail_count=$((fail_count + 1))
else
    echo "ok: fresh spawn mode called fno only for the check"
fi

# spawn mode on an unreadable registry must refuse with the read error,
# never name the stale repair, and never spawn.
: > "$STUB_LOG"
rc=0
SPAWN_UNREADABLE_OUT="$(env PATH="$STUB_BIN:$PATH" FNO_STUB_LOG="$STUB_LOG" \
    bash "$SCRIPT" spawn --status-file "$TRUNCATED_FIXTURE")" || rc=$?
if [[ "$rc" != 1 ]]; then
    echo "FAIL: unreadable spawn mode exited $rc, want 1"
    fail_count=$((fail_count + 1))
else
    echo "ok: unreadable spawn mode exits 1"
fi
if ! grep -q "registry unreadable" <<< "$SPAWN_UNREADABLE_OUT"; then
    echo "FAIL: unreadable spawn mode lost the read error: $SPAWN_UNREADABLE_OUT"
    fail_count=$((fail_count + 1))
else
    echo "ok: unreadable spawn mode carries the read error"
fi
if grep -q "stale readers resume" <<< "$SPAWN_UNREADABLE_OUT"; then
    echo "FAIL: unreadable spawn mode names the stale repair"
    fail_count=$((fail_count + 1))
else
    echo "ok: unreadable spawn mode never names the stale repair"
fi
if [[ -s "$STUB_LOG" ]]; then
    echo "FAIL: unreadable spawn mode still called fno with: $(cat "$STUB_LOG")"
    fail_count=$((fail_count + 1))
else
    echo "ok: unreadable spawn mode spawned nothing"
fi

# A registry read that never returns must be bounded and read as unreadable.
HANG_BIN="$TMP/hang-bin"
mkdir -p "$HANG_BIN"
printf '#!/bin/bash\nexec sleep 30\n' > "$HANG_BIN/fno"
chmod +x "$HANG_BIN/fno"
hang_start=$SECONDS
rc=0
HANG_OUT="$(env PATH="$HANG_BIN:$PATH" bash "$SCRIPT" check --read-timeout 2)" || rc=$?
if [[ "$rc" != 1 || "$HANG_OUT" != *"registry unreadable"* || $((SECONDS - hang_start)) -gt 10 ]]; then
    echo "FAIL: hung registry read rc=$rc in $((SECONDS - hang_start))s: $HANG_OUT"
    fail_count=$((fail_count + 1))
else
    echo "ok: a hung registry read is bounded and unreadable"
fi

# A roster past 100 KB must not stall the probe (bash 3.2 pattern
# substitution on a large string is quadratic).
BIG_FIXTURE="$TMP/big.json"
jq -n '{agents: ([range(0;400) | {name: "t-\(.)", pad: ("x" * 250)}] + [{name: "visual-log-reader", last_activity_age_s: 5}])}' > "$BIG_FIXTURE"
big_start=$SECONDS
rc=0
bash "$SCRIPT" check --status-file "$BIG_FIXTURE" >/dev/null || rc=$?
if [[ "$rc" != 0 || $((SECONDS - big_start)) -gt 5 ]]; then
    echo "FAIL: large roster check rc=$rc in $((SECONDS - big_start))s, want rc 0 under 5s"
    fail_count=$((fail_count + 1))
else
    echo "ok: large roster check is fast"
fi

if [[ "$fail_count" -gt 0 ]]; then
    echo "FAIL: $fail_count assertion(s) failed"
    exit 1
fi
echo "PASS: visual-log-reader ensure contract"
