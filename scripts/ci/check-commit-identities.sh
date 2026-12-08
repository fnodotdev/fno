#!/usr/bin/env bash
# check-commit-identities.sh - CI gate: every commit a PR adds carries an
# author and committer email from .github/commit-identity-allowlist.txt.
#
# An agent once ran `git -c user.email=<guess> commit`, and GitHub credited
# the commit to the stranger account that owns that address. Main is never
# rewritten, so the commit stays. The Bash hook refuses the override at the
# source (git_identity_guard.rs in the pretooluse-bash chain); this gate catches whatever
# reaches a branch by another door.
#
# Range: PR_BASE_SHA..PR_HEAD_SHA when both are set, else
# origin/${BASE_REF:-main}..HEAD. Override the list with ALLOWLIST=<path>.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
allowlist="${ALLOWLIST:-$root/.github/commit-identity-allowlist.txt}"
[ -f "$allowlist" ] || { echo "check-commit-identities: allowlist missing: $allowlist" >&2; exit 1; }

if [ -n "${PR_BASE_SHA:-}" ] && [ -n "${PR_HEAD_SHA:-}" ]; then
  range="$PR_BASE_SHA..$PR_HEAD_SHA"
else
  range="origin/${BASE_REF:-main}..HEAD"
fi

allowed="$(grep -v '^[[:space:]]*#' "$allowlist" | tr -d '[:blank:]' | grep -v '^$' || true)"
[ -n "$allowed" ] || { echo "check-commit-identities: allowlist holds no email" >&2; exit 1; }

bad=0
count=0
while IFS=$'\t' read -r sha author committer; do
  [ -n "$sha" ] || continue
  count=$((count + 1))
  for who in "author:$author" "committer:$committer"; do
    email="${who#*:}"
    if ! printf '%s\n' "$allowed" | grep -Fxq -- "$email"; then
      echo "FAIL ${sha:0:10} ${who%%:*} email <$email> is not in the allowlist" >&2
      bad=1
    fi
  done
done < <(git log --format='%H%x09%ae%x09%ce' "$range")

if [ "$bad" -ne 0 ]; then
  cat >&2 <<MSG

Fix: rewrite the commits with the configured identity
  git rebase -r $range --exec 'git commit --amend --no-edit --reset-author'
Never set user.email by hand or with git -c. If the person is real, add
their email to .github/commit-identity-allowlist.txt.
MSG
  exit 1
fi

echo "check-commit-identities: ok ($count commits in $range)"
