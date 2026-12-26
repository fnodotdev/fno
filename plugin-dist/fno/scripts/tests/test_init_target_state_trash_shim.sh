#!/usr/bin/env bash
# Tests for init-target-state.sh under a trash-wrapped rm.
# A host whose rm resolves to a trash tool that REFUSES the delete (rather
# than unlinking) once killed init mid-run: the lock protocol and the
# manifest-adjacent cleanup run bare `rm` under `set -e`, so one non-zero rc
# landed before the manifest write and the session started with no state
# file. The fix is the disposable-deletes two-rung spelling (_srm), whose
# first rung bypasses PATH entirely. This file pins that contract: init must
# write the manifest with a refuse-everything rm first on PATH.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
INIT_SCRIPT="$REPO_ROOT/hooks/helpers/init-target-state.sh"

PASS=0
FAIL=0

pass() { echo "  PASS: $1"; ((PASS++)); }
fail() { echo "  FAIL: $1"; ((FAIL++)); }

assert_equals() {
    local desc="$1" want="$2" got="$3"
    if [[ "$want" == "$got" ]]; then
        pass "$desc"
    else
        fail "$desc (want='$want' got='$got')"
    fi
}

assert_contains() {
    local desc="$1" needle="$2" haystack="$3"
    if echo "$haystack" | grep -qF "$needle"; then
        pass "$desc"
    else
        fail "$desc (pattern='$needle' not found)"
    fi
}

# A stand-in for the trash tool the wrapper execs: refuses every delete,
# the all-or-nothing failure form. Anything still calling it after the fix
# is a bare rm the gate missed.
setup_refusing_rm_shim() {
    local shim_dir="$1"
    mkdir -p "$shim_dir"
    cat > "$shim_dir/rm" <<'EOF'
#!/usr/bin/env bash
echo "trash-shim: refusing delete: $*" >&2
exit 1
EOF
    chmod 755 "$shim_dir/rm"
}

setup_repo() {
    local T
    T=$(mktemp -d)
    mkdir -p "$T/.fno"
    echo 'expertise = "frontend"' > "$T/.fno/config.toml"
    git -C "$T" init -q 2>/dev/null
    git -C "$T" config user.email "test@test.com"
    git -C "$T" config user.name "Test"
    echo "$T"
}

run_init_in() {
    local tmpdir="$1" shim_dir="$2"
    local fake_home="$tmpdir/.home"
    mkdir -p "$fake_home"
    mkdir -p "$tmpdir/bin"
    cp "$REPO_ROOT/tests/helpers/fno-agent-state-path-stub.sh" "$tmpdir/bin/fno-agent"
    chmod 755 "$tmpdir/bin/fno-agent"
    (
      cd "$tmpdir"
      PATH="$shim_dir:$tmpdir/bin:$PATH" \
        FNO_AGENT_BIN="$tmpdir/bin/fno-agent" \
        FNO_TEST_SPACE="$tmpdir/.fno" \
        HOME="$fake_home" \
        FNO_TARGET_INIT_GATED=1 \
        TARGET_START=1 \
        TARGET_INPUT="test feature" \
        bash "$INIT_SCRIPT"
    ) 2>/dev/null
}

echo ""
echo "test_init_writes_manifest_with_refusing_trash_rm_on_path"

T=$(setup_repo)
SHIM="$T/.refusing-rm-shim"
setup_refusing_rm_shim "$SHIM"

init_rc=0
run_init_in "$T" "$SHIM" || init_rc=$?

STATE=$(cat "$T/.fno/target-state.md" 2>/dev/null || echo "")

assert_equals "init exits 0 with a refusing rm first on PATH" "0" "$init_rc"
assert_contains "manifest written under the refusing rm" "fno_id:" "$STATE"
assert_contains "manifest carries the merge posture" "auto_merge_approved:" "$STATE"
# The lock protocol must not strand its stale lock on a refusing host: the
# EXIT-trap release runs the same two-rung spelling, so nothing is left.
if [[ -f "$T/.fno/.init.lock" ]]; then
    fail "init lock released after the run"
else
    pass "init lock released after the run"
fi

rm -rf "$T"

echo ""
echo "pass=$PASS fail=$FAIL"
if (( FAIL > 0 )); then
    exit 1
fi
exit 0
