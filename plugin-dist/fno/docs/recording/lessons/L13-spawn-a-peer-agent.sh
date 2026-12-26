#!/usr/bin/env bash
# title: L13 - the fleet doors: roster, peek, feed, and one honest refusal
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The world carries one fixture peer on its roster. The cast reads the
# fleet the way an operator does: the roster, a peer's view, the activity
# feed, the truth probe. The spawn launch leg itself boots the harness
# daemon and probes it over a socket protocol a fixture cannot answer
# honestly, so the cast ends on the real refusal and what it says.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L13
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L13

# World prep: one fixture peer on the roster, with a log to read.
SCOUT=6b65e7e1-1234-4567-89ab-00000000d9c0
demo_seed_idea l13-seed p2 "Map the webhook retries" >/dev/null
demo_seed_agent scout "$SCOUT"
printf '[scout] reading src/webhooks/send.ts\n[scout] plan: retry five times, doubling\n' \
  >>"$DEMO_WORLD/.fno/agents/logs/scout.log"

demo_title "L13" "the fleet doors"
demo_note "This cast runs against a throwaway demo world: its own registry, its own feed, one fixture peer. Nothing here touches a real project."

# 1. The roster: who is on the mesh.
demo_beat "fno agent session list"

# 2. A peer's view, read-only.
demo_beat "fno agent session peek scout"

# 3. The activity feed: what the fleet did, ordered.
demo_beat "fno agent fleet feed"

# 4. The truth probe: is the peer reachable, on what evidence.
demo_beat "fno agent fleet truth scout"

# 5. The spawn, honestly: without a live harness daemon to boot, the
# launch refuses - and the refusal names the leg that owns it.
demo_beat "fno agent spawn -H claude --as thread --cwd \"$PWD\" --no-wait --name scout 'map the webhook retries in the demo checkout' --" || true

demo_note "list, peek, feed, truth: the fleet is readable before anything is launched. The spawn's boot leg speaks a daemon protocol, so this demo stops at the refusal."
