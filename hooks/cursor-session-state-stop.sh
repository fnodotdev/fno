#!/usr/bin/env bash
# fno hook: cursor stop - session-state producer shim
# The turn-end push for cursor-agent: the done fire shortens a live
# conversation hold to its grace. Registered beside the sessionStart
# presence report by the cli-hooks cursor arm. cursor's stop output fields
# are optional, so a silent {} is the only safe output; the push is
# fire-and-forget and bounded.
set -u
PATH="${PATH:+$PATH:}/usr/bin:/bin"
export PATH
HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if source "$HOOK_DIR/../scripts/lib/with-timeout.sh" 2>/dev/null &&
    source "$HOOK_DIR/lib/agents-bin.sh" 2>/dev/null; then
    REPO_ROOT="$(git -C "$PWD" rev-parse --show-toplevel 2>/dev/null || echo "$PWD")"
    BIN="$(fno_agent_bin "$REPO_ROOT")"
    if [[ -n "$BIN" ]]; then
        with_timeout 2 "$BIN" hook session-state --harness cursor-agent stop >/dev/null 2>&1 || true
    fi
fi
printf '{}\n'
exit 0
