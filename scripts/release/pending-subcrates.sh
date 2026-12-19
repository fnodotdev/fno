#!/usr/bin/env bash
# List the sub-crates (fno-mail, fno-proto, fno-agent) whose manifest
# version is not on crates.io yet, one "<name> <version>" line each. An
# empty list means every sub-crate version on the tree is published.
#
# release.yml reads this list. A non-empty list marks the day's rc as a
# required patch release: the stable click is the only door that publishes
# the sub-crates together with fno at matching pins, so a bumped sub-crate
# waits on that click. The cadence stays one candidate per
# day; the list only marks the candidate, it never cuts one.
#
# Usage: pending-subcrates.sh [<sha>]   (no sha: the working tree)
# Env:   CRATES_UA (crates.io answers 403 to a request with no User-Agent)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

sha="${1:-}"
ua="${CRATES_UA:-fno-release (https://github.com/fnodotdev/fno)}"

manifest() {
  if [ -n "$sha" ]; then
    git show "${sha}:crates/$1/Cargo.toml"
  else
    cat "crates/$1/Cargo.toml"
  fi
}

for name in fno-mail fno-proto fno-agent; do
  ver="$(manifest "$name" | perl -ne 'if(/^version = "(.*)"/){print $1; exit}')"
  if [ -z "$ver" ]; then
    echo "pending-subcrates: cannot read the version of crates/${name}/Cargo.toml" >&2
    exit 1
  fi
  # A transport failure (DNS, timeout) exits curl non-zero with code 000;
  # under set -e it would fail the resolve job and block the candidate.
  code="$(curl -s -o /dev/null -w '%{http_code}' -A "$ua" "https://crates.io/api/v1/crates/${name}/${ver}" || true)"
  case "$code" in
    200) ;;
    404) echo "${name} ${ver}" ;;
    *)
      # An unanswered probe proves nothing either way. Marking the rc
      # required costs one early reminder; missing a bump strands it.
      echo "pending-subcrates: crates.io probe for ${name} ${ver} answered ${code}; counting it as unpublished" >&2
      echo "${name} ${ver}"
      ;;
  esac
done
