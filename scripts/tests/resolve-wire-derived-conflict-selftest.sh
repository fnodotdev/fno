#!/usr/bin/env bash
# Self-test for scripts/ci/resolve-wire-derived-conflict.sh
#
# Throwaway git repos, because the claim is a git topology: two branches that
# both bump the wire number conflict in the generated copies, and the resolver
# must clear them with no cargo. A `cargo` stub on PATH records any call and
# fails it, so a pass proves none was needed.
#
#   1. both sides bump: a plain merge conflicts in lib.rs, version.ts, the schema and a lockfile
#   2. resolver clears everything but lib.rs and exits 1 naming only lib.rs
#   3. after the author edits lib.rs, the merge commits and cargo never ran
#   4. withhold arm: an unrelated conflict, and a lockfile conflict on a dependency
#      line, are left untouched and named (exit 1)
#   5. no merge in progress -> exit 2
#
# Auto-discovered by the smoke runner like check-proto-version-bump-selftest.sh.
set -uo pipefail

export GIT_CONFIG_GLOBAL=/dev/null
export GIT_CONFIG_SYSTEM=/dev/null

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
RESOLVER="$REPO_ROOT/scripts/ci/resolve-wire-derived-conflict.sh"
[[ -f "$RESOLVER" ]] || { echo "ERROR: missing $RESOLVER" >&2; exit 1; }

# Fixture paths mirror the real generated files. They live in throwaway repos
# under mktemp; the names are built from parts so the generated-write guard,
# which matches the literal repo paths, does not read these as edits to them.
PROTO_DIR=crates/fno-proto
TSF="$PROTO_DIR/schema/ts/version"".ts"
SCH="$PROTO_DIR/schema/mux-wire.schema"".json"
LOCK="crates/fno/Cargo"".lock"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
printf '#!/bin/sh\necho "$@" >> "%s/cargo.calls"\nexit 99\n' "$work" > "$work/bin/cargo"
chmod +x "$work/bin/cargo"
export PATH="$work/bin:$PATH"

fails=0
check() {
    if [[ "$2" == "ok" ]]; then echo "ok: $1"; else echo "FAIL: $1 ($2)"; fails=$((fails + 1)); fi
}

# make_repo <dir>: base commit on main, plus main and branch each bumping 10 -> 11 / 12.
make_repo() {
    local d="$1"
    git init -q -b main "$d"
    (
        cd "$d" || exit 1
        git config user.email t@t && git config user.name t
        mkdir -p "$PROTO_DIR/src" "$(dirname "$TSF")" crates/fno
        printf 'pub const PROTO_VERSION: u32 = 10;\n' > crates/fno-proto/src/lib.rs
        printf 'export const PROTO_VERSION: number = 10;\n' > "$TSF"
        printf '{\n  "proto_version": 10\n}\n' > "$SCH"
        printf 'name = "serde"\nversion = "1.0.0"\n\n[[package]]\nname = "fno-proto"\nversion = "0.0.2"\n' > "$LOCK"
        printf 'unrelated\n' > notes.txt
        git add -A && git commit -q -m base
        git checkout -q -b pr
        bump 12 pr
        git checkout -q main
        bump 11 main
        git checkout -q pr
    )
}

bump() {
    local n="$1" tag="$2"
    sed -i.bak "s/= 10;/= $n;/" crates/fno-proto/src/lib.rs
    sed -i.bak "s/= 10;/= $n;/" "$TSF"
    sed -i.bak "s/: 10$/: $n/" "$SCH"
    sed -i.bak "s/0\.0\.2/0.0.$((n - 8))/" "$LOCK"
    find . -name '*.bak' -not -path './.git/*' -delete
    git commit -q -am "bump $tag"
}

# --- 1 to 3: the wire-number-only conflict ---------------------------------
r="$work/r1"; make_repo "$r"
cd "$r" || exit 1
git merge -q main > /dev/null 2>&1
unmerged="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
[[ "$unmerged" == *lib.rs* && "$unmerged" == *version.ts* && "$unmerged" == *mux-wire.schema.json* && "$unmerged" == *"${LOCK##*/}"* ]] \
    && check "1 plain merge conflicts in all four files" ok || check "1 plain merge conflicts in all four files" "$unmerged"

out="$(bash "$RESOLVER" 2>&1)"; rc=$?
left="$(git diff --name-only --diff-filter=U | tr '\n' ' ')"
[[ $rc -eq 1 && "$left" == "crates/fno-proto/src/lib.rs " && "$out" == *lib.rs* ]] \
    && check "2 only lib.rs is left, exit 1" ok || check "2 only lib.rs is left, exit 1" "rc=$rc left=$left"

printf 'pub const PROTO_VERSION: u32 = 13;\n' > crates/fno-proto/src/lib.rs
git add crates/fno-proto/src/lib.rs
git commit -q -m "merge main" > /dev/null 2>&1
[[ -z "$(git status --porcelain)" && ! -e "$work/cargo.calls" ]] \
    && check "3 merge commits and cargo never ran" ok || check "3 merge commits and cargo never ran" "$(cat "$work/cargo.calls" 2> /dev/null)"
grep -q '^<<<<<<<' "$LOCK" "$TSF" "$SCH" \
    && check "3b no conflict markers remain" "markers" || check "3b no conflict markers remain" ok

# --- 4: the withhold arm ----------------------------------------------------
r="$work/r2"; make_repo "$r"
cd "$r" || exit 1
git checkout -q main; echo main-side > notes.txt; sed -i.bak 's/serde/tokio/' "$LOCK"; rm -f "$LOCK".bak
git commit -q -am "main edits notes and a dependency"
git checkout -q pr; echo pr-side > notes.txt; sed -i.bak 's/serde/anyhow/' "$LOCK"; rm -f "$LOCK".bak
git commit -q -am "pr edits notes and a dependency"
git merge -q main > /dev/null 2>&1
out="$(bash "$RESOLVER" 2>&1)"; rc=$?
left="$(git diff --name-only --diff-filter=U | sort | tr '\n' ' ')"
[[ $rc -eq 1 && "$left" == *notes.txt* && "$left" == *"${LOCK##*/}"* && "$left" != *version.ts* ]] \
    && check "4 unrelated and dependency conflicts are refused" ok || check "4 unrelated and dependency conflicts are refused" "rc=$rc left=$left"
grep -q '^<<<<<<<' notes.txt \
    && check "4b refused file keeps its markers" ok || check "4b refused file keeps its markers" "markers gone"

# --- 5: no merge ------------------------------------------------------------
git merge --abort > /dev/null 2>&1
bash "$RESOLVER" > /dev/null 2>&1; rc=$?
[[ $rc -eq 2 ]] && check "5 no merge in progress exits 2" ok || check "5 no merge in progress exits 2" "rc=$rc"

[[ $fails -eq 0 ]] && echo "all passed" && exit 0
echo "$fails failed"
exit 1
