#!/usr/bin/env bash
# test_emit_attestation_fresh_dedup.sh
#
# Unit tests for the two x-085c branches in
# skills/review/scripts/emit-attestation.sh, isolated from the larger
# test_emit_attestation.sh so neither file's fixture grows:
#
# 1. reviewed_base_sha: for reviewer=code-review, a matching `fno do review
#    read --receipt` answer is used instead of the script's own
#    git-merge-base computation; a non-matching or absent answer falls
#    through to exactly the prior computation.
# 2. --repeat-keys-file: for reviewer_context=fresh with a findings file,
#    the script reads `fno do review prior-findings` and passes its answer
#    to `fno do review classify`; for every other reviewer_context, it does
#    not.
#
# Everything here stubs `fno` entirely (no compiled binary needed), so this
# file runs under D3323 (no local compile) the same way
# test_emit_attestation.sh already does for its non-classify cases.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
EMITTER="$REPO_ROOT/skills/review/scripts/emit-attestation.sh"

[[ -f "$EMITTER" ]] || { echo "FAIL: emitter not found at $EMITTER" >&2; exit 1; }

PASS=0
FAIL=0
pass() { echo "  PASS: $*"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $*"; FAIL=$((FAIL + 1)); }

TMP="$(cd "$(mktemp -d -t emit-attestation-dedup-XXXXXX)" && pwd -P)"
trap 'rm -rf "$TMP"' EXIT

REPO="$TMP/repo"
git init -q -b feature/x-085c "$REPO"
git -C "$REPO" config user.email t@t.t
git -C "$REPO" config user.name t
echo one > "$REPO/a.txt"
git -C "$REPO" add a.txt
git -C "$REPO" commit -qm "base"
BASE_SHA="$(git -C "$REPO" rev-parse HEAD)"
git -C "$REPO" update-ref refs/remotes/origin/main "$BASE_SHA"
# A real intermediate commit stands in for an incremental round's prior
# attested head: its sha is a valid ancestor of HEAD, but is NOT the merge
# base, so a receipt-sourced reviewed_base_sha is distinguishable from one
# the script's own merge-base computation would produce.
echo two >> "$REPO/a.txt"
git -C "$REPO" add a.txt
git -C "$REPO" commit -qm "round one"
ROUND1_SHA="$(git -C "$REPO" rev-parse HEAD)"
echo three >> "$REPO/a.txt"
git -C "$REPO" add a.txt
git -C "$REPO" commit -qm "feature"
HEAD_SHA="$(git -C "$REPO" rev-parse HEAD)"

# A stub `fno` that: answers --print-branch/--base the ordinary way, answers
# --receipt from CASE_RECEIPT_HEAD/CASE_RECEIPT_BASE (empty means "no
# receipt"), answers `review prior-findings` with CASE_PRIOR_KEYS (one per
# line), captures every `review classify` argv verbatim so a test can assert
# --repeat-keys-file was or was not passed, and returns a canned classify
# record carrying one blocking finding.
cat > "$TMP/fno-stub" <<'STUB'
#!/usr/bin/env bash
stub_dir="$(cd "$(dirname "$0")" && pwd)"
if [[ "$*" == "do review read --print-branch" ]]; then
  b="$(git rev-parse --abbrev-ref HEAD 2>/dev/null)"
  [[ -n "$b" && "$b" != "HEAD" ]] && printf '%s\n' "$b" || { echo "error: detached" >&2; exit 3; }
  exit 0
fi
if [[ "$*" == "do review read --base" ]]; then
  printf '%s\n' "${CASE_BASE:-main}"
  exit 0
fi
if [[ "$*" == "do review read --receipt" ]]; then
  if [[ -n "${CASE_RECEIPT_HEAD:-}" ]]; then
    printf 'base_sha %s\n' "${CASE_RECEIPT_BASE:-}"
    printf 'head_sha %s\n' "${CASE_RECEIPT_HEAD:-}"
    printf 'diff_sha256 deadbeef\n'
    exit 0
  fi
  echo "error: this session has no receipt for this head" >&2
  exit 3
fi
if [[ "$1" == "do" && "$2" == "review" && "$3" == "prior-findings" ]]; then
  printf '%s\n' "$@" > "$stub_dir/last-prior-findings.txt"
  [[ -n "${CASE_PRIOR_KEYS:-}" ]] && printf '%s\n' "${CASE_PRIOR_KEYS:-}"
  exit 0
fi
if [[ "$1" == "do" && "$2" == "review" && "$3" == "classify" ]]; then
  printf '%s\n' "$@" > "$stub_dir/last-classify.txt"
  cat <<'RECORD'
{"findings_blocking": 1, "findings_nonblocking": 0, "category_histogram": {"correctness": 1}, "findings": [{"category": "correctness", "verdict": "CONFIRMED", "blocking": true, "has_required_fields": true, "finding_key": "a.py:1:correctness", "summary": "x", "autofix_class": null, "owner": null, "pre_existing": false, "repeat": true}]}
RECORD
  exit 0
fi
if [[ "$1" == "doctor" && "$2" == "event" && "$3" == "emit" ]]; then
  printf '%s\n' "$@" > "$stub_dir/last-emit.txt"
  exit 0
fi
exit 0
STUB
chmod +x "$TMP/fno-stub"

stored() { # one field of the last emitted payload: stored <jq-path>
  [[ -f "$TMP/last-emit.txt" ]] || { echo "<no-emit>"; return; }
  tail -1 "$TMP/last-emit.txt" | jq -r "$1 // \"<missing>\""
}

emit() { # emit <reviewer> <verdict> [reviewer_context] [execution_context] [extra args...]
  (cd "$REPO" && env -u ANTHROPIC_MODEL -u ANTHROPIC_BASE_URL \
    FNO="$TMP/fno-stub" bash "$EMITTER" "$@") >/dev/null 2>&1
}

# --- 1. reviewed_base_sha prefers a matching receipt, code-review only ----

rm -f "$TMP/last-emit.txt"
export CASE_RECEIPT_HEAD="$HEAD_SHA" CASE_RECEIPT_BASE="$ROUND1_SHA"
emit code-review pass
got="$(stored '.reviewed_base_sha')"
[[ "$got" == "$ROUND1_SHA" ]] \
  && pass "a matching receipt's base_sha is used for code-review, not the merge-base" \
  || fail "want $ROUND1_SHA (the receipt's incremental base), got '$got'"

rm -f "$TMP/last-emit.txt"
unset CASE_RECEIPT_HEAD CASE_RECEIPT_BASE
emit code-review pass
got="$(stored '.reviewed_base_sha')"
[[ "$got" == "$BASE_SHA" ]] \
  && pass "no receipt falls through to the merge-base computation" \
  || fail "want $BASE_SHA (merge-base), got '$got'"

rm -f "$TMP/last-emit.txt"
export CASE_RECEIPT_HEAD="$ROUND1_SHA" CASE_RECEIPT_BASE="$ROUND1_SHA"
emit code-review pass
got="$(stored '.reviewed_base_sha')"
[[ "$got" == "$BASE_SHA" ]] \
  && pass "a head-mismatched receipt falls through to the merge-base computation" \
  || fail "want $BASE_SHA (merge-base), got '$got'"
unset CASE_RECEIPT_HEAD CASE_RECEIPT_BASE

rm -f "$TMP/last-emit.txt"
export CASE_RECEIPT_HEAD="$HEAD_SHA" CASE_RECEIPT_BASE="$ROUND1_SHA"
emit declare pass
got="$(stored '.reviewed_base_sha')"
[[ "$got" == "$BASE_SHA" ]] \
  && pass "a non-code-review reviewer never reads the receipt" \
  || fail "declare must ignore the receipt; want $BASE_SHA, got '$got'"
unset CASE_RECEIPT_HEAD CASE_RECEIPT_BASE

# --- 2. --repeat-keys-file only for reviewer_context=fresh, with findings --

FINDINGS="$TMP/findings.json"
echo '{"findings": [{"category": "correctness", "file": "a.py", "line": 1, "summary": "x", "failure_scenario": "y"}]}' > "$FINDINGS"

rm -f "$TMP/last-classify.txt" "$TMP/last-prior-findings.txt"
export CASE_PRIOR_KEYS="a.py:1:correctness"
emit code-review pass fresh fork --findings-file "$FINDINGS"
[[ -f "$TMP/last-prior-findings.txt" ]] \
  && pass "a fresh round calls prior-findings" \
  || fail "a fresh round must call fno do review prior-findings"
if [[ -f "$TMP/last-classify.txt" ]] && grep -q -- '--repeat-keys-file' "$TMP/last-classify.txt"; then
  pass "a fresh round's classify call carries --repeat-keys-file"
else
  fail "a fresh round's classify call must carry --repeat-keys-file: $(cat "$TMP/last-classify.txt" 2>/dev/null)"
fi
got="$(stored '.findings[0].repeat')"
[[ "$got" == "true" ]] \
  && pass "the emitted record carries the classifier's repeat mark through unchanged" \
  || fail "want repeat=true on the emitted finding, got '$got'"

rm -f "$TMP/last-classify.txt" "$TMP/last-prior-findings.txt"
emit code-review pass --findings-file "$FINDINGS"
[[ ! -f "$TMP/last-prior-findings.txt" ]] \
  && pass "the regular (non-fresh) lane never calls prior-findings" \
  || fail "the regular lane must not call fno do review prior-findings"
if [[ -f "$TMP/last-classify.txt" ]] && grep -q -- '--repeat-keys-file' "$TMP/last-classify.txt"; then
  fail "the regular lane's classify call must not carry --repeat-keys-file: $(cat "$TMP/last-classify.txt")"
else
  pass "the regular lane's classify call carries no --repeat-keys-file"
fi
unset CASE_PRIOR_KEYS

echo "emit-attestation-fresh-dedup: $PASS passed, $FAIL failed"
[[ $FAIL -eq 0 ]]
