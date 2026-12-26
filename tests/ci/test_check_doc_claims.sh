#!/usr/bin/env bash
# tests/ci/test_check_doc_claims.sh
#
# Exercises scripts/ci/check-doc-claims.sh in a scratch git repo so
# `git ls-files` sees real tracked files.
#
# Run: bash tests/ci/test_check_doc_claims.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/check-doc-claims.sh"

fail() { printf '[doc-claims] FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf '[doc-claims] PASS: %s\n' "$*"; }

[[ -f "$GATE" ]] || fail "gate not found at $GATE"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/doc-claims-test-XXXXXX")
trap 'rm -rf "$WORK"' EXIT
REPO="$WORK/repo"
mkdir -p "$REPO/docs" "$REPO/scripts/ci" "$REPO/.claude"
cd "$REPO" || fail "cannot enter scratch repo"
git init -q
git config user.email t@t.t
git config user.name t
printf '.claude/settings.local.json\n' > .gitignore
printf 'one\ntwo\nthree\n' > scripts/ci/live.sh
printf 'x\n' > docs/other.md
git add -A && git commit -q -m base

run_gate() { bash "$GATE" "$@" 2>&1; }

# A doc citing live paths, a live line, and a live link passes.
cat > docs/good.md <<'EOF'
# good
See `scripts/ci/live.sh` and `scripts/ci/live.sh:3` and `scripts/ci/`.
Link: [other](other.md#top) and [web](https://example.com/x).
Not a claim: `cargo test scripts/ci/gone.sh` and `scripts/*/live.sh` and `~/.fno/x/y` and `scripts/...`.
Ignored runtime file: `.claude/settings.local.json`.
```
`scripts/ci/in-a-fence.sh`
```
EOF
OUT=$(run_gate docs/good.md); RC=$?
(( RC == 0 )) || fail "live paths: expected 0, got $RC ($OUT)"
pass "live paths, live line, live link, non-claims, ignored file, fenced block exit 0"

# A doc citing a deleted script fails with the path, the doc line, and a nearest path.
cat > docs/bad.md <<'EOF'
# bad
The gate is `scripts/ci/gone/live.sh`.
EOF
OUT=$(run_gate docs/bad.md); RC=$?
(( RC == 1 )) || fail "dead path: expected 1, got $RC ($OUT)"
grep -q 'docs/bad.md:2' <<< "$OUT" || fail "dead path: no doc line in ($OUT)"
grep -q 'scripts/ci/gone/live.sh is not in git ls-files' <<< "$OUT" || fail "dead path: path not named ($OUT)"
grep -q 'nearest existing: scripts/ci/live.sh' <<< "$OUT" || fail "dead path: no nearest path ($OUT)"
pass "dead path fails and names the path, the line, and the nearest file"

# A specimens line (bare tokens) and a relative link are claims too.
cat > docs/bad2.md <<'EOF'
# bad2
- specimens: scripts/ci/live.sh:2 scripts/ci/missing.sh:9
See [gone](nope.md).
EOF
OUT=$(run_gate docs/bad2.md); RC=$?
(( RC == 1 )) || fail "specimens/link: expected 1, got $RC ($OUT)"
grep -q 'scripts/ci/missing.sh is not in git ls-files' <<< "$OUT" || fail "specimen miss not reported ($OUT)"
grep -q 'nope.md (link)' <<< "$OUT" || fail "link miss not reported ($OUT)"
grep -q 'live.sh is not in git' <<< "$OUT" && fail "live specimen wrongly reported ($OUT)"
pass "bare specimen token and relative link are checked"

# A line past the end of a live file warns and still exits 0.
printf '# warn\n`scripts/ci/live.sh:99`\n' > docs/warn.md
OUT=$(run_gate docs/warn.md); RC=$?
(( RC == 0 )) || fail "past-end line: expected 0, got $RC ($OUT)"
grep -q 'WARN' <<< "$OUT" || fail "past-end line: no warning ($OUT)"
pass "line past end of file warns, exits 0"

# The marker keeps a planned path legal.
printf '# planned\n<!-- doc-claims-ok: lands in the next PR -->\n`scripts/ci/planned.sh`\n' > docs/planned.md
OUT=$(run_gate docs/planned.md); RC=$?
(( RC == 0 )) || fail "marker: expected 0, got $RC ($OUT)"
pass "doc-claims-ok marker clears a planned path"

# Default mode reads only files changed against the base; unchanged debt stays quiet.
cp docs/bad.md docs/old-debt.md
git add -A && git commit -q -m debt
git branch -q fake-base HEAD
printf '# fresh\n`scripts/ci/live.sh`\n' > docs/fresh.md
git add -A && git commit -q -m fresh
OUT=$(DOC_CLAIMS_BASE=fake-base run_gate); RC=$?
(( RC == 0 )) || fail "changed-only: expected 0, got $RC ($OUT)"
grep -q '1 files' <<< "$OUT" || fail "changed-only: expected one file read ($OUT)"
OUT=$(run_gate --all); RC=$?
(( RC == 1 )) || fail "--all: expected 1 from old debt, got $RC ($OUT)"
pass "default reads changed files only; --all reads the debt"

# A base that does not resolve is a refusal, never a quiet pass.
OUT=$(DOC_CLAIMS_BASE=no-such-ref run_gate); RC=$?
(( RC == 2 )) || fail "missing base: expected 2, got $RC ($OUT)"
pass "unresolvable base exits 2"

echo "[doc-claims] all passed"
