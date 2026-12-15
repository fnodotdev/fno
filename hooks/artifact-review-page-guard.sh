#!/usr/bin/env bash
# fno hook: PreToolUse - artifact review page guard
# artifact-review-page-guard.sh - refuse an Artifact publish of a review page with no verdict control.
#
# A page that writes verdict rows (`verdicts/` or `taps/`) but lacks Approve, Reject or a
# notes textarea ships a board the user cannot answer. The CI lint covers the templates;
# this covers the page an agent actually publishes, which may have drifted from them.
# Only a publish of a local .html page is read (`file_path` set, `asset` not true).
# Fails OPEN: an unreadable payload or page admits the call.
# Exit 0 always; the decision travels in the stdout JSON.

set -uo pipefail
PATH="${PATH:+$PATH:}/usr/bin:/bin:/usr/sbin:/sbin"
export PATH

_HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib/guard-mark.sh
source "${_HOOK_DIR}/lib/guard-mark.sh" 2>/dev/null || true
# shellcheck source=helpers/review-page-controls.sh
source "${_HOOK_DIR}/helpers/review-page-controls.sh" 2>/dev/null || { printf '%s\n' '{}'; exit 0; }

PAYLOAD="$(cat)"

_approve() {
  _guard_mark artifact-review-page-guard allow 2>/dev/null || true
  printf '%s\n' '{}'
  exit 0
}

command -v jq >/dev/null 2>&1 || _approve
page="$(printf '%s' "$PAYLOAD" | jq -r '
  select(.tool_name == "Artifact")
  | .tool_input
  | select((.action // "publish") == "publish" and (.asset // false) != true)
  | .file_path // empty' 2>/dev/null)"
case "$page" in *.html|*.htm) ;; *) _approve ;; esac
[ -f "$page" ] || _approve
review_page_writes_verdicts "$page" || _approve
review_page_has_controls "$page" && _approve

_guard_mark artifact-review-page-guard block 2>/dev/null || true
reason="artifact-review-page: \`$page\` writes verdict rows but lacks an Approve button, a Reject button or a notes textarea. Re-make the page from skills/lead/assets/review-board.html, then publish it."
jq -nc --arg r "$reason" '{
  decision: "block",
  reason: $r,
  hookSpecificOutput: {hookEventName: "PreToolUse", permissionDecision: "deny", permissionDecisionReason: $r}
}'
exit 0
