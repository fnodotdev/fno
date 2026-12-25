#!/usr/bin/env bash
# git() - git under the settings of crates/fno-proto/src/git.rs, for the scripts
# that work on a whole tree. Source it, and every plain `git` below uses it.
#
# The settings travel in the environment, after any that the caller holds, so an
# argument list stays as written. As in git.rs, a bare repository is read by its
# name, and a nested repository gets the shared value by its name. As in
# git/inner.rs, git starts in a repository in the tree of another one only when
# each setting that this repository makes itself is known.
#
# `status` and `diff` do not report uncommitted work in a nested repository. A
# script that is about to delete a tree asks fno_nested_repos too.

# The checkouts that the person's config names, one a line: know_projects in
# git.rs. Asked one time here, and never taken from the environment. With no
# answer the files alone say which repository a folder is in.
_own_git_projects="$(fno-agent canonical-check --projects 2>/dev/null </dev/null)" || _own_git_projects=""

git() {
    local dir=. sub="" i=1 n="${GIT_CONFIG_COUNT:-0}" name root settings=() inner=""
    while ((i <= $#)); do
        case "${!i}" in
            -C)
                ((i += 1))
                if [[ "${!i:-}" == /* ]]; then dir="${!i}"; else dir="$dir/${!i:-}"; fi
                ;;
            -c) ((i += 1)) ;;
            -*) ;;
            *) sub="${!i}"; break ;;
        esac
        ((i += 1))
    done
    if [[ -z "${GIT_DIR:-}" ]] && _own_git_is_inner "$dir"; then
        inner=1
        _own_git_inner_settings "$dir" || return 128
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
    # This runs in a subshell of its own.
    [[ -z "${inner:-}" ]] || export GIT_NO_LAZY_FETCH=1
    unset GIT_CONFIG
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
    local folder home root="" to REPLY
    folder="$(cd "$1" 2>/dev/null && pwd -P)" || return 1
    home="$(cd "${HOME:-/}" 2>/dev/null && pwd -P)"
    while [[ -n "$folder" && "$folder" != "$home" ]]; do
        if [[ -e "$folder/.git" ]]; then
            [[ -n "$root" && -f "$folder/.git" ]] || return 1
            _own_git_path_in "$folder/.git"
            to="${REPLY#gitdir: }"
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

# The path that one of git's own files holds, in REPLY, as path_in in git.rs:
# without the line ends after it, and only up to a zero byte.
_own_git_path_in() {
    REPLY=""
    if IFS= read -r -d '' REPLY < "$1"; then return 0; fi
    while [[ "$REPLY" == *$'\n' || "$REPLY" == *$'\r' ]]; do REPLY="${REPLY%?}"; done
}

# The full path of the folder $1, in REPLY. A name can end in a line end.
_own_git_real() {
    REPLY="$(CDPATH='' cd -- "$1" 2>/dev/null && pwd -P && echo .)" || return 1
    REPLY="${REPLY%??}"
}

# The git directory of the folder $1 and the one that it shares with its
# worktrees, in dirs. Exits non-zero when $1 is not the top of a repository and
# not a git directory itself. As GitDirs in git/inner.rs, one that does not read
# right counts too.
_own_git_dirs() {
    local dir="$1/.git"
    if [[ -f "$dir" ]]; then
        if [[ -r "$dir" ]]; then _own_git_path_in "$dir"; else REPLY=""; fi
        if [[ "$REPLY" == "gitdir: "* ]]; then
            dir="${REPLY#gitdir: }"
            [[ "$dir" == /* ]] || dir="$1/$dir"
        fi
        _own_git_dirs_from "$dir" || _own_git_dirs_set "$dir" "$dir"
        return 0
    fi
    _own_git_dirs_from "$dir" || _own_git_dirs_from "$1"
}

# The same for the project that the config names at $1, or for the linked
# worktree of a project that git's own list has there, as known in git/inner.rs.
_own_git_known_dirs() {
    local project listed tree
    while IFS= read -r project; do
        [[ "$project" == /* && -d "$project/.git" && ! -L "$project/.git" ]] || continue
        if [[ "$project" -ef "$1" ]]; then
            _own_git_dirs_set "$project/.git" "$project/.git"
            return 0
        fi
        listed="$project/.git/worktrees/${1##*/}"
        [[ -f "$listed/gitdir" ]] || continue
        _own_git_path_in "$listed/gitdir"
        tree="$REPLY"
        [[ "$tree" == /* ]] || tree="$listed/$tree"
        [[ "${tree%/*}" -ef "$1" ]] || continue
        _own_git_dirs_set "$listed" "$project/.git"
        return 0
    done <<< "$_own_git_projects"
    return 1
}

_own_git_dirs_from() {
    local dir="$1" shared="$1" unread=""
    [[ -d "$dir" ]] || return 1
    if [[ ! -x "$dir" ]]; then
        unread=1
    elif [[ -f "$dir/commondir" && ! -r "$dir/commondir" ]]; then
        unread=1
    elif [[ -f "$dir/commondir" ]]; then
        _own_git_path_in "$dir/commondir"
        shared="$REPLY"
        [[ "$shared" == /* ]] || shared="$dir/$shared"
    fi
    if [[ -z "$unread" ]]; then
        if [[ ! -e "$dir/HEAD" && ! -L "$dir/HEAD" ]]; then
            # A project can have a folder with one of these two names.
            [[ -e "$dir/config" && ! -d "$dir/config" ]] \
                || [[ -L "$dir/config" && ! -d "$dir/config" ]] \
                || [[ -e "$dir/commondir" && ! -d "$dir/commondir" ]] || return 1
        fi
        [[ -e "$shared/refs" || -L "$shared/refs" || (-d "$shared" && ! -x "$shared") ]] || return 1
    fi
    _own_git_dirs_set "$dir" "$shared"
}

_own_git_dirs_set() {
    local dir
    dirs=()
    for dir in "$1" "$2"; do
        if _own_git_real "$dir"; then dir="$REPLY"; fi
        dirs+=("$dir")
    done
}

# Whether the repository in own is the one in dirs, a linked worktree of it or a
# submodule, as is_part_of in git/inner.rs.
_own_git_is_part() {
    local place="${own[1]}" below
    # A folder has more than one spelling where git ignores case.
    until [[ "$place" == "${dirs[1]}" || "$place" -ef "${dirs[1]}" ]]; do
        [[ -n "$place" ]] || return 1
        place="${place%/*}"
    done
    below="${own[1]#"$place"}"
    if [[ "$below" == /worktrees/*/* ]]; then
        below="${below#/worktrees/}"
        below="/${below#*/}"
    fi
    [[ -z "$below" || "$below" == /modules || "$below" == /modules/* ]] || return 1
    [[ "${own[0]}" == "${own[1]}" || "${own[0]%/*}" -ef "${own[1]}/worktrees" ]]
}

# Whether the repository that $1 is in lies in the tree of another one and is
# not part of it, as is_inner in git/inner.rs.
_own_git_is_inner() {
    local REPLY home="" named="$1" real place
    if _own_git_real "${HOME:-/}"; then home="$REPLY"; fi
    _own_git_real "$1" || return 1
    real="$REPLY"
    if [[ "$named" != /* ]]; then
        _own_git_real . || return 1
        named="$REPLY/$named"
    fi
    # A folder before a `..` is not around the place that it leads to.
    if [[ "$named/" == *"/../"* ]]; then
        place="${named%/}/"
        _own_git_real "${place%/../*}/.." || return 1
        named="$REPLY/${place##*/../}"
        named="${named%/}"
    fi
    if ! _own_git_is_ordinary "$real"; then return 0; fi
    [[ "$named" != "$real" ]] || return 1
    ! _own_git_is_ordinary "$named"
}

# Whether each repository on the way up from $1 is part of the ones around it.
_own_git_is_ordinary() {
    local start="$1" place from by dirs=() own=()
    while _own_git_is_below_home "$start"; do
        for from in _own_git_dirs _own_git_known_dirs; do
            "$from" "$start" || continue
            own=("${dirs[@]}")
            for place in "$start" "${own[@]}"; do
                while _own_git_is_below_home "$place"; do
                    for by in _own_git_dirs _own_git_known_dirs; do
                        if "$by" "$place" && ! _own_git_is_part; then return 1; fi
                    done
                    place="${place%/*}"
                done
            done
        done
        start="${start%/*}"
    done
}

_own_git_is_below_home() {
    [[ -n "$1" && "$1" != "$home" && ! "$1" -ef "$home" ]]
}

# For the git() that calls this: what git gets in the repository at $1 beside
# the shared settings, as in git/inner.rs. Exits non-zero, with one line of
# text, when git gave no answer or when a setting is not known.
_own_git_inner_settings() {
    local REPLY scope entry key value theirs same ended="" helpers="" hooks=/dev/null kinds="" i j
    local allow=() kind
    local own=() keys=() values=() own_values=()
    while IFS= read -r -d '' scope; do
        if [[ "$scope" == end ]]; then ended=1; break; fi
        IFS= read -r -d '' entry || break
        key="${entry%%$'\n'*}"
        value=true
        [[ "$entry" == *$'\n'* ]] && value="${entry#*$'\n'}"
        case "$scope" in
            local | worktree) own+=("$key"); own_values+=("$value") ;;
            *) keys+=("$key"); values+=("$value") ;;
        esac
    done < <(unset GIT_CONFIG; command git -C "$1" config --list --show-scope -z 2>/dev/null && printf 'end\0')
    if [[ -z "$ended" ]]; then
        _own_git_real "$1" || REPLY="$1"
        printf 'own-git: git does not start in %q. It did not read its settings there.\n' "$REPLY" >&2
        return 1
    fi
    for ((i = 0; i < ${#own[@]}; i++)); do
        key="${own[i]}"
        value="${own_values[i]}"
        theirs=ssh
        same=""
        for ((j = 0; j < ${#keys[@]}; j++)); do
            [[ "${keys[j]}" == "$key" ]] || continue
            theirs="${values[j]}"
            if [[ "$theirs" == "$value" ]]; then same=1; fi
        done
        # The value alone says nothing about a setting that adds others.
        case "$key" in extensions.* | include.* | includeif.*) same="" ;; esac
        case "$key" in
            core.hookspath) ;;
            core.sshcommand) _own_git_set "$key" "$theirs" ;;
            # An empty helper clears the list, and the person's follow below.
            credential.helper | credential.*.helper) helpers=1; _own_git_set "$key" "" ;;
            *)
                if [[ -z "$same" ]] && ! _own_git_is_known "$key" "$value"; then
                    _own_git_real "$1" || REPLY="$1"
                    printf 'own-git: git does not start in %q. It is a repository inside another one, and fno does not know the setting %q that is made there. This command shows it: git config --list --show-origin\n' "$REPLY" "$key" >&2
                    return 1
                fi
                ;;
        esac
    done
    for ((j = 0; j < ${#keys[@]}; j++)); do
        case "${keys[j]}" in
            core.hookspath)
                case "${values[j]}" in
                    /* | "~"*) hooks="${values[j]}" ;;
                    *) hooks=/dev/null ;;
                esac
                ;;
            protocol.allow) kinds="${values[j]}" ;;
            protocol.*.allow) allow+=("${keys[j]}" "${values[j]}") ;;
            credential.helper | credential.*.helper)
                [[ -z "$helpers" ]] || _own_git_set "${keys[j]}" "${values[j]}"
                ;;
        esac
    done
    _own_git_set core.hookspath "$hooks"
    _own_git_set diff.submodule short
    _own_git_set push.recurseSubmodules no
    _own_git_set status.submoduleSummary false
    _own_git_set submodule.recurse false
    # The kinds of remote, as PROTOCOLS in git/inner.rs.
    _own_git_set protocol.allow never
    _own_git_set protocol.ext.allow never
    for kind in file ftp ftps git http https ssh; do
        value="$kinds"
        [[ -n "$value" || "$kind" == file ]] || value=always
        for ((j = 0; j < ${#allow[@]}; j += 2)); do
            if [[ "${allow[j]}" == "protocol.$kind.allow" ]]; then value="${allow[j + 1]}"; fi
        done
        _own_git_set "protocol.$kind.allow" "${value:-never}"
    done
}

# Whether the setting $1 with the value $2 is known, as is_known in git/inner.rs.
_own_git_is_known() {
    local kind
    # One editor's notes on a branch, under more names than one.
    if [[ "$1" == branch.*.* && "${1##*.}" == gk-* ]]; then return 0; fi
    case "$1" in
        branch.*.merge | branch.*.rebase | branch.*.vscode-merge-base) ;;
        commit.gpgsign | fetch.prune | pull.rebase | push.autosetupremote | push.default) ;;
        core.autocrlf | core.bare | core.eol | core.filemode | core.ignorecase) ;;
        core.logallrefupdates | core.precomposeunicode | core.repositoryformatversion | core.symlinks) ;;
        extensions.objectformat | extensions.refstorage | lfs.repositoryformatversion) ;;
        remote.*.fetch | remote.*.gh-resolved | remote.*.tagopt) ;;
        submodule.active | submodule.*.active | user.email | user.name | user.signingkey) ;;
        branch.*.pushremote | branch.*.remote | remote.*.pushurl | remote.*.url | submodule.*.url)
            # An address of a known kind.
            kind="${2%%::*}"
            [[ "$kind" == "$2" || "$kind" == *[!a-zA-Z0-9+.-]* ]] || return 1
            kind="${2%%://*}"
            [[ "$kind" != "$2" && "$kind" != *[!a-zA-Z0-9+.-]* ]] || return 0
            case "$kind" in
                file | ftp | ftps | git | git+ssh | http | https | ssh | ssh+git) ;;
                *) return 1 ;;
            esac
            ;;
        *) return 1 ;;
    esac
}
