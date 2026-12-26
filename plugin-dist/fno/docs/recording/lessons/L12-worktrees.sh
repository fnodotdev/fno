#!/usr/bin/env bash
# title: L12 - worktrees: ensure, status, archive
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The world's own repo gains a feature worktree through the lifecycle
# door, the table reads it, and the archive folds it away. The claim
# leaves have no beat here on purpose: a claim stamps the recording
# machine's host and machine id, which no demo world can rewrite.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L12
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L12
# The lifecycle leaves exec scripts/lib/worktree-lifecycle.sh out of the
# plugin root; the door's own pointer does not exist inside the world.
export CLAUDE_PLUGIN_ROOT="${RECORDING_PLUGIN_ROOT:-$DEMO_REPO_ROOT}"

demo_title "L12" "worktrees"
demo_note "This cast runs against a throwaway demo world: its own repo, its own state root, demo- prefixed ids. Nothing here touches a real project."

# 1. Ensure: one command creates the worktree for a feature branch.
demo_beat "fno agent workspace worktree ensure --repo \"$PWD\" --name feature-demo"

# 2. The table: the checkout and its new worktree.
demo_beat "fno agent workspace worktree status --repo \"$PWD\""

# 3. Archive the feature worktree when the branch is done.
demo_beat "fno agent workspace worktree archive $DEMO_WORLD/.fno/spaces/worktrees/checkout/feature-demo"

# 4. The table after: one row again.
demo_beat "fno agent workspace worktree status --repo \"$PWD\""

# 5. Cleanup: the dry run names what would go, applies nothing.
demo_beat "fno agent workspace worktree cleanup --repo \"$PWD\""

demo_note "ensure, status, archive, cleanup: the worktree lifecycle is one door, and the canonical checkout stays unclogged."
