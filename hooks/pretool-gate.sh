#!/usr/bin/env bash
# fno hook: PreToolUse - every native guard in one process
# PreToolUse: `fno agent hook gate` runs the write gate, the lead guard, the
# rules, the Bash guard chain, the effect, send-message and subagent-worktree
# guards, the session-state report and the control-mail drain in one
# process, and prints one merged answer (crates/fno-agent/src/runtime/hook/gate.rs).
# They were six hook processes per Bash call, each a bash start plus a
# binary start.
#
# Hot path: stdin rides the read builtin and PATH resolution never forks.
# Never exec a candidate blindly: an old build answers "unknown command:
# hook", and a nonzero PreToolUse refuses every tool in the session. Run
# each, deployed binary first; relay only exit 0. If nothing can answer,
# the write gate's posture holds: a payload naming a protected state file
# fails CLOSED, everything else fails open.
stdin=
IFS= read -r -d '' stdin || true
root="$(cd -- "${0%/*}/.." && pwd)"
bins=()
[[ -n "${FNO_AGENT_BIN:-}" ]] && bins+=("$FNO_AGENT_BIN")
[[ -n "${FNO_AGENT_FRONT:-}" ]] && bins+=("$FNO_AGENT_FRONT")
IFS=: read -ra path_dirs <<<"$PATH"
for dir in "${path_dirs[@]}"; do
    # An empty PATH segment means the cwd, as command -v read it.
    dir="${dir:-.}"
    [[ -x "$dir/fno-agent" ]] && { bins+=("$dir/fno-agent"); break; }
done
bins+=("$PWD"/crates/fno-agent/target/release/fno-agent \
    "$PWD"/crates/fno-agent/target/debug/fno-agent)
for bin in "${bins[@]}"; do
    [[ -x "$bin" ]] || continue
    if out="$(FNO_HOOK_PLUGIN_ROOT="$root" "$bin" hook gate <<<"$stdin")"; then
        printf '%s\n' "$out"
        exit 0
    fi
done
echo "pretool-gate: no fno-agent could answer the hook entry" >&2
# No binary means `fno agent hook gate` never ran, so the two write guards it
# folds in (worktree-write-protect, plan-location-guard) never ran either -
# hooks.json no longer registers them on their own for Claude. Run them
# directly here, bash-only, so a machine with no fno-agent binary at all
# keeps the same protection a built one gives, not a silent gap.
#
# Each guard runs only for the SAME tools gate.rs's chain() gives it - a
# Read, Glob or Bash call carries no write target, but both guards' own
# cwd-fallback reads an UNRECOGNIZED payload as "no object named, so judge
# the whole cwd", which blocks a plain `ls` on canonical main exactly like
# an edit. That fallback exists for a real Edit/Write whose target this
# guard's own parser could not name - it was never meant to fire on a tool
# that carries no write target to begin with. Without `jq`, tool_name cannot
# be read at all, so neither guard runs: an unrecognized tool is not a safe
# default to run a write guard against.
fallback_tool=""
if command -v jq >/dev/null 2>&1; then
    fallback_tool="$(printf '%s' "$stdin" 2>/dev/null | jq -r '.tool_name // empty' 2>/dev/null)"
fi
run_fallback_guard() {
    local script="$root/hooks/$1" out
    [[ -f "$script" ]] || return 0
    out="$(printf '%s' "$stdin" 2>/dev/null | bash "$script" 2>/dev/null)" || return 0
    case "$out" in
        *'"decision"'*'"block"'*)
            printf '%s\n' "$out"
            exit 0
            ;;
    esac
}
case "$fallback_tool" in
    Edit|Write) run_fallback_guard worktree-write-protect.sh ;;
esac
[[ "$fallback_tool" == "Write" ]] && run_fallback_guard plan-location-guard.sh
case "$stdin" in
    *graph.json*|*target-state.md*|*graph.db*|*.fno/artifacts/*)
        printf '%s\n' '{"decision":"block","reason":"graph-write-protect: no fno-agent binary available to parse a payload referencing a protected state file; blocking fail-closed. Install fno (it ships fno-agent).","hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"graph-write-protect: no fno-agent binary available to parse a payload referencing a protected state file; blocking fail-closed. Install fno (it ships fno-agent)."}}'
        exit 0
        ;;
esac
printf '%s\n' '{}'
