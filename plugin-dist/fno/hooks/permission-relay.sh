#!/usr/bin/env bash
# fno hook: PermissionRequest - hand a claude prompt the holder's own answer
# Waits up to 540 s for `fno mail ask --answer allow_once|deny` from the
# person who holds the session (policy:
# crates/fno-agent/src/runtime/hook/permission_relay.rs). Never exec a
# candidate: an old build answers "unknown entry". Run each, deployed binary
# first; relay only exit 0. With no answer, print {} and the prompt stays.
stdin=$(cat)
errfile=$(mktemp -t prl-stderr.XXXXXX) || errfile=/dev/null
trap 'rm -f "$errfile"' EXIT
for bin in "$(command -v fno-agent 2>/dev/null)" "${FNO_AGENT_BIN:-}" \
    "$PWD"/crates/fno-agent/target/{release,debug}/fno-agent; do
    [[ -n "$bin" && -x "$bin" ]] || continue
    if out="$(printf '%s' "$stdin" 2>/dev/null | "$bin" hook permission-relay 2>"$errfile")"; then
        cat "$errfile" >&2
        printf '%s\n' "$out"
        exit 0
    fi
done
printf '%s\n' '{}'
