#!/usr/bin/env bash
# fno hook: pre-push - pre push
# pre-push gate: protected-branch refusal (destination-only), the
# generated-copy drift check (see the drift gate below), and the rustc read
# of added crate:: paths and bare serde defaults.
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
ZEROS="0000000000000000000000000000000000000000"
drift_base=""
drift_head=""
rs_base=""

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
    # The first branch-write line carries the commit range this push
    # introduces. A deletion (all-zero local sha) introduces nothing; a new
    # branch (all-zero remote sha) introduces what it adds over origin/main,
    # so its base is the merge base. The empty tree stands in only when
    # origin/main is unreadable: it matches every manifest row, so a push
    # that touches no generated copy still paid the full drift check, and
    # that cost outran the push door's bound on a loaded machine. Multi-ref
    # pushes judge the first range only.
    if [ -z "$drift_base" ] && [ "$local_sha" != "$ZEROS" ]; then
        rs_base="$remote_sha"
        if [ "$remote_sha" = "$ZEROS" ]; then
            drift_base="$(git merge-base origin/main "$local_sha" 2>/dev/null)" \
                || drift_base="$(git hash-object -t tree /dev/null)"
            rs_base=""
        elif git cat-file -e "$remote_sha^{commit}" 2>/dev/null \
            && main_base="$(git merge-base origin/main "$local_sha" 2>/dev/null)" \
            && ! git merge-base --is-ancestor "$main_base" "$remote_sha" 2>/dev/null; then
            # A rebase or a fold of origin/main: remote_sha..local_sha spans
            # every main commit since the old base, so judge only what the
            # branch adds over main.
            drift_base="$main_base"
            rs_base="$main_base"
        else
            drift_base="$remote_sha"
        fi
        drift_head="$local_sha"
    fi
done

# Generated-copy drift gate: a generated copy that lags its source panics
# build.rs in CI, one full red run per miss, and a script's own file writes
# are invisible to the PreToolUse gate that guards edits. The check rebuilds
# every tractable copy in memory and runs only when the pushed range touches
# a path the manifest tracks, copy or source side: the commit that edits a
# source is the one that must carry its regenerated twin, and an unrelated
# push stays unblocked even when the tree holds unrelated work-in-progress
# drift. It never compiles, so it stays inside the no-compile pre-push rule
# beside cargo fmt --check and scripts/ci/check-file-budget.sh. A repo
# without the manifest is not this gate's repo and stays silent; the loud
# skips live in the relay, and CI's build.rs panic remains the backstop.
if [ -f generated-artifacts.tsv ] && [ -f scripts/regen-generated-copies.py ]; then
    needs_check=""
    if [ -n "$drift_base" ]; then
        changed="$(git diff --name-only "$drift_base" "$drift_head" 2>/dev/null)" || changed=""
        while IFS= read -r f; do
            [ -n "$f" ] || continue
            while IFS=$'\t' read -r glob source _regen; do
                case "$f" in
                    $glob|$source) needs_check="1"; break ;;
                esac
            done < generated-artifacts.tsv
            if [ -n "$needs_check" ]; then break; fi
        done <<< "$changed"
    fi
    if [ -n "$needs_check" ]; then
        # hooks/ starts no Python (the no-user-python guard): the
        # interpreter probe and the invocation relay to scripts/ci/.
        if ! bash scripts/ci/check-generated-drift.sh; then
            echo "PUSH BLOCKED: a generated copy is out of step with its source." >&2
            echo "Regenerate with the printed command, commit, and push again." >&2
            exit 1
        fi
    fi
fi

# rustc reads a session with no local compile pays for in CI: a crate::<name>
# path the crate root never declares, and a bare #[serde(default)] on a type
# with no Default. The script judges only lines this push adds. Exit 1 is a
# finding; exit 2 (an unreadable base, such as a force-push over a commit this
# clone never fetched) skips, so the gate never blocks on its own blind spot.
if [ -n "$drift_head" ] && [ -f scripts/ci/check-crate-root-and-serde-default.sh ]; then
    bash scripts/ci/check-crate-root-and-serde-default.sh "$rs_base" "$drift_head"
    if [ $? -eq 1 ]; then
        echo "PUSH BLOCKED: rustc would refuse a line this push adds." >&2
        echo "Fix the lines above and push again." >&2
        exit 1
    fi
fi

exit 0
