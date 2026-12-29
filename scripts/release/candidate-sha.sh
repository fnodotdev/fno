#!/usr/bin/env bash
# Print the main commit behind a candidate tag. An rc tag points at a stamp
# commit one step off main, and that stamp carries plugin-dist/fno, which main
# never does. A tag cut before rc stamping points at the main commit itself.
#
# Usage: scripts/release/candidate-sha.sh <tag>
set -euo pipefail
tag="${1:?usage: candidate-sha.sh <tag>}"
commit="$(git rev-parse --verify "refs/tags/${tag}^{commit}")"
if git cat-file -e "${commit}:plugin-dist/fno" 2>/dev/null; then
  git rev-parse --verify "${commit}^1"
else
  printf '%s\n' "$commit"
fi
