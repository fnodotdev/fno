#!/usr/bin/env bash
# check-review-page-controls.sh - CI gate: a review page template carries a full verdict control.
#
# A page template under skills/*/assets that writes verdict rows (`verdicts/` or
# `taps/`) must offer Approve, Reject and a notes textarea. A page missing one
# ships a board the user cannot answer. `--self-test` proves the gate refuses a
# page with no Reject and admits a complete one.
set -euo pipefail

# shellcheck source=../../hooks/helpers/review-page-controls.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/hooks/helpers/review-page-controls.sh"
has_controls() { review_page_has_controls "$1"; }
writes_verdicts() { review_page_writes_verdicts "$1"; }

if [ "${1:-}" = "--self-test" ]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  printf '%s\n' 'doc("verdicts/x") "approve" "reject" textarea' >"$tmp/ok.html"
  printf '%s\n' 'doc("verdicts/x") "approve" "change" textarea' >"$tmp/no-reject.html"
  has_controls "$tmp/ok.html" || { echo "self-test: refused a complete page" >&2; exit 1; }
  ! has_controls "$tmp/no-reject.html" || { echo "self-test: admitted a page with no Reject" >&2; exit 1; }
  echo "check-review-page-controls: self-test ok"
  exit 0
fi

cd "$(git rev-parse --show-toplevel)"
bad=0 seen=0
for f in skills/*/assets/*.html; do
  [ -f "$f" ] || continue
  writes_verdicts "$f" || continue
  seen=$((seen + 1))
  if ! has_controls "$f"; then
    echo "check-review-page-controls: $f writes verdicts but lacks Approve, Reject or a notes textarea" >&2
    bad=1
  fi
done
[ "$seen" -gt 0 ] || { echo "check-review-page-controls: no review page template found; assets moved?" >&2; exit 1; }
[ "$bad" -eq 0 ] || exit 1
echo "check-review-page-controls: ok ($seen review page templates)"
