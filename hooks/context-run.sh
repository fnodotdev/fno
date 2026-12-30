#!/usr/bin/env bash
# fno hook: runtime helper - context run
# One group of the context producers in hooks/context-hooks.json. Most
# groups are stale-while-revalidate: the answer comes from a cached pass and
# a detached pass refreshes it. A group whose every producer is bound to one
# session's identity (codex-whoami, codex-post-compact,
# claude-session-start-live, reached directly here by pi,
# codex-session-start-live) never caches, since a cache hit would replay a
# different session's answer - it runs live on the context-run-live leg
# instead. The legs live in
# crates/fno-agent/src/runtime/hook/front/session_start.rs.
# No fno-agent usually means a plugin-only install with no fno yet. Then no leg can answer, so this shim runs the front-door hook, which prints the install notice.
HOOK_DIR="${BASH_SOURCE[0]%/*}"
source "$HOOK_DIR/lib/agents-bin.sh"
if [[ -z "$(fno_agent_bin "$HOOK_DIR/..")" ]]; then
    if [[ "${1:-}" == "claude-session-start" || "${1:-}" == "codex-session-start" ]]; then
        bash "$HOOK_DIR/frontdoor-nudge-session-start.sh"
    fi
    echo "fno: fno-agent not found; install footnote: curl -fsSL https://fno.sh | sh" >&2
    exit 0
fi
case "${1:-}" in
    codex-session-start-live)
        # register-session-start.sh detects codex through CODEX_PLUGIN_ROOT.
        # A live codex run supplies it; the export keeps the group working
        # when the runner does not. No other group reaches this arm.
        export CODEX_PLUGIN_ROOT="${CODEX_PLUGIN_ROOT:-$(cd "$HOOK_DIR/.." && pwd)}"
        exec "$HOOK_DIR/hook-front.sh" SessionStart --leg context-run-live "$@"
        ;;
    codex-whoami|codex-post-compact|claude-session-start-live)
        exec "$HOOK_DIR/hook-front.sh" SessionStart --leg context-run-live "$@"
        ;;
    *)
        exec "$HOOK_DIR/hook-front.sh" SessionStart --leg context-run "$@"
        ;;
esac
