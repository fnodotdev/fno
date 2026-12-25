#!/usr/bin/env bash
# `fno do target start` in a worktree whose manifest names a dead session.
#
# The successor must end with a manifest and a claim that both name it, with no
# manual claim or archive step. A predecessor that can still return keeps its
# tree: the refusal names it and the manifest bytes do not change.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
FNO="$REPO_ROOT/crates/fno/target/debug/fno"
[[ -x "$FNO" ]] || FNO="$(command -v fno)"
TMP="$(cd "$(mktemp -d -t rebind-manifest.XXXXXX)" && pwd -P)"
trap 'rm -rf "$TMP"' EXIT

ME=11111111-0000-4000-8000-000000000001
DEAD=22222222-0000-4000-8000-000000000002
export HOME="$TMP/home" CLAUDE_CODE_SESSION_ID="$ME" FNO_WORKER_NAME=t-me
export FNO_TRACKER_BACKEND=graph
unset FNO_CONFIG FNO_STATE_DIR FNO_SPACES_DIR FNO_CLAIMS_ROOT FNO_EVENTS_PATH FNO_REPO_ROOT \
    FNO_NODE_CLAIM_HOLDER FNO_AGENTS_HOME TARGET_SESSION_ID CODEX_THREAD_ID CLAUDE_CONFIG_DIR
mkdir -p "$HOME/.fno/agents" "$TMP/bin"

# The session list start reads. CLAUDE_LIST=fail makes the read fail.
cat > "$TMP/bin/claude" <<'MOCK'
#!/usr/bin/env bash
[[ "${CLAUDE_LIST:-}" == fail ]] && exit 1
echo '[]'
MOCK
# A parent whose argv reads like a claimed spare: a claude session with no
# durable pid, which is what a first-launch thread worker runs under.
cat > "$TMP/bin/as-spare" <<'MOCK'
#!/usr/bin/env bash
"$1" do target start "$2"
exit $?
MOCK
chmod +x "$TMP/bin/claude" "$TMP/bin/as-spare"
export PATH="$TMP/bin:$PATH"

PASS=0
FAIL=0
pass() { echo "  PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL + 1)); }

git init -q -b main "$TMP/repo"
cd "$TMP/repo" || exit 1
git config user.email t@example.com
git config user.name t
echo base > work.txt
git add work.txt
git commit -qm base
git clone -q --bare "$TMP/repo" "$TMP/origin.git"
git remote add origin "$TMP/origin.git"
git fetch -q origin
printf '{"entries": []}\n' | python3 "$REPO_ROOT/tests/py/fixtures/graph_seed.py" "$HOME/.fno/graph.json"
filed="$("$FNO" backlog idea "a node whose worker died" --audience internal \
    --why "resume the work it left" --done-means "the manifest names its successor" \
    --difficulty low --no-epic "a fixture stands alone" 2>&1)"
NODE="$(grep -oE '[a-z]+-[0-9a-f]{4,8}' <<<"$filed" | head -1)"
git worktree add -q "$TMP/wt" -b "feature/$NODE-work"
cd "$TMP/wt" || exit 1
MANIFEST="$("$FNO" agent internal target state path target-state 2>/dev/null)"
if [[ -z "$NODE" || -z "$MANIFEST" ]]; then
    echo "  FAIL: fixture: node='$NODE' manifest='$MANIFEST' ($filed)"
    exit 1
fi
mkdir -p "$(dirname "$MANIFEST")"

holder() { "$FNO" agent claim status "node:$NODE" 2>/dev/null | sed -n 's/.*"holder": "\(.*\)".*/\1/p'; }

transcript() { # <timestamp of its last entry>
    mkdir -p "$HOME/.claude/projects/wt"
    printf '{"type":"user","timestamp":"%s","message":{"role":"user","content":"go"}}\n' "$1" \
        > "$HOME/.claude/projects/wt/$DEAD.jsonl"
}

open_watch() { # the dead session declares a watch that ends in an hour
    printf '{"ts":"%s","type":"loop_check_watch_idle","source":"hook","data":{"session_id":"%s","harness":"claude","node":"%s","blocker":"ci","expires_at_ms":%s000}}\n' \
        "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$DEAD" "$NODE" "$(($(date +%s) + 3600))" >> "$HOME/.fno/events.jsonl"
    sleep 1
}

# A read copies journal rows into events.db, so an emptied journal alone leaves
# the last case's watch open.
clear_events() {
    local journal="$HOME/.fno/events.jsonl" store
    rm -f "$journal"
    store="$("$FNO" doctor event rows --events "$journal" --store-path-only 2>/dev/null | jq -r '.store // empty')"
    if [[ "$store" != "$HOME"/* ]]; then
        echo "  FAIL: fixture: event store '$store' is outside $HOME"
        exit 1
    fi
    rm -f "$store" "$store-wal" "$store-shm"
}

# reset <claim holder or empty>: a dead session's manifest, a clean tree, a
# transcript long quiet, and no watch.
reset() {
    cat > "$MANIFEST" <<EOF
---
fno_id: run-of-the-dead
session_id: run-of-the-dead
harness: claude
harness_session_id: $DEAD
claude_session_id: $DEAD
codex_thread_id: null
owner_pid: 999999
owner_started_at: 2026-01-01T00:00:00Z
auto_merge_approved: false
---
target_claim_key: "node:$NODE"
target_claim_holder: "target-session:$DEAD"
target_claim_ttl: "2h"
graph_node_id: $NODE
EOF
    git checkout -q work.txt
    clear_events
    transcript 2026-01-01T00:00:00Z
    "$FNO" agent claim release "node:$NODE" --force -R fixture >/dev/null 2>&1
    if [[ -n "$1" ]]; then
        "$FNO" agent claim acquire "node:$NODE" --holder "$1" --ttl 15m --pid-unavailable >/dev/null 2>&1
    fi
}

spare() { (exec -a claude bash "$TMP/bin/as-spare" "$FNO" "$NODE" --bg-spare "$TMP/x.sock") 2>&1; }
durable() { FNO_SESSION_PID=$$ FNO_SESSION_HARNESS=claude "$FNO" do target start "$NODE" 2>&1; }

rebinds() { # <label> <spare|durable>
    local out
    out="$("$2")"
    if grep -q "^harness_session_id: $ME\$" "$MANIFEST" \
        && grep -q "^target_claim_holder: \"target-session:$ME\"\$" "$MANIFEST" \
        && grep -q '^auto_merge_approved: false$' "$MANIFEST" \
        && [[ "$(holder)" == "target-session:$ME" ]]; then
        pass "$1"
    else
        fail "$1: holder=$(holder) out=$out"
    fi
}

refuses() { # <label> <text the refusal carries>
    local before out rc=0
    before="$(cat "$MANIFEST")"
    out="$(spare)" || rc=$?
    if [[ $rc -ne 0 && "$out" == *"$2"* && "$(cat "$MANIFEST")" == "$before" \
        && "$(holder)" != "target-session:$ME" ]]; then
        pass "$1"
    else
        fail "$1: rc=$rc holder=$(holder) out=$out"
    fi
}

# --- the successor takes the manifest ----------------------------------------
reset "spawn-handover:t-me"
rebinds "a launch claim becomes the session's, without a durable pid" spare
if grep -q '^owner_pid: null$' "$MANIFEST"; then
    pass "a session with no durable pid leaves no pid behind"
else
    fail "owner_pid: $(grep '^owner_pid' "$MANIFEST")"
fi

reset "target-session:$ME"
rebinds "a session claim rebinds, without a durable pid" spare

reset "spawn-handover:t-me"
rebinds "a launch claim becomes the session's, with a durable pid" durable

reset ""
echo "uncommitted" >> work.txt
rebinds "a dirty tree whose session is gone is taken over" spare
if grep -q uncommitted work.txt; then
    pass "the uncommitted work survives the takeover"
else
    fail "the takeover lost the uncommitted work"
fi

# A clean tree has no unfinished edits to lose, so nothing about its last
# session holds it. Its unpushed commits stay on the branch.
reset ""
git commit -q --allow-empty -m "unpushed work"
unpushed="$(git rev-parse HEAD)"
open_watch
rebinds "a clean tree with a free claim is taken over, open watch or not" spare
if [[ "$(git rev-parse HEAD)" == "$unpushed" && "$(git rev-list --count origin/main..HEAD)" == 1 ]]; then
    pass "the unpushed commit survives the takeover"
else
    fail "HEAD moved from $unpushed to $(git rev-parse HEAD)"
fi

# --- a predecessor that can return keeps its tree ----------------------------
reset "spawn-handover:t-other"
refuses "another worker's launch claim is not taken" "t-other"

reset ""
echo "uncommitted" >> work.txt
transcript "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
refuses "a transcript that just moved holds the tree" "session $DEAD, and its transcript moved"

reset ""
echo "uncommitted" >> work.txt
open_watch
refuses "an open watch holds the tree, however old the transcript" "open watch"

reset ""
echo "uncommitted" >> work.txt
printf '{"ts":"%s","type":"loop_check_question_gate","source":"hook","data":{"session_id":"%s","gate":"person_park","held":["lead"],"node":"%s"}}\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$DEAD" "$NODE" >> "$HOME/.fno/events.jsonl"
sleep 1
refuses "a person park holds the tree, however old the transcript" "parked on a person"

reset ""
echo "uncommitted" >> work.txt
export CLAUDE_LIST=fail
refuses "a session list that cannot be read holds the tree" "could not be read"
unset CLAUDE_LIST

# --- the receipt's path ------------------------------------------------------
reset ""
out="$(spare)"
if grep -qE '^path: +full, because another session worked in this tree$' <<<"$out"; then
    pass "a takeover takes the full path"
else
    fail "takeover path: $out"
fi

# A size S node takes the short path, and its size stays out of the manifest.
# Init turns size S into no_external, and the stop gate then skips outside
# reviews. The init helper calls both binaries by name, and CI has neither on
# PATH, so this case names the build under test.
source "$REPO_ROOT/hooks/lib/agents-bin.sh"
AGENT="${FNO_AGENT_BIN:-$(fno_agent_bin "$REPO_ROOT")}"
printf '#!/usr/bin/env bash\nexec "%s" "$@"\n' "$FNO" > "$TMP/bin/fno"
printf '#!/usr/bin/env bash\nexec "%s" "$@"\n' "$AGENT" > "$TMP/bin/fno-agent"
chmod +x "$TMP/bin/fno" "$TMP/bin/fno-agent"
filed="$("$FNO" backlog idea "a small edit to one named file" --audience internal \
    --why "a short task" --done-means "work.txt holds the new line" --size S \
    --description "Add one line to work.txt." --difficulty low --separate \
    --no-epic "a fixture stands alone" 2>&1)"
NODE="$(grep -oE '[a-z]+-[0-9a-f]{4,8}' <<<"$filed" | head -1)"
git worktree add -q "$TMP/small" -b "feature/$NODE-work" origin/main
cd "$TMP/small" || exit 1
size="$("$FNO" backlog get "$NODE" --field size 2>/dev/null)"
out="$(CLAUDE_PLUGIN_ROOT="$REPO_ROOT" durable)"
MANIFEST="$("$FNO" agent internal target state path target-state 2>/dev/null)"
if [[ "$size" == S ]] && grep -qE '^path: +small: read references/small-path.md' <<<"$out" \
    && grep -qE '^target_size: *$' "$MANIFEST" && grep -q '^no_external: false$' "$MANIFEST"; then
    pass "a size S node starts small, and its size never reaches init"
else
    fail "small start: size=$size manifest=$(grep -E '^(target_size|no_external):' "$MANIFEST" 2>&1) out=$out"
fi

echo
echo "Results: $PASS passed, $FAIL failed"
[[ $FAIL -eq 0 ]]
