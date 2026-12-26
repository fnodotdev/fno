#!/usr/bin/env bash
# tests/ci/test_image_leaks_hosts.sh
#
# Exercises the --hosts needle of scripts/ci/check-image-leaks.sh against
# OCR'd images, including a hosts file whose last line has no newline.
#
# Run: bash tests/ci/test_image_leaks_hosts.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/check-image-leaks.sh"
command -v tesseract >/dev/null 2>&1 || { echo "skip: tesseract missing"; exit 0; }
IM="$(command -v magick || command -v convert || true)"
[[ -n "$IM" ]] || { echo "skip: ImageMagick missing"; exit 0; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
shot() { "$IM" -size 700x90 xc:white -pointsize 36 -fill black -annotate +10+60 "host $2 online" "$TMP/$1.png"; }
shot real studio-a
shot demo demo-host

PASS=0; FAIL=0
run() {
  local want="$1" label="$2" got; shift 2
  bash "$GATE" "$@" >/dev/null 2>&1; got=$?
  if [[ "$got" -eq "$want" ]]; then PASS=$((PASS + 1)); else
    FAIL=$((FAIL + 1)); printf 'FAIL: %s\n  want exit %s, got %s\n' "$label" "$want" "$got"; fi
}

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

printf '%s passed, %s failed\n' "$PASS" "$FAIL"
[[ "$FAIL" -eq 0 ]]
