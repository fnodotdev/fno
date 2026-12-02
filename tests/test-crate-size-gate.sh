#!/usr/bin/env bash
# test-crate-size-gate.sh - the packaged-size gate in the crates-publish dry run
#
# scripts/release/check-crate-size.sh must fail a crate PR whose .crate is
# over the 9.5 MiB CI gate (crates.io refuses uploads over 10 MiB with 413),
# naming the crate and the size. Fixture cases:
#   1. under the gate        -> exit 0, ok line names the crate
#   2. over the gate         -> nonzero exit, refuse names crate AND size
#   3. in the warn band      -> exit 0, warning line present (>=90%)
#   4. env build dir         -> CARGO_BUILD_BUILD_DIR layout found
#   5. sharded cargo home    -> CARGO_HOME/build/<2-char>/<hash>/package/ found
#   6. .crate missing        -> nonzero exit, refuse names every searched layout
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
GATE="$REPO_ROOT/scripts/release/check-crate-size.sh"

PASS=0
FAIL=0
pass() { echo "  PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL + 1)); }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

CRATE_DIR="$TMP/crates/fno-mail"
mkdir -p "$CRATE_DIR/target/package"
cat > "$CRATE_DIR/Cargo.toml" <<'EOF'
[package]
name = "fno-mail"
version = "0.9.9-test"
EOF
CRATE_PATH="$CRATE_DIR/target/package/fno-mail-0.9.9-test.crate"

run_gate() { bash "$GATE" fno-mail "$CRATE_DIR"; }

echo "=== Packaged-size gate fixture checks ==="
echo ""

# 1. under the gate: 1 MiB, 10% of cap
head -c 1048576 /dev/zero > "$CRATE_PATH"
OUT="$(run_gate 2>&1)"; RC=$?
if [ "$RC" -eq 0 ] && grep -q "ok: fno-mail 0.9.9-test" <<<"$OUT"; then
  pass "under the gate passes and names the crate"
else
  fail "under the gate passes (rc=$RC): $OUT"
fi

# 2. over the gate: 10 MiB, the crates.io upload cap itself
head -c 10485760 /dev/zero > "$CRATE_PATH"
OUT="$(run_gate 2>&1)"; RC=$?
if [ "$RC" -ne 0 ] && grep -q "refuse: fno-mail 0.9.9-test" <<<"$OUT" \
  && grep -qE "MiB \(10485760 bytes\)" <<<"$OUT"; then
  pass "over the gate refuses, naming crate and size"
else
  fail "over the gate refuses (rc=$RC): $OUT"
fi

# 3. warn band: 9 MiB = 94% of the 9.5 MiB gate, still passing
head -c 9437184 /dev/zero > "$CRATE_PATH"
OUT="$(run_gate 2>&1)"; RC=$?
if [ "$RC" -eq 0 ] && grep -q "::warning::fno-mail" <<<"$OUT"; then
  pass "warn band passes but prints the percent warning"
else
  fail "warn band warns (rc=$RC): $OUT"
fi

# 4. fno's env override: classic path absent, CARGO_BUILD_BUILD_DIR holds it
rm -f "$CRATE_PATH"
mkdir -p "$TMP/bd/package"
head -c 1048576 /dev/zero > "$TMP/bd/package/fno-mail-0.9.9-test.crate"
OUT="$(CARGO_BUILD_BUILD_DIR="$TMP/bd" bash "$GATE" fno-mail "$CRATE_DIR" 2>&1)"; RC=$?
if [ "$RC" -eq 0 ] && grep -q "ok: fno-mail 0.9.9-test" <<<"$OUT"; then
  pass "CARGO_BUILD_BUILD_DIR layout found"
else
  fail "CARGO_BUILD_BUILD_DIR layout (rc=$RC): $OUT"
fi

# 5. the cargo publish scratch layout: CARGO_HOME/build/<2-char>/<hash>/package/tmp-crate/
mkdir -p "$TMP/ch/build/be/ea1de9388c8dc1/package/tmp-crate"
head -c 9437184 /dev/zero > "$TMP/ch/build/be/ea1de9388c8dc1/package/tmp-crate/fno-mail-0.9.9-test.crate"
OUT="$(env -u CARGO_BUILD_BUILD_DIR CARGO_HOME="$TMP/ch" bash "$GATE" fno-mail "$CRATE_DIR" 2>&1)"; RC=$?
if [ "$RC" -eq 0 ] && grep -q "::warning::fno-mail" <<<"$OUT"; then
  pass "CARGO_HOME sharded build layout found (warn band)"
else
  fail "CARGO_HOME sharded layout (rc=$RC): $OUT"
fi

# 6. missing .crate in every layout: refuse loud, naming the searched roots
rm -f "$TMP/ch/build/be/ea1de9388c8dc1/package/tmp-crate/fno-mail-0.9.9-test.crate"
OUT="$(env -u CARGO_BUILD_BUILD_DIR -u CARGO_HOME bash "$GATE" fno-mail "$CRATE_DIR" 2>&1)"; RC=$?
if [ "$RC" -ne 0 ] && grep -q "refuse: no packaged .crate for fno-mail 0.9.9-test" <<<"$OUT" \
  && grep -q "cargo publish --dry-run must leave the .crate in one of them" <<<"$OUT"; then
  pass "missing .crate refuses loud, naming every searched root"
else
  fail "missing .crate refuses (rc=$RC): $OUT"
fi

echo ""
echo "=== $PASS passed, $FAIL failed ==="
[ "$FAIL" -eq 0 ]
