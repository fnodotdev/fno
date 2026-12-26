#!/usr/bin/env bash
# scripts/ci/check-fno-test-binaries.sh
#
# Every crates/fno/tests/*.rs integration binary either runs in cli-ci.yml
# (named by a `--test <name>` flag) or carries a named exclusion with a reason
# in scripts/ci/fno-test-exclusions.tsv. A binary with neither can break and
# land green, which is how twenty of them went unrun.
#
# The exclusions file is name<TAB>reason, one per line; `#` starts a comment.
# A name that is both run and excluded, or excluded and gone from disk, fails:
# a stale exclusion is a lie the next reader trusts.
#
# Usage: check-fno-test-binaries.sh [--root <dir>]
#
# Exit codes:
#   0  every binary is run or excluded, and every exclusion is live
#   1  a binary is unaccounted for, or an exclusion is stale
#   2  bad invocation
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --root) ROOT="$2"; shift 2 ;;
    -h|--help) sed -n '/^set -uo/q;p' "$0"; exit 0 ;;
    *) echo "check-fno-test-binaries: unknown argument: $1" >&2; exit 2 ;;
  esac
done

WORKFLOW="$ROOT/.github/workflows/cli-ci.yml"
EXCLUSIONS="$ROOT/scripts/ci/fno-test-exclusions.tsv"
TESTS="$ROOT/crates/fno/tests"
[[ -f "$WORKFLOW" && -d "$TESTS" ]] || { echo "check-fno-test-binaries: missing $WORKFLOW or $TESTS" >&2; exit 2; }

disk="$(find "$TESTS" -maxdepth 1 -name '*.rs' -exec basename {} .rs \; | sort -u)"
run="$(grep -oE -- '--test [A-Za-z0-9_]+' "$WORKFLOW" | awk '{print $2}' | sort -u)"
excl="$(grep -vE '^[[:space:]]*(#|$)' "$EXCLUSIONS" 2>/dev/null | awk -F'\t' '{print $1}' | sort -u)"
missing_reason="$(grep -vE '^[[:space:]]*(#|$)' "$EXCLUSIONS" 2>/dev/null | awk -F'\t' 'NF < 2 || $2 == "" {print $1}')"

fail=0
for name in $disk; do
  in_run=0; in_excl=0
  grep -qxF "$name" <<<"$run" && in_run=1
  grep -qxF "$name" <<<"$excl" && in_excl=1
  if (( in_run && in_excl )); then
    echo "FAIL: $name runs in cli-ci.yml and is also excluded; drop the exclusion" >&2; fail=1
  elif (( ! in_run && ! in_excl )); then
    echo "FAIL: crates/fno/tests/$name.rs has no '--test $name' in cli-ci.yml and no row in scripts/ci/fno-test-exclusions.tsv" >&2; fail=1
  fi
done
for name in $excl; do
  grep -qxF "$name" <<<"$disk" || { echo "FAIL: exclusion '$name' names no crates/fno/tests/$name.rs; drop the row" >&2; fail=1; }
done
for name in $missing_reason; do
  echo "FAIL: exclusion '$name' carries no reason (name<TAB>reason)" >&2; fail=1
done

if (( fail )); then exit 1; fi
echo "check-fno-test-binaries: ok ($(wc -w <<<"$disk") binaries, $(wc -w <<<"$excl") excluded)"
