#!/usr/bin/env bash
# check-image-leaks.sh - CI gate that keeps screenshot images carrying
# live-system data out of the public repo.
#
# A preview.png shot against the live system merged to main with the panels
# PR 42, and an OCR sweep on 2026-11-15 measured 7 tracked images still
# carrying /Users/<user> paths, real session uuids and machine rows. This
# gate OCRs every image CHANGED against the base ref and matches the needle
# shapes a runner can judge without machine facts:
#   uuid-shaped session ids   [0-9a-f]{8}-...-[0-9a-f]{12}
#   home path prefixes        /Users/<name>, /home/<name>
# Machine names stay a capture-time check: `fno mux pane run --shot` scans
# them with scutil, which only the captured machine can read. A runner that
# holds the user's machine list (a private repo's CI) passes that file with
# --hosts, and any image whose OCR names a listed host fails too. Existing
# images are grandfathered; only changed files are scanned.
#
# Run: bash scripts/ci/check-image-leaks.sh [--needs-ocr] [--base <ref>] [--hosts <file>] [file...]
#   --needs-ocr      answer only whether this diff needs the OCR tooling,
#                    then stop: exit 0 it does, 3 nothing OCR-relevant
#                    changed, 1 the base does not resolve. An image change
#                    needs it, and so does a change to this gate script,
#                    its test, or the two OCR fixture pictures under
#                    tests/fixtures/: a PR that edits the gate always gets
#                    the tool its own OCR cases need. No scan runs. The
#                    tesseract install step reads this answer instead of
#                    re-deriving it. File args and --hosts are misuse with
#                    this flag.
#   --base <ref>    diff base; env BASE_REF wins over the origin/main default
#   --hosts <file>  one real host name per line; blank lines and # comments skipped
#   file...         scan exactly these files (local test mode, no diff)
# Exit: 0 clean, 1 a leak or an unusable scan, 2 misuse (a --hosts file naming no host included), 3 nothing OCR-relevant changed (--needs-ocr only).

set -euo pipefail

BASE=""
HOSTS_FILE=""
NEEDS_OCR=0
FILES=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --needs-ocr)
      NEEDS_OCR=1; shift ;;
    --base)
      [[ $# -ge 2 ]] || { echo "check-image-leaks: --base needs a ref" >&2; exit 2; }
      BASE="$2"; shift 2 ;;
    --base=*)
      BASE="${1#--base=}"; shift ;;
    --hosts)
      [[ $# -ge 2 ]] || { echo "check-image-leaks: --hosts needs a file" >&2; exit 2; }
      HOSTS_FILE="$2"; shift 2 ;;
    --hosts=*)
      HOSTS_FILE="${1#--hosts=}"; shift ;;
    -*)
      echo "check-image-leaks: unknown flag $1" >&2; exit 2 ;;
    *)
      FILES+=("$1"); shift ;;
  esac
done
# BASE_REF carries a branch name (the workflow's github.base_ref), so it
# resolves through origin/ like the sibling gates; --base takes any ref.
if [[ -z "$BASE" && -n "${BASE_REF:-}" ]]; then
  BASE="origin/${BASE_REF}"
fi
BASE="${BASE:-origin/main}"

if [[ $NEEDS_OCR -eq 1 ]]; then
  if [[ ${#FILES[@]} -gt 0 ]]; then
    echo "check-image-leaks: --needs-ocr reads the diff; pass no files" >&2
    exit 2
  fi
  if [[ -n "$HOSTS_FILE" ]]; then
    echo "check-image-leaks: --needs-ocr answers the diff; --hosts shapes the scan, not the answer" >&2
    exit 2
  fi
fi

REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"

if [[ ${#FILES[@]} -eq 0 ]]; then
  if ! git -C "$REPO_ROOT" rev-parse --verify --quiet "$BASE" >/dev/null 2>&1; then
    echo "check-image-leaks: base $BASE does not resolve; cannot diff" >&2
    exit 1
  fi
  # --needs-ocr widens the diff: the gate script, its test and the fixture
  # pictures need the tool as much as an image does, or a PR editing the
  # gate would silently skip its own OCR cases.
  paths=('*.png' '*.jpg' '*.jpeg')
  if [[ $NEEDS_OCR -eq 1 ]]; then
    paths+=(scripts/ci/check-image-leaks.sh tests/ci/test_image_leaks_hosts.sh tests/fixtures/ocr-studio-a.png tests/fixtures/ocr-demo-host.png)
  fi
  while IFS= read -r f; do
    FILES+=("$f")
  done < <(git -C "$REPO_ROOT" diff --name-only --diff-filter=ACMR "$BASE" -- "${paths[@]}" | sort -u)
fi

if [[ $NEEDS_OCR -eq 1 ]]; then
  if [[ ${#FILES[@]} -eq 0 ]]; then
    echo "check-image-leaks: nothing needing OCR changed vs $BASE"
    exit 3
  fi
  echo "check-image-leaks: OCR needed: ${#FILES[@]} file(s) changed vs $BASE"
  exit 0
fi

if [[ ${#FILES[@]} -eq 0 ]]; then
  echo "check-image-leaks: no changed images vs $BASE"
  exit 0
fi

if ! command -v tesseract >/dev/null 2>&1; then
  echo "check-image-leaks: tesseract is missing; the gate refuses to pass an image it cannot scan" >&2
  echo "  install it locally with 'brew install tesseract', or in CI with" >&2
  echo "  'sudo apt-get install -y tesseract-ocr' ahead of this step" >&2
  exit 1
fi

HOSTS=()
if [[ -n "$HOSTS_FILE" ]]; then
  [[ -r "$HOSTS_FILE" ]] || { echo "check-image-leaks: cannot read --hosts file $HOSTS_FILE" >&2; exit 2; }
  while IFS= read -r h || [[ -n "$h" ]]; do
    h="${h%%#*}"
    h="$(printf '%s' "$h" | tr -d '[:space:]')"
    [[ -n "$h" ]] && HOSTS+=("$h")
  done < "$HOSTS_FILE"
  [[ ${#HOSTS[@]} -gt 0 ]] || { echo "check-image-leaks: --hosts file $HOSTS_FILE names no host; an empty list would pass every image" >&2; exit 2; }
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

leaked=0
for f in ${FILES[@]+"${FILES[@]}"}; do
  orig="$f"
  [[ "$f" = /* ]] || f="$PWD/$f"
  if [[ ! -f "$f" ]]; then
    echo "check-image-leaks: changed image missing from the tree: $orig" >&2
    exit 1
  fi
  stem="$TMP/$(printf '%s' "$orig" | tr '/' '_')"
  if ! tesseract "$f" "$stem" >/dev/null 2>&1; then
    echo "check-image-leaks: tesseract could not read $orig; refusing to pass an unscannable image" >&2
    exit 1
  fi
  if grep -Eqi '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' "$stem.txt"; then
    echo "leak: $orig: session-id shape:"
    grep -Ei '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' "$stem.txt"
    leaked=1
  fi
  if grep -Eqi '/(users|home)/[a-z0-9._-]+' "$stem.txt"; then
    echo "leak: $orig: home path:"
    grep -Ei '/(users|home)/[a-z0-9._-]+' "$stem.txt"
    leaked=1
  fi
  for h in ${HOSTS[@]+"${HOSTS[@]}"}; do
    if grep -Fiq -- "$h" "$stem.txt"; then
      echo "leak: $orig: real host name: $h"
      leaked=1
    fi
  done
done

if [[ $leaked -ne 0 ]]; then
  echo "check-image-leaks: leaked image(s) above; re-shoot from the demo rig:" >&2
  echo "  scripts/ops/mux-demo-snapshot.sh (FNO_DEMO_HOST keeps the real host off the frame)" >&2
  exit 1
fi
echo "check-image-leaks: ${#FILES[@]} changed image(s) clean"
