#!/usr/bin/env bash
# git() - git under the settings of crates/fno-proto/src/git.rs, for the scripts
# that work on a whole tree. Source it, and every plain `git` below uses it.
#
# The settings travel in the environment, after any that the caller holds, so an
# argument list stays as written. As in git.rs, a bare repository is read by its
# name, and a nested repository gets the shared value by its name.
#
# `status` and `diff` do not report uncommitted work in a nested repository. A
# script that is about to delete a tree asks fno_nested_repos too.
git() {
    local dir=. sub="" i=1 n="${GIT_CONFIG_COUNT:-0}" name root settings=()
    while ((i <= $#)); do
        case "${!i}" in
            -C) ((i += 1)); dir="${!i:-.}" ;;
            -c) ((i += 1)) ;;
            -*) ;;
            *) sub="${!i}"; break ;;
        esac
        ((i += 1))
    done
    _own_git_set core.fsmonitor false
    _own_git_set safe.bareRepository explicit
    _own_git_set diff.ignoreSubmodules dirty
    _own_git_set fetch.recurseSubmodules false
    # Only these read a nested repository.
    case "$sub" in
        status | diff | stash | describe | checkout | switch | merge | pull)
            while IFS= read -r -d '' name; do
                name="${name#submodule.}"
                _own_git_set "submodule.${name%.*}.ignore" dirty
            done < <(_own_git_names "$dir")
            ;;
    esac
    if [[ -z "${GIT_DIR:-}" ]] && root="$(_own_git_bare_root "$dir")"; then
        settings+=("GIT_DIR=$root")
    fi
    env "${settings[@]}" "GIT_CONFIG_COUNT=$n" git "$@"
}

# One more setting for the git() that calls this.
_own_git_set() {
    settings+=("GIT_CONFIG_KEY_$n=$1" "GIT_CONFIG_VALUE_$n=$2")
    ((n += 1))
}

# The keys under which the tree around $1 describes nested repositories.
_own_git_names() {
    local top source
    # awk reads to the end: a reader that stops early fails the pipe.
    command git -C "$1" ls-files --stage :/ 2>/dev/null \
        | awk '/^160000 / { found = 1 } END { exit !found }' || return 0
    top="$(command git -C "$1" rev-parse --show-toplevel 2>/dev/null)" || return 0
    for source in "--file=$top/.gitmodules" --blob=:.gitmodules --blob=HEAD:.gitmodules; do
        command git -C "$top" config "$source" -z --name-only --get-regexp '^submodule\.' 2>/dev/null \
            || true  # A source that is not there ends no loop under `set -e`.
    done
    return 0
}

# The bare repository that $1 is in. Exits non-zero when there is none, or when
# it lies in the tree of another repository.
_own_git_bare_root() {
    local folder home root="" to
    folder="$(cd "$1" 2>/dev/null && pwd -P)" || return 1
    home="$(cd "${HOME:-/}" 2>/dev/null && pwd -P)"
    while [[ -n "$folder" && "$folder" != "$home" ]]; do
        if [[ -e "$folder/.git" ]]; then
            [[ -n "$root" && -f "$folder/.git" ]] || return 1
            to="$(sed -n 's/^gitdir: *//p' "$folder/.git")"
            [[ "$to" == /* ]] || to="$folder/$to"
            [[ "$(cd "$to" 2>/dev/null && pwd -P)" == "$root" ]] || return 1
        fi
        if [[ -z "$root" && -f "$folder/HEAD" && -d "$folder/objects" && -d "$folder/refs" ]]; then
            root="$folder"
        fi
        folder="${folder%/*}"
    done
    [[ -n "$root" ]] && printf '%s\n' "$root"
}

# fno_nested_repos <tree> - the checked-out nested repositories that the index of
# <tree> names, one path a line. Exits non-zero when git gives no answer.
fno_nested_repos() {
    git -C "$1" ls-files --stage -z | while IFS= read -r -d '' entry; do
        [[ "$entry" == "160000 "* ]] || continue
        entry="${entry#*$'\t'}"
        if [[ -e "$1/$entry/.git" ]]; then printf '%s\n' "$entry"; fi
    done
    return "${PIPESTATUS[0]}"
}
