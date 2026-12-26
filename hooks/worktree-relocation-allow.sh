#!/usr/bin/env bash
# fno hook: PermissionRequest - answer a worker's EnterWorktree ask
# Claude Code asks before EnterWorktree relocates a session outside its own
# managed worktree dir in the repo, and auto mode cannot approve that ask
# (policy: crates/fno-agent/src/runtime/hook/worktree_relocation_allow.rs). Never exec a
# candidate: an old build answers "unknown entry". Run each, deployed binary
# first; relay only exit 0. With no answer, print {} and the prompt stays.
stdin=$(cat)
errfile=$(mktemp -t wra-stderr.XXXXXX) || errfile=/dev/null
trap 'rm -f "$errfile"' EXIT
for bin in "$(command -v fno-agent 2>/dev/null)" "${FNO_AGENT_BIN:-}" \
    "$PWD"/crates/fno-agent/target/{release,debug}/fno-agent; do
    [[ -n "$bin" && -x "$bin" ]] || continue
    if out="$(printf '%s' "$stdin" 2>/dev/null | "$bin" hook worktree-relocation-allow 2>"$errfile")"; then
        cat "$errfile" >&2
        printf '%s\n' "$out"
        exit 0
    fi
done
printf '%s\n' '{}'
