#!/usr/bin/env bash
# check-docs-drift.sh - list docs whose named `fno` commands no longer resolve.
#
# check-doc-claims.sh gates the paths a doc cites. This is its sibling for
# commands: a doc that says `fno doctor lint style` is a claim about the command
# tree, and nothing re-reads it when a command is renamed or retired.
#
# A claim is a backticked span that starts with `fno `. The command chain is the
# run of plain lowercase words after it (`fno do pr wait 12` gives `do pr
# wait 12`); it stops at the first flag, placeholder, quote, or variable.
# Each prefix is resolved with `fno <words> --help`. A word is DRIFT when its
# prefix does not resolve, its parent does, and the parent is a command group
# (its help lists subcommands). A word under a leaf is an argument and is
# never judged, so `fno backlog get some-slug` passes.
#
# Scope: markdown under docs/, .claude/rules/, skills/*/SKILL.md, and AGENTS.md,
# all of it by default (a periodic sweep, not a diff gate). Explicit file
# arguments read exactly those files. Fenced code blocks are skipped. A line
# that names a retired command on purpose carries `docs-drift-ok` on it or on the
# line above.
#
# Run: bash scripts/ci/check-docs-drift.sh [file.md ...]
# Env: DOCS_DRIFT_FNO names the binary to resolve against (default: fno).
# The verdict is only as current as that binary: an installed fno older than
# the checkout lists commands the docs added after it as drift. Point
# DOCS_DRIFT_FNO at this checkout's build, or run `fno doctor` to see lag.
# Exit 0 no drift; 1 drift listed; 2 when the check cannot run.

set -uo pipefail

REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "check-docs-drift: not inside a git work tree" >&2
  exit 2
}
cd "$REPO_ROOT" || exit 2

FNO="${DOCS_DRIFT_FNO:-fno}"
command -v "$FNO" > /dev/null 2>&1 || {
  echo "check-docs-drift: '$FNO' is not on PATH; refusing to pass without the command tree" >&2
  exit 2
}
# The instrument control: the root help must resolve, or every command would
# read as drift for the wrong reason.
"$FNO" --help > /dev/null 2>&1 || {
  echo "check-docs-drift: '$FNO --help' failed; refusing to judge docs against a broken binary" >&2
  exit 2
}

WORK="$(mktemp -d "${TMPDIR:-/tmp}/docs-drift-XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

in_scope() {
  case "$1" in
    AGENTS.md | docs/*.md | .claude/rules/*.md) return 0 ;;
    skills/*/SKILL.md) return 0 ;;
    *) return 1 ;;
  esac
}

if [ "$#" -gt 0 ]; then
  printf '%s\n' "$@"
else
  git ls-files
fi | sort -u | while IFS= read -r f; do
  in_scope "$f" && [ -f "$f" ] && printf '%s\n' "$f"
done > "$WORK/docs"

# This inventory is a historical port record, not current command guidance.
skipped=$(grep -Fxc 'docs/architecture/dual-implementation-inventory.md' "$WORK/docs" || :)
grep -Fxv 'docs/architecture/dual-implementation-inventory.md' "$WORK/docs" > "$WORK/checked-docs" || :
mv "$WORK/checked-docs" "$WORK/docs"
echo "check-docs-drift: skipped $skipped historical inventory file(s)"

if [ ! -s "$WORK/docs" ]; then
  echo "check-docs-drift: no in-scope markdown to check"
  exit 0
fi

# Pass 1: every claim as "doc<TAB>line<TAB>span<TAB>word word word".
while IFS= read -r doc; do
  awk -v DOC="$doc" '
    /^[ \t]*(```|~~~)/ { fence = !fence; prev = $0; next }
    fence { prev = $0; next }
    {
      ok = ($0 ~ /docs-drift-ok/ || prev ~ /docs-drift-ok/)
      prev = $0
      if (ok) next
      n = split($0, parts, "`")
      for (i = 2; i <= n; i += 2) {
        span = parts[i]
        if (span !~ /^fno( |$)/) continue
        k = split(span, w, " ")
        chain = ""
        for (j = 2; j <= k && j <= 6; j++) {
          if (w[j] !~ /^[a-z][a-z0-9-]*$/) break
          chain = chain (chain == "" ? "" : " ") w[j]
        }
        if (chain != "") printf "%s\t%d\t%s\t%s\n", DOC, FNR, span, chain
      }
    }
  ' "$doc"
done < "$WORK/docs" > "$WORK/claims"

# Resolve a word chain; cache by chain so each prefix runs once.
CACHE="$WORK/cache"
mkdir -p "$CACHE"
resolve() { # prints "ok", "group" or "no" for the chain
  local key="${1// /_}" out
  if [ -f "$CACHE/$key" ]; then cat "$CACHE/$key"; return; fi
  # shellcheck disable=SC2086
  if out="$("$FNO" $1 --help 2>&1)"; then
    # A group lists subcommands as indented "name  description" rows.
    if printf '%s\n' "$out" | grep -Eq '^  [a-z][a-z0-9-]+  +[A-Za-z]'; then
      echo group > "$CACHE/$key"
    else
      echo ok > "$CACHE/$key"
    fi
  else
    if { printf '%s\n' "$out" | grep -Fiq "usage: fno $1" || printf '%s\n' "$out" | grep -Eiq '^error: .* (is required|required)$'; } && ! printf '%s\n' "$out" | grep -Eiq '(unknown command|no such command|no command `)'; then
      echo listed > "$CACHE/$key"
    else
      echo no > "$CACHE/$key"
    fi
  fi
  cat "$CACHE/$key"
}

claims=0
drift=0
listed=0
while IFS=$'\t' read -r doc ln span chain; do
  claims=$((claims + 1))
  prefix=""
  parent_state="group" # the root is a group
  for word in $chain; do
    cur="${prefix:+$prefix }$word"
    state="$(resolve "$cur")"
    if [ "$state" = "listed" ]; then
      listed=$((listed + 1))
      break
    fi
    if [ "$state" = "no" ]; then
      # shellcheck disable=SC2086
      if "$FNO" $prefix --help 2>/dev/null | grep -Eq "^  ${word}([[:space:]]|$)"; then
        listed=$((listed + 1))
        break
      fi
      if [ "$parent_state" = "group" ]; then
        drift=$((drift + 1))
        echo "DRIFT $doc:$ln: \`fno ${cur}\` does not resolve in fno --help"
        echo "    line: \`$span\`"
        echo "    try: $FNO ${prefix:+$prefix }--help"
      fi
      break
    fi
    [ "$state" = "ok" ] && break # a leaf: the rest are arguments
    prefix="$cur"
    parent_state="$state"
  done
done < "$WORK/claims"

echo "check-docs-drift: $listed claim(s) listed by parent help or direct usage but not inspected further"

if [ "$claims" -eq 0 ]; then
  echo "check-docs-drift: read $(wc -l < "$WORK/docs" | tr -d ' ') doc(s) and found 0 fno claims; the span reader matched nothing" >&2
  exit 2
fi

if [ "$drift" -gt 0 ]; then
  echo "check-docs-drift: $drift claim(s) in $claims no longer resolve (mark a deliberate mention with docs-drift-ok)"
  exit 1
fi
echo "check-docs-drift: ok ($claims fno claim(s) resolved)"
exit 0
