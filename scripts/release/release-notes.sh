#!/usr/bin/env bash
# Print the GitHub Release body of one stable: its `## [<version>]` section in
# CHANGELOG.md, as written, with a heading and the compare link. A person
# writes the section and merges it before the stable run is dispatched.
#
# usage: release-notes.sh <X.Y.Z>
#
# Exit 1 when the section is missing or is not in the shape readers get: an
# opening paragraph, then `### topic` headings with bullets. A pasted commit
# list is refused too: GitHub's generated notes, `git log`, or commit titles.
# Also exit 1 when the section has no `### Experimental features` heading, or
# when that heading's body does not name every switch under `experimental`
# in fields.json (D2884: every release names its experimental features).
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
  '#'* | '- '* | '* '*) refuse "the notes for ${version} do not open with a paragraph" ;;
esac
grep -q '^### ' <<< "$section" || refuse "the notes for ${version} have no '### topic' heading"
grep -qE '^[-*] ' <<< "$section" || refuse "the notes for ${version} have no bullets"
types='feat|fix|perf|refactor|docs|test|chore|ci|build|style|revert'
pasted="$(grep -E "^[-*] (.* by @[^ ]+ in https://|\`?[0-9a-f]{7,40}\`? |(${types})(\([^)]*\))?!?: )" \
  <<< "$section" | head -1 || true)"
[ -z "$pasted" ] || refuse "this bullet is a pasted commit, not a note for readers: ${pasted}"

exp="$(awk '/^### Experimental features$/ { on = 1; next } /^### / { on = 0 } on' <<< "$section")"
[ -n "$exp" ] || refuse "the notes for ${version} have no '### Experimental features' section"
fields_json="crates/fno/src/config/config_cli/model/fields.json"
if [ -f "$fields_json" ]; then
  while IFS= read -r switch; do
    [ -n "$switch" ] || continue
    words="${switch//_/ }"
    grep -qi -- "$words" <<< "$exp" ||
      refuse "the Experimental features section for ${version} does not name '${words}'"
  done < <(jq -r '.models.SettingsModel.fields[] | select(.name == "experimental") | .default | keys[]' "$fields_json")
fi

printf '## v%s\n\n%s\n' "$version" "$section"
prev="$({ git tag -l 'v[0-9]*' | grep -vE 'rc|dev' || true; echo "v${version}"; } | sort -uV |
  awk -v tag="v${version}" '$0 == tag { print last; exit } { last = $0 }')"
if [ -n "$prev" ]; then
  printf '\n**Full Changelog**: https://github.com/%s/compare/%s...v%s\n' \
    "${GITHUB_REPOSITORY:-fnodotdev/fno}" "$prev" "$version"
fi
