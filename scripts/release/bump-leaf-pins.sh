#!/usr/bin/env bash
# Ride published leaf versions onto their dependents (the leaf door's pin
# follow). After publish-crates.sh --leaves uploads a leaf
# crate outside an fno release, the dependents' pin lines must move: fno's
# and fno-agent's fno-mail and fno-proto lines, and fno's fno-agent line.
# When fno-agent's own manifest moved, its version bumps by one patch in
# the same commit: the freshness gate counts a manifest change as a tree
# change and would refuse the next PR otherwise.
#
# Posture mirrors release.yml's catalog-pin step: a bot branch cut from the
# default branch, stacked-base-guard stamped by the step, plain commits
# only. NO auto-merge: main's ruleset requires the ci-required aggregate
# (ci-required.yml), a GITHUB_TOKEN PR fires no CI jobs, so auto-merge
# would wait forever. The operator merges by hand.
#
# Idempotent: every pin already matching its published leaf version reads
# as no-op (exit 0 before any git or gh call). A branch already carrying
# the bump re-ensures the PR and exits.
#
# Env: GH_TOKEN, DEFAULT_BRANCH (default main), REPO_SLUG or
# GITHUB_REPOSITORY (status stamp), GITHUB_RUN_ID (branch suffix), UA.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"

UA="${UA:-fno-release (https://github.com/fnodotdev/fno)}"
default_branch="${DEFAULT_BRANCH:-main}"
repo="${GITHUB_REPOSITORY:-${REPO_SLUG:-}}"
leaves="${LEAVES:-fno-mail fno-proto fno-agent}"
dependents="${DEPENDENTS:-fno fno-agent}"

probe() { curl -s -o /dev/null -w '%{http_code}' -A "$UA" "https://crates.io/api/v1/crates/$1/$2"; }

manifest_version() { perl -ne 'if(/^version = "(.*)"/){print $1; exit}' "crates/$1/Cargo.toml"; }

pin_version() {
  # The dependency line's version key, or empty for a path-only pin. Reads
  # both spellings: the table form ({ path = ..., version = "x" }) and the
  # simple form (= "x").
  B_LEAF="$2" perl -ne 'if(/^\s*\Q$ENV{B_LEAF}\E\s*=[^\n]*?version = "([^"]+)"/){print $1; exit} if(/^\s*\Q$ENV{B_LEAF}\E\s*=\s*"([^"]+)"/){print $1; exit}' "crates/$1/Cargo.toml"
}

# --------------------------------------- preflight: anything out of date at all?
lag=""
for leaf in $leaves; do
  ver="$(manifest_version "$leaf")"
  [ -n "$ver" ] || { echo "::warning::no version line in crates/$leaf/Cargo.toml; skipped"; continue; }
  code="$(probe "$leaf" "$ver")" || code=000
  [ "$code" = "200" ] || { echo "::warning::$leaf $ver is not on crates.io (probe $code); pins left alone"; continue; }
  for dep in $dependents; do
    [ -f "crates/$dep/Cargo.toml" ] || continue
    pin="$(pin_version "$dep" "$leaf")"
    [ -n "$pin" ] || continue # path-only pin: nothing to move
    if [ "$pin" != "$ver" ]; then
      lag="$lag $dep:$leaf"
    fi
  done
done
if [ -z "${lag:-}" ]; then
  echo "leaf pins already match the published leaf versions; nothing to bump"
  exit 0
fi
echo "pins lagging published leaves:$lag"

# ------------------------------------------------- bot branch from the base
git config user.name "github-actions[bot]"
git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
if git fetch origin "$default_branch" 2>/dev/null; then
  base="origin/$default_branch"
else
  echo "::warning::could not fetch origin/$default_branch; using HEAD as the branch base"
  base="HEAD"
fi
branch="leaf-pins/${GITHUB_RUN_ID:-manual}"
if git fetch origin "$branch" 2>/dev/null; then
  git checkout -B "$branch" "origin/$branch"
else
  git checkout -b "$branch" "$base"
fi

# ------------------------------------------------- apply the pin rewrites
for leaf in $leaves; do
  ver="$(manifest_version "$leaf")"
  code="$(probe "$leaf" "$ver")" || code=000
  [ "$code" = "200" ] || continue # only a published leaf moves pins
  for dep in $dependents; do
    file="crates/$dep/Cargo.toml"
    [ -f "$file" ] || continue
    B_LEAF="$leaf" B_VER="$ver" perl -pi -e 's/^(\s*\Q$ENV{B_LEAF}\E\s*=[^\n]*?version = ")[^"]+(")/${1}$ENV{B_VER}${2}/; s/^(\s*\Q$ENV{B_LEAF}\E\s*=\s*")[^"]+(")/${1}$ENV{B_VER}${2}/' "$file"
  done
done

# ------------------------------------------- fno-agent's own version bump
# Its manifest just moved, so freshness would refuse the next PR until its
# own version bumps; do it here, inside the same commit.
if git diff --name-only -- crates | grep -q "^crates/fno-agent/Cargo.toml$"; then
  cur="$(manifest_version fno-agent)"
  if printf "%s" "$cur" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    new="$(printf "%s" "$cur" | awk -F. '{printf "%d.%d.%d", $1, $2, $3+1}')"
    B_NEWVER="$new" perl -pi -e 's/^version = "[^"]+"/version = "$ENV{B_NEWVER}"/' "crates/fno-agent/Cargo.toml"
  else
    echo "::warning::fno-agent's version '$cur' is not plain semver; its own version was not bumped"
  fi
fi

# ------------------------------------------------------------------ commit
if git diff --quiet; then
  echo "the bot branch already carries the bump; nothing to commit"
else
  git add -u crates
  git commit -m "chore(release): ride leaf versions onto the pinned dependents"
  git push origin "$branch"
  echo "pushed $branch at $(git rev-parse HEAD)"
fi

# --------------------------------------------------- stamp + PR (best effort)
head_sha="$(git rev-parse HEAD)"
if [ -n "$repo" ] && git merge-base --is-ancestor "origin/$default_branch" HEAD; then
  gh api --method POST "repos/$repo/statuses/$head_sha" \
    -f state=success -f context=stacked-base-guard \
    -f description="base is the default branch ($default_branch)" >/dev/null
else
  echo "::warning::stacked-base-guard not stamped: base lineage unverified (base=$base)"
fi
pr="$(gh pr list --head "$branch" --state open --json number --jq '.[0].number' 2>/dev/null || true)"
if [ -z "$pr" ]; then
  pr="$(gh pr create \
    --head "$branch" \
    --title "chore(release): ride leaf versions onto the pinned dependents" \
    --body "Moves fno's and fno-agent's leaf pins to the versions the leaf door just published, and bumps fno-agent's own version with its manifest. NO auto-merge: main's ruleset requires the ci-required aggregate, which a GITHUB_TOKEN PR cannot report; merge by hand." || true)"
fi
if [ -z "$pr" ]; then
  echo "::warning::pin PR not opened: gh pr create failed. Branch ${branch} is pushed; open it by hand"
  exit 0
fi
echo "pin PR: ${pr} (merge by hand; no auto-merge armed)"
exit 0
