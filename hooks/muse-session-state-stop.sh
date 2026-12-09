#!/usr/bin/env bash
# fno hook: muse Stop - session-state producer shim
# The turn-end push for a muse TUI: the done fire shortens a live
# conversation hold to its grace. Declared in the muse plugin bundle's
# .muse-plugin/plugin.json by `fno config plugin install muse`, which copies
# this file, hooks/lib/agents-bin.sh and scripts/lib/with-timeout.sh into the
# bundle so the relative sources below resolve there too. Muse hands the hook
# a scrubbed environment (MUSE_* and PATH only, measured on 1.4.28), so the
# push keys on the payload's session_id alone. Muse reads no stdout from a
# Stop hook, and an empty answer is what the measured fire used.
set -u
PATH="${PATH:+$PATH:}/usr/bin:/bin"
export PATH
HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if source "$HOOK_DIR/../scripts/lib/with-timeout.sh" 2>/dev/null &&
    source "$HOOK_DIR/lib/agents-bin.sh" 2>/dev/null; then
    BIN="$(fno_agent_bin "$PWD")"
    if [[ -n "$BIN" ]]; then
        with_timeout 2 "$BIN" hook session-state --harness muse stop >/dev/null 2>&1 || true
    fi
fi
exit 0
