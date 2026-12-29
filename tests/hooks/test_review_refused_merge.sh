#!/usr/bin/env bash
# test_review_refused_merge.sh - drive hooks/review-refused.sh over the
# payloads a real PermissionDenied arrives in.
#
# WHY THIS FILE EXISTS. The hook pre-filters its stdin by substring before
# the agent binary ever sees the payload. A pattern missing from that filter
# loses every refusal of that form, and the Rust unit tests cannot show the
# gap: they call the detector directly and pass with no script in sight. A
# real refused merge was lost to exactly this gap. The test drives the REAL hook
# with a fake binary, so "did the call reach it?" reads a file this test
# owns, and a form the filter swallows fails here.
#
# The over-match half matters as much: the filter passes words it cannot
# parse (a bare --disable-auto among them), and the binary refuses them
# precisely. A pattern made tighter here would swallow merge forms again.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
HOOK="$REPO_ROOT/hooks/review-refused.sh"
TMP=$(mktemp -d -t review-refused-merge.XXXXXX)
trap 'chmod -R u+w "$TMP" 2>/dev/null; rm -rf "$TMP"' EXIT

PASS=0
FAIL=0
pass() { echo "  PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL + 1)); }

# The fake binary is the only fno-agent on PATH, so the hook's first loop
# candidate wins. Builtins only inside: the child PATH holds just the bin.
BIN="$TMP/bin"
mkdir -p "$BIN"
cat > "$BIN/fno-agent" <<'EOF'
#!/bin/sh
# The hook sends the payload without a trailing newline, so read needs the
# "or the last line is unterminated" arm.
while IFS= read -r line || [ -n "$line" ]; do
    printf '%s\n' "$line" >> "$FAKE_SEEN"
done
EOF
chmod +x "$BIN/fno-agent"
# The hook reads its stdin through cat, which the scrubbed PATH must keep.
ln -sf /bin/cat "$BIN/cat"
# The scrubbed PATH hides bash too, so the hook runs by absolute path.
BASH_BIN="$(command -v bash)"

payload() { # command -> $TMP/payload.json, a real PermissionDenied shape
    printf '{"hook_event_name":"PermissionDenied","tool_name":"Bash","tool_input":{"command":"%s"},"cwd":"%s","session_id":"t1","reason":"permission refused by check"}\n' \
        "$1" "$TMP" > "$TMP/payload.json"
}

run_hook() {
    rm -f "$TMP/seen.json"
    FAKE_SEEN="$TMP/seen.json" PATH="$BIN" "$BASH_BIN" "$HOOK" < "$TMP/payload.json"
}

expect_call() { # command label: the payload must reach the binary intact
    payload "$1"
    run_hook
    local rc=$?
    if [ "$rc" -ne 0 ]; then
        fail "$2: hook exited $rc, never 0"
        return
    fi
    if [ ! -f "$TMP/seen.json" ]; then
        fail "$2: never reached the binary"
        return
    fi
    if ! grep -qF -- "$1" "$TMP/seen.json"; then
        fail "$2: arrived mangled"
        return
    fi
    pass "$2"
}

expect_silent() { # command label: the payload must stay out of the binary
    payload "$1"
    run_hook
    if [ -f "$TMP/seen.json" ]; then
        fail "$2: reached the binary, but is no merge call"
        return
    fi
    pass "$2 stayed out"
}

# Every merge form crosses the shell filter to the binary.
expect_call 'fno do pr merge 1911' 'fno do pr merge'
expect_call 'gh pr merge 1911' 'gh pr merge by number'
expect_call 'gh api -X PUT repos/o/r/pulls/1911/merge' 'gh api merge with -X PUT'
expect_call 'gh api --method PUT repos/o/r/pulls/1911/merge' 'gh api merge with --method'
# Over-match by design: the filter passes it, the binary refuses it.
expect_call 'gh pr merge --disable-auto' 'auto-only form still reaches the binary'

# Refusals that are no merge call stay out.
expect_silent 'fno do pr status 1911' 'a refused status read'
expect_silent 'gh pr view 1911' 'a refused pr view'

echo "$PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
