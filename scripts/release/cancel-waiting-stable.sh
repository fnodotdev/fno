#!/usr/bin/env bash
# Cancel older stable release runs that only wait on the `release` approval.
#
# A newer stable dispatch replaces an older one still parked at the click, so
# the click always holds the newest candidate. Concurrency cancels by group,
# never by state, so release.yml runs this in its own job instead.
#
# The unsafe moment is the tag push in the publish job: after it a cancel
# leaves a tag with no release, pin, tap or crates. This script re-reads each
# run's status right before `gh run cancel` and cancels only on `waiting`,
# which keeps the cancel ahead of that push. It never approves or rejects a
# deployment: it calls GET endpoints and `gh run cancel` only.
#
# Usage: cancel-waiting-stable.sh
# Env:   REPO (owner/name), OWN_RUN_ID (this run's id), GH_TOKEN
set -euo pipefail

: "${REPO:?REPO is required}"
: "${OWN_RUN_ID:?OWN_RUN_ID is required}"

ids="$(gh run list --repo "$REPO" --workflow release.yml --status waiting \
  --json databaseId --jq '.[].databaseId')"

for id in $ids; do
  if [ "$id" -ge "$OWN_RUN_ID" ]; then
    echo "skip run ${id}: not older than this run (${OWN_RUN_ID})"
    continue
  fi
  envs="$(gh api "repos/${REPO}/actions/runs/${id}/pending_deployments" \
    --jq '.[].environment.name')"
  if ! printf '%s\n' "$envs" | grep -qx 'release'; then
    echo "skip run ${id}: no pending deployment on the release environment"
    continue
  fi
  status="$(gh api "repos/${REPO}/actions/runs/${id}" --jq '.status')"
  if [ "$status" != "waiting" ]; then
    echo "skip run ${id}: status re-read as ${status}, not waiting"
    continue
  fi
  if gh run cancel "$id" --repo "$REPO"; then
    echo "cancelled waiting stable run ${id}, replaced by ${OWN_RUN_ID}"
  else
    echo "::warning::could not cancel run ${id}; it may have finished or been approved"
  fi
done
