#!/usr/bin/env bash
# git() - git under the settings of crates/fno-proto/src/git.rs, for the scripts
# that work on a whole tree. Source it, and every plain `git` below uses it.
#
# The settings travel in the environment, after any that the caller holds, so an
# argument list stays as written. As in git.rs, a bare repository is read by its
# name, and a nested repository gets the shared value by its name. As in
# git/inner.rs, a repository in the tree of another one gets the programs of the
# person's own settings, and nothing is staged there without its own filter.
#
# `status` and `diff` do not report uncommitted work in a nested repository. A
# script that is about to delete a tree asks fno_nested_repos too.
git() {
    local dir=. sub="" i=1 n="${GIT_CONFIG_COUNT:-0}" name root settings=() lost=""
    while ((i <= $#)); do
        case "${!i}" in
            -C) ((i += 1)); dir="${!i:-.}" ;;
            -c) ((i += 1)) ;;
            -*) ;;
            *) sub="${!i}"; break ;;
        esac
        ((i += 1))
    done
    if [[ -z "${GIT_DIR:-}" ]] && _own_git_is_inner "$dir"; then
        if ! _own_git_inner_settings "$dir"; then
            echo "own-git: git did not read the settings of $dir" >&2
            return 128
        fi
        ((i += 1))
        case "$sub ${!i:-}" in
            "stash list"* | "stash show"* | "stash drop"* | "stash store"*) ;;
            "add "* | "commit "* | "stash "*)
                if [[ -n "$lost" ]]; then
                    echo "own-git: $dir is a repository inside another one and sets the filter $lost itself; nothing was staged" >&2
                    return 128
                fi
                ;;
        esac
    fi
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

# The git directory of the folder $1 and the one that it shares with its
# worktrees, one a line. Exits non-zero when $1 is not the top of a repository.
_own_git_dirs() {
    local dir="$1/.git" to
    if [[ ! -d "$dir" ]]; then
        [[ -f "$dir" ]] || return 1
        to="$(sed -n 's/^gitdir: *//p' "$dir")"
        [[ "$to" == /* ]] || to="$1/$to"
        dir="$to"
    fi
    [[ -e "$dir/HEAD" || -L "$dir/HEAD" ]] || return 1
    (cd "$dir" 2>/dev/null && pwd -P) || printf '%s\n' "$dir"
    [[ -f "$dir/commondir" ]] || return 0
    to="$(cat "$dir/commondir")"
    [[ "$to" == /* ]] || to="$dir/$to"
    (cd "$to" 2>/dev/null && pwd -P) || printf '%s\n' "$to"
}

# Whether the repository that $1 is in lies in the tree of another one and is
# not part of it, as is_inner in git/inner.rs.
_own_git_is_inner() {
    local folder home own="" place dirs mine outer part
    folder="$(cd "$1" 2>/dev/null && pwd -P)" || return 1
    home="$(cd "${HOME:-/}" 2>/dev/null && pwd -P)"
    place="$folder"
    while [[ -n "$place" && "$place" != "$home" ]]; do
        if [[ -e "$place/.git" ]] && own="$(_own_git_dirs "$place")"; then break; fi
        own=""
        place="${place%/*}"
    done
    [[ -n "$own" ]] || return 1
    while IFS= read -r place; do
        while [[ -n "$place" && "$place" != "$home" ]]; do
            if [[ -e "$place/.git" ]] && dirs="$(_own_git_dirs "$place")"; then
                while IFS= read -r mine; do
                    part=""
                    while IFS= read -r outer; do
                        if [[ "$mine/" == "$outer"/* ]]; then part=1; fi
                    done <<< "$dirs"
                    [[ -n "$part" ]] || return 0
                done <<< "$own"
            fi
            place="${place%/*}"
        done
    done <<< "$folder"$'\n'"$own"
    return 1
}

# For the git() that calls this: what git gets for each program that the
# repository at $1 names itself. It sets `lost` to a filter that git does not
# get. Exits non-zero when git gave no answer or a setting cannot be undone.
_own_git_inner_settings() {
    local scope entry key value neutral theirs ended="" helpers="" ext=never i j
    local own=() keys=() values=() own_values=()
    while IFS= read -r -d '' scope; do
        if [[ "$scope" == end ]]; then ended=1; break; fi
        IFS= read -r -d '' entry || return 1
        key="${entry%%$'\n'*}"
        value=true
        [[ "$entry" == *$'\n'* ]] && value="${entry#*$'\n'}"
        case "$scope" in
            local | worktree) own+=("$key"); own_values+=("$value") ;;
            *) keys+=("$key"); values+=("$value") ;;
        esac
    done < <(command git -C "$1" config --list --show-scope -z 2>/dev/null && printf 'end\0')
    [[ -n "$ended" ]] || return 1
    # The hooks folder needs no setting: git looks into the repository itself.
    own+=(core.hookspath)
    own_values+=("")
    for ((i = 0; i < ${#own[@]}; i++)); do
        key="${own[i]}"
        theirs=""
        value=""
        for ((j = 0; j < ${#keys[@]}; j++)); do
            if [[ "${keys[j]}" == "$key" ]]; then theirs=1; value="${values[j]}"; fi
            if [[ "${keys[j]}" == protocol.ext.allow ]]; then ext="${values[j]}"; fi
        done
        case "$key" in
            core.gitproxy | gc.recentobjectshook) return 1 ;;
            protocol.allow | protocol.*.allow) _own_git_set protocol.ext.allow "$ext"; continue ;;
            credential.helper | credential.*.helper) helpers=1; theirs=""; neutral="" ;;
            core.askpass | diff.external | diff.*.command | filter.*.clean | filter.*.process | filter.*.smudge) neutral="" ;;
            core.hookspath) neutral=/dev/null ;;
            core.editor | sequence.editor) neutral=: ;;
            core.pager | diff.*.textconv | interactive.difffilter) neutral="cat" ;;
            core.sshcommand) neutral=ssh ;;
            core.alternaterefscommand | hook.*.command | trailer.*.cmd | trailer.*.command) neutral=true ;;
            remote.*.receivepack) neutral=git-receive-pack ;;
            remote.*.uploadpack) neutral=git-upload-pack ;;
            submodule.*.update) neutral=none ;;
            filter.*.required | gpg.* | merge.*.driver | pager.* | tar.*.command | browser.*.cmd | difftool.*.cmd | man.*.cmd | mergetool.*.cmd)
                case "$key" in
                    gpg.*) [[ "$key" == *.program || "$key" == *.defaultkeycommand ]] || continue ;;
                esac
                neutral=false
                ;;
            *) continue ;;
        esac
        [[ -n "$theirs" ]] || value="$neutral"
        _own_git_set "$key" "$value"
        case "$key" in
            filter.*.clean | filter.*.process)
                if [[ "$value" != "${own_values[i]}" ]]; then
                    lost="${key#filter.}"
                    lost="${lost%.*}"
                fi
                ;;
        esac
        if [[ "$key" == filter.* && -z "$value" ]]; then
            _own_git_set "${key%.*}.required" false
        fi
    done
    if [[ -n "$helpers" ]]; then
        for ((j = 0; j < ${#keys[@]}; j++)); do
            case "${keys[j]}" in
                credential.helper | credential.*.helper) _own_git_set "${keys[j]}" "${values[j]}" ;;
            esac
        done
    fi
    return 0
}
