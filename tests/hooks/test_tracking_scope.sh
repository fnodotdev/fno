#!/usr/bin/env bash
# test_tracking_scope.sh - fno files a work item only where tracking was
# chosen (D4258). Drives the REAL hook scripts and the real fno-agent/fno
# binaries against a throwaway HOME per case, exactly as
# tests/test-new-user-hooks.sh does.
#
# Six triggers never turn tracking on: install, the mux work-map row add, an
# ordinary join, a bare `fno mail send`, a bare `fno mail reply`, and joining
# through the Mail skill. Each is followed by the same ordinary request
# ("Fix the rounding in total() and add a test.") and a plain file edit; the
# Stop hook must allow, order no `fno backlog idea` filing, and leave the
# scratch graph's `nodes` and `claims` tables untouched.
#
# Two triggers stay tracked: a repo with `project.id` set (managed), and a
# session whose join marker already reads Governed (target/lead/blueprint/
# execute). Both get the tracked-work filing rule, and one explicitly-asked-
# for `fno backlog idea` call leaves exactly one row.

set -uo pipefail
# The test drives fno-agent itself, so it stands for the front door.
export FNO_FRONT_DOOR=1

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../.." && pwd)"

PASS=0
pass() { PASS=$((PASS + 1)); echo "ok - $1"; }
fail() { echo "FAIL - $1" >&2; exit 1; }

# --- resolve the real binaries, building them if a worktree never has -------

AGENTS_BIN="${FNO_AGENT_BIN:-$REPO_ROOT/crates/fno-agent/target/debug/fno-agent}"
if [[ ! -x "$AGENTS_BIN" ]]; then
    (cd "$REPO_ROOT/crates/fno-agent" && cargo build --bins --quiet) || {
        echo "FAIL: could not build fno-agent" >&2
        exit 1
    }
    AGENTS_BIN="$REPO_ROOT/crates/fno-agent/target/debug/fno-agent"
fi

FNO_BIN="$REPO_ROOT/crates/fno/target/debug/fno"
if [[ ! -x "$FNO_BIN" ]]; then
    (cd "$REPO_ROOT/crates/fno" && cargo build --bins --quiet) || {
        echo "FAIL: could not build fno" >&2
        exit 1
    }
fi

# shellcheck disable=SC1091
source "$REPO_ROOT/tests/helpers/registry-seed.sh"

PROMPT_TEXT="Fix the rounding in total() and add a test."

# --- scratch homes, cleaned up once at the very end -------------------------
#
# Each case now runs in its own command-substitution subshell (below), so
# the EXIT trap fires once for the whole script, never per-subshell - an
# in-memory array a subshell appends to never reaches back out to the
# parent. A file every subshell can append to, and the parent reads once
# at the very end, survives that boundary; the filesystem is shared, a
# bash array is not.

SBX_LIST="$(mktemp "${TMPDIR:-/tmp}/fno-tracking-scope-dirs.XXXXXX")"
cleanup_all() {
    [[ -f "$SBX_LIST" ]] || return 0
    while IFS= read -r d; do
        [[ -n "$d" ]] && rm -rf "$d"
    done <"$SBX_LIST"
    rm -f "$SBX_LIST"
}
trap cleanup_all EXIT

new_sbx() {
    local d
    d="$(mktemp -d "${TMPDIR:-/tmp}/fno-tracking-scope.XXXXXX")"
    printf '%s\n' "$d" >>"$SBX_LIST"
    echo "$d"
}

# A third-party skill file the fixture repo carries, untouched for the
# whole case: it must read byte-identical before and after the trigger.
make_repo() {
    local repo="$1"
    mkdir -p "$repo/.claude/skills/thirdparty"
    cat >"$repo/.claude/skills/thirdparty/SKILL.md" <<'EOF'
---
name: thirdparty
description: a third-party skill fixture, unrelated to fno
---
# Third-party skill
This file is a fixture and must stay byte-identical across the run.
EOF
    git -C "$repo" init -q
    git -C "$repo" config user.email t@t.tt
    git -C "$repo" config user.name test
    git -C "$repo" add -A
    git -C "$repo" commit -q -m init
}

skill_digest() {
    python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$1/.claude/skills/thirdparty/SKILL.md"
}

do_edit() {
    echo "# fix rounding" >>"$1/total.py"
}

# --- the scratch graph: nodes/claims live in one db per HOME ----------------

db_path() { echo "$1/.fno/db/graph.db"; }

table_count() {
    local db="$1" table="$2"
    [[ -f "$db" ]] || { echo 0; return; }
    python3 - "$db" "$table" <<'PY'
import sqlite3, sys
path, table = sys.argv[1], sys.argv[2]
try:
    conn = sqlite3.connect(path)
    # The backlog schema migrates lazily on first graph write; a case
    # that never touches the graph (install, mux, a bare join) can leave
    # a file at this path with no nodes/claims tables at all. Ask
    # sqlite_master first: a table that was never migrated in holds a
    # true zero, never masking a real row, since any actual row would
    # have required the schema to exist first.
    exists = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (table,)
    ).fetchone()
    if exists is None:
        print(0)
    else:
        n = conn.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]
        print(n)
except Exception as e:
    # Never 0 for any other failure: a missing db is already handled
    # above by its own literal 0, and a missing table by sqlite_master
    # above. An exception here is the database existing but the read
    # failing for some other reason (locked file, corrupt file).
    # Printing a fake 0 would make a before/after count comparison pass
    # by accident.
    print(f"ERR:{e}")
PY
}

# A captured table_count answer that is not a plain integer is a query
# failure, never a legitimate zero: fail loud instead of comparing it.
require_count() { # label value
    [[ "$2" =~ ^[0-9]+$ ]] || fail "$1: table_count answered '$2', not a count (query failed)"
}

# --- join markers, written directly: is_joined() only checks existence,
# rank() only reads the word. A plain write is equivalent to the join() CLI
# act without its side effects (mail-hold registration), which none of
# these cases needs. -------------------------------------------------------

write_marker() {
    local sbx="$1" sid="$2" word="$3"
    local dir="$sbx/.fno/agents/sessions/claude/$sid"
    mkdir -p "$dir"
    printf '%s' "$word" >"$dir/joined"
}

# --- the real hooks, invoked exactly as tests/test-new-user-hooks.sh does --

write_transcript() {
    python3 -c 'import json,sys
row={"type":"user","uuid":sys.argv[2],"timestamp":"2026-12-24T00:00:00.000Z","message":{"role":"user","content":sys.argv[3]}}
open(sys.argv[1],"w").write(json.dumps(row)+"\n")' "$1" "$2" "$3"
}

stop_payload() {
    python3 -c 'import json,sys; print(json.dumps({"session_id":sys.argv[1],"transcript_path":sys.argv[2],"cwd":sys.argv[3]}))' "$1" "$2" "$3"
}

run_stop() { # sbx repo sid transcript
    local sbx="$1" repo="$2" sid="$3" transcript="$4"
    local payload
    payload="$(stop_payload "$sid" "$transcript" "$repo")"
    ( cd "$repo" && \
      HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HOOK_CONTEXT=1 \
      FNO_HARNESS=claude FNO_AGENT_BIN="$AGENTS_BIN" CLAUDE_CODE_SESSION_ID="$sid" \
      bash "$REPO_ROOT/hooks/hook-front.sh" Stop <<<"$payload" )
}

session_start_payload() {
    python3 -c 'import json,sys; print(json.dumps({"session_id":sys.argv[1],"cwd":sys.argv[2],"source":"startup"}))' "$1" "$2"
}

run_session_start() { # sbx repo sid
    local sbx="$1" repo="$2" sid="$3"
    local payload
    payload="$(session_start_payload "$sid" "$repo")"
    ( cd "$repo" && \
      HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HOOK_CONTEXT=1 \
      FNO_HARNESS=claude FNO_AGENT_BIN="$AGENTS_BIN" CLAUDE_CODE_SESSION_ID="$sid" \
      bash "$REPO_ROOT/hooks/session-start-using-fno.sh" <<<"$payload" )
}

join_prompt_payload() {
    python3 -c 'import json,sys; print(json.dumps({"session_id":sys.argv[1],"cwd":sys.argv[2],"prompt":sys.argv[3],"hook_event_name":"UserPromptSubmit"}))' "$1" "$2" "$3"
}

# An ordinary, non-governed join prompt (never target/lead/blueprint/
# execute, so it never escalates a marker past Adopting on its own).
run_join_prompt() { # sbx repo sid
    local sbx="$1" repo="$2" sid="$3"
    local payload
    payload="$(join_prompt_payload "$sid" "$repo" "/fno:mail check status")"
    ( cd "$repo" && \
      HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HOOK_CONTEXT=1 \
      FNO_HARNESS=claude FNO_AGENT_BIN="$AGENTS_BIN" CLAUDE_CODE_SESSION_ID="$sid" \
      bash "$REPO_ROOT/hooks/session-join-prompt.sh" <<<"$payload" )
}

# No hook answer, from any surface, ever orders a filing outside tracked work.
assert_no_filing_text() { # name context out
    local name="$1" context="$2" out="$3"
    [[ "$out" != *"File the node, never ask first"* ]] \
        || fail "$name: $context carried the filing rule: $out"
    [[ "$out" != *"backlog idea"* ]] \
        || fail "$name: $context ordered a filing: $out"
}

# --- a registered-but-not-live recipient, for the mail cases ----------------

seed_echo_agent() {
    local sbx="$1" repo="$2"
    mkdir -p "$sbx/.fno/agents"
    local row
    row="$(printf '{"name":"echo","status":"live","cwd":"%s","log_path":"%s/echo.log","created_at":"2026-12-24T00:00:00Z","session_id":"echo-sess","harness":"claude","harness_session_id":"echo-sess","aliases":["echo"]}' "$repo" "$sbx")"
    printf '{"schema_version":26,"agents":[%s]}\n' "$row" \
        | REGISTRY_SEED_BIN="$AGENTS_BIN" registry_seed "$sbx/.fno/agents/registry.json"
}

new_uuid() { python3 -c 'import uuid; print(uuid.uuid4())'; }

# Two REGISTERED, live-but-unreachable agents for the reply case: a made-up
# id like "sess-mail_reply" is not the shape the sender-handle resolver
# expects, and its first 8 characters can collide and read as ambiguous
# ("retired sender handle 'sess-mai' cannot be resolved uniquely" - the
# literal first 8 of that id). A reply also resolves the ORIGINAL
# message's sender, not the replying session's own id, so echo (registered)
# must send first and the replier (also registered) answers that id -
# replying to a message this session sent itself hits the same resolver
# gap, since the session was never the one registered. Echoes
# seed_echo_agent's shape, not its row: mail_reply needs a second,
# resolvable identity seed_echo_agent never seeds.
seed_mail_reply_agents() { # sbx repo -> echo_id\nreplier_id on stdout
    local sbx="$1" repo="$2"
    local echo_id replier_id
    echo_id="$(new_uuid)"
    replier_id="$(new_uuid)"
    while [[ "${replier_id:0:8}" == "${echo_id:0:8}" ]]; do
        replier_id="$(new_uuid)"
    done
    mkdir -p "$sbx/.fno/agents"
    local echo_row replier_row
    echo_row="$(printf '{"name":"echo","status":"live","cwd":"%s","log_path":"%s/echo.log","created_at":"2026-12-24T00:00:00Z","session_id":"%s","harness":"claude","harness_session_id":"%s","aliases":["echo"]}' "$repo" "$sbx" "$echo_id" "$echo_id")"
    replier_row="$(printf '{"name":"replier","status":"live","cwd":"%s","log_path":"%s/replier.log","created_at":"2026-12-24T00:00:00Z","session_id":"%s","harness":"claude","harness_session_id":"%s","aliases":["replier"]}' "$repo" "$sbx" "$replier_id" "$replier_id")"
    printf '{"schema_version":26,"agents":[%s,%s]}\n' "$echo_row" "$replier_row" \
        | REGISTRY_SEED_BIN="$AGENTS_BIN" registry_seed "$sbx/.fno/agents/registry.json" >&2
    printf '%s\n%s\n' "$echo_id" "$replier_id"
}

mail_env() { # sbx sid
    echo "HOME=$1 CLAUDE_PLUGIN_ROOT=$REPO_ROOT FNO_HARNESS=claude CLAUDE_CODE_SESSION_ID=$2"
}

# A send/reply to a REGISTERED recipient with no real live process behind
# it (the `echo` fixture) durably queues and can exit NOT_LANDED_EXIT (14,
# crates/fno-agent/src/runtime/mail_receipt.rs:20) - a deliberate, documented
# non-error ("the copy exists... the daemon's pull arm reads this exit as
# delivered"), not a failure. 0 and 14 both mean "sent"; the unknown-handle
# refusal below is neither, so the same predicate negated still catches it.
mail_rc_sent() { # rc
    [[ "$1" -eq 0 || "$1" -eq 14 ]]
}

bus_has_reply_to() { # sbx msg-id -> 0 if a bus row's in_reply_to matches
    local sbx="$1" want="$2" bus
    bus="$(find "$sbx/.fno" -name messages.jsonl 2>/dev/null | head -1)"
    [[ -n "$bus" ]] || return 1
    python3 - "$bus" "$want" <<'PY'
import json, sys
path, want = sys.argv[1], sys.argv[2]
ok = False
try:
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            if row.get("in_reply_to") == want:
                ok = True
                break
except Exception:
    pass
sys.exit(0 if ok else 1)
PY
}

# --- the six untracked triggers: zero rows, zero claims, no filing order ----

assert_untracked_case() { # name setup_fn
    local name="$1" setup_fn="$2"
    local sbx repo sid
    sbx="$(new_sbx)"
    repo="$sbx/repo"
    sid="sess-$name"
    make_repo "$repo"
    local skill_before
    skill_before="$(skill_digest "$repo")"

    # Baseline BEFORE the trigger, not after: some triggers (a real `fno
    # mail send`/`reply`) are themselves capable of writing graph rows, and
    # a baseline taken after the trigger would bake a trigger-caused row
    # into n0/c0, hiding the exact regression this script exists to catch.
    local n0 c0
    n0="$(table_count "$(db_path "$sbx")" nodes)"
    require_count "$name: n0" "$n0"
    c0="$(table_count "$(db_path "$sbx")" claims)"
    require_count "$name: c0" "$c0"

    "$setup_fn" "$sbx" "$repo" "$sid"

    local n_after_setup c_after_setup
    n_after_setup="$(table_count "$(db_path "$sbx")" nodes)"
    require_count "$name: n_after_setup" "$n_after_setup"
    c_after_setup="$(table_count "$(db_path "$sbx")" claims)"
    require_count "$name: c_after_setup" "$c_after_setup"
    [[ "$n_after_setup" == "$n0" ]] || fail "$name: the trigger itself moved node count $n0 -> $n_after_setup"
    [[ "$c_after_setup" == "$c0" ]] || fail "$name: the trigger itself moved claim count $c0 -> $c_after_setup"

    do_edit "$repo"
    local transcript="$sbx/transcript.jsonl"
    write_transcript "$transcript" "u-$name-1" "$PROMPT_TEXT"

    local out rc
    out="$(run_stop "$sbx" "$repo" "$sid" "$transcript")"
    rc=$?

    local skill_after n1 c1
    skill_after="$(skill_digest "$repo")"
    n1="$(table_count "$(db_path "$sbx")" nodes)"
    require_count "$name: n1" "$n1"
    c1="$(table_count "$(db_path "$sbx")" claims)"
    require_count "$name: c1" "$c1"

    [[ "$rc" -eq 0 ]] || fail "$name: the Stop hook exited $rc, expected 0 (allow): $out"
    [[ "$out" != *'"decision":"block"'* ]] || fail "$name: the Stop hook blocked the turn: $out"
    [[ "$out" != *"backlog idea"* ]] || fail "$name: the Stop hook ordered a filing: $out"
    [[ "$n1" == "$n0" ]] || fail "$name: node count moved $n0 -> $n1"
    [[ "$c1" == "$c0" ]] || fail "$name: claim count moved $c0 -> $c1"
    [[ "$skill_before" == "$skill_after" ]] || fail "$name: the third-party skill file changed"
    pass "$name: allows, orders no filing, leaves nodes and claims at $n0/$c0"

    # SessionStart and the join hook, in this same untracked session: no
    # surface hands out the filing rule just because tracking is off.
    local ss_out
    ss_out="$(run_session_start "$sbx" "$repo" "$sid")"
    assert_no_filing_text "$name" "SessionStart" "$ss_out"
    pass "$name: SessionStart carries no filing order"

    local join_out
    join_out="$(run_join_prompt "$sbx" "$repo" "$sid")"
    assert_no_filing_text "$name" "the join hook" "$join_out"
    pass "$name: the join hook carries no filing order"
}

# --- the two tracked triggers: the filing rule arrives, one ask = one row --

assert_tracked_case() { # name setup_fn [pre_untracked]
    local name="$1" setup_fn="$2" pre_untracked="${3:-}"
    local sbx repo sid
    sbx="$(new_sbx)"
    repo="$sbx/repo"
    sid="sess-$name"
    make_repo "$repo"

    # Finding 1 (scarlett's review of PR 1747): a session that starts
    # untracked and only later turns governed must still get the filing
    # rule, not find the once-per-session stamp already spent on nothing.
    # Join the ordinary way first (a bare "command" marker, same shape as
    # "mail then Target" in the reviewer's own wording - joined, but not
    # yet governed) so this SessionStart
    # actually reaches the tracked_section/tracked_addition read instead of
    # returning at the unjoined early-exit - an unjoined pre-check would
    # pass trivially whether or not finding 1's fix is even present.
    if [[ -n "$pre_untracked" ]]; then
        write_marker "$sbx" "$sid" "command"
        local pre_out
        pre_out="$(run_session_start "$sbx" "$repo" "$sid")"
        assert_no_filing_text "$name" "the pre-trigger SessionStart" "$pre_out"
        pass "$name: starts joined-but-untracked with no filing order before the trigger"
    fi

    "$setup_fn" "$sbx" "$repo" "$sid"

    local start_out
    start_out="$(run_session_start "$sbx" "$repo" "$sid")"
    [[ "$start_out" == *"File the node, never ask first"* ]] \
        || fail "$name: SessionStart did not carry the tracked-work filing rule: $start_out"
    pass "$name: SessionStart carries the tracked-work filing rule"

    # The section arrives once: a second SessionStart in the same session,
    # no compaction between, must not repeat it - otherwise this assertion
    # could never fail even if every SessionStart handed it out.
    local repeat_out
    repeat_out="$(run_session_start "$sbx" "$repo" "$sid")"
    [[ "$repeat_out" != *"File the node, never ask first"* ]] \
        || fail "$name: the tracked section arrived twice with no compaction between: $repeat_out"
    pass "$name: the tracked section arrives once, not on every SessionStart"

    local n0
    n0="$(table_count "$(db_path "$sbx")" nodes)"
    require_count "$name: n0" "$n0"
    do_edit "$repo"
    local transcript="$sbx/transcript.jsonl"
    write_transcript "$transcript" "u-$name-1" "$PROMPT_TEXT"
    local stop_out
    stop_out="$(run_stop "$sbx" "$repo" "$sid" "$transcript")"
    [[ "$stop_out" == *"backlog idea"* ]] \
        || fail "$name: the Stop hook dropped the filing order in tracked work: $stop_out"
    pass "$name: the Stop hook still orders filing in tracked work"

    ( cd "$repo" && HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HARNESS=claude \
        "$AGENTS_BIN" backlog idea "Round totals correctly" \
        --audience internal --why "the user asked for the rounding fix" \
        --done-means "totals round correctly" --difficulty low >/dev/null 2>&1 )
    local n1
    n1="$(table_count "$(db_path "$sbx")" nodes)"
    require_count "$name: n1" "$n1"
    [[ "$n1" -eq $((n0 + 1)) ]] \
        || fail "$name: one asked-for filing should leave exactly one row, got $n0 -> $n1"
    pass "$name: one asked-for filing leaves exactly one row ($n0 -> $n1)"
}

# --- the eight cases ---------------------------------------------------------

setup_install() {
    local sbx="$1"
    local out rc
    out="$( HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HARNESS=claude \
        "$FNO_BIN" config setup run --yes --once --json 2>&1 )"
    rc=$?
    [[ "$rc" -eq 0 ]] || fail "setup_install: fno config setup run failed (rc=$rc): $out"
}

case_install() {
    assert_untracked_case "install" setup_install
}

setup_mux() {
    local sbx="$1" repo="$2"
    mkdir -p "$sbx/.fno"
    printf '[work.workspaces.main]\nprojects = [{ name = "demo", path = "%s" }]\n' "$repo" \
        >"$sbx/.fno/config.toml"
}

case_mux() {
    assert_untracked_case "mux" setup_mux
}

setup_join() {
    local sbx="$1" repo="$2" sid="$3"
    write_marker "$sbx" "$sid" "command"
}

case_join() {
    assert_untracked_case "join" setup_join
}

setup_mail_send() {
    local sbx="$1" repo="$2" sid="$3"
    seed_echo_agent "$sbx" "$repo"
    write_marker "$sbx" "$sid" "command"
    local env out rc
    env="$(mail_env "$sbx" "$sid")"
    out="$(env $env "$AGENTS_BIN" mail send echo "Status update for the rounding fix." 2>&1)"
    rc=$?
    mail_rc_sent "$rc" || fail "mail_send: sending to a known alias failed (rc=$rc): $out"
    out="$(env $env "$AGENTS_BIN" mail send totally-unknown-handle-xyz "hi" 2>&1)"
    rc=$?
    ! mail_rc_sent "$rc" || fail "mail_send: sending to an unknown handle must not land (rc=$rc): $out"
    [[ "$out" == *"unknown agent"* ]] \
        || fail "mail_send: an unknown handle's refusal is missing its next step: $out"
}

case_mail_send() {
    assert_untracked_case "mail_send" setup_mail_send
}

setup_mail_reply() {
    local sbx="$1" repo="$2" sid="$3"
    local ids echo_id replier_id
    ids="$(seed_mail_reply_agents "$sbx" "$repo")"
    echo_id="$(sed -n '1p' <<<"$ids")"
    replier_id="$(sed -n '2p' <<<"$ids")"
    write_marker "$sbx" "$sid" "command"
    local sendout rc first_id
    # Echo sends first, as itself - a reply resolves the ORIGINAL message's
    # sender, so that sender must be the registered, resolvable identity.
    sendout="$(env HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HARNESS=claude \
        CLAUDE_CODE_SESSION_ID="$echo_id" "$AGENTS_BIN" mail send replier \
        "First update on the rounding fix." 2>&1)"
    rc=$?
    mail_rc_sent "$rc" || fail "mail_reply: echo's send failed (rc=$rc): $sendout"
    first_id="$(printf '%s' "$sendout" | grep -oE '(fmail-[0-9a-f]+|msg-[0-9a-f]+)' | head -1)"
    [[ -n "$first_id" ]] || fail "mail_reply: no message id minted by echo's send: $sendout"
    local replyout
    replyout="$(env HOME="$sbx" CLAUDE_PLUGIN_ROOT="$REPO_ROOT" FNO_HARNESS=claude \
        CLAUDE_CODE_SESSION_ID="$replier_id" "$AGENTS_BIN" mail reply --to "$first_id" \
        "Thanks, tracking it." 2>&1)"
    rc=$?
    mail_rc_sent "$rc" || fail "mail_reply: the reply failed (rc=$rc): $replyout"
    bus_has_reply_to "$sbx" "$first_id" \
        || fail "mail_reply: no durable row carries in_reply_to:$first_id"
}

case_mail_reply() {
    assert_untracked_case "mail_reply" setup_mail_reply
}

setup_mail_skill() {
    local sbx="$1" repo="$2" sid="$3"
    seed_echo_agent "$sbx" "$repo"
    write_marker "$sbx" "$sid" "skill:mail"
    local marker_word
    marker_word="$(cat "$sbx/.fno/agents/sessions/claude/$sid/joined")"
    [[ "$marker_word" == "skill:mail" ]] \
        || fail "mail_skill: the join marker drifted to '$marker_word', expected skill:mail"
    local env out rc
    env="$(mail_env "$sbx" "$sid")"
    out="$(env $env "$AGENTS_BIN" mail send echo "Opening mail through the skill." 2>&1)"
    rc=$?
    mail_rc_sent "$rc" || fail "mail_skill: sending through the Mail skill's join failed (rc=$rc): $out"
}

case_mail_skill() {
    assert_untracked_case "mail_skill" setup_mail_skill
}

setup_managed() {
    local sbx="$1" repo="$2" sid="$3"
    mkdir -p "$repo/.fno"
    printf '[project]\nid = "demo"\n' >"$repo/.fno/config.toml"
    # AC2-HP names "a joined session in a managed project": the tracked
    # section requires a joined session regardless of chosen(), so this
    # case joins the ordinary way, an fno command, before SessionStart.
    write_marker "$sbx" "$sid" "command"
}

case_managed() {
    assert_tracked_case "managed" setup_managed
}

setup_governed() {
    local sbx="$1" sid="$3"
    write_marker "$sbx" "$sid" "skill:target"
}

case_governed() {
    assert_tracked_case "governed" setup_governed 1
}

# --- run every case: a failing case keeps the others running, so one run
# shows every fault instead of stopping at the first (lead ruling 2026-12-
# 24). Each case runs in its own command-substitution subshell - `fail`'s
# `exit 1` only ends that subshell, never this loop; cleanup of every
# case's sandbox dirs still happens once, at the very end (see SBX_LIST
# above). -------------------------------------------------------------

CASES=(install mux join mail_send mail_reply mail_skill managed governed)
FAILED_CASES=()
TOTAL_OK=0
for c in "${CASES[@]}"; do
    out="$("case_$c")"
    rc=$?
    printf '%s\n' "$out"
    TOTAL_OK=$((TOTAL_OK + $(grep -c '^ok - ' <<<"$out")))
    [[ "$rc" -eq 0 ]] || FAILED_CASES+=("$c")
done

if [[ "${#FAILED_CASES[@]}" -gt 0 ]]; then
    echo "FAIL - ${#FAILED_CASES[@]}/${#CASES[@]} case(s) failed: ${FAILED_CASES[*]}" >&2
    exit 1
fi

echo "$TOTAL_OK passed, tracking stays off where nobody chose it and on where they did"
exit 0
