#!/usr/bin/env bash
# tests/ci/test_check_docs_drift.sh
#
# Exercises scripts/ci/check-docs-drift.sh against a stub `fno` whose command
# tree is fixed, so the verdicts do not depend on the installed binary.
#
# Run: bash tests/ci/test_check_docs_drift.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/check-docs-drift.sh"

fail() { printf '[docs-drift] FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf '[docs-drift] PASS: %s\n' "$*"; }

[[ -f "$GATE" ]] || fail "gate not found at $GATE"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/docs-drift-test-XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# Tree: fno {backlog {get <id>, groom}, doctor {style}}; `lint` is retired.
cat > "$WORK/fno" <<'STUB'
#!/usr/bin/env bash
args="$*"
case "$args" in
  "--help") printf 'Commands:\n  backlog  the backlog\n  doctor   health\n' ;;
  "lint --help") echo "fno lint is now fno doctor lint" >&2; exit 2 ;;
  "notify --help") echo "fno notify is now fno inbox notify" >&2; exit 2 ;;
  "target --help") echo "fno target is now fno do target" >&2; exit 2 ;;
  "pr --help") echo "fno pr is now fno do pr" >&2; exit 2 ;;
  "mux --help") printf 'Commands:\n  pane  Manage panes.\n' ;;
  "mux bogus --help") echo "fno mux: unrecognized subcommand 'bogus'" >&2; exit 2 ;;
  "backlog --help") printf 'fno backlog\n\n  get    Read a node.\n  groom  Daily pass.\n' ;;
  "doctor --help") printf 'fno doctor\n\n  style  Check text.\n  lint   Repository checks.\n' ;;
  "doctor lint style --help") printf 'Usage: fno doctor lint style [OPTIONS]\n' ;;
  "doctor hidden --help") echo 'error: --events is required' >&2; exit 2 ;;
  "backlog get --help" | "backlog groom --help" | "doctor style --help") printf 'Usage: fno %s [OPTIONS]\n' "${args% --help}" ;;
  "backlog get some-slug --help") printf 'Usage: fno backlog get <id>\n' ;;
  *) echo "no command" >&2; exit 2 ;;
esac
STUB
chmod +x "$WORK/fno"

REPO="$WORK/repo"
mkdir -p "$REPO/docs"
cd "$REPO" || fail "cannot enter scratch repo"
git init -q
git config user.email t@t.t
git config user.name t

run_gate() { DOCS_DRIFT_FNO="$WORK/fno" bash "$GATE" "$@" 2>&1; }

cat > docs/good.md <<'DOC'
Live: `fno backlog get some-slug --flag`, `fno doctor style`, `fno doctor lint style`, `fno doctor hidden`, and `fno backlog groom`.
Not a claim: `fno <cmd>`, `fno --help`, and `cargo run`.
```
fno lint inside a fence is skipped
```
DOC
out=$(run_gate docs/good.md); rc=$?
[[ $rc -eq 0 ]] || fail "live commands should pass (rc=$rc): $out"
grep -q '2 claim(s) could not be inspected further' <<< "$out" || fail "missing listed count: $out"
pass "live commands and arguments resolve"

mkdir -p docs/architecture
echo 'Historical: `fno retired-command`.' > docs/architecture/dual-implementation-inventory.md
out=$(run_gate docs/good.md docs/architecture/dual-implementation-inventory.md); rc=$?
[[ $rc -eq 1 ]] || fail "inventory drift should exit 1 (rc=$rc): $out"
grep -q 'docs/architecture/dual-implementation-inventory.md:1:.*fno retired-command' <<< "$out" || fail "missing inventory drift: $out"
pass "inventory commands are inspected"

cat > docs/bad.md <<'DOC'
Dead leaf under a group: `fno backlog retired-cmd --x`.
Dead group: `fno lint style`.
Unknown mux child: `fno mux bogus`.
Retired aliases: `fno notify`, `fno target init`, `fno pr status`.
<!-- docs-drift-ok: names the retired command on purpose -->
Marked: `fno lint style`.
```
example
```
After fence: `fno lint style`.
DOC
out=$(run_gate docs/bad.md); rc=$?
[[ $rc -eq 1 ]] || fail "removed commands should exit 1 (rc=$rc): $out"
grep -q 'docs/bad.md:1:.*fno backlog retired-cmd' <<< "$out" || fail "missing group-child drift: $out"
grep -q 'docs/bad.md:2:.*fno lint' <<< "$out" || fail "missing top-level drift: $out"
grep -q 'docs/bad.md:3:.*fno mux bogus' <<< "$out" || fail "missing unrecognized subcommand drift: $out"
grep -q 'docs/bad.md:4:.*fno notify' <<< "$out" || fail "missing notify retirement: $out"
grep -q 'docs/bad.md:4:.*fno target' <<< "$out" || fail "missing target retirement: $out"
grep -q 'docs/bad.md:4:.*fno pr' <<< "$out" || fail "missing pr retirement: $out"
grep -q 'docs/bad.md:6' <<< "$out" && fail "docs-drift-ok line was listed: $out"
grep -q 'docs/bad.md:10:.*fno lint' <<< "$out" || fail "wrong line after fence: $out"
pass "removed commands are listed with doc:line; a marked line is not"

: > docs/empty.md
echo 'prose only' > docs/empty.md
out=$(run_gate docs/empty.md); rc=$?
[[ $rc -eq 2 ]] || fail "a doc set with no claims should refuse, not pass (rc=$rc): $out"
pass "zero claims refuses instead of passing"

out=$(DOCS_DRIFT_FNO="$WORK/missing" bash "$GATE" docs/good.md 2>&1); rc=$?
[[ $rc -eq 2 ]] || fail "a missing binary should exit 2 (rc=$rc): $out"
pass "a missing binary refuses"
