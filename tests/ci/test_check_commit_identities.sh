#!/usr/bin/env bash
# Self-test for scripts/ci/check-commit-identities.sh.
set -euo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q -b main .
printf 'jasonnoahchoi@gmail.com\n' >"$tmp/allow.txt"
commit() { # author-email [committer-email]
  GIT_AUTHOR_NAME=x GIT_AUTHOR_EMAIL="$1" GIT_COMMITTER_NAME=x GIT_COMMITTER_EMAIL="${2:-$1}" \
    git commit -q --allow-empty -m c
}
commit jasonnoahchoi@gmail.com
base="$(git rev-parse HEAD)"
run() { ALLOWLIST="$tmp/allow.txt" PR_BASE_SHA="$base" PR_HEAD_SHA="$(git rev-parse HEAD)" bash "$here/scripts/ci/check-commit-identities.sh" 2>&1; }

commit jasonnoahchoi@gmail.com
run >/dev/null || { echo "FAIL: allowlisted commit refused" >&2; exit 1; }

commit bb16@users.noreply.github.com
if out="$(run)"; then echo "FAIL: invented author passed" >&2; exit 1; fi
grep -q 'bb16@users.noreply.github.com' <<<"$out" || { echo "FAIL: refusal omits the email" >&2; exit 1; }

git reset -q --hard "$base"
commit jasonnoahchoi@gmail.com stranger@example.com
if run >/dev/null; then echo "FAIL: invented committer passed" >&2; exit 1; fi
echo "test_check_commit_identities: ok"
