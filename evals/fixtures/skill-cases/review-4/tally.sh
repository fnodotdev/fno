#!/usr/bin/env bash
# tally.sh [--limit N] <file> - count each distinct line, most frequent first.
#   --limit N   print at most N lines; 0 prints none
set -euo pipefail

limit=0
if [[ "${1:-}" == "--limit" ]]; then
  limit="$2"
  shift 2
fi

counted="$(sort "$1" | uniq -c | sort -rn)"
if [[ "$limit" -gt 0 ]]; then
  head -n "$limit" <<<"$counted"
else
  printf '%s\n' "$counted"
fi
