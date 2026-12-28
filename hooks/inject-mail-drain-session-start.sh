#!/usr/bin/env bash
# fno hook: SessionStart - inject mail drain session start
# SessionStart hook: drain THIS session's own cross-harness mail (US5).
#
# The receive side of the a2a relay. `fno mail admin drain-self` computes this
# session's <short-id> handle from the ambient env markers and prints any
# unread bus mail addressed to it, then advances its own cursor. Wired here so a
# codex/gemini session actually RECEIVES mail sent to `fno mail send <handle>`,
# not just becomes addressable. Silent when there is no harness identity in env
# or no unread mail; never blocks session start.

set -uo pipefail

# Survive a caller env with no usable PATH (see worktree-write-protect.sh).
PATH="${PATH:+$PATH:}/usr/bin:/bin:/usr/sbin:/sbin"
export PATH

command -v fno >/dev/null 2>&1 || exit 0

HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/hook-budget.sh
source "$HOOK_DIR/../scripts/lib/hook-budget.sh" 2>/dev/null || exit 0

# Stream the drain onto this script's own stdout as it is produced (fd 3),
# with the copy kept only for the emptiness check and the teach step.
# hook_run_optional captures its child's output and prints only after that
# child exits, discarding everything on a fired bound - under load this
# script's budget is 1s, the drain stub (or a slow real drain) dies mid-run,
# and the drained text was lost after the cursor had already moved.
# with_timeout hands its child this script's stdout directly, so the bytes
# leave before any bound fires, and the runner delivers a timed-out
# producer's printed text. The pipeline status (124 on a fired bound) rides
# the || true. fd 3 closes before the teach step: a leaked copy holds the
# runner's stdout pipe open past its 3s group deadline - the runner drops a
# producer still holding its pipe as "still running" and the drained text
# is lost with the cursor already moved.
exec 3>&1
OUTPUT=$(with_timeout "$(hook_budget_secs)" fno mail admin drain-self 2>/dev/null | tee /dev/fd/3 || true)
exec 3>&-
[[ -z "$OUTPUT" ]] && exit 0

# The read-command lesson rides the drain, once per session and again after
# each compaction: the door prints the line only when the session's teach
# state says due, and --mark stamps it in the same breath. Best-effort - a
# stale or absent binary teaches nothing and never blocks session start.
if [[ -r "$HOOK_DIR/lib/agents-bin.sh" ]]; then
    # shellcheck source=../hooks/lib/agents-bin.sh
    source "$HOOK_DIR/lib/agents-bin.sh"
    TEACH_BIN="$(fno_agent_bin "$HOOK_DIR/..")"
    if [[ -n "$TEACH_BIN" && -x "$TEACH_BIN" ]]; then
        hook_run_optional "$TEACH_BIN" mail-teach --self --mark 2>/dev/null || true
    fi
fi
