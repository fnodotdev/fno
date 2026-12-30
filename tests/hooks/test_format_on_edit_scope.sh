#!/usr/bin/env bash
# hooks/format-on-edit.sh: rustfmt runs only in the fno repo (marked by
# crates/fno-agent/Cargo.toml), and the call sets
# RUSTUP_AUTO_INSTALL=0 so rustup never installs a toolchain. A shim
# rustfmt records its argv and that variable, so the test needs no
# toolchain and no network; a file the shim leaves alone must stay
# byte-identical with silent stdout. Every process runs in a throwaway
# HOME and RUSTUP_HOME.
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 1
HOOK="hooks/format-on-edit.sh"
[[ -f "$HOOK" ]] || { echo "FAIL: $HOOK not found from $(pwd)"; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

pass=0
fail=0

check() {
    local name="$1" want="$2" got="$3"
    if [[ "$got" == "$want" ]]; then
        echo "  PASS: $name"
        pass=$((pass + 1))
    else
        echo "  FAIL: $name"
        echo "    wanted: $want"
        echo "    got: ${got:-<empty>}"
        fail=$((fail + 1))
    fi
}

SHIM="$TMP/bin"
mkdir -p "$SHIM" "$TMP/home" "$TMP/rustup-home"
SHIM_LOG="$TMP/shim.log"
cat > "$SHIM/rustfmt" <<'EOS'
#!/usr/bin/env bash
printf 'argv: %s\n' "$*" >> "$SHIM_LOG"
printf 'auto_install: %s\n' "${RUSTUP_AUTO_INSTALL-<unset>}" >> "$SHIM_LOG"
exit 0
EOS
chmod +x "$SHIM/rustfmt"
# rustup lists $SHIM_TOOLCHAINS, so no real toolchain is read.
cat > "$SHIM/rustup" <<'EOS'
#!/usr/bin/env bash
printf '%s\n' "${SHIM_TOOLCHAINS-1.94.1-test-host}"
EOS
chmod +x "$SHIM/rustup"

run_hook() {
    HOME="$TMP/home" RUSTUP_HOME="$TMP/rustup-home" PATH="$SHIM:$PATH" \
        SHIM_LOG="$SHIM_LOG" bash "$HOOK" 2>/dev/null
}

payload_for() {
    jq -n --arg p "$1" '{tool_input: {file_path: $p}}'
}

# 1. A plain git repo with a .rs file under crates/ carries no mark.
repo="$TMP/plain"
mkdir -p "$repo/crates/x" "$repo/.git"
printf 'fn main() {}\n' > "$repo/crates/x/a.rs"
cp "$repo/crates/x/a.rs" "$TMP/plain-before.rs"
out1="$(payload_for "$repo/crates/x/a.rs" | run_hook)"
check "outside the marked repo the hook is silent" "" "$out1"
check "outside the marked repo rustfmt is not called" "" "$(cat "$SHIM_LOG" 2>/dev/null)"
check "outside the marked repo the file is byte-identical" "same" \
    "$(cmp -s "$TMP/plain-before.rs" "$repo/crates/x/a.rs" && echo same || echo changed)"

# 2. A repo that opted into the test gate (scopes.tsv) but is not fno.
repo3="$TMP/opted"
mkdir -p "$repo3/crates/x" "$repo3/.git" "$repo3/docs/test-audit"
: > "$repo3/docs/test-audit/scopes.tsv"
printf 'fn main() {}\n' > "$repo3/crates/x/c.rs"
out3="$(payload_for "$repo3/crates/x/c.rs" | run_hook)"
check "a test-gate opt-in alone is silent" "" "$out3"
check "a test-gate opt-in alone never calls rustfmt" "" "$(cat "$SHIM_LOG" 2>/dev/null)"

# 3. fno itself carries crates/fno-agent/Cargo.toml: the shim is called once,
#    with the pinned toolchain, the edition, and the no-install variable.
repo2="$TMP/marked"
mkdir -p "$repo2/crates/x" "$repo2/.git" "$repo2/crates/fno-agent"
: > "$repo2/crates/fno-agent/Cargo.toml"
printf 'fn main() {}\n' > "$repo2/crates/x/b.rs"
cp "$repo2/crates/x/b.rs" "$TMP/marked-before.rs"
out2="$(payload_for "$repo2/crates/x/b.rs" | run_hook)"
check "inside the marked repo the hook is still silent" "" "$out2"
check "rustfmt called once" "1" "$(grep -c '^argv:' "$SHIM_LOG" 2>/dev/null || true)"
check "the call pins the toolchain and edition" "1" \
    "$(grep -c '^argv: +1.94.1 --edition 2021 ' "$SHIM_LOG" 2>/dev/null || true)"
check "the call sets RUSTUP_AUTO_INSTALL=0" "1" \
    "$(grep -c '^auto_install: 0$' "$SHIM_LOG" 2>/dev/null || true)"
check "the file stays byte-identical" "same" \
    "$(cmp -s "$TMP/marked-before.rs" "$repo2/crates/x/b.rs" && echo same || echo changed)"

# 4. The pin is missing: rustup before 1.28 ignores the variable, so the
#    proxy is never reached.
: > "$SHIM_LOG"
printf 'fn main() {}\n' > "$repo2/crates/x/d.rs"
out4="$(payload_for "$repo2/crates/x/d.rs" | SHIM_TOOLCHAINS=stable-test-host run_hook)"
check "without the pin the hook is silent" "" "$out4"
check "without the pin rustfmt is never called" "" "$(cat "$SHIM_LOG")"

echo ""
echo "PASS=$pass FAIL=$fail"
[[ "$fail" -eq 0 ]]
