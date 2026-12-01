#!/usr/bin/env bash
# A plugin user's project cannot resolve a repo-relative docs/architecture/
# cite written inside a shipped skill: the agent runs with cwd = the user's
# project, and no docs/ sibling ships next to the skill. Sanctioned cite
# forms: a public GitHub source URL, a {template} placeholder, or a cite
# inside a file that skill-bundles.yaml declares as a generated copy.
# --self-test plants one violation per class and asserts each is rejected
# and each sanctioned form is accepted.
#
# Origin: an operator report that a random project using fno cannot follow a
# skill's cite to docs/architecture/review-lanes.md.
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"

dests() {
  awk '
    /^ *- skill:/ { skill = $NF }
    /dest:/ && !/source:/ {
      line = $0
      sub(/^ *dest: */, "", line)
      sub(/ *#.*$/, "", line)
      if (skill != "") print "skills/" skill "/" line
    }
  ' "$1/skill-bundles.yaml"
}

scan() {
  local base="$1"
  local dests_file first f n violations
  dests_file="$(mktemp)"
  dests "$base" | sort -u > "$dests_file"
  violations=0
  first=""
  while IFS= read -r rel; do
    grep -qxF "$rel" "$dests_file" && continue
    # ls-files prints repo-relative paths; awk resolves them against the
    # process CWD, so absolutize before reading.
    n=$(awk '/docs\/architecture\// && !/github\.com\/fnodotdev\/fno/ && !/docs\/architecture\/[A-Za-z0-9_\/.-]*\{/ { n++ } END { print n+0 }' "$base/$rel")
    if [[ "$n" -gt 0 ]]; then
      violations=$((violations + 1))
      [[ -z "$first" ]] && first="$rel"
      echo "BARE-CITE $rel: $n bare docs/architecture cite line(s); cite a public URL (https://github.com/fnodotdev/fno/blob/main/docs/architecture/<page>), a {template} placeholder, or declare the page in skill-bundles.yaml"
    fi
  done < <(git -C "$base" ls-files 'skills/*.md' 2>/dev/null)
  rm -f "$dests_file"
  if [[ "$violations" -gt 0 ]]; then
    echo "FAIL: $violations shipped skill file(s) carry bare docs/architecture cites (first: $first)" >&2
    return 1
  fi
  echo "skill doc cites resolve for plugin users"
}

if [[ "${1:-}" == "--self-test" ]]; then
  T="$(mktemp -d)"
  trap 'rm -rf "$T"' EXIT
  git init -q "$T/repo"
  mkdir -p "$T/repo/skills/demo/references"
  printf 'bundles:\n  - skill: demo\n    references:\n      - source: docs/architecture/x.md\n        dest: references/x.md\n' > "$T/repo/skill-bundles.yaml"
  printf 'copy body citing `docs/architecture/x.md` internally\n' > "$T/repo/skills/demo/references/x.md"
  printf '# demo\ncontract: `docs/architecture/x.md`\nlink [y](docs/architecture/x.md) and [z](../../docs/architecture/x.md)\n' > "$T/repo/skills/demo/SKILL.md"
  git -C "$T/repo" add -A
  # T1's scan output stays muted: a self-test that prints a FAIL-shaped line
  # into CI logs reads as a real failure at a glance.
  if scan "$T/repo" >/dev/null 2>&1; then
    echo "FAIL: self-test T1: planted violations must be rejected" >&2
    exit 1
  fi
  echo "self-test T1: planted violations rejected"
  printf '# demo\npublic: [x](https://github.com/fnodotdev/fno/blob/main/docs/architecture/x.md)\ntemplate: `docs/architecture/{feature}.md`\n' > "$T/repo/skills/demo/SKILL.md"
  git -C "$T/repo" add -A
  if ! scan "$T/repo" >/dev/null 2>&1; then
    echo "FAIL: self-test T2: sanctioned forms must pass" >&2
    exit 1
  fi
  echo "self-test passed"
  exit 0
fi

scan "$ROOT"
