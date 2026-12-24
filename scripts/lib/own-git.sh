#!/usr/bin/env bash
# git() - git under the settings of crates/fno-proto/src/git.rs, for the scripts
# that work on a whole tree. Source it, and every plain `git` below uses it.
#
# The settings travel in the environment, after any that the caller holds, so an
# argument list stays as written. safe.bareRepository is left out: these scripts
# also name the main checkout, and that can be a bare repository.
#
# `status` and `diff` do not report uncommitted work in a nested repository. A
# script that is about to delete a tree asks fno_nested_repos too.
git() {
    local n="${GIT_CONFIG_COUNT:-0}"
    env "GIT_CONFIG_KEY_$n=core.fsmonitor" "GIT_CONFIG_VALUE_$n=false" \
        "GIT_CONFIG_KEY_$((n + 1))=diff.ignoreSubmodules" "GIT_CONFIG_VALUE_$((n + 1))=dirty" \
        "GIT_CONFIG_COUNT=$((n + 2))" git "$@"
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
