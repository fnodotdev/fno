#!/usr/bin/env bash
# fno_git_common_dir [dir] - the git common dir of dir (default $PWD), absolute.
#
# The one shell implementation of the rule crates/fno-agent/src/git_paths.rs
# pins: trust `rev-parse --path-format=absolute` only when stdout is one
# absolute line. git older than 2.31 does not know the flag; it prints the
# flag back as the first line, then a relative `.git`, and exits 0, so a
# reader taking stdout whole names a repo root `--path-format=absolute`.
# Anything else reads plain `--git-common-dir` (safe since linked-worktree
# support, git 2.5) joined to dir; `.` maps to dir itself. Prints nothing
# outside a repo and always exits 0, so a `set -e` caller's plain assignment
# never aborts: absence is the empty read, the same convention the sed-
# pipeline sites this file replaced already had. Twin: crates/fno/src/
# git_paths.rs; pinned by crates/fno-agent/tests/git_paths_twin.rs.
fno_git_common_dir() {
    local dir="${1:-$PWD}" out
    out="$(git -C "$dir" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || return 0
    if [[ "$out" != *$'\n'* && "$out" == /* ]]; then
        printf '%s\n' "$out"
        return 0
    fi
    out="$(git -C "$dir" rev-parse --git-common-dir 2>/dev/null)" || return 0
    [[ -n "$out" ]] || return 0
    case "$out" in
        /*) printf '%s\n' "$out" ;;
        .) printf '%s\n' "$dir" ;;
        *) printf '%s\n' "$dir/$out" ;;
    esac
    return 0
}
