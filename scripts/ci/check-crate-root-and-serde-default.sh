#!/usr/bin/env bash
# check-crate-root-and-serde-default.sh - read two rustc errors before the push.
#
# A session with no local compile pays one CI run per rustc error a reading
# review missed. Two of those errors are plain text facts, so this check reads
# them from the pushed tree, never compiling:
#
#   1. A line the push adds names `crate::<name>`, and the crate root
#      (src/lib.rs or src/main.rs) declares no `<name>`: no `mod`, no item, no
#      `use` re-export, no `extern crate`, and no `macro_rules!` for it in the
#      crate. rustc answers E0432 / E0433.
#   2. A line the push adds carries a bare `#[serde(default)]` (no `= "path"`)
#      and the type it needs lacks `Default`. On a struct container the struct
#      is the type. On a field, the field type is the type, judged only when
#      the crate defines it (std and foreign types are never judged). A type
#      counts as having `Default` when a `derive(...)` names it or an
#      `impl Default for <Type>` sits in the crate. rustc answers E0277.
#
# Only added lines are judged, so existing code never trips the check. Lenient
# by design: a `use` that mentions the name anywhere counts as a re-export, and
# a type with a generated `Default` (a macro) reads as a false hit. The check
# prefers a miss over a block.
#
# Run: bash scripts/ci/check-crate-root-and-serde-default.sh [<base> [<head>]]
#   base  default: the merge base of origin/main and head
#   head  default: HEAD
# Exit: 0 clean (or nothing to judge), 1 a finding, 2 misuse or unreadable ref.

set -u

case "${1:-}" in
    -h|--help) sed -n '2,/^set -u/{/^set -u/q;s/^# \{0,1\}//p;}' "$0"; exit 0 ;;
esac

head="${2:-HEAD}"
git rev-parse --verify -q "$head^{commit}" >/dev/null || {
    echo "check-crate-root-and-serde-default: cannot resolve head '$head'" >&2; exit 2; }
if [ -n "${1:-}" ]; then
    base="$1"
else
    base="$(git merge-base origin/main "$head" 2>/dev/null)" || {
        echo "check-crate-root-and-serde-default: no origin/main merge base; skipped" >&2; exit 0; }
fi
git rev-parse --verify -q "$base^{commit}" >/dev/null || {
    echo "check-crate-root-and-serde-default: cannot resolve base '$base'" >&2; exit 2; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
FINDINGS=0

# Every crate manifest at head, newline-fenced, read once: crate_dir_of walks
# ancestors against this string, so a changed file costs no process spawn. On
# a machine that throttles process starts, spawn count is the whole runtime.
CARGOS=$'\n'"$(git ls-tree -r --name-only "$head" 2>/dev/null | grep '/Cargo\.toml$')"$'\n'

report() {
    FINDINGS=$((FINDINGS + 1))
    printf '%s\n' "$1" >&2
}

# crate_dir_of <file>: nearest ancestor holding a Cargo.toml at head.
crate_dir_of() {
    local d
    [[ "$1" == */* ]] || return 1
    d="${1%/*}"
    while :; do
        case "$CARGOS" in
            *$'\n'"$d/Cargo.toml"$'\n'*) printf '%s' "$d"; return 0 ;;
        esac
        [[ "$d" == */* ]] || return 1
        d="${d%/*}"
    done
}

# root_text <crate_dir>: lib.rs and main.rs flattened to one line, cached.
root_text() {
    local out="$TMP/root.$(printf '%s' "$1" | tr '/' '_')" r
    if [ ! -f "$out" ]; then
        : > "$out"
        for r in lib.rs main.rs; do
            git show "$head:$1/src/$r" 2>/dev/null | tr '\n' ' ' >> "$out"
        done
    fi
    printf '%s' "$out"
}

# root_declares <flat-file> <crate_dir> <name>
root_declares() {
    local flat="$1" dir="$2" x="$3"
    [ -s "$flat" ] || return 0
    grep -qE "(^|[^A-Za-z0-9_])(mod|struct|enum|fn|trait|type|const|static|union|crate)[[:space:]]+$x([^A-Za-z0-9_]|\$)" "$flat" && return 0
    grep -qE "(^|[^A-Za-z0-9_])use[[:space:]]+[^;]*[^A-Za-z0-9_]$x([^A-Za-z0-9_;][^;]*)?;" "$flat" && return 0
    git grep -qE "macro_rules![[:space:]]+$x([^A-Za-z0-9_]|\$)" "$head" -- "$dir/src" 2>/dev/null && return 0
    return 1
}

# derives_default <file> <item-line>: the attribute block above the item names Default.
derives_default() {
    git show "$head:$1" 2>/dev/null | awk -v n="$2" '
        { L[NR] = $0 }
        END {
            blk = ""
            for (i = n - 1; i >= 1; i--) {
                if (L[i] ~ /^[ \t]*\/\//) continue
                if (L[i] ~ /^[ \t]*$/ || L[i] ~ /[;{}][ \t]*$/) break
                blk = L[i] " " blk
            }
            while (match(blk, /derive\([^]]*\)/)) {
                d = substr(blk, RSTART, RLENGTH)
                if (d ~ /(^|[^A-Za-z0-9_])Default([^A-Za-z0-9_]|$)/) exit 0
                blk = substr(blk, RSTART + RLENGTH)
            }
            exit 1
        }'
}

# type_has_default <crate_dir> <Type> -> 0 has Default or is not defined here, 1 lacks it
type_has_default() {
    local dir="$1" ty="$2" hits hit file line
    git grep -qE "impl(<[^>]*>)?[[:space:]]+([A-Za-z_:]*::)?Default[[:space:]]+for[[:space:]]+$ty([^A-Za-z0-9_]|\$)" "$head" -- "$dir/src" 2>/dev/null && return 0
    hits="$TMP/hits.$$"
    git grep -nE "^[[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?(struct|enum)[[:space:]]+$ty([^A-Za-z0-9_]|\$)" "$head" -- "$dir/src" > "$hits" 2>/dev/null
    [ -s "$hits" ] || return 0
    while IFS= read -r hit; do
        hit="${hit#*:}"
        file="${hit%%:*}"; hit="${hit#*:}"; line="${hit%%:*}"
        derives_default "$file" "$line" && return 0
    done < "$hits"
    return 1
}

# added_lines <file>: "<new line number>:<text>" for every line the push adds.
added_lines() {
    git diff -U0 --no-color "$base" "$head" -- "$1" | awk '
        /^@@/ { match($0, /\+[0-9]+/); n = substr($0, RSTART + 1, RLENGTH - 1) + 0; next }
        /^\+\+\+/ { next }
        /^\+/ { print n ":" substr($0, 2); n++ }'
}

# serde_candidates <file> <added line numbers>: one "C|F <tab> line <tab> name <tab> item line"
# record per added bare serde default.
serde_candidates() {
    git show "$head:$1" 2>/dev/null | awk -v added="$2" '
        BEGIN { m = split(added, a, " "); for (i = 1; i <= m; i++) isadd[a[i]] = 1 }
        { L[NR] = $0 }
        END {
            for (n = 1; n <= NR; n++) {
                if (!(n in isadd)) continue
                s = L[n]; gsub(/"[^"]*"/, "\"\"", s); sub(/\/\/.*$/, "", s)
                if (s !~ /serde\((.*[^A-Za-z0-9_])?default[ \t]*[,)]/) continue
                j = n + 1
                while (j <= NR && (L[j] ~ /^[ \t]*(#\[|\/\/)/ || L[j] ~ /^[ \t]*$/)) j++
                if (j > NR) continue
                it = L[j]
                if (it ~ /^[ \t]*(pub(\([^)]*\))?[ \t]+)?struct[ \t]+[A-Za-z_]/) {
                    sub(/^[ \t]*(pub(\([^)]*\))?[ \t]+)?struct[ \t]+/, "", it)
                    match(it, /^[A-Za-z_][A-Za-z0-9_]*/)
                    print "C\t" n "\t" substr(it, RSTART, RLENGTH) "\t" j
                } else if (it ~ /^[ \t]*(pub(\([^)]*\))?[ \t]+)?[A-Za-z_][A-Za-z0-9_]*[ \t]*:/) {
                    sub(/^[^:]*:[ \t]*/, "", it)
                    if (match(it, /^[A-Za-z_][A-Za-z0-9_:]*/)) {
                        p = substr(it, RSTART, RLENGTH); sub(/^.*::/, "", p)
                        print "F\t" n "\t" p "\t" j
                    }
                }
            }
        }'
}

# check_paths <file> <crate_dir> <flat root file> <added-lines file>
check_paths() {
    local f="$1" dir="$2" flat="$3" added="$4" n x bad=$'\n'
    # One awk reads every added line and prints "<line>\t<name>" per crate::
    # path, with strings and comments stripped. Each distinct name is judged
    # once; an undeclared name still reports at every line that uses it.
    awk -F: '
        index($0, "crate::") == 0 { next }
        {
            n = $1; s = substr($0, length($1) + 2)
            gsub(/"[^"]*"/, "", s); sub(/\/\/.*$/, "", s)
            while (match(s, /(^|[^$A-Za-z0-9_:])crate::[A-Za-z_][A-Za-z0-9_]*/)) {
                p = substr(s, RSTART, RLENGTH); sub(/.*crate::/, "", p)
                print n "\t" p
                s = substr(s, RSTART + RLENGTH)
            }
        }' "$added" > "$TMP/occ.$$"
    [ -s "$TMP/occ.$$" ] || return 0
    while IFS= read -r x; do
        root_declares "$flat" "$dir" "$x" || bad="$bad$x"$'\n'
    done < <(cut -f2 "$TMP/occ.$$" | sort -u)
    [ "$bad" != $'\n' ] || return 0
    while IFS=$'\t' read -r n x; do
        case "$bad" in
            *$'\n'"$x"$'\n'*)
                report "$f:$n: crate::$x names nothing the crate root declares. Add 'mod $x;' or a 'pub use' re-export in $dir/src/lib.rs, or write the path from the module that owns it." ;;
        esac
    done < "$TMP/occ.$$"
}

# check_serde <file> <crate_dir> <added-lines file>
check_serde() {
    local f="$1" dir="$2" added="$3" nums kind n ty j
    grep -qE 'serde\(.*default' "$added" || return 0
    nums="$(cut -d: -f1 "$added" | tr '\n' ' ')"
    serde_candidates "$f" "$nums" > "$TMP/cands.$$"
    while IFS=$'\t' read -r kind n ty j; do
        if [ "$kind" = "C" ]; then
            derives_default "$f" "$j" && continue
            type_has_default "$dir" "$ty" && continue
            report "$f:$n: #[serde(default)] sits on struct $ty, which has no Default. Add Default to its derive, or write impl Default for $ty."
        else
            type_has_default "$dir" "$ty" && continue
            report "$f:$n: #[serde(default)] needs $ty to implement Default, and this crate defines $ty without one. Add Default to its derive, write impl Default for $ty, or use default = \"path\"."
        fi
    done < "$TMP/cands.$$"
}

git diff --name-only --diff-filter=AM "$base" "$head" -- 'crates/*.rs' > "$TMP/files" 2>/dev/null || true

while IFS= read -r f; do
    case "$f" in
        */src/bin/*) continue ;;
        */src/*) ;;
        *) continue ;;
    esac
    dir="$(crate_dir_of "$f")" || continue
    flat="$(root_text "$dir")"
    [ -s "$flat" ] || continue
    added_lines "$f" > "$TMP/added"
    [ -s "$TMP/added" ] || continue
    check_paths "$f" "$dir" "$flat" "$TMP/added"
    check_serde "$f" "$dir" "$TMP/added"
done < "$TMP/files"

if [ "$FINDINGS" -gt 0 ]; then
    echo "check-crate-root-and-serde-default: $FINDINGS finding(s); rustc would refuse these." >&2
    exit 1
fi
echo "check-crate-root-and-serde-default: ok"
