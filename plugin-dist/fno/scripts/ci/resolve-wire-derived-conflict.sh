#!/usr/bin/env bash
# scripts/ci/resolve-wire-derived-conflict.sh
#
# Settles the merge conflicts a wire bump on main leaves in generated files,
# with no cargo. Run it inside `git merge origin/main` after the merge stops.
#
# Why this is safe: those files hold a copy of a number owned elsewhere, and
# .github/workflows/wire-regen.yml regenerates every one of them from the
# sources and uploads a patch for the PR author. Applying that patch replaces
# the values this script leaves. What it resolves:
#
#   crates/fno-proto/schema/mux-wire.schema.json, crates/fno-proto/schema/ts/*
#       takes main's side (a file main deleted is deleted)
#   crates/*/Cargo.lock
#       only when every conflict hunk is a single `version = "..."` line on
#       each side; takes main's line. Any other lockfile conflict is left.
#
# What stays yours: the PROTO_VERSION line in crates/fno-proto/src/lib.rs, the
# crate version in crates/fno-proto/Cargo.toml, and any conflict outside the
# list above. Raise the number above main's, finish the merge, push, and let
# the regen job provide a patch for the derived files.
#
# Exit 0: no conflict is left. Exit 1: the remaining paths are printed.
# Exit 2: no merge in progress.
set -uo pipefail

if ! git rev-parse -q --verify MERGE_HEAD > /dev/null; then
    echo "resolve-wire-derived-conflict: no merge in progress" >&2
    exit 2
fi

wire_re='^crates/fno-proto/schema/(mux-wire\.schema\.json|ts/.+)$'
lock_re='^crates/[^/]+/Cargo\.lock$'

# Keeps main's side when each hunk is one version line per side; fails on
# anything else without writing.
take_version_only() {
    local file="$1" out
    out="$(mktemp)"
    if awk '
        /^<<<<<<< / { inb = 1; state = 1; no = 0; nt = 0; next }
        inb && /^\|\|\|\|\|\|\| / { state = 3; next }
        inb && /^=======/ { state = 2; next }
        inb && /^>>>>>>> / {
            if (no != 1 || nt != 1 || o !~ /^version = "/ || t !~ /^version = "/) bad = 1
            print t; inb = 0; next
        }
        inb { if (state == 1) { o = $0; no++ } else if (state == 2) { t = $0; nt++ }; next }
        { print }
        END { exit bad }
    ' "$file" > "$out"; then
        cp "$out" "$file"
        rm -f "$out"
        return 0
    fi
    rm -f "$out"
    return 1
}

remaining=()
while IFS= read -r f; do
    if [[ "$f" =~ $wire_re ]]; then
        { git checkout --theirs -- "$f" 2> /dev/null || git rm -q -f -- "$f"; } \
            && git add -- "$f" || remaining+=("$f")
    elif [[ "$f" =~ $lock_re ]] && take_version_only "$f"; then
        git add -- "$f"
    else
        remaining+=("$f")
    fi
done < <(git diff --name-only --diff-filter=U)

if [[ ${#remaining[@]} -gt 0 ]]; then
    echo "resolve-wire-derived-conflict: still conflicted (yours to settle):" >&2
    printf '  %s\n' "${remaining[@]}" >&2
    exit 1
fi
echo "resolve-wire-derived-conflict: no conflict left"
