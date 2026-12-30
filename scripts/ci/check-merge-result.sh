#!/usr/bin/env bash
# Compile the merge result of one rev pair and run the repo-wide static and
# preamble-budget steps on it. Specimen: 3334b826a133 merged two green parents into a red main -
# F821 Undefined name _TAG_SHUTDOWN at a store module - and
# the combination compiled on no machine that ran CI. The caller resolves the
# PR's base/head and the already-contains shortcut; this script owns the
# merge-tree, the extraction, and the static step.
#
# Usage: check-merge-result.sh <repo-toplevel> <base-rev> <head-oid> [<memory-dir>]
#        With a memory dir, the answer of each step is kept for 30 minutes
#        under a hash of all that the step reads. Pull requests that change
#        none of those files share one answer with main, so a red main is
#        still red on each of them. An unknown is never kept.
# Exit: 0 the merge result is statically green, 3 red (the reason is on
#       stdout), 4 unknown (a step could not run).
# Env:  RUFF overrides the ruff command of check-python-static.sh.
set -euo pipefail
export NO_COLOR=1
here="$(cd "$(dirname "$0")" && pwd)"
repo="$1"; base="$2"; head="$3"; memory="${4:-}"
cd "$repo"

out="$(git merge-tree --write-tree "$base" "$head" 2>&1)" && mt_rc=0 || mt_rc=$?
if [ "$mt_rc" -ne 0 ]; then
    if printf '%s\n' "$out" | grep -q '^CONFLICT'; then
        paths="$(printf '%s\n' "$out" | grep '^CONFLICT' | sed 's/.*Merge conflict in //' | head -3 | paste -sd ', ' -)"
        echo "merge-result: red - git cannot merge cleanly: conflict in $paths"
        exit 3
    fi
    echo "merge-result: unknown - git merge-tree exit $mt_rc: $(printf '%s\n' "$out" | tail -1)" >&2
    exit 4
fi

tree="$(printf '%s\n' "$out" | head -1)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/fno-merge-result-XXXXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# remember <step> <what it reads>: the step's answer, from memory when it has
# one. A step prints its answer and returns 0, 3 or 4, like this script. It
# runs in a condition, where `set -e` is off, so it names each failure.
remember() {
    local file="" out rc
    if [ -n "$memory" ]; then
        file="$memory/$({ printf '%s\n' "$1" "$2"; cat "$here/check-merge-result.sh"; } | git hash-object --stdin).json"
        if [ -n "$(find "$file" -mmin -30 2>/dev/null)" ] && out="$(cat "$file")"; then
            case "$out" in "0 "*|"3 "*) printf '%s\n' "${out#* }"; return "${out%% *}" ;; esac
        fi
    fi
    out="$("$1")" && rc=0 || rc=$?
    if [ -n "$file" ] && { [ "$rc" -eq 0 ] || [ "$rc" -eq 3 ]; }; then
        { mkdir -p "$memory" && printf '%s %s\n' "$rc" "$out" >"$file.$$.tmp" && mv -f "$file.$$.tmp" "$file"; } 2>/dev/null || true
    fi
    printf '%s\n' "$out"
    return "$rc"
}

# The preamble budget must hold on main PLUS this PR, not on each PR's own
# base: two PRs that each pass their own guards can merge into a main over the
# byte ceiling. Run the MERGED tree's own copy, so the ceiling main will
# enforce after the merge is the ceiling measured now. Exit 3 maps to red in
# the caller, like the static step, and no GitHub call is made.
preamble_step() {
    local pre_out pre hit tail raw
    # shellcheck disable=SC2086  # the split is the point: only existing paths
    if ! git archive --format=tar "$tree" $pre_paths | tar -x -C "$tmp"; then
        echo "merge-result: unknown - could not extract the preamble files" >&2
        return 4
    fi
    pre_out="$(bash "$tmp/scripts/ci/check-preamble-budget.sh" "$tmp" 2>&1)" && pre=0 || pre=$?
    if [ "$pre" -ne 0 ]; then
        hit="$(printf '%s\n' "$pre_out" | grep -E '^check-preamble-budget: .*-byte (ceiling|band)' | head -1 || true)"
        if [ -n "$hit" ]; then
            echo "merge-result: red - preamble: ${hit#'check-preamble-budget: '}"
            return 3
        fi
        tail="$(printf '%s\n' "$pre_out" | grep -v '^$' | tail -1 || true)"
        echo "merge-result: unknown - preamble step exited $pre: ${tail:-no output}" >&2
        return 4
    fi
    raw="$(printf '%s\n' "$pre_out" | grep -E '^check-preamble-budget: [0-9]+ / [0-9]+ bytes' | head -1 || true)"
    if [ -n "$raw" ]; then
        printf 'preamble: %s - \n' "$(printf '%s\n' "$raw" | sed -E 's/^check-preamble-budget: ([0-9]+ \/ [0-9]+) bytes.*/\1 B/')"
    fi
}

static_step() {
    local static_out st red tail
    if ! git archive --format=tar "$tree" tests/py | tar -x -C "$tmp"; then
        echo "merge-result: unknown - could not extract tests/py" >&2
        return 4
    fi
    static_out="$(bash "$here/check-python-static.sh" "$tmp/tests/py" 2>&1)" && st=0 || st=$?
    if [ "$st" -eq 0 ]; then
        tail="$(printf '%s\n' "$static_out" | grep '^python-static:' | tail -1 || true)"
        echo "${tail:-static step passed}"
        return 0
    fi
    red="$(printf '%s\n' "$static_out" | grep -E '^[^ :]+:[0-9]+:[0-9]+: ' | sed 's|^|tests/py/|' | head -3 | paste -sd '; ' - || true)"
    if [ -n "$red" ]; then
        echo "merge-result: red - $red"
        return 3
    fi
    # A crashed tool (a ruff crash, no network for uvx) verified nothing: a
    # tail of crash prose is never a red.
    tail="$(printf '%s\n' "$static_out" | grep -v '^$' | tail -3 | paste -sd '; ' - || true)"
    echo "merge-result: static step exited $st and named no file: ${tail:-no output}" >&2
    return 4
}

# Mode, kind, object id and path of each input that the merged tree holds.
pre_reads="$(git ls-tree "$tree" AGENTS.md CLAUDE.md skills agents .claude/rules scripts/ci/check-preamble-budget.sh)"
pre_paths="$(printf '%s\n' "$pre_reads" | cut -f2 | tr '\n' ' ')"
prefix=""
case " $pre_paths" in
    *" scripts/ci/check-preamble-budget.sh "*)
        prefix="$(remember preamble_step "$pre_reads ${PREAMBLE_BAND_FORCE:-}")" && rc=0 || rc=$?
        [ "$rc" -eq 0 ] || { [ -z "$prefix" ] || printf '%s\n' "$prefix"; exit "$rc"; }
        ;;
esac

static_reads="$(git ls-tree "$tree" tests/py)"
if [ -z "$static_reads" ]; then
    echo "merge-result: ok - ${prefix}merge tree carries no tests/py - nothing for the static step to check"
    exit 0
fi
answer="$(remember static_step "$static_reads ${RUFF:-uvx ruff} $(cat "$here/check-python-static.sh")")" && rc=0 || rc=$?
case "$rc" in
    0) echo "merge-result: ok - ${prefix}${answer}" ;;
    *) [ -z "$answer" ] || printf '%s\n' "$answer"; exit "$rc" ;;
esac
