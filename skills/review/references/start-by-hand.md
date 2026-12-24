<!-- style-exception: this text moved here unchanged from the Review entry file. A rewrite in the same change would hide whether a loss came from the move or from new words. -->

# Start a review by hand

This file stands in for `fno do review read --resolve` on an fno that lacks the flag. That command answers the same questions in steps: the mode, the level, the target and whether the diff is empty. The rounds left come from the Review-cap gate in the [entry file](../SKILL.md#review-cap-gate).

The steps after this file are in the entry file. "Step 2" and "Step 2f" are its default lane, and "Step 2p", "Step 2c", "Step 3", "Step 4" and "Step 5" are the modes of its table.

## Active skill freshness preflight

Before resolving any argument, run the diagnostic against the active review instructions:

```bash
if FRESHNESS_OUTPUT=$(fno doctor plugin-file "$SKILL_DIR/SKILL.md"); then
  FRESHNESS_EXIT=0
else
  FRESHNESS_EXIT=$?
fi
case "$FRESHNESS_OUTPUT" in
  *PLUGIN_FILE_STALE*)
    printf 'review warning: %s; continuing\n' "$FRESHNESS_OUTPUT"
    ;;
  *PLUGIN_FILE_UNKNOWN*)
    printf 'review warning: %s; continuing\n' "$FRESHNESS_OUTPUT"
    ;;
  *PLUGIN_FILE_FRESH*)
    printf '%s\n' "$FRESHNESS_OUTPUT"
    ;;
  *)
    if [ "$FRESHNESS_EXIT" -ne 0 ]; then
      echo "review warning: freshness diagnostic unavailable (exit $FRESHNESS_EXIT); continuing"
    else
      echo "review refused: active skill freshness diagnostic returned no recognized marker"
      exit 4
    fi
    ;;
esac
```

## Step 1: Resolve the mode (ALWAYS announce it)

The grammar is `[level] [--comment] [--fix] [--fresh] [<pr#>|<branch>|<path>]`, with `prove-it`, `cleanup`, `peer`, `research`, and `declare` as leading mode tokens. A flag is a token in any accepted spelling of a known flag name. Accept `--comment`, bare `comment`, or the em-dash `—comment` (what a phone autocorrects the double hyphen into). The same three spellings hold for `fix` and for `fresh`. The accepted set is the `KNOWN_REVIEW_FLAGS` table in `crates/fno/src/review_invocation_core.rs`, the one owner of the review-invocation vocabulary (the vendored twin `crates/fno-agent/src/gate/review_invocation_owner.rs` pins byte equality). That one table feeds both this router and the invocation telemetry. A spelling accepted here is also recorded there, and no fourth spelling is invented. Strip the flags BEFORE reading the first remaining token. The order is load-bearing. Stripping after the target test hands the flag tokens to the target slot. There they resolve to nothing, and the run dies having posted nothing. `--comment` never drops findings without a PR. They hold on the branch and HEAD (the `review_attestation` row), and the create flow checks permission before posting them once the PR opens. `--fresh` is a default-lane modifier only. A `--fresh` token that survives the strip while the resolved mode is `prove-it`, `cleanup`, `peer`, `research`, or `declare` refuses loudly. Print `refused: --fresh modifies only the default review lane` and stop with a non-zero result. Then read the first remaining token:

- **no argument** -> mode is the default lane at a level sized from the diff. Print exactly: `running fno review lane (default, level from diff)` and continue to Step 2. With `--fresh`, print `running fno review lane (default, level from diff, fresh)` instead and continue to Step 2f.
- **a level token** (`low` `medium` `high` `xhigh` `max`) -> mode is the default lane at that explicit level. Print `running fno review lane (level <token>)` (`running fno review lane (level <token>, fresh)` with `--fresh`). Any remaining tokens are the target. Continue to Step 2, or Step 2f with `--fresh`.
- **`ultra`** -> REFUSE. Print exactly `refused: ultra is billed separately and no fno surface issues it; use max` and stop with a non-zero result. Run nothing, emit nothing.
- **`sigma`** -> REFUSE, naming the replacement. Print exactly `refused: sigma is retired; the default review lane replaced it - run /fno:review [level] [<target>] (or /fno:review peer for a cross-model read)` and stop with a non-zero result. Run nothing, dispatch nothing.
- **`prove-it`** -> mode is `prove-it`, runtime evidence. Print `running prove-it (runtime evidence)`. The remaining tokens, if any, are the target. Continue to Step 2p.
- **`cleanup`** -> mode is `cleanup`, the apply-or-skip pass. Print `running cleanup (apply-or-skip)`. The remaining tokens, if any, are the target. Continue to Step 2c.
- **`peer`** -> mode is `peer`. Print `running peer review (cross-model)`. The remaining tokens are peer's own arguments (`[PR#|branch] [codex|gemini]`). Continue to Step 3.
- **`research`** -> mode is `research`. Print `running research-verify (advisory)`. The remaining tokens, if any, are the brief path. Continue to Step 4.
- **`declare`** -> mode is `declare`. Print `emitting self-cert attestation (declare)`. Continue to Step 5.
- **any other non-empty token** -> one test decides between target and mode. If the token is all digits, it is a PR number - a target, not a mode. Else if `git rev-parse --verify --quiet <token>` succeeds, it is a branch target. Else if it contains a `/`, `.`, or ends in a recognized file suffix, treat it as a path target. Anything else is an unknown mode. Do NOT default, do NOT guess. Print:

  ```
  unknown review mode: '<token>'
  valid modes: prove-it, cleanup, peer, research, declare (bare = the fno review lane; or lead with a level: low medium high xhigh max)
  ```

  and stop with a non-zero result (emit no review, dispatch no agents). This is the locked router contract: an unknown non-empty mode never silently falls through to a default. A number, a resolvable ref, or a path-like token is a TARGET, never a mode.

- **a target-slot token that resolves to nothing but matches a known flag name** -> REFUSE loudly. If the token survives the flag strip and then resolves to no PR, no branch, and no path, print exactly `refused: '<token>' looks like a misspelled flag; accepted spellings are --comment, bare comment, or em-dash —comment (same three for fix)` and stop with a non-zero result. A flag that reached the target slot unstripped must never be silently absorbed as a target; the silent absorption is what made the misspelling invisible.

> A level is never inherited from a previous invocation: an explicit token records `explicit`, a bare invocation sizes from the diff, and no run reuses a typed level (that upstream behavior is a hazard, not a feature).

> When any target token survives this step, export it as `REVIEW_TARGET` for the empty-diff guard below. A PR number resolves to its head ref here (`gh pr view <n> --json headRefName -q .headRefName`), so a PR named from a worktree that is not the PR's checkout is still inspected at its own head. A bare invocation leaves `REVIEW_TARGET` empty.

> A numeric PR target resolves in the repo the session node pins for that number, not the ambient origin. The session's manifest rows carry cross-repo PRs, a docs pair under a `Docs:` line. A number that exists in both repos reads the wrong PR unpinned. When the pinned row names a foreign repo, run the same read as `gh pr view <n> -R <slug>`. The worktree resolver pins the same way. When no local worktree of this repo carries the branch, the resolver refuses. For a foreign pair that refusal is the cue to enter the paired docs worktree and rerun the lane from inside it. The emit needs no dispatch hold from there.

> For a numeric PR target, resolve the local checkout with `bash "${SKILL_DIR}/scripts/resolve-pr-worktree.sh" "$REVIEW_TARGET"` and enter the returned path before Phase 0. If the PR branch has no listed worktree, stop with that refusal; reading source files from the caller's checkout would review a different tree. This also makes the later attestation measure the same branch and HEAD.

## Empty-diff guard (before anything runs)

If there is nothing to review, report it and exit cleanly - never review an empty diff. The guard tests the TARGET Step 1 resolved, never the caller's tree by default: a named PR's diff is `$BASE..<pr head>`, a named branch's diff is `$BASE..<branch>`, a named path's diff is that path, and only a bare invocation (no target token) reads the caller's HEAD. The guard can never certify the caller's diff as a substitute for a target that resolved to something else:

```bash
BASE="${BASE:-origin/main}"
git fetch -q origin 2>/dev/null || true
# Only fire the guard when we are CONFIDENT the diff is empty. For a bare
# invocation: no staged or unstaged changes AND a resolvable base shows zero
# commits ahead of HEAD. If BASE does not resolve (no origin remote, non-main
# default branch), do NOT short-circuit to "empty" - fall through to the
# lane's Phase 0, which resolves the diff itself and reports emptiness from
# there. This avoids silently skipping a review of committed work when the
# base ref is just unknown here.
if [ -z "$REVIEW_TARGET" ]; then
  if git diff --quiet 2>/dev/null && git diff --cached --quiet 2>/dev/null \
     && git rev-parse --verify --quiet "$BASE" >/dev/null 2>&1 \
     && [ -z "$(git log "$BASE"..HEAD --oneline 2>/dev/null)" ]; then
    echo "no changes to review"
    exit 0
  fi
else
  # A target was named (Step 1 exported it as REVIEW_TARGET: a PR number,
  # a branch, or a path). Empty means THAT target's diff is empty - e.g. a
  # PR whose branch carries no commits ahead of its base - never the
  # caller's tree. An UNRESOLVABLE base or target never reads as empty:
  # the rev-parse conjunct fails, the guard stays silent, and the lane's
  # Phase 0 resolves the diff and reports the real failure there.
  if git rev-parse --verify --quiet "$BASE" >/dev/null 2>&1 \
     && git rev-parse --verify --quiet "$REVIEW_TARGET" >/dev/null 2>&1 \
     && [ -z "$(git log "$BASE".."$REVIEW_TARGET" --oneline 2>/dev/null)" ]; then
    echo "no changes to review on target $REVIEW_TARGET"
    exit 0
  fi
fi
```

(If `origin/main` is not the right base for this repo, set `BASE` accordingly. A PR target resolves to its head ref before this guard runs - `gh pr view <n> --json headRefName` - so the named PR's head is what is inspected.)
