#!/usr/bin/env bash
# title: L08 - the PR lifecycle: the record and the doors
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The lifecycle as the two ends see it: the board's record of a PR from
# open to reviewed, and the door that reads GitHub's side. The demo
# world has no GitHub, so the read door refuses and names what it tried
# - which is the lifecycle's own contract, shown honestly.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L08
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L08

# World prep: one node whose PR is open.
NODE="$(demo_seed_idea l08-webhook p2 "Retry webhooks with backoff")"
fno backlog update "$NODE" pr_url=https://github.com/demo/checkout/pull/413 pr_number=413 >/dev/null 2>&1

demo_title "L08" "the PR lifecycle"
demo_note "This cast runs against a throwaway demo world: its own graph, no GitHub. Nothing here touches a real project."

# 1. The record: what the board knows about the PR.
demo_beat "fno backlog get $NODE"

# 2. The lane it sits in.
demo_beat "fno backlog board summary"

# 3. The door that reads GitHub's side. Without GitHub, the refusal
# names the read - the contract, not a failure.
demo_beat "fno do pr status 413" || true

demo_note "open lands on the record, review moves it, and every status claim is read back from GitHub. The board is the model; GitHub is the truth."
