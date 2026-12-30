#!/usr/bin/env bash
# fno hook: UserPromptSubmit - prompt outstanding
# The open list where the user types: a UserPromptSubmit hook reading the
# daemon's projection cache and arming the conversation hold when a real
# message arrives. The skip rules (mail envelope, machine-shaped prompts)
# live in `fno-agent hook prompt`; a wrapped or machine turn renders
# nothing and arms nothing.
set -uo pipefail

# Nobody on this machine has joined fno: a hook adds nothing to the session.
# Layout: crates/fno-agent/src/backlog/join_marker.rs.
if [[ -n "${FNO_HOOK_CONTEXT:-}" && -z "${FNO_AGENT_SELF:-}" ]]; then
  compgen -G "${FNO_AGENT_HOME:-${HOME:-}/.fno/agents}/sessions/*/*/joined" >/dev/null || exit 0
fi

# Survive a caller env with no usable PATH (see worktree-write-protect.sh).
PATH="${PATH:+$PATH:}/usr/bin:/bin:/usr/sbin:/sbin"
export PATH
command -v fno-agent >/dev/null 2>&1 || exit 0
HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=../scripts/lib/hook-budget.sh
source "$HOOK_DIR/../scripts/lib/hook-budget.sh" 2>/dev/null || exit 0

# Overload skip: past the threshold the preamble alone can pass the harness
# cap; the projection read re-runs next turn.
hook_overloaded && exit 0

input="$(cat 2>/dev/null || true)"
[[ -n "$input" ]] || exit 0
printf '%s' "$input" 2>/dev/null | hook_run_optional fno-agent hook prompt 2>/dev/null
exit 0
