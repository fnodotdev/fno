#!/usr/bin/env bash
# title: L03 - how done is decided: the record and the external truth
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The lesson is the gate: a node closes when its record carries the PR
# and the PR holds up against GitHub - the one truth the demo world
# cannot mint. The cast builds the record, reads the board, and ends on
# the cross-check refusing, which is the gate working.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L03
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L03

# World prep: one node mid-flight.
NODE="$(demo_seed_idea l03-limit p1 "Rate limit the checkout api per key")"

demo_title "L03" "how done is decided"
demo_note "This cast runs against a throwaway demo world: its own graph, its own repo, no GitHub. Nothing here touches a real project."

# 1. The node, before.
demo_beat "fno backlog get $NODE"

# 2. The PR lands on the record. Setting pr_number is the move to
# in_review: the door owns it.
demo_beat "fno backlog update $NODE pr_url=https://github.com/demo/checkout/pull/412 pr_number=412"

# 3. The board reads the lane.
demo_beat "fno backlog board summary"

# 4. The close: done cross-checks the PR against GitHub. The demo world
# has no GitHub, so the gate refuses - the gate working.
demo_beat "fno backlog done $NODE --pr-number 412" || true

demo_note "done is not a word you type, it is a record that holds up: PR green, reviewed, cross-checked. The gate reads that truth from GitHub, never from you."
