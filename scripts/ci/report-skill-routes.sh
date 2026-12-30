#!/usr/bin/env bash
# report-skill-routes.sh - bytes of skill text each task route loads, base
# against head, as a Markdown table.
#
# A paragraph moved from an entry file into a required reference saves
# nothing, and a gate on one file cannot show that. The route total does.
# This is a report: no size fails it. A route that names a missing file or a
# missing phase does, because its total would be wrong.
#
# Run: bash scripts/ci/report-skill-routes.sh [--base <rev>] [--root <dir>]
#      bash scripts/ci/report-skill-routes.sh --self-test
# Base is the merge base of HEAD and <rev> (default origin/main). Head is the
# working tree. Each side reads its own route list, and a base without one
# reads the head's.
# Exit: 0 reported, 1 a route does not resolve at head, 2 usage or no base.
set -euo pipefail

SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
LIST=scripts/ci/skill-routes.tsv
TABLE=skills/target/SKILL.md

# A side is a commit, or empty for the working tree.
read_at() {
  if [[ -n "$1" ]]; then git -C "$ROOT" show "$1:$2" 2>/dev/null
  else cat "$ROOT/$2" 2>/dev/null; fi
}

# Prints the references the Phase loads table gives for phase $2 (or *), less
# phase $3, plus those marked "on $4".
table_refs() {
  read_at "$1" "$TABLE" | awk -v want="$2" -v skip="$3" -v when="$4" '
    /^## / { on = ($0 == "## Phase loads"); next }
    on && /^\| / && !/^\| Phase / {
      split($0, c, "|"); split(c[2], w, " "); key = w[1]; phases[key] = 1; rows++
      s = c[4]
      while (match(s, /references\/[A-Za-z0-9_.-]+\.md`?/)) {
        ref = substr(s, RSTART, RLENGTH); sub(/`$/, "", ref)
        s = substr(s, RSTART + RLENGTH); mark = ""
        if (match(s, /^ on [A-Za-z]+/)) mark = substr(s, 5, RLENGTH - 4)
        if (mark != "") { if (mark == when) { marked = 1; print "skills/target/" ref } }
        else if ((want == "*" || want == key) && key != skip) print "skills/target/" ref
      }
    }
    END {
      if (!rows) bad = "any phase"
      else if (want != "" && want != "*" && !(want in phases)) bad = "phase:" want
      else if (skip != "" && !(skip in phases)) bad = "skip:" skip
      else if (when != "" && !marked) bad = "when:" when
      if (bad != "") { print "ERROR: the Phase loads table has no match for " bad > "/dev/stderr"; exit 1 }
    }'
}

# Prints "<files> <bytes>" for one route, or fails and names what is missing.
measure() {
  local side="$1" m f n want="" skip="" when="" files="" refs count=0 total=0
  local -a members
  read -ra members <<<"$2"
  for m in "${members[@]}"; do
    case "$m" in
      phase:*) want="${m#phase:}" ;;
      skip:*) skip="${m#skip:}" ;;
      when:*) when="${m#when:}" ;;
      *) files="$files$m"$'\n' ;;
    esac
  done
  if [[ -n "$want$skip$when" ]]; then
    refs="$(table_refs "$side" "$want" "$skip" "$when")" || return 1
    files="$files$refs"$'\n'
  fi
  while IFS= read -r f; do
    [[ -n "$f" ]] || continue
    if [[ -n "$side" ]]; then n="$(git -C "$ROOT" cat-file -s "$side:$f" 2>/dev/null)" || n=""
    elif [[ -f "$ROOT/$f" ]]; then n="$(wc -c <"$ROOT/$f" | tr -d ' ')"
    else n=""; fi
    if [[ -z "$n" ]]; then echo "ERROR: $f does not exist" >&2; return 1; fi
    count=$((count + 1)); total=$((total + n))
  done < <(printf '%s' "$files" | sort -u)
  echo "$count $total"
}

report() {
  local base base_list head_list name members line head old bytes was change rc=0 rows=0
  base="$(git -C "$ROOT" merge-base "$BASE_REV" HEAD 2>/dev/null)" || {
    echo "ERROR: no merge base of $BASE_REV and HEAD" >&2; return 2; }
  head_list="$(read_at "" "$LIST")" || { echo "ERROR: $LIST does not exist" >&2; return 1; }
  base_list="$(read_at "$base" "$LIST")" || base_list="$head_list"
  echo "### Skill text by task route"
  echo
  echo "Bytes of whole files: the entry plus its required references. Base \`${base:0:10}\`."
  echo
  echo "| Route | Files | Base | Head | Change |"
  echo "|---|---:|---:|---:|---:|"
  while IFS=$'\t' read -r name members; do
    [[ -z "$name" || "$name" == \#* ]] && continue
    rows=$((rows + 1))
    if ! head="$(measure "" "$members")"; then
      echo "ERROR: route '$name' does not resolve; fix its row in $LIST" >&2
      echo "| $name | - | - | unresolved | - |"; rc=1; continue
    fi
    bytes="${head#* }"; was="n/a"; change="n/a"
    line="$(awk -F'\t' -v n="$name" '$1 == n { print $2; exit }' <<<"$base_list")"
    if [[ -n "$line" ]] && old="$(measure "$base" "$line" 2>/dev/null)"; then
      was="${old#* }"; change=$((bytes - was))
      if (( change > 0 )); then change="+$change"; fi
    fi
    echo "| $name | ${head% *} | $was | $bytes | $change |"
  done <<<"$head_list"
  if (( rows == 0 )); then echo "ERROR: $LIST lists no route" >&2; return 1; fi
  return $rc
}

self_test() {
  local tmp out rc fails=0 f body commit
  tmp="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf '$tmp'" EXIT
  mkdir -p "$tmp/skills/target/references" "$tmp/scripts/ci"
  # shellcheck disable=SC2016
  printf '%s\n' '## Phase loads' '' '| Phase | Enter when | Read now |' '|---|---|---|' \
    '| start | now | `references/a.md` |' \
    '| build | later | `references/b.md`, `references/s.md` on STALE |' \
    '| docs | a path | `references/d.md` |' '' '## Rare branches' >"$tmp/$TABLE"
  for f in a b s d; do echo "$f$f$f$f" >"$tmp/skills/target/references/$f.md"; done
  printf '%s\t%s\n' Start "$TABLE phase:start" All "$TABLE phase:* skip:docs" \
    Stale "$TABLE phase:* skip:docs when:STALE" >"$tmp/$LIST"
  git -C "$tmp" init -q
  git -C "$tmp" add -A
  commit="$(git -C "$tmp" -c user.name=t -c user.email=t@example.invalid \
    commit-tree -m base "$(git -C "$tmp" write-tree)")"
  git -C "$tmp" update-ref HEAD "$commit"
  want() { # label, expected exit, expected text
    rc=0; out="$(bash "$SELF" --root "$tmp" --base HEAD 2>&1)" || rc=$?
    if [[ $rc -ne $2 ]] || ! grep -qF -- "$3" <<<"$out"; then
      printf 'self-test: FAIL: %s (exit %s)\n  want: %s\n%s\n' "$1" "$rc" "$3" "$out"; fails=1
    fi
  }
  body="$(wc -c <"$tmp/$TABLE" | tr -d ' ')"
  want "an unchanged route" 0 "| All | 3 | $((body + 10)) | $((body + 10)) | 0 |"
  want "a marked reference counts through when:" 0 "| Stale | 4 | $((body + 15)) | $((body + 15)) | 0 |"
  printf '%0100d' 0 >>"$tmp/skills/target/references/b.md"
  want "a grown reference moves its route" 0 "| All | 3 | $((body + 10)) | $((body + 110)) | +100 |"
  want "a grown reference leaves other routes" 0 "| Start | 2 | $((body + 5)) | $((body + 5)) | 0 |"
  # shellcheck disable=SC2016
  sed 's#`references/a.md`#`references/a.md`, `references/d.md`#' "$tmp/$TABLE" >"$tmp/t"
  mv "$tmp/t" "$tmp/$TABLE"
  want "a reference added to the table joins its route" 0 "| Start | 3 |"
  rm "$tmp/skills/target/references/a.md"
  want "a missing table reference fails" 1 "ERROR: skills/target/references/a.md does not exist"
  printf 'Gone\tskills/gone/SKILL.md\n' >"$tmp/$LIST"
  want "a missing listed file fails" 1 "ERROR: skills/gone/SKILL.md does not exist"
  printf 'Bad\t%s phase:nope\n' "$TABLE" >"$tmp/$LIST"
  want "an unknown phase fails" 1 "no match for phase:nope"
  if (( fails )); then echo "self-test: FAILED"; return 1; fi
  echo "self-test: ok"
}

ROOT="$(cd "$(dirname "$SELF")/../.." && pwd)"
BASE_REV=origin/main
MODE=report
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base|--root)
      [[ $# -ge 2 ]] || { echo "ERROR: $1 needs a value" >&2; exit 2; }
      if [[ "$1" == --base ]]; then BASE_REV="$2"; else ROOT="$2"; fi
      shift 2 ;;
    --self-test) MODE=self_test; shift ;;
    -h|--help) sed -n '2,/^# Exit/p' "$SELF"; exit 0 ;;
    *) echo "ERROR: unknown arg: $1" >&2; exit 2 ;;
  esac
done
"$MODE"
