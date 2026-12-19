#!/usr/bin/env bash
# Liveness probe and repair for the fleet-owned Visual Log tap reader.
#
# The reader is one spawned thread (name: visual-log-reader) that runs one
# beat every 15 minutes. No session arms a private reader cron: two readers
# double-record approvals, and a lead's cron dies with the lead. This script
# is how any session checks the reader and repairs it:
#
#   ensure-reader.sh check [--status-file <blob.json>] [--fresh-seconds N]
#   ensure-reader.sh spawn [--status-file <blob.json>]
#
# check reads the agent registry (fno agent session list) and looks for the
# reader row's served last_activity_age_s. Exit 0 = present and fresh.
# Exit 1 = absent, stale, or an unreadable activity age; the output names
# the repair. --status-file feeds the same registry JSON from a file so the
# verdicts are testable without a roster. spawn runs check first and fires
# the thread spawn only on an absent row.
# The lead check-in's `visual log reader:` line runs this script (check mode)
# every beat; this script is the one probe implementation.

set -euo pipefail

READER_NAME="visual-log-reader"
# The reader reads the pages under the account that owns them (D3385), pinned
# per-spawn: on 2026-11-28 18:42Z a flip of the machine's active account
# re-scoped the live reader mid-beat and every page read refused.
SPAWN_LINE="fno agent spawn --as thread --name ${READER_NAME} --account makers \"/fno:visual-log-reader\""
RESUME_LINE="fno agent session resume ${READER_NAME}"
FRESH_SECONDS=1200
READ_TIMEOUT_SECONDS=20

usage() {
    sed -n '2,17p' "$0" >&2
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
        --read-timeout) READ_TIMEOUT_SECONDS="${2:?--read-timeout needs a number}"; shift 2 ;;
        *) usage ;;
    esac
done

if [[ -n "$STATUS_FILE" ]]; then
    BLOB="$(cat "$STATUS_FILE")"
else
    # Bounded with builtins: macOS ships no `timeout`. A stalled registry
    # read leaves an empty BLOB, which do_check reports as unreadable.
    READ_TMP="$(mktemp)"
    trap 'rm -f "$READ_TMP"' EXIT
    fno agent session list > "$READ_TMP" 2>/dev/null < /dev/null &
    READ_PID=$!
    for _ in $(seq 1 "$READ_TIMEOUT_SECONDS"); do
        kill -0 "$READ_PID" 2>/dev/null || break
        sleep 1
    done
    if kill -0 "$READ_PID" 2>/dev/null; then
        kill "$READ_PID" 2>/dev/null || true
        : > "$READ_TMP"
    fi
    wait "$READ_PID" 2>/dev/null || true
    BLOB="$(cat "$READ_TMP")"
fi

# One jq read answers presence and the served age together: an absent row
# prints "absent", a present row prints its age or "unknown". Prints the
# verdict line on stdout and returns the check exit code.
do_check() {
    local age_read
    # An empty body means the registry read itself failed (jq exits 0 on no
    # input), so presence is unknown: never say the reader is present.
    # Not "${BLOB//[[:space:]]/}": bash 3.2 substitution is quadratic, and a
    # 100 KB roster spun at full CPU for hours.
    if ! grep -q '[^[:space:]]' <<< "$BLOB"; then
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
    if ! age_read="$(printf '%s' "$BLOB" | jq -r --arg n "$READER_NAME" \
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
            echo "reader absent from the registry; repair: ${SPAWN_LINE}"
            return 1
            ;;
        unknown)
            echo "reader present but its last activity is unreadable; check with: fno agent session peek ${READER_NAME} --json --lines 5"
            return 1
            ;;
        *)
            if (( age_read <= FRESH_SECONDS )); then
                echo "reader fresh: last activity ${age_read}s ago (bound ${FRESH_SECONDS}s)"
                return 0
            fi
            echo "reader stale: last activity ${age_read}s ago (bound ${FRESH_SECONDS}s); repair: ${RESUME_LINE}"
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
    fno agent spawn --as thread --name "$READER_NAME" --account makers "/fno:visual-log-reader"
    echo "spawned visual-log-reader; re-check in a few minutes for the first beat"
    exit 0
fi
if grep -q "registry unreadable" <<< "$OUT"; then
    echo "$OUT"
    echo "cannot verify the reader from an unreadable registry; nothing spawned; read the error with: fno agent session list"
    exit 1
fi
echo "$OUT"
echo "stale readers resume, they do not respawn (a second reader double-records approvals)"
exit 1
