#!/usr/bin/env bash
# fno hook: post-commit - preserve worktree commit refs
# worktree-salvage-ref.sh - post-commit hook: make a commit gc-proof and
# enumerable before anything can kill the worker that made it.
#
# The founding case: a worker killed mid-run never reaches a stop gate, so
# commit time is the only moment guaranteed to occur before a kill. The
# local `update-ref` is offline, atomic, and about a millisecond - it always
# succeeds, so durability never depends on the network that may be exactly
# what just killed the worker.
#
# Remote mirroring was removed: the old `fno.salvageRemoteMirror` key was
# documented as a per-worktree opt-in, but `git config --local` in a
# worktree writes the clone-common .git/config, so one hand-set key armed
# every worktree in the clone, and its only push target was origin - the
# public remote. A commit reaches a remote only through an explicit push;
# `worktree ensure` still reads salvage refs already on a remote.
#
# Deliberately outside refs/heads/: a commit-time hook must create no branch
# and no PR. The stranded sweep writes the same ref for a head that has none,
# and pushes nothing.
#
# ponytail: no pruning. A ref is ~40 bytes and 64 worktrees cost under 3 KB.
# When object retention is measured as a real cost, prune with
# `git for-each-ref refs/fno/salvage` plus `update-ref -d`.

toplevel="$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0
name="$(basename "$toplevel")"
# git refuses some folder names in a ref, such as one that starts with a dot.
# finalize.rs applies the same rule to its rescue commit.
git check-ref-format "refs/fno/salvage/$name" \
  || name="$(printf '%s' "$name" | LC_ALL=C tr -c 'A-Za-z0-9_-' '-')"
ref="refs/fno/salvage/$name"

git update-ref "$ref" HEAD || exit 0

exit 0
