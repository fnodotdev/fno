#!/usr/bin/env bash
# tests/ci/test_image_leaks_hosts.sh
#
# Exercises the --hosts needle of scripts/ci/check-image-leaks.sh against
# OCR'd images, including a hosts file whose last line has no newline, and
# the --needs-ocr answer the tesseract install step reads: 0 OCR-relevant
# change, 3 none, 1 base does not resolve. The needs-ocr cases need only
# git, so they run on every host. The OCR cases read two committed fixture
# pictures under tests/fixtures/ (invented host names only), so they need
# tesseract alone: without it they skip only when the gate answers that
# nothing OCR-relevant changed, and fail when it answers that it does.
#
# Run: bash tests/ci/test_image_leaks_hosts.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/check-image-leaks.sh"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0
run() {
  local want="$1" label="$2" got; shift 2
  bash "$GATE" "$@" >/dev/null 2>&1; got=$?
  if [[ "$got" -eq "$want" ]]; then PASS=$((PASS + 1)); else
    FAIL=$((FAIL + 1)); printf 'FAIL: %s\n  want exit %s, got %s\n' "$label" "$want" "$got"; fi
}

# --- --needs-ocr: the gate's own diff answers; no OCR involved ---
# The answer runs in a throwaway repo whose identity is set repo-locally,
# never through a per-call override.
REPO="$TMP/repo"
git init -q "$REPO"
git -C "$REPO" config user.email t@example
git -C "$REPO" config user.name t
git -C "$REPO" commit -q --allow-empty -m base
BASE_SHA="$(git -C "$REPO" rev-parse HEAD)"
printf 'plain bytes, not a real png\n' > "$REPO/decoy.png"
git -C "$REPO" add decoy.png
git -C "$REPO" commit -q -m img

runrepo() {
  local want="$1" label="$2" got; shift 2
  (cd "$REPO" && bash "$GATE" "$@") >/dev/null 2>&1; got=$?
  if [[ "$got" -eq "$want" ]]; then PASS=$((PASS + 1)); else
    FAIL=$((FAIL + 1)); printf 'FAIL: %s\n  want exit %s, got %s\n' "$label" "$want" "$got"; fi
}

runrepo 0 'needs-ocr: one added image vs base' --needs-ocr --base "$BASE_SHA"
runrepo 3 'needs-ocr: nothing OCR-relevant changed' --needs-ocr --base HEAD
runrepo 1 'needs-ocr: base does not resolve' --needs-ocr --base no-such-ref
runrepo 2 'needs-ocr: file args are misuse' --needs-ocr "$REPO/decoy.png"

# One commit holding only the gate script, then one holding only a fixture
# picture, so each widened pathspec proves itself alone.
IMG_SHA="$(git -C "$REPO" rev-parse HEAD)"
mkdir -p "$REPO/scripts/ci"
cp "$GATE" "$REPO/scripts/ci/check-image-leaks.sh"
git -C "$REPO" add scripts/ci
git -C "$REPO" commit -q -m gate
runrepo 0 'needs-ocr: gate script change alone answers yes' --needs-ocr --base "$IMG_SHA"

GATE_SHA="$(git -C "$REPO" rev-parse HEAD)"
mkdir -p "$REPO/tests/fixtures"
cp "$SCRIPT_DIR/../fixtures/ocr-studio-a.png" "$REPO/tests/fixtures/ocr-studio-a.png"
git -C "$REPO" add tests/fixtures
git -C "$REPO" commit -q -m pic
runrepo 0 'needs-ocr: fixture picture change alone answers yes' --needs-ocr --base "$GATE_SHA"
runrepo 3 'needs-ocr: tree holds gate paths, empty diff answers no' --needs-ocr --base HEAD

# --- --hosts needles: OCR cases against the committed fixtures ---
# The fixtures carry invented host names only; the real-name needles live
# in the hosts files below. No ImageMagick: the pictures are committed, so
# the cases need tesseract alone.
FIXTURES="$(cd "${SCRIPT_DIR}/../fixtures" && pwd)"
REAL_PNG="$FIXTURES/ocr-studio-a.png"
DEMO_PNG="$FIXTURES/ocr-demo-host.png"

OCR=0; OCR_RUNS=0
runocr() { OCR_RUNS=$((OCR_RUNS + 1)); run "$@"; }

if [[ -f "$REAL_PNG" && -f "$DEMO_PNG" ]]; then
  if command -v tesseract >/dev/null 2>&1; then
    OCR=1
  else
    # Missing tool with an OCR-relevant diff is red, never a skip: the
    # install step reads --needs-ocr, so a yes here means the tool was
    # supposed to be installed ahead of this step. A no keeps the skip.
    bash "$GATE" --needs-ocr >/dev/null 2>&1; ans=$?
    if [[ "$ans" -eq 3 ]]; then
      echo "skip: tesseract missing and nothing OCR-relevant changed; OCR cases skipped"
    else
      FAIL=$((FAIL + 1))
      printf 'FAIL: tesseract missing but the gate answers OCR needed (exit %s)\n' "$ans"
    fi
  fi
else
  FAIL=$((FAIL + 1)); printf 'FAIL: OCR fixture pictures missing: %s %s\n' "$REAL_PNG" "$DEMO_PNG"
fi

if [[ "$OCR" -eq 1 ]]; then
  printf 'laptop-b\nstudio-a\n' > "$TMP/h-nl.txt"
  printf 'laptop-b\nstudio-a' > "$TMP/h-nonl.txt"
  printf '# real hosts\n\nstudio-a\n# end\n\n' > "$TMP/h-comments.txt"
  printf 'laptop-b\n' > "$TMP/h-other.txt"

  printf '# only a comment\n\n' > "$TMP/h-empty.txt"
  : > "$TMP/h-zero.txt"

  runocr 1 'listed host, trailing newline'      --hosts "$TMP/h-nl.txt" "$REAL_PNG"
  runocr 1 'listed host on a last line, no newline' --hosts "$TMP/h-nonl.txt" "$REAL_PNG"
  runocr 1 'comments and blanks skipped'        --hosts "$TMP/h-comments.txt" "$REAL_PNG"
  runocr 0 'demo image clean'                   --hosts "$TMP/h-nonl.txt" "$DEMO_PNG"
  runocr 0 'unlisted host passes'               --hosts "$TMP/h-other.txt" "$REAL_PNG"
  runocr 2 'unreadable hosts file refuses'      --hosts "$TMP/missing.txt" "$REAL_PNG"
  runocr 2 'comments-only hosts file refuses'   --hosts "$TMP/h-empty.txt" "$DEMO_PNG"
  runocr 2 'zero-byte hosts file refuses'       --hosts "$TMP/h-zero.txt" "$DEMO_PNG"
  printf 'ocr host cases: %s run\n' "$OCR_RUNS"
fi

printf '%s passed, %s failed\n' "$PASS" "$FAIL"
[[ "$FAIL" -eq 0 ]]
