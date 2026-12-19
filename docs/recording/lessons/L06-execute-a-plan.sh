#!/usr/bin/env bash
# title: L06 - execute a plan: the plan tools, the validator, the link
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The world carries one demo node and a drafted plan beside it. The cast
# links the plan onto the node, validates it, parses the compiled shape,
# and drafts the execution strategy skeleton. The execute phase itself
# runs inside a target session with a claimed node, so the cast shows
# the plan contract that phase reads.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L06
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L06

# World prep: one node, one drafted plan with the full frontmatter the
# validator demands.
NODE="$(demo_seed_idea l06-cache p2 "Cache product search for 60 seconds")"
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

## Files to Modify
| File | Action |
|------|--------|
| src/search/index.ts | Modify - add the cache |

## Verification
1. Load test holds p95 under 40ms on repeat queries.
PEOF

demo_title "L06" "execute a plan"
demo_note "This cast runs against a throwaway demo world: its own repo, its own graph, its own plans dir. Nothing here touches a real project."

# 1. The node, before: an idea with no plan.
demo_beat "fno backlog get $NODE"

# 2. Link the plan onto the node.
demo_beat "fno backlog update $NODE plan_path=$PLAN"

# 3. The validator: the contract a plan must satisfy before execution.
demo_beat "fno do plan validate $PLAN"

# 4. The compiled shape the executor reads.
demo_beat "fno do plan parse $PLAN"

# 5. The execution strategy skeleton a blueprint drafts.
demo_beat "fno agent internal target plan-cli mutate $PLAN --draft"

demo_note "link, validate, parse, draft: the plan contract the execute phase reads before a file is touched."
