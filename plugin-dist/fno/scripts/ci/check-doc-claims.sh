#!/usr/bin/env bash
# check-doc-claims.sh - CI gate: a repo path a doc cites must exist in the tree.
#
# A doc that names `scripts/ci/foo.sh`, a `crates/x/src/y.rs:120` specimen, or a
# relative link is a claim about the tree. Nothing re-reads the claim when the
# file moves, so the AGENTS.md pitfalls corpus and docs/architecture rot
# silently. This gate reads the claims and checks them against `git ls-files`.
#
# Scope: markdown under docs/, .claude/rules/, skills/*/SKILL.md, and AGENTS.md.
# By default only files changed against $DOC_CLAIMS_BASE (default origin/main)
# are read, so old debt does not block an unrelated PR. `--all` reads every
# in-scope file. Explicit file arguments read exactly those files.
#
# A claim is one of:
#   - a backticked span that is wholly a repo-relative path, with an optional
#     :LINE or :LINE-LINE suffix, whose first segment is a tracked top-level
#     directory (`crates/fno/src/main.rs:12`);
#   - a bare path token on a `- specimens:` line (the pitfalls format);
#   - a relative markdown link target, resolved from the doc's directory.
# Fenced code blocks are skipped. A span with a glob, placeholder, ellipsis
# segment, or extra words is not a claim, so `cargo test crates/x`,
# `skills/*/SKILL.md` and `tests/...` pass.
#
# Verdicts:
#   FAIL  the path is not in `git ls-files` (nor a directory holding tracked
#         files), and is not gitignored
#   WARN  the file exists but the cited line is past its last line
# A planned path stays legal with `doc-claims-ok` on the same line or the line
# above (an HTML comment works), naming why it does not exist yet.
#
# Each FAIL prints the doc line and the nearest existing path: a tracked file
# with the same basename, else the deepest parent directory that exists.
#
# Run: bash scripts/ci/check-doc-claims.sh [--all | file.md ...]
# Exit 0 clean (warnings allowed); 1 on a FAIL; 2 when the gate cannot run.

set -uo pipefail

REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "check-doc-claims: not inside a git work tree" >&2
  exit 2
}
cd "$REPO_ROOT"

BASE="${DOC_CLAIMS_BASE:-origin/main}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/doc-claims-XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

TRACKED="$WORK/tracked"
DOCS="$WORK/docs"
git ls-files > "$TRACKED"
[ -s "$TRACKED" ] || { echo "check-doc-claims: git ls-files returned nothing; refusing to pass" >&2; exit 2; }

in_scope() {
  case "$1" in
    AGENTS.md) return 0 ;;
    docs/*.md | .claude/rules/*.md) return 0 ;;
    skills/*/SKILL.md) return 0 ;;
    *) return 1 ;;
  esac
}

candidates() {
  if [ "${1:-}" = "--all" ]; then
    cat "$TRACKED"
  elif [ "$#" -gt 0 ]; then
    printf '%s\n' "$@"
  else
    # Three dots: the branch's own commits, so a branch behind the base does
    # not inherit the docs the base changed. Then the uncommitted delta.
    git diff --name-only --diff-filter=ACMR "$BASE"...HEAD --
    git diff --name-only --diff-filter=ACMR HEAD --
    git ls-files -o --exclude-standard
  fi
}

if [ "$#" -eq 0 ] && ! git rev-parse --verify -q "$BASE" > /dev/null; then
  echo "check-doc-claims: base '$BASE' not found; fetch it or pass --all or files (a silent full scan would fail on old debt)" >&2
  exit 2
fi

: > "$DOCS"
candidates "$@" | sort -u | while IFS= read -r f; do
  in_scope "$f" && [ -f "$f" ] && printf '%s\n' "$f"
done > "$DOCS"

if [ ! -s "$DOCS" ]; then
  echo "check-doc-claims: no in-scope markdown to check"
  exit 0
fi

awk -v TRACKED="$TRACKED" -v DOCS="$DOCS" '
function dirname(p,   i) { i = match(p, /\/[^\/]*$/); return i ? substr(p, 1, i - 1) : "" }
function basename(p) { sub(/^.*\//, "", p); return p }

# Collapse . and .. segments. Returns "" when the path climbs out of the root.
function normalize(p,   n, parts, i, out, m, stack) {
  n = split(p, parts, "/")
  m = 0
  for (i = 1; i <= n; i++) {
    if (parts[i] == "" || parts[i] == ".") continue
    if (parts[i] == "..") { if (m == 0) return ""; m--; continue }
    stack[++m] = parts[i]
  }
  out = ""
  for (i = 1; i <= m; i++) out = out (i > 1 ? "/" : "") stack[i]
  return out
}

function exists(p) { return (p in FILES) || (p in DIRS) }

function nearest(p,   b, i, hit, n, d) {
  b = basename(p)
  n = 0
  for (i = 1; i <= NF_; i++) {
    if (basename(ORDER[i]) == b) { hit = hit (n ? ", " : "") ORDER[i]; if (++n == 3) break }
  }
  if (n) return hit
  d = dirname(p)
  while (d != "" && !(d in DIRS)) d = dirname(d)
  return d == "" ? "(no tracked parent)" : d "/"
}

function linecount(p,   n, l) {
  if (p in LINES) return LINES[p]
  n = 0
  while ((getline l < p) > 0) n++
  close(p)
  return LINES[p] = n
}

function report(kind, doc, ln, text, cited, extra) {
  if (kind == "FAIL") fails++
  else warns++
  printf "%s %s:%d: %s\n    line: %s\n    %s\n", kind, doc, ln, cited, text, extra
}

# One claim: a repo-relative path with an optional line suffix.
function check_path(doc, ln, text, tok, okmark,   p, lineno, last, m, rng, n) {
  p = tok
  lineno = 0; last = 0
  if (match(p, /:[0-9]+(-[0-9]+)?$/)) {
    m = substr(p, RSTART + 1)
    p = substr(p, 1, RSTART - 1)
    split(m, rng, "-")
    lineno = rng[1] + 0
    last = (rng[2] != "" ? rng[2] + 0 : lineno)
  }
  sub(/\/$/, "", p)
  checked++
  if (okmark) return
  if (!exists(p)) {
    # A gitignored runtime path (.claude/settings.local.json) is a real claim
    # about a file no checkout tracks.
    if (system("git check-ignore -q -- \x27" p "\x27") == 0) return
    report("FAIL", doc, ln, text, p " is not in git ls-files", "nearest existing: " nearest(p))
    return
  }
  if (lineno > 0 && (p in FILES)) {
    n = linecount(p)
    if (last > n || lineno < 1)
      report("WARN", doc, ln, text, p ":" m " is past the end of the file", "file has " n " lines")
  }
}

function check_link(doc, ln, text, target, okmark,   p) {
  sub(/[ \t].*$/, "", target)
  sub(/^</, "", target); sub(/>$/, "", target)
  if (target ~ /^(https?:|mailto:|#|\/|~)/ || target ~ /[{}$*<>]/) return
  sub(/[#?].*$/, "", target)
  if (target == "") return
  p = normalize(dirname(doc) "/" target)
  checked++
  if (okmark) return
  if (p == "" || !exists(p))
    report("FAIL", doc, ln, text, target " (link) does not resolve to a tracked path", "nearest existing: " (p == "" ? "(outside the repo)" : nearest(p)))
}

function is_path_span(s,   top, i) {
  if (s !~ /^[A-Za-z0-9_.][A-Za-z0-9_.\/-]*(:[0-9]+(-[0-9]+)?)?$/) return 0
  if (s !~ /\//) return 0
  # An ellipsis segment (`tests/...`) quotes a shape, not a path.
  if (s ~ /(^|\/)\.\.\.(\/|:|$)/) return 0
  i = index(s, "/")
  top = substr(s, 1, i - 1)
  return (top in TOPS)
}

function scan(doc,   ln, line, prev, fence, parts, n, i, rest, tgt, ok, toks, k, t) {
  ln = 0; fence = 0; prev = ""
  while ((getline line < doc) > 0) {
    ln++
    if (line ~ /^[ \t]*(```|~~~)/) { fence = !fence; prev = line; continue }
    if (fence) { prev = line; continue }
    ok = (line ~ /doc-claims-ok/ || prev ~ /doc-claims-ok/)

    n = split(line, parts, "`")
    for (i = 2; i <= n; i += 2) if (is_path_span(parts[i])) check_path(doc, ln, line, parts[i], ok)

    if (line ~ /^[ \t]*[-*][ \t]+specimens:/) {
      k = split(line, toks, /[ \t,;]+/)
      for (i = 1; i <= k; i++) {
        t = toks[i]
        if (t ~ /`/) continue
        sub(/[.)]+$/, "", t)
        if (is_path_span(t)) check_path(doc, ln, line, t, ok)
      }
    }

    rest = line
    while (match(rest, /\]\([^)]*\)/)) {
      # check_link calls match() itself, which clobbers RSTART and RLENGTH.
      tgt = substr(rest, RSTART + 2, RLENGTH - 3)
      rest = substr(rest, RSTART + RLENGTH)
      check_link(doc, ln, line, tgt, ok)
    }
    prev = line
  }
  close(doc)
}

BEGIN {
  while ((getline p < TRACKED) > 0) {
    FILES[p] = 1; ORDER[++NF_] = p
    d = p
    while ((d = dirname(d)) != "") DIRS[d] = 1
    top = p; if (index(p, "/")) { sub(/\/.*$/, "", top); TOPS[top] = 1 }
  }
  close(TRACKED)
  while ((getline doc < DOCS) > 0) { ndocs++; scan(doc) }
  printf "check-doc-claims: %d claims in %d files, %d fail, %d warn\n", checked, ndocs, fails + 0, warns + 0
  exit (fails > 0 ? 1 : 0)
}
'
