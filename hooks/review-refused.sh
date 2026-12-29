#!/usr/bin/env bash
# fno hook: PermissionDenied - record a review step that the harness refused
# The refused call never starts, so its own script cannot report it. Policy:
# crates/fno-agent/src/runtime/hook/permission_denied.rs. Never exec a
# candidate: an old build answers "unknown entry". Always exits 0.
stdin=$(cat)
# Over-match is safe here: the binary parses the payload precisely. A
# pattern left out is a refused merge nobody records.
case "$stdin" in *review_attestation* | *emit-attestation* | *"review read"* | *Skill*review* | *"pr merge"* | */merge*) ;; *) exit 0 ;; esac
for bin in "$(command -v fno-agent 2>/dev/null)" "${FNO_AGENT_BIN:-}" \
    "$PWD"/crates/fno-agent/target/{release,debug}/fno-agent; do
    [[ -n "$bin" && -x "$bin" ]] || continue
    printf '%s' "$stdin" 2>/dev/null | "$bin" hook permission-denied >/dev/null 2>&1 && exit 0
done
exit 0
