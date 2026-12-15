#!/usr/bin/env bash
# check-experimental-exits.sh - every experimental.<feature> config key names the
# release that retires it, and no key outlives that release.
#
# Registered keys come from crates/fno/src/config/config_cli/model/fields.json
# (ExperimentalBlock). Exit releases live in scripts/ci/experimental-exits.tsv.
# The current release is the highest final v<X.Y.Z> tag; rc and dev tags do not
# count. With no such tag (a shallow clone) the outlive check is refused, not
# skipped, unless EXPERIMENTAL_EXITS_CURRENT names a release.
#
# Run: bash scripts/ci/check-experimental-exits.sh [fields.json [exits.tsv]]
# Exit: 0 clean, 1 a violation or an unusable read.

set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
FIELDS="${1:-$ROOT/crates/fno/src/config/config_cli/model/fields.json}"
EXITS="${2:-$ROOT/scripts/ci/experimental-exits.tsv}"
fail=0
err() { echo "check-experimental-exits: $*" >&2; fail=1; }

[ -r "$FIELDS" ] || { echo "check-experimental-exits: cannot read $FIELDS" >&2; exit 1; }
[ -r "$EXITS" ] || { echo "check-experimental-exits: cannot read $EXITS" >&2; exit 1; }

registered="$(jq -r '.models.ExperimentalBlock.fields[].name' "$FIELDS" | sort)"

current="${EXPERIMENTAL_EXITS_CURRENT:-}"
if [ -z "$current" ]; then
  current="$(git -C "$ROOT" tag --list 'v[0-9]*' 2>/dev/null | sed 's/^v//' \
    | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1 || true)"
fi
[ -n "$current" ] || { echo "check-experimental-exits: no final v<X.Y.Z> tag; fetch tags or set EXPERIMENTAL_EXITS_CURRENT" >&2; exit 1; }

rows="$(grep -v -E '^[[:space:]]*(#|$)' "$EXITS" || true)"
listed="$(printf '%s\n' "$rows" | cut -f1 | sed '/^$/d' | sort)"

while IFS= read -r key; do
  [ -n "$key" ] || continue
  grep -qx "$key" <<<"$listed" || err "experimental.$key has no exit release row in scripts/ci/experimental-exits.tsv"
done <<<"$registered"

while IFS=$'\t' read -r feature release extra; do
  [ -n "$feature" ] || continue
  grep -qx "$feature" <<<"$registered" || { err "row '$feature' names no registered experimental key; delete the row"; continue; }
  if [ -n "${extra:-}" ] || ! [[ "${release:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    err "experimental.$feature: exit release '${release:-}' is not a bare X.Y.Z"
    continue
  fi
  highest="$(printf '%s\n%s\n' "$release" "$current" | sort -V | tail -1)"
  if [ "$highest" = "$current" ]; then
    err "experimental.$feature outlived its exit release $release (current release $current): remove the key and its switch"
  fi
done <<<"$rows"

[ "$fail" -eq 0 ] && echo "check-experimental-exits: ok ($(grep -c . <<<"$registered") key(s), current release $current)"
exit "$fail"
