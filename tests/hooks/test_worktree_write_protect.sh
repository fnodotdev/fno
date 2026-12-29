#!/usr/bin/env bash

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
GUARD="$REPO_ROOT/hooks/worktree-write-protect.sh"
# shellcheck disable=SC1091
source "$REPO_ROOT/tests/helpers/registry-seed.sh"

TMP_BASE="$(mktemp -d -t worktree-write-protect-XXXXXX)"
trap 'rm -rf "$TMP_BASE"' EXIT

# Every case reads throwaway state only, under no inherited identity.
export HOME="$TMP_BASE/home" FNO_AGENT_HOME="$TMP_BASE/agents" FNO_TEST_HERMETIC=1
# session-start.sh sweeps orphan processes hourly; a test must never reap.
export FNO_ORPHAN_SWEEP_SECONDS=999999999999 FNO_FRONT_DOOR=1
mkdir -p "$HOME" "$FNO_AGENT_HOME"
unset CLAUDE_CODE_SESSION_ID CODEX_THREAD_ID FNO_HOOK_HARNESS FNO_PLATFORM

PASS=0
FAIL=0
pass() { printf '  PASS: %s\n' "$*"; PASS=$((PASS + 1)); }
fail() { printf '  FAIL: %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

# A repo fno manages: its own config names a project.
make_repo() {
    make_plain_repo "$@"
    mkdir -p "$1/.fno"
    printf '[project]\nid = "fixture"\n' > "$1/.fno/config.toml"
}

make_plain_repo() {
    local dir="$1" branch="${2:-main}"
    mkdir -p "$dir"
    git -C "$dir" init -q -b "$branch"
    git -C "$dir" config user.email test@example.com
    git -C "$dir" config user.name Test
    printf '# fixture\n' > "$dir/README.md"
    git -C "$dir" add README.md
    git -C "$dir" commit -q -m init
}

payload() {
    local command="${2:-*** Begin Patch
*** Update File: README.md
*** End Patch}"
    jq -nc --arg cwd "$1" --arg command "$command" '{
        cwd: $cwd,
        tool_name: "apply_patch",
        tool_input: {command: $command}
    }'
}

run_guard() {
    printf '%s' "$1" | bash "$GUARD"
}

assert_single_json() {
    local name="$1" output="$2"
    if ! printf '%s' "$output" | jq -e . >/dev/null 2>&1 \
        || [[ "$(printf '%s' "$output" | jq -s 'length')" != "1" ]]; then
        fail "$name emits one JSON document: $output"
        return 1
    fi
}

assert_allow() {
    local name="$1" input="$2" output rc
    output="$(run_guard "$input")"
    rc=$?
    if [[ $rc -ne 0 ]]; then
        fail "$name exits zero (got $rc)"
        return
    fi
    assert_single_json "$name" "$output" || return
    if ! printf '%s' "$output" | jq -e 'type == "object" and length == 0' >/dev/null; then
        fail "$name allows with an empty object: $output"
        return
    fi
    pass "$name"
}

assert_block() {
    local name="$1" input="$2" output rc
    output="$(run_guard "$input")"
    rc=$?
    if [[ $rc -ne 0 ]]; then
        fail "$name exits zero (got $rc)"
        return
    fi
    assert_single_json "$name" "$output" || return
    if ! printf '%s' "$output" | jq -e '
        .decision == "block"
        and (.reason | type == "string" and length > 0)
        and .hookSpecificOutput.hookEventName == "PreToolUse"
        and .hookSpecificOutput.permissionDecision == "deny"
        and .hookSpecificOutput.permissionDecisionReason == .reason
    ' >/dev/null; then
        fail "$name emits a valid deny response: $output"
        return
    fi
    pass "$name"
}

echo "=== worktree write guard ==="

if [[ ! -f "$GUARD" ]]; then
    echo "FAIL: guard not found at $GUARD" >&2
    exit 1
fi

CANONICAL="$TMP_BASE/canonical"
make_repo "$CANONICAL"
assert_block "canonical main blocks" "$(payload "$CANONICAL")"

MAIN_OUTPUT="$(run_guard "$(payload "$CANONICAL")")"
MAIN_REASON="$(printf '%s' "$MAIN_OUTPUT" | jq -r '.reason')"
if [[ "$MAIN_REASON" == *'fno do target start <node>'* \
    && "$MAIN_REASON" == *'worktree='* \
    && "$MAIN_REASON" != *'Codex'* ]]; then
    pass "block reason names the one command and no harness"
else
    fail "block reason is not actionable: $MAIN_REASON"
fi

MASTER="$TMP_BASE/master"
make_repo "$MASTER" master
assert_block "canonical master blocks" "$(payload "$MASTER")"

DETACHED="$TMP_BASE/detached"
make_repo "$DETACHED"
git -C "$DETACHED" checkout -q --detach
assert_block "canonical detached HEAD blocks" "$(payload "$DETACHED")"

FEATURE="$TMP_BASE/feature"
make_repo "$FEATURE"
git -C "$FEATURE" checkout -q -b feature/allowed
assert_allow "canonical feature branch allows" "$(payload "$FEATURE")"

LINK_CANONICAL="$TMP_BASE/linked-canonical"
LINKED="$TMP_BASE/arbitrary linked path"
make_repo "$LINK_CANONICAL"
git -C "$LINK_CANONICAL" worktree add -q "$LINKED" -b feature/linked
assert_allow "arbitrary-base linked worktree allows" "$(payload "$LINKED")"
assert_allow \
    "canonical session can patch a linked worktree by absolute path" \
    "$(payload "$LINK_CANONICAL" "*** Begin Patch
*** Update File: $LINKED/README.md
*** End Patch")"
assert_block \
    "canonical session still blocks an absolute canonical target" \
    "$(payload "$LINK_CANONICAL" "*** Begin Patch
*** Update File: $LINK_CANONICAL/README.md
*** End Patch")"
assert_block \
    "linked worktree cannot patch canonical checkout by absolute path" \
    "$(payload "$LINKED" "*** Begin Patch
*** Update File: $LINK_CANONICAL/README.md
*** End Patch")"
assert_block \
    "linked worktree cannot patch canonical checkout by parent traversal" \
    "$(payload "$LINKED" "*** Begin Patch
*** Update File: ../linked-canonical/README.md
*** End Patch")"
ln -s "$LINK_CANONICAL/README.md" "$LINKED/canonical-readme-link"
assert_block \
    "linked worktree cannot patch canonical checkout through a symlink" \
    "$(payload "$LINKED" "*** Begin Patch
*** Update File: canonical-readme-link
*** End Patch")"
mkdir -p "$LINK_CANONICAL/subdir"
ln -s ../README.md "$LINK_CANONICAL/subdir/final-link"
ln -s "$LINK_CANONICAL/subdir" "$LINKED/canonical-dir-alias"
assert_block \
    "linked worktree cannot patch canonical checkout through a relative symlink chain" \
    "$(payload "$LINKED" "*** Begin Patch
*** Update File: canonical-dir-alias/final-link
*** End Patch")"
git -C "$LINKED" checkout -q --detach
assert_allow "detached linked worktree allows" "$(payload "$LINKED")"

NO_TARGET_PAYLOAD="$(jq -nc --arg cwd "$LINK_CANONICAL" '{
    cwd: $cwd,
    tool_name: "apply_patch",
    tool_input: {command: ""}
}')"
assert_block "canonical cwd remains the fail-closed fallback without targets" "$NO_TARGET_PAYLOAD"

# ── the object decides, not the session ──────────────────────────────────────
# One protected root per session (the canonical checkout of this git common
# dir). Every target is judged as a PHYSICAL path against that root, and a
# target inside it is permitted only when git positively confirms it ignored.
GUARDED="$TMP_BASE/guarded"
make_repo "$GUARDED"
printf '.fno/\nscratch/\n*.trace\n' > "$GUARDED/.gitignore"
mkdir -p "$GUARDED/src" "$GUARDED/scratch" "$GUARDED/.fno"
printf 'x = 1\n' > "$GUARDED/src/app.py"
printf 'note\n' > "$GUARDED/scratch/note.md"
printf 'forced\n' > "$GUARDED/forced.trace"
git -C "$GUARDED" add .gitignore src/app.py
git -C "$GUARDED" add -f forced.trace
git -C "$GUARDED" commit -q -m fixtures

EXTERNAL="$TMP_BASE/external"
VAULT="$TMP_BASE/vault"
mkdir -p "$EXTERNAL" "$VAULT/plans"
ln -s "$VAULT" "$GUARDED/internal"
ln -s "$VAULT/plans" "$GUARDED/scratch/vault-alias"
ln -s "$GUARDED/src/app.py" "$EXTERNAL/back-into-canonical"
ln -s "$GUARDED/src/app.py" "$GUARDED/scratch/tracked-alias"
ln "$GUARDED/src/app.py" "$GUARDED/scratch/tracked-hardlink"
ln "$GUARDED/scratch/note.md" "$GUARDED/scratch/ignored-hardlink"
ln -s loop-b "$GUARDED/scratch/loop-a"
ln -s loop-a "$GUARDED/scratch/loop-b"
GUARDED_LINKED="$TMP_BASE/guarded-linked"
git -C "$GUARDED" worktree add -q "$GUARDED_LINKED" -b feature/guarded

guarded() { payload "$GUARDED" "*** Begin Patch
$1
*** End Patch"; }

# AC1-HP: physically external targets are not this project's object.
assert_allow "external non-git target allows" "$(guarded "*** Add File: $EXTERNAL/note.txt")"
assert_allow "vault target through an in-project symlink allows" \
    "$(guarded "*** Add File: internal/plans/new-plan.md")"
assert_allow "registered linked worktree target allows" \
    "$(guarded "*** Update File: $GUARDED_LINKED/README.md")"

# AC2-HP: positively ignored in-project targets, existing and not.
assert_allow "existing ignored target allows" "$(guarded "*** Update File: scratch/note.md")"
assert_allow "nonexistent ignored leaf allows" "$(guarded "*** Add File: .fno/what-if/result.json")"
assert_allow "absolute nonexistent ignored leaf allows" \
    "$(guarded "*** Add File: $GUARDED/scratch/deep/new/file.txt")"

# AC3-CON: trackable canonical content stays blocked.
assert_block "tracked target blocks" "$(guarded "*** Update File: src/app.py")"
assert_block "unignored new target blocks" "$(guarded "*** Add File: src/new_module.py")"
assert_block "checkout root as target blocks" "$(guarded "*** Update File: $GUARDED")"
assert_block "force-added tracked file matching an ignore pattern blocks" \
    "$(guarded "*** Update File: forced.trace")"

# AC4-EDGE: the physical destination decides, in both directions.
assert_allow "ignored symlink to an external vault allows" \
    "$(guarded "*** Add File: scratch/vault-alias/y.md")"
assert_block "external symlink resolving into tracked content blocks" \
    "$(guarded "*** Update File: $EXTERNAL/back-into-canonical")"
assert_block "ignored symlink resolving into tracked content blocks" \
    "$(guarded "*** Update File: scratch/tracked-alias")"
assert_block "ignored hard link to tracked content blocks" \
    "$(guarded "*** Update File: scratch/tracked-hardlink")"
assert_allow "ignored hard link to ignored content allows" \
    "$(guarded "*** Update File: scratch/ignored-hardlink")"
assert_block "looping symlink under an ignored dir blocks" \
    "$(guarded "*** Update File: scratch/loop-a")"
assert_block "unfoldable .. escaping an ignored dir blocks" \
    "$(guarded "*** Update File: scratch/absent/../../src/app.py")"
assert_block "unfoldable .. under an ignored prefix blocks" \
    "$(guarded "*** Update File: scratch/absent/../src/app.py")"

# AC8-EDGE: one payload, one decision.
assert_block "mixed ignored and tracked targets block the whole call" \
    "$(guarded "*** Update File: scratch/note.md
*** Update File: src/app.py")"
assert_allow "all-safe multi-target payload allows" \
    "$(guarded "*** Update File: scratch/note.md
*** Add File: $EXTERNAL/other.txt")"

# AC6-CON: this guard's approval is only this guard's. The state guard owns the
# manifest even though .fno/ is ignored and this guard therefore allows it.
assert_allow "location guard allows an ignored state path" \
    "$(guarded "*** Update File: .fno/target-state.md")"
STATE_PAYLOAD="$(jq -nc --arg p "$GUARDED/.fno/target-state.md" '{
    tool_name: "Edit",
    tool_input: {file_path: $p, old_string: "a", new_string: "b"}
}')"
if printf '%s' "$STATE_PAYLOAD" | bash "$REPO_ROOT/hooks/write-gate.sh" \
    | jq -e '.hookSpecificOutput.permissionDecision == "deny"' >/dev/null 2>&1; then
    pass "state guard still denies the manifest the location guard allowed"
else
    fail "state guard did not deny target-state.md"
fi

# The Edit carrier reaches the same verdict as the apply-patch carrier.
EDIT_ALLOW="$(jq -nc --arg cwd "$GUARDED" --arg p "$GUARDED/scratch/note.md" '{
    cwd: $cwd, tool_name: "Edit",
    tool_input: {file_path: $p, old_string: "a", new_string: "b"}
}')"
EDIT_BLOCK="$(jq -nc --arg cwd "$GUARDED" --arg p "$GUARDED/src/app.py" '{
    cwd: $cwd, tool_name: "Edit",
    tool_input: {file_path: $p, old_string: "a", new_string: "b"}
}')"
assert_allow "Edit carrier allows an ignored target" "$EDIT_ALLOW"
assert_block "Edit carrier blocks a tracked target" "$EDIT_BLOCK"

NEVER_REPO="$TMP_BASE/never-policy-vault"
make_repo "$NEVER_REPO"
mkdir -p "$NEVER_REPO/.fno" "$NEVER_REPO/plans"
printf '[worktree]\npolicy = "never"\n' > "$NEVER_REPO/.fno/config.toml"
assert_allow \
    "canonical session can write a plan in a never-policy repo" \
    "$(payload "$LINK_CANONICAL" "*** Begin Patch
*** Add File: $NEVER_REPO/plans/example.md
*** End Patch")"

SPACE_REPO="$TMP_BASE/canonical with spaces"
make_repo "$SPACE_REPO"
assert_block "cwd containing spaces blocks correctly" "$(payload "$SPACE_REPO")"

NON_GIT="$TMP_BASE/not-a-repo"
mkdir -p "$NON_GIT"
assert_allow "non-git directory allows" "$(payload "$NON_GIT")"
assert_allow "missing cwd allows" '{}'
assert_allow "invalid cwd allows" "$(payload "$TMP_BASE/missing")"
assert_allow "malformed payload allows" 'not-json'

NO_PARSER_BIN="$TMP_BASE/no-parser-bin"
mkdir -p "$NO_PARSER_BIN"
ln -s "$(command -v bash)" "$NO_PARSER_BIN/bash"
ln -s "$(command -v cat)" "$NO_PARSER_BIN/cat"
# The caller PATH here carries no parser at all. The guard's own PATH
# bootstrap makes that survivable: python3 resolves from the system
# dirs, so the guard reaches its real verdict instead of failing open
# before the location check. "Missing parsers -> allow" is no longer
# reachable on a host with /usr/bin, so pin the rescue instead.
NO_PARSER_OUTPUT="$(payload "$CANONICAL" | PATH="$NO_PARSER_BIN" "$NO_PARSER_BIN/bash" "$GUARD")"
if printf '%s' "$NO_PARSER_OUTPUT" | jq -e '.decision == "block"' >/dev/null; then
    pass "PATH bootstrap finds a parser without caller parser dirs"
else
    fail "bootstrapped guard failed to reach a verdict: $NO_PARSER_OUTPUT"
fi

PYTHON_ONLY_BIN="$TMP_BASE/python-only-bin"
mkdir -p "$PYTHON_ONLY_BIN"
for command_name in bash cat dirname git head python3 sed; do
    command_path="$(command -v "$command_name")"
    if [[ "$command_name" == "python3" ]]; then
        command_path="$(python3 -c 'import sys; print(sys.executable)')"
    fi
    ln -s "$command_path" "$PYTHON_ONLY_BIN/$command_name"
done
PYTHON_ONLY_OUTPUT="$(payload "$CANONICAL" | PATH="$PYTHON_ONLY_BIN" "$PYTHON_ONLY_BIN/bash" "$GUARD")"
if printf '%s' "$PYTHON_ONLY_OUTPUT" | jq -e '
    .decision == "block"
    and .hookSpecificOutput.hookEventName == "PreToolUse"
    and .hookSpecificOutput.permissionDecision == "deny"
    and .hookSpecificOutput.permissionDecisionReason == .reason
' >/dev/null; then
    pass "python3 fallback blocks canonical main without jq"
else
    fail "python3 fallback did not block: $PYTHON_ONLY_OUTPUT"
fi

NO_HELPER_DIR="$TMP_BASE/no-helper"
mkdir -p "$NO_HELPER_DIR"
cp "$GUARD" "$NO_HELPER_DIR/guard.sh"
NO_HELPER_OUTPUT="$(payload "$CANONICAL" | bash "$NO_HELPER_DIR/guard.sh")"
if printf '%s' "$NO_HELPER_OUTPUT" | jq -e 'type == "object" and length == 0' >/dev/null; then
    pass "missing location helper allows"
else
    fail "missing helper did not allow: $NO_HELPER_OUTPUT"
fi

# An empty caller PATH must not leak noise into the guard's stderr: a preflight
# once read a dirname error there as a red push. Plain `env -i` does not
# reproduce: bash applies a default PATH, so PATH is pinned empty instead.
# FNO_TEST_HERMETIC survives the wipe on purpose: the smoke runner's state
# canary plants the checkout's .fno, and without the pin this bare-guard run
# appends a guard_decision row into it, failing the whole shard.
EMPTY_PATH_ERR="$TMP_BASE/empty-path-stderr"
EMPTY_PATH_OUTPUT="$(printf '{}' | env -i PATH= FNO_TEST_HERMETIC=1 /bin/bash "$GUARD" 2>"$EMPTY_PATH_ERR")"
EMPTY_PATH_RC=$?
if [[ $EMPTY_PATH_RC -eq 0 ]] \
    && [[ ! -s "$EMPTY_PATH_ERR" ]] \
    && printf '%s' "$EMPTY_PATH_OUTPUT" | jq -e 'type == "object" and length == 0' >/dev/null; then
    pass "empty PATH allows with clean stderr"
else
    fail "empty PATH run broke: rc=$EMPTY_PATH_RC stderr=$(cat "$EMPTY_PATH_ERR") output=$EMPTY_PATH_OUTPUT"
fi

# ── only a managed repo or a governed session is protected ───────────────────
PLAIN="$TMP_BASE/plain"
make_plain_repo "$PLAIN"
# session_payload CWD SESSION_ID FILE
session_payload() {
    jq -nc --arg cwd "$1" --arg sid "$2" --arg p "$3" '{
        cwd: $cwd, session_id: $sid, tool_name: "Edit",
        tool_input: {file_path: $p, old_string: "a", new_string: "b"}
    }'
}
ORDINARY="1a1a1a1a-0000-4000-8000-000000000001"
TARGET_SID="2b2b2b2b-0000-4000-8000-000000000002"
WORKER_SID="3c3c3c3c-0000-7000-8000-000000000003"
PI_SID="4d4d4d4d-0000-4000-8000-000000000004"

# A call that cannot be answered keeps the refusal, inside the bound.
printf '#!/usr/bin/env bash\nexit 2\n' > "$TMP_BASE/failing-agent"
# Only the guard's own question hangs: the location helper's `fno` call also
# resolves through FNO_AGENT_BIN.
printf '#!/usr/bin/env bash\n[[ "$1" == hook ]] || exit 2\nsleep 30\necho open\n' > "$TMP_BASE/hung-agent"
printf '#!/usr/bin/env bash\necho "$*" >> "%s"\necho deny\n' "$TMP_BASE/agent-calls" > "$TMP_BASE/logging-agent"
chmod +x "$TMP_BASE/failing-agent" "$TMP_BASE/hung-agent" "$TMP_BASE/logging-agent"
PLAIN_EDIT="$(session_payload "$PLAIN" "$ORDINARY" "$PLAIN/README.md")"
FNO_AGENT_BIN="$TMP_BASE/failing-agent" assert_block "a failing fno-agent keeps the refusal" "$PLAIN_EDIT"
started=$SECONDS
FNO_AGENT_BIN="$TMP_BASE/hung-agent" assert_block "a hung fno-agent keeps the refusal" "$PLAIN_EDIT"
if (( SECONDS - started < 20 )); then
    pass "the hung call is bounded"
else
    fail "the hung call ran $((SECONDS - started))s"
fi

# The question costs a process only once a target looks unsafe.
FNO_AGENT_BIN="$TMP_BASE/logging-agent" assert_allow "own worktree edit allows" \
    "$(session_payload "$LINKED" "$ORDINARY" "$LINKED/README.md")"
if [[ ! -e "$TMP_BASE/agent-calls" ]]; then
    pass "own worktree edit starts no fno-agent"
else
    fail "own worktree edit asked: $(cat "$TMP_BASE/agent-calls")"
fi
FNO_AGENT_BIN="$TMP_BASE/logging-agent" assert_block "protected edit asks and obeys deny" "$PLAIN_EDIT"
[[ -s "$TMP_BASE/agent-calls" ]] && pass "protected edit asked" || fail "protected edit never asked"

# A registered worktree nested in the checkout owns its files.
NESTED="$TMP_BASE/nested-main"
make_repo "$NESTED"
git -C "$NESTED" worktree add -q "$NESTED/.claude/worktrees/w1" -b feature/nested
NESTED_WT="$NESTED/.claude/worktrees/w1"
assert_allow "nested worktree session edits its own file" \
    "$(session_payload "$NESTED_WT" "$ORDINARY" "$NESTED_WT/README.md")"
assert_allow "canonical session edits a nested worktree file" \
    "$(session_payload "$NESTED" "$ORDINARY" "$NESTED_WT/new.txt")"
assert_block "nested worktree session cannot edit the checkout" \
    "$(session_payload "$NESTED_WT" "$ORDINARY" "$NESTED/README.md")"
assert_block "nested worktree git pointer stays refused" \
    "$(session_payload "$NESTED_WT" "$ORDINARY" "$NESTED_WT/.git")"

# The session-start note follows the same answer. Only the legs under test are
# copied: every other sub-hook is skipped when its file is absent.
BUNDLE="$TMP_BASE/bundle"
mkdir -p "$BUNDLE/hooks/helpers" "$BUNDLE/scripts/lib"
cp "$REPO_ROOT/hooks/session-start.sh" "$BUNDLE/hooks/"
cp -R "$REPO_ROOT/hooks/lib" "$BUNDLE/hooks/"
cp "$REPO_ROOT/hooks/helpers/check-impl-location.sh" "$BUNDLE/hooks/helpers/"
cp "$REPO_ROOT/scripts/lib/with-timeout.sh" "$BUNDLE/scripts/lib/"
note_of() {
    (cd "$1" && printf '{"cwd":"%s","session_id":"%s"}' "$1" "$ORDINARY" \
        | FNO_PLATFORM=codex FNO_AGENT_BIN="$2" bash "$BUNDLE/hooks/session-start.sh" 2>/dev/null)
}
[[ "$(note_of "$PLAIN" "$TMP_BASE/failing-agent")" == *'You are on canonical'* ]] \
    && pass "session start keeps the note when nothing answers" || fail "note lost with no answer"

# These need the built binary's own answer.
AGENT_BIN="${FNO_AGENT_BIN:-$REPO_ROOT/crates/fno-agent/target/debug/fno-agent}"
if [[ ! -x "$AGENT_BIN" ]]; then
    # CI builds it first, so a missing binary there is a fault, not a skip.
    if [[ -n "${CI:-}" ]]; then
        fail "no built fno-agent at $AGENT_BIN"
    else
        printf '  SKIP: no built fno-agent at %s\n' "$AGENT_BIN"
    fi
else
    export FNO_AGENT_BIN="$AGENT_BIN"
    assert_allow "unmanaged repo on main allows an ordinary session" "$PLAIN_EDIT"
    [[ "$(note_of "$PLAIN" "$AGENT_BIN")" != *'You are on canonical'* ]] \
        && pass "session start is silent in an unmanaged repo" || fail "note in an unmanaged repo"
    [[ "$(note_of "$CANONICAL" "$AGENT_BIN")" == *'You are on canonical'* ]] \
        && pass "session start keeps the note in a managed repo" || fail "note lost in a managed repo"

    mkdir -p "$FNO_AGENT_HOME/sessions/claude/$TARGET_SID" "$FNO_AGENT_HOME/sessions/pi/$PI_SID"
    printf 'prompt:target\n' > "$FNO_AGENT_HOME/sessions/claude/$TARGET_SID/joined"
    printf 'prompt:target\n' > "$FNO_AGENT_HOME/sessions/pi/$PI_SID/joined"
    assert_block "target session is refused in an unmanaged repo" \
        "$(session_payload "$PLAIN" "$TARGET_SID" "$PLAIN/README.md")"
    FNO_HOOK_HARNESS=pi assert_block "hosted target session is refused" \
        "$(session_payload "$PLAIN" "$PI_SID" "$PLAIN/README.md")"

    # The store's own version: an older one is refused as a raise, and then no
    # worker row exists.
    version="$(REGISTRY_SEED_BIN="$AGENT_BIN" registry_cat "$FNO_AGENT_HOME/registry.json" | jq -r .schema_version)"
    row="$(jq -nc --argjson v "$version" --arg sid "$WORKER_SID" --arg cwd "$PLAIN" --arg log "$TMP_BASE/w.log" '
        {schema_version: $v, agents: [{name: "w", status: "live", node: "x-0001",
         cwd: $cwd, log_path: $log, created_at: "1970-01-01T00:00:00Z", session_id: $sid,
         harness: "codex", harness_session_id: $sid, aliases: ["w"]}]}')"
    if printf '%s\n' "$row" | REGISTRY_SEED_BIN="$AGENT_BIN" registry_seed "$FNO_AGENT_HOME/registry.json"; then
        assert_block "worker session is refused in an unmanaged repo" \
            "$(session_payload "$PLAIN" "$WORKER_SID" "$PLAIN/README.md")"
    else
        fail "worker registry seed at schema_version '$version'"
    fi

    BROKEN="$TMP_BASE/broken-config"
    make_plain_repo "$BROKEN"
    mkdir -p "$BROKEN/.fno"
    printf 'not = [ toml\n' > "$BROKEN/.fno/config.toml"
    BROKEN_EDIT="$(session_payload "$BROKEN" "$ORDINARY" "$BROKEN/README.md")"
    assert_block "unreadable config refuses" "$BROKEN_EDIT"
    [[ "$(run_guard "$BROKEN_EDIT" | jq -r .reason)" == *'.fno/config.toml'* ]] \
        && pass "the refusal names the unreadable file" || fail "refusal does not name the file"
    # Its own state root: a store that already imported never rereads the file.
    mkdir -p "$TMP_BASE/bad/agents"
    printf '{not json\n' > "$TMP_BASE/bad/agents/registry.json"
    FNO_AGENT_HOME="$TMP_BASE/bad/agents" assert_block \
        "an unloadable registry refuses a worker" \
        "$(session_payload "$PLAIN" "$WORKER_SID" "$PLAIN/README.md")"
    unset FNO_AGENT_BIN
fi

printf '\n=== Results: %d passed, %d failed ===\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
