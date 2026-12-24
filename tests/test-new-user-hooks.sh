#!/usr/bin/env bash
# test-new-user-hooks.sh - the 0.4.5 new-user hook fixes, at the hook layer.
#
# Drives the REAL hook scripts against a freshly built worktree fno-agent
# with an isolated agents home. Covers:
#   AC1  fresh machine (nobody joined): no preamble, one install line shown
#        once, and no other hook text
#   AC2  join trigger: a prompt naming /fno: lands the preamble on the same
#        turn and writes the session's joined marker
#   AC3  Claude and Codex: one welcome per session across resume, and one more
#        after a compaction

set -uo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SBX="$(mktemp -d "${TMPDIR:-/tmp}/fno-new-user-hooks.XXXXXX")"
trap 'rm -rf "$SBX"' EXIT

AGENTS_BIN="${FNO_AGENT_BIN:-$REPO_ROOT/crates/fno-agent/target/debug/fno-agent}"
if [[ ! -x "$AGENTS_BIN" ]]; then
    (cd "$REPO_ROOT/crates/fno-agent" && cargo build --bins --quiet) || {
        echo "FAIL: could not build fno-agent" >&2
        exit 1
    }
fi

export FNO_AGENT_BIN="$AGENTS_BIN"
export FNO_AGENT_HOME="$SBX/agents"
export HOME="$SBX"
export CLAUDE_PLUGIN_ROOT="$REPO_ROOT"
export FNO_HOOK_CONTEXT=1
# The join case measures the hook contract, not this host's load. The 3s
# production default holds in CI; the test seam only widens the wall a
# loaded container can eat.
export FNO_JOIN_BUDGET_SECS=10
export PATH="$REPO_ROOT/crates/fno-agent/target/debug:$PATH"

pass() { echo "ok - $1"; }
fail() { echo "FAIL - $1" >&2; exit 1; }

# Warm the binary AND the state store once: AC2's join path runs the hook's
# own budget, and first-touch page-in plus first-time graph.db creation are
# cold-start cost, not the contract under test. A --check pays both reads.
FNO_HOOK_CONTEXT=1 "$AGENTS_BIN" report --kind join --harness claude \
    --session-id warmup --preamble-due --mark --check >/dev/null 2>&1 || true

# --- AC1: a fresh machine gets one line and no preamble ----------------------
T1="$SBX/t1.jsonl"
printf '%s\n' '{"type":"user","message":{"role":"user","content":"hi"}}' > "$T1"
PAYLOAD_SESSION_START='{"session_id":"fresh-1","transcript_path":"'"$T1"'","source":"startup"}'

OUT="$(printf '%s\n' "$PAYLOAD_SESSION_START" | CLAUDE_CODE_SESSION_ID=fresh-1 bash "$REPO_ROOT/hooks/session-start-using-fno.sh")"
[[ "$OUT" == *"fno is installed"* && "$OUT" != *"footnote-enabled"* ]] || fail "AC1: want only the install line (got: $OUT)"
pass "AC1: a fresh machine gets the install line and no preamble"

OUT2="$(printf '%s\n' "$PAYLOAD_SESSION_START" | CLAUDE_CODE_SESSION_ID=fresh-1 bash "$REPO_ROOT/hooks/session-start-using-fno.sh")"
[[ "$OUT2" == "{}" ]] || fail "AC1: the install line showed twice (got: $OUT2)"
pass "AC1: the install line shows once"

OUT3="$(printf '%s\n' "$PAYLOAD_SESSION_START" | bash "$REPO_ROOT/hooks/codex-app-server-nudge-session-start.sh")"
[[ -z "$OUT3" ]] || fail "AC1: a hook added text on a fresh machine (got: $OUT3)"
pass "AC1: other hooks add nothing on a fresh machine"

# --- AC2: the join trigger ---------------------------------------------------
PAYLOAD_JOIN='{"session_id":"fresh-2","transcript_path":"'"$T1"'","prompt":"/fno:setup please","hook_event_name":"UserPromptSubmit"}'
OUT4="$(printf '%s\n' "$PAYLOAD_JOIN" | CLAUDE_CODE_SESSION_ID=fresh-2 bash "$REPO_ROOT/hooks/session-join-prompt.sh")"
[[ "$OUT4" == *"footnote-enabled"* ]] || fail "AC2: the join prompt did not land the preamble"
[[ -e "$FNO_AGENT_HOME/sessions/claude/fresh-2/joined" ]] || fail "AC2: the joined marker was not written"
pass "AC2: the join prompt lands the preamble and writes the marker"

# --- AC3: one welcome per session across resume, one more per compaction -------
welcome_cycle() { # harness sigil
    local harness="$1" sigil="$2" sid="cycle-$1" who compact_event
    if [[ "$harness" == codex ]]; then
        who=(env -u CLAUDE_PLUGIN_ROOT CODEX_PLUGIN_ROOT="$REPO_ROOT" CODEX_THREAD_ID="$sid")
        compact_event=PostCompact
    else
        who=(env CLAUDE_CODE_SESSION_ID="$sid")
        compact_event=SessionStart
    fi
    local base='"session_id":"'"$sid"'","transcript_path":"'"$T1"'"'
    start() { printf '{%s,"source":"%s"}\n' "$base" "$1" | "${who[@]}" bash "$REPO_ROOT/hooks/session-start-using-fno.sh" "${2:-SessionStart}"; }
    ask() { printf '{%s,"prompt":"%smail","hook_event_name":"UserPromptSubmit"}\n' "$base" "$sigil" | "${who[@]}" bash "$REPO_ROOT/hooks/session-join-prompt.sh"; }

    [[ "$(ask)" == *"footnote-enabled"* ]] || fail "AC3 $harness: the first fno prompt did not welcome"
    [[ "$(ask)" != *"footnote-enabled"* ]] || fail "AC3 $harness: a follow-up welcomed again"
    [[ "$(start startup)" == "{}" && "$(start resume)" == "{}" ]] || fail "AC3 $harness: resume welcomed again"
    [[ "$(start compact "$compact_event")" == *"footnote-enabled"* ]] || fail "AC3 $harness: no welcome after compaction"
    [[ "$(start resume)" == "{}" ]] || fail "AC3 $harness: resume after compaction welcomed again"
    pass "AC3: $harness welcomes once per session, and once more after a compaction"
}
welcome_cycle claude /fno:
welcome_cycle codex '$fno:'

echo "all new-user hook tests passed"
