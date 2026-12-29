#!/usr/bin/env bash
# test-context-nudge-team-shape.sh - Stop hook: the orphan nudge can detect the
# team option once the manifest carries a shape.
#
#   AC8  promoted + live spawned workers + shape: team -> no orphan nudge, no
#        lead_orphan_block event
#   AC9  shape: pass -> the nudge fires and option 1 names the command
#   AC10 no manifest (or one without a shape) -> the nudge fires
#   AC11 the manifest sits only in the role ROW's cwd space -> no nudge
#   AC12 shape: team + the manifest-path call slowed past any hook budget ->
#        still no orphan nudge (the pre-fix budgeted subprocess read lost the
#        race twice under fleet load and a teamed lead got the block)
#
# Drives the REAL hook against the REAL checkout fno build (same sandbox shape
# as test-context-nudge.sh). A missing build is a HARD FAIL here, not a skip,
# for the same reason as its sibling suite.
set -uo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOOK="$REPO_ROOT/hooks/context-nudge.sh"
SCOPE="x-test-epic"
LEAD_SID="lead-team-shape-sid"

pass=0
fail=0
ok()   { echo "PASS: $1"; pass=$((pass+1)); }
bad()  { echo "FAIL: $1"; fail=$((fail+1)); }
assert_contains() { [[ "$2" == *"$3"* ]] && ok "$1" || bad "$1 (needle='$3' not in output)"; }
assert_absent()   { [[ "$2" != *"$3"* ]] && ok "$1" || bad "$1 (unexpected '$3')"; }

# The checkout's builds. Spell the binary paths contiguously: the smoke runner
# greps this file for `target/debug/fno-agent` to decide whether selecting
# this harness must carry the cargo build step, and a split spelling selects
# the harness without its build.
FRONT_BIN="$REPO_ROOT/crates/fno/target/debug/fno"
AGENTS_BIN="$REPO_ROOT/crates/fno-agent/target/debug/fno-agent"
AGENTS_BIN_DIR="$REPO_ROOT/crates/fno-agent/target/debug"
if [ ! -x "$FRONT_BIN" ] || [ ! -x "$AGENTS_BIN" ]; then
  echo "FAIL: this suite needs the checkout builds $FRONT_BIN and $AGENTS_BIN." >&2
  echo "      Fix: (cd crates/fno && cargo build --bin fno) && (cd crates/fno-agent && cargo build --bins)" >&2
  exit 1
fi
BINDIR="$(mktemp -d)"
printf '#!/usr/bin/env bash\nexec "%s" "$@"\n' "$FRONT_BIN" > "$BINDIR/fno"
chmod +x "$BINDIR/fno"
export PATH="$BINDIR:$AGENTS_BIN_DIR:$PATH"
export REGISTRY_SEED_BIN="$AGENTS_BIN"
source "$REPO_ROOT/tests/helpers/registry-seed.sh"
# Seed at this writer's schema. HOME is the sandbox, so this IS the shared
# registry, and a source-built writer refuses to raise it from an older one.
# The schema version's owner is the canonical TOML (crates/fno-agent); the
# Python constant's module is deleted.
REG_V="$(sed -n 's/^version = //p' "$REPO_ROOT/crates/fno-agent/src/registry_schema.toml" | tr -d ' ')"
export REG_V

SBX="$(mktemp -d)"
trap 'rm -rf "$SBX" "$BINDIR"' EXIT
mkdir -p "$SBX/.fno/agents" "$SBX/.fno/state/latches"
printf 'schema_version: 1\nconfig:\n  state_dir: %s/.fno/\n' "$SBX" > "$SBX/.fno/settings.yaml"
touch "$SBX/.fno/.path-migration-done"
printf '[target.handoff]\nlead_used_pct_trigger = 40\nused_pct_trigger = 50\n' > "$SBX/.fno/config.toml"
export FNO_CONFIG="$SBX/.fno/settings.yaml"
export HOME="$SBX"
export FNO_AGENT_HOME="$SBX/.fno/agents"
# The smoke runner pins FNO_SPACES_DIR, which the hook's resolver reads before
# HOME; pin it into the sandbox so space_leads and the hook agree.
export FNO_SPACES_DIR="$SBX/.fno/spaces"
export FNO_REPO_ROOT="$SBX"
unset CODEX_THREAD_ID CLAUDE_CODE_SESSION_ID CODEX_SESSION_ID GEMINI_SESSION_ID OPENCODE_SESSION_ID CLAUDE_SESSION_ID
export CLAUDE_CODE_SESSION_ID="$LEAD_SID"
cd "$SBX"

# A promoted lead with two live spawned workers: the exact shape the orphan
# check exists for. liveness_measured_at is generated HERE, at fixture-write
# time: SERVED_LIVENESS_MAX_AGE_SECS is 120, so a hardcoded stamp would age
# past the window and the suite would turn red on a clock, not on a defect.
FRESH_TS="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
jq -n --arg ts "$FRESH_TS" '{schema_version: ($ENV.REG_V|tonumber), agents: ([
  {name:"lead-team", harness:"claude", cwd:"'"$SBX"'", log_path:"/tmp/k", status:"live",
   short_id:"'"$LEAD_SID"'", harness_session_id:"'"$LEAD_SID"'",
   role_level:1, role_scope:"'"$SCOPE"'", role_grantor:"human"},
  {name:"team-a", harness:"claude", cwd:"/tmp", log_path:"/tmp/a", status:"live",
   short_id:"a", spawned_by_session:"'"$LEAD_SID"'", liveness:"alive", liveness_measured_at:$ts},
  {name:"team-b", harness:"claude", cwd:"/tmp", log_path:"/tmp/b", status:"live",
   short_id:"b", spawned_by_session:"'"$LEAD_SID"'", liveness:"alive", liveness_measured_at:$ts}
])}' | registry_seed "$SBX/.fno/agents/registry.json"

# Above the lead trigger so the general context nudge fires: its presence is
# the positive control that the hook RAN in the silent case, separating "team
# resolved it" from "nothing happened".
jq -nc '{type:"assistant",message:{model:"claude-sonnet-4-6",usage:{input_tokens:600000,cache_creation_input_tokens:0,cache_read_input_tokens:0}}}' > "$SBX/t.jsonl"
payload() {
  jq -nc --arg t "$SBX/t.jsonl" --arg s "$LEAD_SID" \
    '{session_id:$s, transcript_path:$t, cwd:"/repo", hook_event_name:"Stop", stop_hook_active:false}'
}
run_hook() {
  rm -f "$SBX/.fno/state/latches"/.context-nudge-* 2>/dev/null
  local pfx="${2:-}"
  OUT=$(printf '%s' "$1" | PATH="${pfx:+$pfx:}$PATH" bash "$HOOK" 2>/dev/null); RC=$?
}
# shellcheck source=scripts/lib/store-bin.sh
source "$REPO_ROOT/scripts/lib/store-bin.sh"
# The sandbox's own project journal, where the nudge writer lands. The smoke
# runner pins FNO_EVENTS_PATH to a journal outside this sandbox, and the
# resolver honors that pin while the writer does not.
JOURNAL=$(cd "$SBX" && env -u FNO_EVENTS_PATH "$AGENTS_BIN" state path events)
events_has() { "$ROWS_BIN" doctor event rows --events "$JOURNAL" 2>/dev/null | jq -r '.[]' 2>/dev/null | grep -q "\"type\":\"$1\""; }
reset_events() {
  local store root
  store=$("$ROWS_BIN" doctor event rows --events "$JOURNAL" --store-path-only | jq -er '.store') || return 1
  root=$(cd "$SBX" && pwd -P)
  [[ "$store" == "$root/"* ]] || { bad "event reset escaped its sandbox"; return 1; }
  rm -f "$JOURNAL" "$store" "$store-wal" "$store-shm"
}

# The hook reads the manifest from the role row's cwd space: the resolver
# keys the row, so the fixture computes the same root the resolver makes,
# with the same shim + env rather than re-deriving the slug here.
space_leads() {  # space_leads <dir> - the leads dir of <dir>'s space
  # The space resolver's rule: the canonical repo root (the first `git
  # worktree list` row), else the dir itself, with every / swapped for -,
  # under <state_dir>/spaces. The resolver canonicalizes before it slugs
  # (paths.rs), and darwin's mktemp lands under the /var symlink, so the
  # fixture canonicalizes the same way or the hook reads a leads dir the
  # fixture never wrote.
  local root
  root="$(git -C "$1" worktree list --porcelain 2>/dev/null | awk 'NR==1{sub(/^worktree /,"");print}')"
  [ -n "$root" ] || root="$1"
  root="$(cd "$root" && pwd -P)"
  printf '%s/.fno/spaces/%s/leads\n' "$SBX" "${root//\//-}"
}
LEADS_DIR="$(space_leads "$SBX")"
mkdir -p "$LEADS_DIR"
write_shape() {  # write_shape <shape|none|garbage>
  local _path="$LEADS_DIR/$SCOPE.md"
  rm -f "$_path"
  case "$1" in
    none) ;;
    garbage) printf 'not frontmatter at all\n' > "$_path" ;;
    *) printf -- '---\nscope: %s\nshape: %s\nharness_session_id: %s\n---\n' "$SCOPE" "$1" "$LEAD_SID" > "$_path" ;;
  esac
}

# === AC9: shape pass -> the nudge fires, option 1 names the command ==============
reset_events
write_shape pass
run_hook "$(payload)"
assert_contains "AC9: orphan nudge fires on shape: pass" "$OUT" "2 worker(s) you spawned are still alive"
assert_contains "AC9: option 1 names the shape command" "$OUT" "fno agent hq chart shape team"
events_has lead_orphan_block && ok "AC9: lead_orphan_block event written" || bad "AC9: no lead_orphan_block event"

# === AC10: no manifest -> the nudge fires (read failure never clears) =========
reset_events
write_shape none
run_hook "$(payload)"
assert_contains "AC10: no manifest -> nudge fires" "$OUT" "still alive"
events_has lead_orphan_block && ok "AC10: lead_orphan_block event written" || bad "AC10: no lead_orphan_block event"

# === AC10b: a manifest with no shape line is not a team ======================
reset_events
printf -- '---\nscope: %s\nharness_session_id: %s\n---\n' "$SCOPE" "$LEAD_SID" > "$LEADS_DIR/$SCOPE.md"
run_hook "$(payload)"
assert_contains "AC10b: shapeless manifest -> nudge fires" "$OUT" "still alive"

# === AC8: shape team -> silent, and the hook demonstrably ran ================
reset_events
write_shape team
run_hook "$(payload)"
assert_absent "AC8: no orphan reason on shape: team" "$OUT" "you spawned are still alive"
events_has lead_orphan_block && bad "AC8: lead_orphan_block event written anyway" || ok "AC8: no lead_orphan_block event"
assert_contains "AC8 positive control: the hook ran (context nudge fired)" "$OUT" '"decision":"block"'

# === AC12: the shape read survives the budget race ===========================
# The pre-fix resolver ran `fno agent hq chart manifest-path` under the hook
# budget; under fleet load the call lost the race twice and a
# teamed lead whose manifest said team got the orphan block. Resolution 1 now
# computes the manifest path from the role row in-process, so the hook makes
# no manifest-path call at all: slowing that call past any budget (30s against
# a 1-3s budget) must not change the answer. Reverting Resolution 1 to a
# budgeted subprocess turns this red. Runs at the AC8 state (workers alive,
# shape team), because a dead-worker registry would skip the orphan check
# entirely and the case would pass without exercising Resolution 1.
reset_events
write_shape team
SLOW_BINDIR="$(mktemp -d)"
printf '#!/usr/bin/env bash\nif [[ "$*" == *"manifest-path"* ]]; then sleep 30; fi\nexec "%s" "$@"\n' "$FRONT_BIN" > "$SLOW_BINDIR/fno"
chmod +x "$SLOW_BINDIR/fno"
run_hook "$(payload)" "$SLOW_BINDIR"
rm -rf "$SLOW_BINDIR"
assert_absent "AC12: no orphan block with the manifest-path call slowed past any budget" "$OUT" "you spawned are still alive"
events_has lead_orphan_block && bad "AC12: lead_orphan_block event written anyway" || ok "AC12: no lead_orphan_block event"
assert_contains "AC12 positive control: the hook ran (context nudge fired)" "$OUT" '"decision":"block"'

# AC8 negative control for the control: with no ALIVE workers at all (both rows
# read a confidently-dead served liveness, fresh basis - not merely unresolved,
# which would fire the unknown-count branch instead) the same promoted session
# emits no orphan block even at shape pass - proving the team branch is what
# silenced it above, not some earlier gate.
reset_events
write_shape pass
DEAD_TS="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
jq --arg ts "$DEAD_TS" \
  '.agents |= map(if .name == "team-a" or .name == "team-b" then .liveness = "dead" | .liveness_measured_at = $ts else . end)' \
  <(registry_cat "$SBX/.fno/agents/registry.json") | registry_seed "$SBX/.fno/agents/registry.json"
run_hook "$(payload)"
assert_absent "AC8 control: dead workers never orphan-block" "$OUT" "you spawned are still alive"

# === AC11: the manifest only in the role ROW's cwd space -> no nudge ========
# The lead's row cwd is a repo dir its shell no longer stands in: the resolver
# must key the row, not the hook's own cwd. The repo space holds the team
# manifest; the shell's space holds none.
reset_events
KINGREPO="$SBX/kingrepo"
mkdir -p "$KINGREPO"
KINGREPO_LEADS="$(space_leads "$KINGREPO")"
mkdir -p "$KINGREPO_LEADS"
FRESH_TS2="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
jq --arg ts "$FRESH_TS2" --arg cwd "$KINGREPO" \
  '.agents |= map(if .name == "lead-team" then .cwd = $cwd | .liveness_measured_at = $ts
                  elif .name == "team-a" or .name == "team-b" then .liveness = "alive" | .liveness_measured_at = $ts
                  else . end)' \
  <(registry_cat "$SBX/.fno/agents/registry.json") | registry_seed "$SBX/.fno/agents/registry.json"
rm -f "$LEADS_DIR/$SCOPE.md"
printf -- '---\nscope: %s\nshape: team\nharness_session_id: %s\n---\n' "$SCOPE" "$LEAD_SID" > "$KINGREPO_LEADS/$SCOPE.md"
run_hook "$(payload)"
assert_absent "AC11: no orphan reason with the manifest only in the row-cwd space" "$OUT" "you spawned are still alive"
events_has lead_orphan_block && bad "AC11: lead_orphan_block event written anyway" || ok "AC11: no lead_orphan_block event"
assert_contains "AC11 positive control: the hook ran (context nudge fired)" "$OUT" '"decision":"block"'

echo
if [ "$fail" -eq 0 ]; then
  echo "team-shape: ALL PASS ($pass)"
  exit 0
fi
echo "team-shape: $fail FAIL ($pass passed)"
exit 1
