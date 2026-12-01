#!/usr/bin/env bash
# title: L02 - your first shipped PR: the on-ramp
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The story of the target pipeline's front door: prove the machine is
# live, put one sentence into the graph, and size the plan the run will
# execute. The run itself happens unattended in a worktree and ends at
# the PR door - that middle bills a provider, so the cast frames it
# instead of playing it.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L02
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L02

# World prep: one drafted plan the sizing beat reads.
NODE="$(demo_seed_idea l02-cache p2 "Cache product search for 60 seconds")"
PLAN="$(fno do plan path --slug "cache-product-search" 2>/dev/null | head -1)"
mkdir -p "$(dirname "$PLAN")"
cat >"$PLAN" <<PEOF
---
status: design
created: 2026-11-30
kind: plan
project: demo
node: $NODE
difficulty: medium
---

# Cache product search for 60 seconds

## Context

Search runs the full query on every keypress. A 60-second cache keyed on the normalized query holds in the load test.

## Changes

### 1. The cache
**Files:** src/search/index.ts
Key the cache on the normalized query string, expire at 60 seconds.

## File Ownership Map

| File | Owner |
|------|-------|
| src/search/index.ts | this plan |

## Files to Modify
| File | Action |
|------|--------|
| src/search/index.ts | Modify - add the cache |

## Verification
1. Load test holds p95 under 40ms on repeat queries.
PEOF

demo_title "L02" "your first shipped PR"
demo_note "This cast runs against a throwaway demo world: its own repo, its own graph. Nothing here touches a real project."

# 1. Prove the machine is live.
demo_beat "fno whoami status"

# 2. One sentence into the graph: the work, captured where the run reads it.
demo_run IDEA_OUT 'fno backlog idea "Show order status on the receipt page" -p p1 --audience internal --why "the receipt is where customers look after paying" --done-means "the status line renders from the order api" --difficulty medium'

# 3. Size the plan the run will execute.
demo_beat "fno do target blast-check $PLAN"

demo_note "the sentence is in, the plan is sized. The run happens without you in a worktree, and the exit is a green, reviewed PR."
