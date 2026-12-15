#!/usr/bin/env bash
# title: L07 - review before you ship: the diff, the level, the route
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The world's repo carries a feature branch with one change. The cast
# reads what a reviewer will read, then shows how a review level routes
# to a lane. The review lanes themselves consult a model, so this cast
# stops at the door: the diff and the resolved level.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L07
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L07

# World prep: a feature branch with one small change on it.
git checkout -q -b feature/search-cache
printf '\nA 60-second cache keyed on the normalized query.\n' >>README.md
git config user.name demo
git config user.email demo@example.invalid
git -c commit.gpgsign=false \
  commit -qam "cache product search for 60 seconds"

demo_title "L07" "review before you ship"
demo_note "This cast runs against a throwaway demo world: its own repo, its own state root. Nothing here touches a real project."

# 1. The diff a review reads.
demo_beat "fno do diff main feature/search-cache"

# 2. How a level routes: the resolve leaf prints the band, the effort,
# the model and the chain that decided.
demo_beat "fno do review resolve-level high"

demo_note "diff, level, route: a review reads one revision against one base, and the level decides what reads it."
