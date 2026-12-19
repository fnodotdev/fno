#!/usr/bin/env bash
# title: L14 - make agents talk: send, unread, reply, ack
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The world carries two demo agents, demo-scout and demo-weaver, seeded
# into its own registry before the cast starts. The lesson is the receipt,
# not the send: a message another agent's inbox holds, a reply routed by
# the thread, and the read cursor advancing.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L14
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L14

SCOUT=6b65e7e1-1234-4567-89ab-00000000d3e0
WEAVER=6b65e7e1-1234-4567-89ab-00000000d4a7
demo_seed_idea l14-seed p2 "Retry webhooks with backoff" >/dev/null
demo_seed_agent demo-scout "$SCOUT"
demo_seed_agent demo-weaver "$WEAVER"

demo_title "L14" "make agents talk"
demo_note "This cast runs against a throwaway demo world: its own state root, its own registry, two demo agents. Nothing here touches a real project."

# 1. The roster.
demo_beat "fno agent session list"

# 2. Send: scout asks weaver for a design. Delivery queues durably on the
# bus; a peer with no live prompt reads it from its inbox. The door exits
# 14 when it queued without a live injection - the cast shows that
# honestly and the next beat proves the message landed.
demo_beat 'fno agent mail send --from-name demo-scout demo-weaver "webhook retry design: five tries, doubling from two seconds"' || true

# 3. The recipient's inbox holds the message.
demo_run INBOX 'fno agent mail unread -n '"$WEAVER"' -J'
MSG_ID="$(printf '%s' "$INBOX" | python3 -c 'import json,sys
s = sys.stdin.read()
print(json.loads(s[s.find("["):])[0]["id"])')"

# 4. The reply, routed by the answered message's thread. Same exit-14
# posture as the send.
demo_beat "fno agent mail reply --to $MSG_ID --from demo-weaver \"landed: five tries from two seconds, then the dead-letter queue\"" || true

# 5. The asker's inbox now holds the reply, linked to its thread.
demo_beat "fno agent mail unread -n $SCOUT"

# 6. The read cursor advances; the inbox empties.
demo_beat "fno agent mail ack $MSG_ID -n $WEAVER"
demo_beat "fno agent mail unread -n $WEAVER"

demo_note "send, unread, reply, ack: the receipt is the lesson - a message another agent acts on, not a notification that vanished."
