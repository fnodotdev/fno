#!/bin/bash
# Time one lead check-in beat against sandboxed copies of the real inputs.
#
# The beat writes its row journal, team-name stamp and refusal-trend ring on
# every run, so measuring the deployed command against the live fleet mutates
# state the next real beat keys on. This probe clones the agents home and the
# backlog graph (APFS clonefile: near-instant, copy-on-write), points
# FNO_AGENT_HOME at the clone, runs one beat with --no-emit, and reports the
# wall-clock seconds. Exit 0 means the beat finished inside --budget.
#
# The beat's supervisor socket is pinned inside the sandbox
# (FNO_SUPERVISOR_SOCKET), and a pinned fno-agent client never forks a daemon:
# it dials the pin or fails naming it. The current lead-checkin beat makes no
# daemon RPC at all, so the pin costs it nothing. Every exit path still stops
# any daemon that did start on the clone: its pid is read from the sandbox's
# own supervisor lock and signalled only when its command line names this
# sandbox home, so a copied lock naming the live daemon is never a target.
# The copied lock, sockets and the Linux socket dir are removed before the
# beat. EXIT, INT and TERM all clean up, so a caller timeout leaves no daemon
# and no sandbox behind.
#
# Usage: scripts/diagnostics/lead-checkin-wall-probe.sh [--budget N]
#        [--scope SCOPE] [--binary PATH] [--keep]
#   --budget N   wall-clock ceiling in seconds (default 120, the foreground
#                Bash bound a lead beat must fit)
#   --scope      team scope string; defaults to the first key in the
#                machine's team_names.json
#   --binary     fno-agent binary to run; default resolves fno-agent on PATH
#   --keep       keep the sandbox for inspection instead of deleting it (a
#                daemon on it is still stopped)

set -u

BUDGET=120
SCOPE=""
BIN=""
KEEP=0
while [ $# -gt 0 ]; do
    case "$1" in
        --budget) BUDGET="$2"; shift 2 ;;
        --scope) SCOPE="$2"; shift 2 ;;
        --binary) BIN="$2"; shift 2 ;;
        --keep) KEEP=1; shift ;;
        *) echo "unknown flag: $1" >&2; exit 2 ;;
    esac
done

HOME_DIR="${FNO_AGENT_HOME:-$HOME/.fno/agents}"
GRAPH="${FNO_PROBE_GRAPH:-$HOME/.fno/db/graph.db}"
[ -d "$HOME_DIR" ] || { echo "probe: agents home not found: $HOME_DIR" >&2; exit 2; }
[ -f "$GRAPH" ] || { echo "probe: graph not found: $GRAPH" >&2; exit 2; }

if [ -z "$SCOPE" ]; then
    SCOPE=$(python3 -I -c '
import json, os
p = os.path.join(os.environ.get("FNO_AGENT_HOME", os.path.expanduser("~/.fno/agents")), "team_names.json")
teams = json.load(open(p)).get("teams", {})
keys = [k for k in teams if k.strip()]
if not keys:
    raise SystemExit("probe: no team scope in team_names.json; pass --scope")
print(keys[0])
') || exit 2
fi

if [ -z "$BIN" ]; then
    BIN=$(command -v fno-agent) || { echo "probe: fno-agent not on PATH; pass --binary" >&2; exit 2; }
fi

SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/lead-checkin-probe.XXXXXX")
BEAT_PID=""

# Stop only the daemon this probe owns: the pid recorded in the sandbox's own
# supervisor lock, and only while its command line names this sandbox home.
# The lock can also hold a COPIED record naming the live daemon (a regular
# file clones; a socket does not), so the argv check is what keeps that pid
# from ever being signalled. The lock's start-time token is not compared: its
# units diverge by platform (macOS epoch microseconds, Linux ticks since
# boot), and the argv match already pins the target to this sandbox.
stop_sandbox_daemon() {
    local lock="$SANDBOX/agents/supervisor.sock.lock"
    [ -f "$lock" ] || return 0
    local pid start
    read -r pid start < "$lock" || return 0
    case "$pid" in ''|*[!0-9]*) return 0 ;; esac
    [ "$pid" -gt 1 ] || return 0
    case "$start" in *[!0-9]*) return 0 ;; esac
    local args
    args=$(ps -p "$pid" -o args= 2>/dev/null) || return 0
    case "$args" in
        *"--home $SANDBOX/agents"*) ;;
        *) return 0 ;;
    esac
    kill -TERM "$pid" 2>/dev/null || return 0
    local waited=0
    while [ "$waited" -lt 10 ]; do
        kill -0 "$pid" 2>/dev/null || return 0
        sleep 0.5
        waited=$((waited + 1))
    done
    kill -KILL "$pid" 2>/dev/null
}

cleanup() {
    trap - EXIT INT TERM
    # A caller timeout lands here as INT or TERM (routed through `exit` by
    # the signal traps below). Stop the beat first: while it lives, its
    # binary may still be forking a daemon onto the sandbox home.
    if [ -n "$BEAT_PID" ]; then
        kill -TERM "$BEAT_PID" 2>/dev/null
        wait "$BEAT_PID" 2>/dev/null
    fi
    stop_sandbox_daemon
    [ "$KEEP" = 1 ] || rm -rf "$SANDBOX"
    # A daemon forked after the lock read but before the rm writes its record
    # and recreates the root; one re-check closes that race.
    if [ "$KEEP" != 1 ] && [ -d "$SANDBOX" ]; then
        sleep 1
        stop_sandbox_daemon
        rm -rf "$SANDBOX"
    fi
}
# Signals route through `exit` so the EXIT trap owns every teardown path.
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Clone, not copy: the agents home carries gigabytes of journals and the
# clonefile is copy-on-write, so the sandbox costs no real disk until the
# beat writes into it. Volatile files (daemon sockets, SQLite wal/shm) may
# vanish mid-clone; the required-inputs check below is what gates the run.
# -c is APFS clonefile and GNU cp has no such flag, so a failed clone falls
# back to a deep copy.
if ! cp -cR "$HOME_DIR" "$SANDBOX/agents" 2>/dev/null; then
    rm -rf "$SANDBOX/agents"
    cp -R "$HOME_DIR" "$SANDBOX/agents"
fi
if [ ! -d "$SANDBOX/agents" ]; then
    echo "probe: agents home clone failed" >&2
    exit 2
fi
cp -c "$GRAPH" "$SANDBOX/graph.db" || cp "$GRAPH" "$SANDBOX/graph.db" || { echo "probe: graph clone failed" >&2; exit 2; }
# registry.json is a fence directory once the graph table owns it. Accept it
# only beside the cloned graph.db that holds the rows; a bare directory is
# an empty registry, so the probe refuses it by name.
if [ -d "$SANDBOX/agents/registry.json" ]; then
    [ -f "$SANDBOX/graph.db" ] || { echo "probe: registry is a fence directory but graph.db did not clone" >&2; exit 2; }
elif [ ! -f "$SANDBOX/agents/registry.json" ]; then
    echo "probe: sandbox input missing: agents/registry.json" >&2; exit 2
fi
[ -e "$SANDBOX/agents/team_names.json" ] || { echo "probe: sandbox input missing: agents/team_names.json" >&2; exit 2; }

# The clone carries the home's daemon records: the lock file is a regular
# file and clones with the LIVE daemon's pid in it, socket files do not
# (cp refuses them), and on Linux supervisor.sock is a link into main/.
# Remove all of them before the beat so no stale record can name the live
# daemon to the stop path and nothing copied can be dialled.
rm -f "$SANDBOX/agents/supervisor.sock" \
      "$SANDBOX/agents/supervisor.sock.lock" \
      "$SANDBOX/agents/sandboxed.sock"
rm -rf "$SANDBOX/agents/main"

T0=$(date +%s)
# A non-empty FNO_SUPERVISOR_SOCKET pins the socket, and a pinned client
# never forks a daemon (fno-agent src/client.rs). The pin path lives inside
# the sandbox, so even a binary that RPCs can only dial a path that answers
# nothing here; the daemon-free beat on current builds never dials at all.
FNO_AGENT_HOME="$SANDBOX/agents" \
FNO_SUPERVISOR_SOCKET="$SANDBOX/agents/probe-pin.sock" \
    "$BIN" lead-checkin --user-command \
    --scope "$SCOPE" --graph "$SANDBOX/graph.db" --no-emit --json \
    >"$SANDBOX/beat.json" 2>"$SANDBOX/beat.stderr" &
BEAT_PID=$!
# Backgrounded so the signal traps interrupt the wait: a foreground beat
# would defer every trap until the beat exits on its own.
wait "$BEAT_PID"
RC=$?
T1=$(date +%s)

WALL=$((T1 - T0))
echo "beat wall: ${WALL}s (budget ${BUDGET}s, exit $RC)"
if [ "$RC" -ne 0 ]; then
    echo "probe: beat exited $RC; stderr tail:" >&2
    tail -5 "$SANDBOX/beat.stderr" >&2
    exit 2
fi
if [ "$WALL" -ge "$BUDGET" ]; then
    echo "probe: beat wall ${WALL}s exceeds budget ${BUDGET}s" >&2
    exit 1
fi
[ "$KEEP" = 1 ] && echo "sandbox kept: $SANDBOX"
exit 0
