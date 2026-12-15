#!/usr/bin/env bash
# Product boundary gate: the inventory doc's claims, checked against the
# manifests and the source. Fails when the runtime crate links the mux back,
# when the mux's edge into the runtime loses its real kind or its twin pin,
# when the availability classifier or the PATH walk gains a second definition,
# or when the recorded duplicate-decision debt entries disappear from the doc.
set -uo pipefail

REPO_ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$REPO_ROOT" || exit 1

fail() {
    echo "FAIL: $*"
    exit 1
}

command -v jq >/dev/null 2>&1 || fail "jq is required (brew install jq)"

# ── 1. one twin-pinned real compile edge, mux to runtime ───────────────────
AGENTS_JSON=$(cargo metadata --no-deps --offline --format-version 1 \
    --manifest-path crates/fno-agent/Cargo.toml 2>/dev/null) ||
    fail "cargo metadata failed for fno-agent"
FNO_JSON=$(cargo metadata --no-deps --offline --format-version 1 \
    --manifest-path crates/fno/Cargo.toml 2>/dev/null) ||
    fail "cargo metadata failed for fno"

echo "$AGENTS_JSON" | jq -e '.packages | length > 0' >/dev/null ||
    fail "positive control: parsed no packages from fno-agent metadata"

echo "$FNO_JSON" | jq -e '.packages | length > 0' >/dev/null ||
    fail "positive control: parsed no packages from fno metadata"

# Positive control first: a parse that finds NO edge is a broken probe, not a
# passing boundary, so the mux's edge into the runtime must be PRESENT before
# its kind and pin are checked.
echo "$FNO_JSON" | jq -e '
    [.packages[] | select(.name == "fno")
        | .dependencies[] | select(.name == "fno-agent")] | length > 0' >/dev/null ||
    fail "positive control: the fno-agent edge vanished from fno metadata"

# The runtime carries no fno edge of any kind: the mux is a process the
# runtime shells out to (attach), never a library it links.
echo "$AGENTS_JSON" | jq -e '
    [.packages[] | select(.name == "fno-agent")
        | .dependencies[] | select(.name == "fno")] | length == 0' >/dev/null ||
    fail "fno-agent links fno; the runtime never links the mux"

# The mux carries exactly one edge into the runtime: a real dependency (not
# dev or build) whose caret pin rides the runtime's own 0.0.x release.
RUNTIME_VERSION=$(echo "$AGENTS_JSON" | jq -r '
    .packages[] | select(.name == "fno-agent") | .version')
echo "$FNO_JSON" | jq -e --arg v "$RUNTIME_VERSION" '
    [.packages[] | select(.name == "fno")
        | .dependencies[] | select(.name == "fno-agent") | {kind, req}]
    | length == 1
      and .[0].kind == null
      and (.[0].req | sub("^\\^"; "")) == $v' >/dev/null ||
    fail "the mux's fno-agent edge is not one real twin-pinned dependency"

# ── 2. the classifier and its doc exist ─────────────────────────────────────
[ -f crates/fno/src/product_boundary.rs ] ||
    fail "crates/fno/src/product_boundary.rs is missing"
[ -f docs/architecture/product-boundaries.md ] ||
    fail "docs/architecture/product-boundaries.md is missing"

# ── 3. one availability classifier ──────────────────────────────────────────
# Scoped grep, not rg: ubuntu-latest runners ship no ripgrep, and both paths
# are source dirs with no build artifacts or nested checkouts beneath them.
CLASSIFIER_FILES=$(grep -rl --include='*.rs' "not found (set FNO_AGENT_WORKER" \
    crates/fno/src crates/fno-agent/src | wc -l | tr -d ' ')
[ "$CLASSIFIER_FILES" = "1" ] ||
    fail "the worker-missing refusal is defined in $CLASSIFIER_FILES files, expected 1 (product_boundary.rs)"

# ── 4. one PATH walk for paired binaries ────────────────────────────────────
WALK_FILES=$(grep -rl --include='*.rs' "fn find_on_path" crates/fno/src | wc -l | tr -d ' ')
[ "$WALK_FILES" = "1" ] ||
    fail "find_on_path is defined in $WALK_FILES files, expected 1 (product_boundary.rs)"

# ── 5. the recorded debt stays recorded ─────────────────────────────────────
for token in canonical_root_with canonical_repo_root resolve_canonical_repo_root paired_bin; do
    grep -q "$token" docs/architecture/product-boundaries.md ||
        fail "the debt inventory no longer records $token"
done

echo "product-boundaries: ok (one twin-pinned edge, one classifier, one PATH walk, debt recorded)"
