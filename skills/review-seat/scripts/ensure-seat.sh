#!/usr/bin/env bash
# Liveness probe and repair for the fleet-owned frontier review seat.
#
# The seat is one spawned thread (name: review-seat) on a frontier route. It
# wakes on settle mail, reviews each cheaper-lane PR through one fresh
# subagent, and posts the findings. Two seats double-review, so no session
# spawns a private one:
#
#   ensure-seat.sh check [--status-file <blob.json>] [--fresh-seconds N]
#   ensure-seat.sh spawn [--status-file <blob.json>]
#
# check reads the agent registry (fno agent session list) and looks for the
# seat row's served last_activity_age_s. Exit 0 = present and fresh.
# Exit 1 = absent, stale, or an unreadable activity age; the output names
# the repair. --status-file feeds the same registry JSON from a file so the
# verdicts are testable without a roster. spawn runs check first and fires
# the thread spawn only on an absent row. The merge gate's seat-down lapse
# reads the same registry row with the same 30-minute bound.

set -euo pipefail

SEAT_NAME="review-seat"
# Opus runs natively on the seat: the routing row name, not a vendor-qualified
# route, because an opus subagent inside a zai worker is served glm.
SPAWN_LINE="fno agent spawn --as thread --name ${SEAT_NAME} --route claude-opus-5-5 \"/fno:review-seat\""
RESUME_LINE="fno agent session resume ${SEAT_NAME}"
FRESH_SECONDS=1800

usage() {
    sed -n '2,16p' "$0" >&2
    exit 2
}

MODE="check"
case "${1:-}" in
    check|spawn) MODE="$1"; shift ;;
    "") ;;
    *) usage ;;
esac

STATUS_FILE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --status-file) STATUS_FILE="${2:?--status-file needs a path}"; shift 2 ;;
        --fresh-seconds) FRESH_SECONDS="${2:?--fresh-seconds needs a number}"; shift 2 ;;
        *) usage ;;
    esac
done

if [[ -n "$STATUS_FILE" ]]; then
    BLOB="$(cat "$STATUS_FILE")"
else
    BLOB="$(fno agent session list 2>/dev/null || true)"
fi

# One jq read answers presence and the served age together: an absent row
# prints "absent", a present row prints its age or "unknown". Prints the
# verdict line on stdout and returns the check exit code.
do_check() {
    local age_read
    # An empty body means the registry read itself failed (jq exits 0 on no
    # input), so presence is unknown: never say the seat is present.
    if [[ -z "${BLOB//[[:space:]]/}" ]]; then
        echo "registry unreadable: empty read; check with: fno agent session list"
        return 1
    fi
    # Count first, then read: binding syntax (`as $r`) skips its body when
    # the row is absent, and an empty read would compare as 0 and read fresh.
    # The read's failure must land in a verdict, never abort the probe: under
    # set -e a failed assignment kills do_check with jq's exit code and an
    # empty stdout, and the caller renders an empty detail. On success stderr
    # is empty, so merging it into the read keeps a clean verdict; on failure
    # the merged stream is jq's error, kept verbatim in the verdict line.
    if ! age_read="$(printf '%s' "$BLOB" | jq -r --arg n "$SEAT_NAME" \
        'if ([.agents[]? | select(.name == $n)] | length) == 0 then "absent"
         else (.agents[] | select(.name == $n) | .last_activity_age_s
              | if type == "number" then (floor | tostring) else "unknown" end)
         end' 2>&1 | head -1)"; then
        echo "registry unreadable: ${age_read:-no detail from jq}; check with: fno agent session list"
        return 1
    fi
    # An empty registry body leaves this empty, and the registry's served
    # age is f64 (a float kills bash arithmetic). A non-numeric read other
    # than "absent" lands in the unknown branch: an unreadable state never
    # reads fresh.
    [[ "$age_read" == "absent" || "$age_read" =~ ^[0-9]+$ ]] || age_read="unknown"
    case "$age_read" in
        absent)
            echo "seat absent from the registry; repair: ${SPAWN_LINE}"
            return 1
            ;;
        unknown)
            echo "seat present but its last activity is unreadable; check with: fno agent session peek ${SEAT_NAME} --json --lines 5"
            return 1
            ;;
        *)
            if (( age_read <= FRESH_SECONDS )); then
                echo "seat fresh: last activity ${age_read}s ago (bound ${FRESH_SECONDS}s)"
                return 0
            fi
            echo "seat stale: last activity ${age_read}s ago (bound ${FRESH_SECONDS}s); repair: ${RESUME_LINE}"
            return 1
            ;;
    esac
}

if [[ "$MODE" == "check" ]]; then
    do_check
    exit $?
fi

# spawn mode: check first, fire the thread spawn only on an absent row.
OUT="$(do_check)" && { echo "$OUT"; echo "already present; nothing to spawn"; exit 0; }
if grep -q "absent" <<< "$OUT"; then
    fno agent spawn --as thread --name "$SEAT_NAME" --route claude-opus-5-5 "/fno:review-seat"
    echo "spawned review-seat; re-check in a few minutes for the first beat"
    exit 0
fi
if grep -q "registry unreadable" <<< "$OUT"; then
    echo "$OUT"
    echo "cannot verify the seat from an unreadable registry; nothing spawned; read the error with: fno agent session list"
    exit 1
fi
echo "$OUT"
echo "stale seats resume, they do not respawn (a second seat double-reviews every PR)"
exit 1
