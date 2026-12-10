#!/usr/bin/env bash
# review-page-controls.sh - the one definition of "a review page carries a full verdict control".
#
# Sourced by hooks/artifact-review-page-guard.sh (publish time) and
# scripts/ci/check-review-page-controls.sh (template time), so the two cannot disagree.
# A page that writes verdict rows (`verdicts/` or `taps/`) must offer Approve, Reject
# and a notes textarea.

review_page_writes_verdicts() { grep -q 'verdicts/\|taps/' "$1"; }

review_page_has_controls() {
  local f=$1
  grep -q '"approve"' "$f" && grep -q '"reject"' "$f" && grep -q 'textarea' "$f"
}
