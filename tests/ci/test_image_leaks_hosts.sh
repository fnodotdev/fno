#!/usr/bin/env bash
# tests/ci/test_image_leaks_hosts.sh
#
# Exercises the --hosts needle of scripts/ci/check-image-leaks.sh against
# OCR'd images, including a hosts file whose last line has no newline, and
# the --changed-images answer the tesseract install step reads: 0 images
# changed, 3 none, 1 base does not resolve. The changed-images cases need
# only git, so they run on every host; the OCR cases keep their tool skip.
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

# --- --changed-images: the gate's own diff answers; no OCR involved ---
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

runrepo 0 'changed-images: one added image vs base' --changed-images --base "$BASE_SHA"
runrepo 3 'changed-images: no image changed' --changed-images --base HEAD
runrepo 1 'changed-images: base does not resolve' --changed-images --base no-such-ref
runrepo 2 'changed-images: file args are misuse' --changed-images "$REPO/decoy.png"

# --- --hosts needles: OCR cases, skipped when the tools are missing ---
OCR=1
command -v tesseract >/dev/null 2>&1 || { echo "skip: tesseract missing; OCR cases skipped"; OCR=0; }
IM="$(command -v magick || command -v convert || true)"
[[ -n "$IM" ]] || { echo "skip: ImageMagick missing; OCR cases skipped"; OCR=0; }

if [[ "$OCR" -eq 1 ]]; then
  shot() { "$IM" -size 700x90 xc:white -pointsize 36 -fill black -annotate +10+60 "host $2 online" "$TMP/$1.png"; }
  shot real studio-a
  shot demo demo-host

  printf 'laptop-b\nstudio-a\n' > "$TMP/h-nl.txt"
  printf 'laptop-b\nstudio-a' > "$TMP/h-nonl.txt"
  printf '# real hosts\n\nstudio-a\n# end\n\n' > "$TMP/h-comments.txt"
  printf 'laptop-b\n' > "$TMP/h-other.txt"

  printf '# only a comment\n\n' > "$TMP/h-empty.txt"
  : > "$TMP/h-zero.txt"

  run 1 'listed host, trailing newline'      --hosts "$TMP/h-nl.txt" "$TMP/real.png"
  run 1 'listed host on a last line, no newline' --hosts "$TMP/h-nonl.txt" "$TMP/real.png"
  run 1 'comments and blanks skipped'        --hosts "$TMP/h-comments.txt" "$TMP/real.png"
  run 0 'demo image clean'                   --hosts "$TMP/h-nonl.txt" "$TMP/demo.png"
  run 0 'unlisted host passes'               --hosts "$TMP/h-other.txt" "$TMP/real.png"
  run 2 'unreadable hosts file refuses'      --hosts "$TMP/missing.txt" "$TMP/real.png"
  run 2 'comments-only hosts file refuses'    --hosts "$TMP/h-empty.txt" "$TMP/demo.png"
  run 2 'zero-byte hosts file refuses'        --hosts "$TMP/h-zero.txt" "$TMP/demo.png"
fi

printf '%s passed, %s failed\n' "$PASS" "$FAIL"
[[ "$FAIL" -eq 0 ]]
