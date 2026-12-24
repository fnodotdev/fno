#!/usr/bin/env bash
# Print the GitHub Release body of one stable: its `## [<version>]` section in
# CHANGELOG.md, as written, with a heading and the compare link. A person
# writes the section and merges it before the stable run is dispatched.
#
# usage: release-notes.sh <X.Y.Z>
#
# Exit 1 when the section is missing or is not in the shape readers get: one
# summary line, then `### topic` headings, then bullets that each end in their
# PR numbers. A `Known issue:` bullet has no PR yet, so it needs no number.
set -euo pipefail

version="${1:?usage: release-notes.sh <X.Y.Z>}"
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

refuse() {
  echo "::error::release-notes: $1. Fix the '## [${version}]' section of CHANGELOG.md on main, then dispatch the stable run again." >&2
  exit 1
}

section="$(awk -v head="## [${version}]" '
  /^## / { if (on) exit; on = index($0, head) == 1; next }
  on && (NF || seen) { seen = 1; print }
' CHANGELOG.md)"
[ -n "$section" ] || refuse "CHANGELOG.md has no notes for ${version}"
case "$section" in
  '#'* | '-'* | '*'*) refuse "the notes for ${version} do not open with a summary line" ;;
esac
grep -q '^### ' <<< "$section" || refuse "the notes for ${version} have no '### topic' heading"
grep -qE '^[-*] ' <<< "$section" || refuse "the notes for ${version} have no bullets"
bare="$(grep -E '^[-*] ' <<< "$section" |
  grep -vE '^[-*] Known issue: |\(#[0-9]+(, #[0-9]+)*\)$' | head -1 || true)"
[ -z "$bare" ] || refuse "this bullet does not end in its PR number, like (#12): ${bare}"

printf '## v%s\n\n%s\n' "$version" "$section"
prev="$({ git tag -l 'v[0-9]*' | grep -vE 'rc|dev' || true; echo "v${version}"; } | sort -uV |
  awk -v tag="v${version}" '$0 == tag { print last; exit } { last = $0 }')"
if [ -n "$prev" ]; then
  printf '\n**Full changelog:** https://github.com/%s/compare/%s...v%s\n' \
    "${GITHUB_REPOSITORY:-fnodotdev/fno}" "$prev" "$version"
fi
