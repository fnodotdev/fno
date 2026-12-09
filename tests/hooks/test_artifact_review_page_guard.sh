#!/usr/bin/env bash
# test_artifact_review_page_guard.sh - the Artifact publish guard refuses a review page
# with no verdict control and admits every other page.

set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GUARD="$ROOT/hooks/artifact-review-page-guard.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
FAIL=0

printf '%s\n' 'doc("verdicts/x") "approve" "reject" <textarea>' >"$TMP/full.html"
printf '%s\n' 'doc("verdicts/x") "approve" "change" <textarea>' >"$TMP/no-reject.html"
printf '%s\n' '<p>plain page</p>' >"$TMP/plain.html"

run() { jq -nc --arg p "$1" --argjson extra "${2:-{\}}" '{tool_name:"Artifact",tool_input:({file_path:$p}+$extra)}' | bash "$GUARD"; }
expect() {
  local name=$1 want=$2 out=$3 got=allow
  case "$out" in *'"deny"'*) got=deny ;; esac
  [ "$got" = "$want" ] || { echo "FAIL: $name: want $want, got $got: $out" >&2; FAIL=1; return; }
  echo "PASS: $name"
}

expect "refuses a page with no Reject" deny "$(run "$TMP/no-reject.html")"
expect "admits a complete page" allow "$(run "$TMP/full.html")"
expect "admits a page that writes no verdicts" allow "$(run "$TMP/plain.html")"
expect "admits an asset upload" allow "$(run "$TMP/no-reject.html" '{"asset":true}')"
expect "admits a missing file" allow "$(run "$TMP/gone.html")"
expect "admits another tool" allow "$(jq -nc --arg p "$TMP/no-reject.html" '{tool_name:"Write",tool_input:{file_path:$p}}' | bash "$GUARD")"

exit "$FAIL"
