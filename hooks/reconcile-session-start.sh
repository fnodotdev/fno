#!/usr/bin/env bash
# fno hook: SessionStart - reconcile session start
# SessionStart hook: kick off a fresh throttled reconcile in the background.
#
# Hook contract: stdout is appended to the session prompt; exit 0 = no error.
# This hook NEVER blocks session start — the reconcile itself is detached (see
# scripts/lib/reconcile-throttle.sh). The sweep's warnings no longer render
# here: the notice_route daemon arm routes them to the owning lead,
# so session start stays instant and the warnings reach one owner instead of
# every session.
set -euo pipefail

# Survive a caller env with no usable PATH (see worktree-write-protect.sh).
PATH="${PATH:+$PATH:}/usr/bin:/bin:/usr/sbin:/sbin"
export PATH

REPO_ROOT="${CLAUDE_PROJECT_DIR:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}"
HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# HOME-as-repo guard (law D1564): when the cwd is $HOME outside git, the
# pwd fallback makes <repo>/.fno IS the state root, and the sweep would write
# result stamps at the top level of the state root. Skip the repo-space work:
# the sweep belongs to a checkout, and the state root is not one.
_git_toplevel="$(git -C "$REPO_ROOT" rev-parse --show-toplevel 2>/dev/null || true)"
_state_dir_phys="$(cd "${FNO_HOME:-$HOME/.fno}" 2>/dev/null && pwd -P || true)"
_repo_fno_phys="$(cd "$REPO_ROOT/.fno" 2>/dev/null && pwd -P || true)"
if [[ -z "$_git_toplevel" ]] \
    || [[ -n "$_state_dir_phys" && "$_repo_fno_phys" == "$_state_dir_phys" ]]; then
    exit 0
fi

# shellcheck source=scripts/lib/reconcile-throttle.sh
source "$HOOK_DIR/../scripts/lib/reconcile-throttle.sh" 2>/dev/null || exit 0

# The reconcile render block is gone: the promise-gate,
# canonical-sync and orphan-plan warnings are lead-scope context, and the
# notice_route daemon arm routes them to the owning lead as one deduped
# mail, renaming each consumed result file to `.shown` itself. This hook
# keeps only the trigger duty: the pr-watch heal (1c) and the throttled
# reconcile fire below.

# 1b. Advisory: surface retro-pending sentinels the harvest has not cleared in
#     24 hours. The detached job in step 2 consumes a sentinel, normally within
#     minutes, so a younger one is routine and asks nothing of the session. A
#     failed harvest retains its sentinel, so an old one means the harvest is
#     stuck. Best-effort + cosmetic.
#     The folder answers from the state layout table via the `dir` door (env
#     override stays for tests), the same place the harvest reads. On a door refusal
#     (no binary, or an fno-agent predating the door) the legacy spelling
#     answers; the failed-door path still never blocks the reconcile trigger.
RETRO_PENDING_DIR="${RETRO_PENDING_DIR:-$("${FNO_AGENT_BIN:-fno-agent}" state path dir retro-pending 2>/dev/null || true)}"
[[ -n "$RETRO_PENDING_DIR" ]] || RETRO_PENDING_DIR="${FNO_HOME:-$HOME/.fno}/retro-pending" # state-root: legacy fallback
if [[ -n "$RETRO_PENDING_DIR" && -d "$RETRO_PENDING_DIR" ]]; then
    now_s=$(date +%s)
    stuck_n=0 unread_n=0 oldest_s=0
    for sentinel in "$RETRO_PENDING_DIR"/*.json; do
        [[ -f "$sentinel" ]] || continue
        mtime_s=$(_reconcile_mtime "$sentinel")
        if [[ "$mtime_s" == 0 ]]; then
            # No readable age still prints. A sentinel harvested since the
            # check above has no age either, and it is not stuck.
            if [[ -f "$sentinel" ]]; then unread_n=$((unread_n + 1)); fi
            continue
        fi
        age_s=$((now_s - mtime_s))
        if (( age_s < 86400 )); then continue; fi
        stuck_n=$((stuck_n + 1))
        if (( age_s > oldest_s )); then oldest_s=$age_s; fi
    done
    if (( stuck_n > 0 )); then
        echo "retro: harvest stuck, ${stuck_n} sentinel(s) older than 24 h, the oldest $((oldest_s / 3600)) h. See why: \`fno backlog retro run\`."
    fi
    if (( unread_n > 0 )); then
        echo "retro: ${unread_n} sentinel(s) with no readable age in ${RETRO_PENDING_DIR}. Harvest them: \`fno backlog retro run\`."
    fi
fi

# 1c. Self-heal: a dead pr-watch daemon (enabled but not ticking) once ran
#     silent for 18h. On `dead` we now fire `fno do pr watch heal` (enabled-gated,
#     claim single-flighted, detached so session start never waits on launchctl)
#     instead of only advising. A `wedged` verdict (ticking, every tick failing)
#     also takes heal: it re-renders through refresh_watcher and defers while a
#     tick holds the claim, so the cure cannot kill a live tick .
#     Best-effort; never blocks session start.
#     macOS only: the watcher's schedule and its heal cure both ride launchctl,
#     so off macOS the status verdict is always dead and this would fire a
#     doomed heal on every session start.
if [[ "$(uname -s 2>/dev/null || true)" == "Darwin" ]] \
    && command -v fno >/dev/null 2>&1 && command -v jq >/dev/null 2>&1; then
    if pw_json="$(fno do pr watch status --json 2>/dev/null || true)" && [[ -n "$pw_json" ]]; then
        pw_verdict="$(printf '%s' "$pw_json" | jq -r '.verdict // empty' 2>/dev/null || true)"
        if [[ "$pw_verdict" == "dead" ]]; then
            pw_detail="$(printf '%s' "$pw_json" | jq -r '.detail // ""' 2>/dev/null || true)"
            echo "pr-watch: dead (${pw_detail}); self-heal started (fno do pr watch heal)"
            (fno do pr watch heal >/dev/null 2>&1 &)
        elif [[ "$pw_verdict" == "wedged" ]]; then
            pw_detail="$(printf '%s' "$pw_json" | jq -r '.detail // ""' 2>/dev/null || true)"
            echo "pr-watch: wedged (${pw_detail}); self-heal started (fno do pr watch heal)"
            (fno do pr watch heal >/dev/null 2>&1 &)
        fi
    fi
fi

# 2. Kick off a fresh throttled reconcile (mutate mode, detached). Never blocks.
reconcile_maybe_fire "$REPO_ROOT" || true

exit 0
