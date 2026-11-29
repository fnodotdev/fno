#!/usr/bin/env bash
# fno hook: pre-push - pre push
# pre-push gate: protected-branch refusal (destination-only) and the
# generated-copy drift check (see the drift gate below).
#
# Git feeds this hook one stdin line per ref being written:
#   <local_ref> <local_sha> <remote_ref> <remote_sha>
# The gate reads the DESTINATION (remote_ref) and nothing else. It never
# consults the pushing checkout's current branch: a checkout on main pushing
# a backup or feature ref is not the protected-branch case this hook exists
# to stop, and refusing it trains the operator on the hook-skipping flag,
# which disarms this gate on every future push.
# fno-pre-push-destination-gate (marker used by the installer's --check)

set -u

PROTECTED=("main" "master" "develop" "dev")

refuse() {
    # $1 = destination ref as git named it, $2 = protected branch it writes
    echo "PUSH BLOCKED: '$1' writes protected branch '$2'." >&2
    echo "Protected branches: ${PROTECTED[*]}" >&2
    echo "This gate reads the DESTINATION, not your current branch. Pushing a" >&2
    echo "non-protected ref from a checkout on main is allowed." >&2
    echo "A feature-branch force-push needs no approval, from an operator or a" >&2
    echo "lead: this gate has never blocked one. Prefer --force-with-lease." >&2
    echo "Open a PR instead:" >&2
    echo "  git push origin HEAD:refs/heads/feature/<name>" >&2
}

while read -r local_ref local_sha remote_ref remote_sha; do
    [ -n "$remote_ref" ] || continue
    case "$remote_ref" in
        refs/heads/*) dest="${remote_ref#refs/heads/}" ;;
        *) continue ;;   # tags, notes, refs/for/*: not a branch write
    esac
    for b in "${PROTECTED[@]}"; do
        [ "$dest" = "$b" ] && { refuse "$remote_ref" "$dest"; exit 1; }
    done
done

# Generated-copy drift gate: a generated copy that lags its source panics
# build.rs in CI, one full red run per miss, and a script's own file writes
# are invisible to the PreToolUse gate that guards edits. This check rebuilds
# every tractable copy in memory: it never compiles, so it stays inside the
# no-compile pre-push rule beside cargo fmt --check and
# scripts/ci/check-file-budget.sh. Skipped loudly, never failed, when the
# manifest, the script or a YAML-capable interpreter is missing; CI's
# build.rs panic remains the backstop.
if [ -f generated-artifacts.tsv ] && [ -f scripts/regen-generated-copies.py ]; then
    pyrun=""
    if python3 -c 'import yaml' >/dev/null 2>&1; then
        pyrun="python3"
    elif command -v uv >/dev/null 2>&1; then
        pyrun="uv run --no-project --with pyyaml python3"
    fi
    if [ -z "$pyrun" ]; then
        echo "pre-push: regen drift check skipped (no PyYAML and no uv)" >&2
    elif ! $pyrun scripts/regen-generated-copies.py --check; then
        echo "PUSH BLOCKED: a generated copy is out of step with its source." >&2
        echo "Regenerate with the printed command, commit, and push again." >&2
        exit 1
    fi
else
    echo "pre-push: regen drift check skipped (generated-artifacts.tsv or the regen script is absent)" >&2
fi

exit 0
