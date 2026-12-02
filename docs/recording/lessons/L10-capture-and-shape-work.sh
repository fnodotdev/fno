#!/usr/bin/env bash
# title: L10 - capture and shape work: the backlog board from idea to done
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# Runs against the throwaway demo world in lib/demo-env.sh: its own state
# root, its own graph, demo- prefixed ids. Every line on screen is the
# live output of the command typed above it.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L10
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L10

# One node already on the board, so find and done have something to hit
# beyond the node this cast creates on camera.
WEBHOOK_ID="$(demo_seed_idea l10-webhook p2 "Retry webhooks with backoff")"

demo_title "L10" "capture and shape work"
demo_note "This cast runs against a throwaway demo world: its own state root, its own graph, demo- prefixed ids. Nothing here touches a real project."

# 1. Capture work: file the idea. The output names the minted id.
demo_run IDEA_OUT 'fno backlog idea "Page the on-call when p95 latency passes 800ms" -p p1 --audience internal --why "silent failures cost hours of digging" --done-means "the pager fires in a drill" --difficulty medium'
LESSON_ID="$(demo_extract_id "$IDEA_OUT")"

# 2. Read it back: the whole provenance record.
demo_beat "fno backlog get $LESSON_ID"

# 3. Shape it: raise the priority. The door prints the transition.
demo_beat "fno backlog update $LESSON_ID --set priority=p0"

# 4. Find work: search node text across the board.
demo_beat 'fno backlog find "webhook"'

# 5. Close work: done carries a note, because a close with no record of
# why is refused.
demo_beat "fno backlog done $WEBHOOK_ID --note \"demo: the retry design landed in the plan\""

# 6. The board, after.
demo_beat "fno backlog board summary"

demo_note "idea, get, update, find, done, board: one vocabulary for the whole shape of work."
