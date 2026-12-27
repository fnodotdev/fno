#!/usr/bin/env bash
# tests/ci/test_lead_checkin_probe_cleanup.sh
#
# The lead check-in wall probe must stop the daemon started on its sandbox
# and remove the sandbox, on every exit path. Drives the probe twice with a
# stub binary on an empty throwaway home. Run one leaves the clone's copied
# lock naming a pid that must NOT be signalled (a copied record names the
# live daemon) and spawns nothing: the argv guard must refuse it. Run two
# spawns a fake daemon whose argv names the sandbox home and records it in
# the lock: the probe must stop it. After each run the sandbox is gone, the
# copied pid lives through both, the fake daemon is dead, and the beat ran
# pinned.
#
# Usage: bash tests/ci/test_lead_checkin_probe_cleanup.sh

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PROBE="$ROOT/scripts/diagnostics/lead-checkin-wall-probe.sh"
[ -f "$PROBE" ] || { echo "test: probe not found: $PROBE" >&2; exit 2; }

TD="$(mktemp -d "${TMPDIR:-/tmp}/lead-probe-test.XXXXXXXX")" || exit 2

# Empty throwaway home: only the two inputs the probe gates on.
mkdir -p "$TD/home"
echo '{}' > "$TD/home/registry.json"
echo '{"teams": {"t": {}}}' > "$TD/home/team_names.json"
: > "$TD/graph.db"

# The copied-record pid: a plain sleeper whose argv names no sandbox. The
# probe must refuse to signal it.
sleep 60 &
DECOY=$!
trap 'kill "$DECOY" 2>/dev/null; wait "$DECOY" 2>/dev/null; rm -rf "$TD"' EXIT

STUB="$TD/stub.sh"
cat > "$STUB" <<'EOF'
#!/bin/bash
# Stub beat: simulates the daemon side of a lazy-starting binary. STUB_MODE
# picks the scenario: "copied" leaves the clone's copied lock naming a pid
# that is not ours to signal; "fake" spawns a daemon whose argv names the
# sandbox home and records it in the lock.
set -u
case "${FNO_SUPERVISOR_SOCKET:-}" in
    "$FNO_AGENT_HOME"/*) ;;   # pinned inside the sandbox
    *) echo "stub: beat not pinned inside the sandbox" >&2; exit 7 ;;
esac
case "${STUB_MODE:-}" in
    copied)
        echo "$FAKE_DECOY_PID 99999" > "$FNO_AGENT_HOME/supervisor.sock.lock"
        ;;
    fake)
        echo "$FAKE_DECOY_PID 99999" > "$FNO_AGENT_HOME/supervisor.sock.lock"
        echo 'while :; do sleep 1; done' > "$STUB_DIR/fake.sh"
        bash "$STUB_DIR/fake.sh" --home "$FNO_AGENT_HOME" &
        FAKE=$!
        echo "$FAKE 424242" > "$FNO_AGENT_HOME/supervisor.sock.lock"
        echo "$FAKE" > "$STUB_DIR/fake.pid"
        sleep 0.3
        ;;
    *) echo "stub: unknown STUB_MODE: $STUB_MODE" >&2; exit 7 ;;
esac
exit 0
EOF
chmod +x "$STUB"

run_probe() {
    RC=0
    STUB_MODE="$1" TMPDIR="$TD" FNO_AGENT_HOME="$TD/home" FNO_PROBE_GRAPH="$TD/graph.db" \
        STUB_DIR="$TD" FAKE_DECOY_PID="$DECOY" \
        bash "$PROBE" --scope t --binary "$STUB" --budget 30 > "$TD/probe.out" 2> "$TD/probe.err" || RC=$?
}

dump_probe_output() {
    echo "test: probe exited $RC; stdout:" >&2
    cat "$TD/probe.out" >&2
    echo "stderr:" >&2
    cat "$TD/probe.err" >&2
}

# Run one: copied record only, the daemon-free beat on a clone that still
# names the live daemon. The stop path must read it and refuse.
run_probe copied
if [ "$RC" -ne 0 ]; then dump_probe_output; exit 1; fi
if [ -f "$TD/fake.pid" ]; then
    echo "test: copied run spawned a fake daemon" >&2
    exit 1
fi
if ! kill -0 "$DECOY" 2>/dev/null; then
    echo "test: copied-record pid $DECOY was signalled; argv guard failed" >&2
    exit 1
fi
if ls -d "$TD"/lead-checkin-probe.* >/dev/null 2>&1; then
    echo "test: sandbox folder survived the copied run" >&2
    exit 1
fi

# Run two: the fake daemon records itself in the lock; the probe stops it.
run_probe fake
if [ "$RC" -ne 0 ]; then dump_probe_output; exit 1; fi

FAKE=""
[ -f "$TD/fake.pid" ] && FAKE=$(cat "$TD/fake.pid")
if [ -z "$FAKE" ]; then
    echo "test: stub never recorded a fake daemon pid" >&2
    exit 1
fi

n=0
while [ "$n" -lt 10 ] && kill -0 "$FAKE" 2>/dev/null; do
    sleep 0.5
    n=$((n + 1))
done
if kill -0 "$FAKE" 2>/dev/null; then
    echo "test: sandbox daemon $FAKE survived the probe exit" >&2
    exit 1
fi
if ! kill -0 "$DECOY" 2>/dev/null; then
    echo "test: copied-record pid $DECOY was signalled; argv guard failed" >&2
    exit 1
fi
if ls -d "$TD"/lead-checkin-probe.* >/dev/null 2>&1; then
    echo "test: sandbox folder survived the probe exit" >&2
    exit 1
fi

echo "lead-checkin probe cleanup: ok"
