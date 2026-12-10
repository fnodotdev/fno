<!-- style-exception: mechanical command rename preserves pre-existing prose -->
# Phase Bodies

**Load when:** about to execute the clean, review, or direction-alignment phase. Each phase has a small body of rules around when it runs and what counts as success.

## Clean Phase (3.5) - De-Sloppify

Optional phase that removes common AI code slop. Runs between Execute and Review.

**`no_clean` starts as `true` (clean is opt-in).** Changed only by:
1. CLI: `clean` positional modifier sets `no_clean: false`
2. Config: `no_clean: false` in config.toml

If `no_clean` is `true`: skip to Review phase.

If `no_clean` is `false`:
1. Invoke `/simplify` via the Skill tool
2. `/simplify` reviews all changed files (from git diff) for:
   - Over-defensive error handling (try/catch around infallible code)
   - Tests that test language features instead of business logic
   - Unnecessary type assertions and redundant type guards
   - Premature abstractions (helpers used exactly once)
   - Console.log/debugger statements left in
   - Comments that restate the code
3. `/simplify` makes the fixes directly (Edit tool)
4. Run build/tests to verify cleanup didn't break anything
5. If tests break: revert the cleanup changes, skip this phase, continue to Review

This phase runs as a **separate context** from Execute to avoid negative-instruction interference. The Execute phase says "build this." The Clean phase says "remove the bad parts." Mixing these in the same prompt degrades both.

## Review Phase (4) - Native final-head review

The ship review runs the fno review lane in this session, BEFORE `/fno:ship pr create`, on the final local HEAD. Run `/fno:review <size> --comment` (Codex: `$fno:review <size> --comment`). Size by the diff: `medium` under 300 changed lines, `high` above. Use `xhigh` for a risky surface (merge, claims, graph writes, hooks, auth). No mail, no paste, no turn boundary. The review runs as ordinary tool calls and emits the head-pinned attestation itself. With no PR yet, `--comment` holds the findings on branch and HEAD. Once the PR opens, the create flow's publish-review step posts them as one PR comment. The promise waits for the stop gate to read review coverage covered: a clean round that tiles the head, or the budget spent.

- **default (no named reviewer):** the fno review lane is the reviewer, on every harness. Blocking findings enter the fix, commit, and re-review loop inside the round budget (`review.max_rounds`, default 2). A clean round or a spent budget can precede the push. A rebase with an unchanged code delta carries the attestation. A docs-only payload or explicit `self_review_required = false` opt-out keeps its exemption.
- **named reviewer configured (replaces the default lane):** `config.review.reviewers` names an entry (a `review.reviewer_registry` descriptor, or the built-in `code-review`/`peer`/`declare` names). The phase runs the configured reviewer instead of the inline lane, so a user is never forced onto fno:review. For a registry entry, run the descriptor's `invocation` verbatim. Then run `bash skills/review/scripts/emit-attestation.sh <name> pass <context>` with the descriptor's declared `context` as emit positional 3. The declared `context` (enum `fresh|shared`) comes from `fno config get review.reviewer_registry`. A descriptor without `context` takes the context stamp the dispatch earned: `fresh` with no builder context, `shared` in this session. The typed stamp is a claim, and the review docs say so. The inline lane does not also run. The merge gate reads the attestation either way. Any Reviewed non-declare attestation satisfies the self component. The independent component also reads the fresh-context stamp on the row. Blocking findings from the named reviewer enter the same fix, commit, and re-review loop inside the round budget. Skipping a configured reviewer is the wedge spelled out in [ship-and-promise.md](ship-and-promise.md), not an escape.
- **sigma configured:** impossible as of its retirement - `fno do target init` refuses a config still naming sigma with the default lane named as the replacement, so no run reaches this branch. There is no post-ship panel run to defer to.

If a review you run does spawn agents (a peer review), do NOT emit `<promise>` while they are still running. Wait until all of them have returned. Critical and High findings must be addressed (fixed or verified as false positives), and the report verdict must be ready. Do not assess the code yourself in lieu of waiting - the agents exist precisely to catch what you missed. If both that review and external review (`/fno:ship pr check`) flag the same issue, that is confirmation - fix it once, both gates benefit.

While the PR's CI is still polling, read posted optional bot reviews at first-post rather than deferring every read to green - the first-post review watch and its once-at-green backstop are specified in the "Watch for posted optional reviews" / "Drain a posted optional review" paragraphs of [SKILL.md](../SKILL.md). Same story on both surfaces: a real finding folds into the fix round in flight instead of adding a post-green round.

When a lens row's condition holds for the diff under review, read that lens file and apply its question to the built code. These are the code lenses blueprint retired from drafting under lean dispatch. The review phase carries those checks now. The index: [review-lenses.md](review-lenses.md).

## Intent verification (no promise-time self-grade)

There is no promise-time self-grade phase (control-plane step 6).
Intent is checked through CI, not an agent grading its own homework: the BDD
acceptance criteria that matter become tests during `/execute` (TDD) and run in CI,
which `fno agent loop check`'s CI read already covers. A genuinely missing test
is a `/blueprint`-quality problem, not a completion gate. There is no self-grade
PASS/FAIL line and no phase 4.5.

**Do phase mode dispatch:** Main thread uses `fno:execute waves` directly. Subagent mode dispatches via Task tool per wave. Worktree mode creates separate worktrees per plan (see [multi-plan.md](multi-plan.md)).

## Direction Alignment Check (every 2 phases)

After completing an execution phase (do, review, validate - not think or plan), increment `alignment.phases_since_check` in target-state.md.

When `phases_since_check >= check_interval` (default: 2):

1. Read the plan file (`plan_path` from target-state.md)
2. Extract task list with descriptions and file ownership
3. Run: `git log --oneline --since="{created_at from target-state.md}"`
4. Determine tasks scheduled through the current wave (from 00-INDEX.md execution strategy)
5. For each scheduled task, check if a corresponding commit exists:
   - Commit message mentions the task number (e.g., "Task 1.2")
   - Commit touches files listed in the task's Files section
   - Either match is sufficient
6. Score: `completed_tasks / tasks_scheduled_through_current_wave` (uses tasks expected by now, not total plan tasks, to avoid false drift in early waves)
7. Reset `phases_since_check` to 0, increment `checks_performed`

**If drift warning (score 0.5-0.8):**

Set `alignment.drift_detected: true`, `alignment.drift_details` to missing tasks list. Increment `alignment.consecutive_drifts`. Present to user via AskUserQuestion (a worker uses `fno inbox outstanding ask`):

```
Direction check after phase {N} - DRIFT WARNING ({score}%):
  Planned: {total} tasks
  Evidence of completion: {completed} tasks
  Missing: {list of missing tasks}

Options:
  1. Continue - I'll address missing items in upcoming phases
  2. Pause - Let me re-read the plan and adjust approach
  3. BLOCK - I need your input on the missing items
```

**If major drift (score < 0.5):**

Same as warning but with BLOCK as the recommended option:

```
Direction check after phase {N} - MAJOR DRIFT ({score}%):
  Planned: {total} tasks
  Evidence of completion: {completed} tasks
  Missing: {list of missing tasks}

Options:
  1. BLOCK - I need your input on the missing items (recommended)
  2. Pause - Let me re-read the plan and adjust approach
  3. Continue anyway - I'll try to address everything remaining
```

**If aligned (score >= 0.8):**

Log: "Direction check passed ({score}%). Continuing." Reset `alignment.drift_detected: false`, `alignment.consecutive_drifts: 0`.

See [state-schema.md](state-schema.md) for full alignment tracking fields.

**Critical for Phase 6:** `no_ship: true` means skip this phase entirely. Set `artifact_shipped: skipped` and `pr_number: null`. Also set `external_review_passed: skipped` (no PR to review). Otherwise, MUST capture `pr_number` from output. If null, STOP and retry `/fno:ship pr create`.

## Moved from SKILL.md: docs, review and build rules

- **Docs step (user-facing changes).** `fno do docs surface --diff-base origin/main` decides. A non-empty list runs the docs step before review - [references/docs-step.md](docs-step.md). A fork of this session writes the page in fno-web. Other harnesses use a plain subagent with a change summary. `fno do docs link` ties the page to its release. `fno do docs gate --apply` regenerates the gate artifacts. The step returns the paired PR number for the `Docs:` line in this PR's body.

- Before the PR exists, run the fno review lane in this session, on the final HEAD. A named `config.review.reviewers` entry replaces this step. Run the configured reviewer's invocation verbatim on the final HEAD and emit its attestation. Stamp the context by how the dispatch ran. The inline lane does not also run. The rule lives in [references/phase-bodies.md](phase-bodies.md). With no named entry, the inline lane runs as before. After validate, run `/fno:review <size> --comment` (Codex `$fno:review`) on the final local HEAD, before `/fno:ship pr create`. Size by the diff: `medium` under 300 changed lines, `high` above. Use `xhigh` for a risky surface (merge, claims, graph writes, hooks, auth). No mail, no paste, no turn boundary. The review runs in this context and emits the head-pinned attestation itself. With no PR yet, `--comment` holds the findings on branch and HEAD. Once the PR opens, the publish-review step posts them as one PR comment. Fix P1/P2 findings, then review the new HEAD, while `review.max_rounds` (default 2) permits. A rebase with an unchanged code delta carries the attestation. When `fno do pr status <n>` reads `rounds_exhausted: true`, the review phase is complete. Request no review or attestation, and merge on green CI. The promise waits for the stop gate to read review coverage `covered` ([references/ship-and-promise.md](ship-and-promise.md)). Before the PR opens, run the Claims section of `fno:verify-footnotes` over the PR body's figures.

### 4. Execute Pipeline

**Capability escalation + cross-project routing.** Context pressure uses compaction. It never triggers a fresh session. Continue across blueprint/do and wave boundaries here. Only an external user or supervising lead can invoke capability escalation. They must select a stronger destination first. See the proof and decision-line contract in [references/self-handoff.md](self-handoff.md). A legacy `cross_project: true` manifest still routes foreign work through spawn-into-project. No parallel pipeline remains.

---

**PHASE EXECUTION PROTOCOL (MANDATORY)**

After completing each phase:
1. **INVOKE the next skill immediately** - do NOT stop between phases

The delivery pipeline runs in order (blueprint/plan -> do -> validate -> docs -> ship -> review -> external review). `/think` is a research command outside this path. It never runs automatically as a pipeline phase. When deeper investigation is warranted, run it as a deliberate choice before `/blueprint`. The ship step requests the fno review lane on the final HEAD by default. Phases are not enforced by gates. Completion proof is the world itself: PR green and reviewed. The acceptance-criteria check that runs before `/execute waves` is documented in [references/phase-transition-guards.md](phase-transition-guards.md).

These live in [references/phase-invocations.md](phase-invocations.md) and [references/scratchpad-writes.md](scratchpad-writes.md). The phase-routing table. The invocation logic. The scratchpad writes (after think and after spec). The confirmation check (for `confirm: true` skills). The Linear status sync. The validate-phase artifact write.

#### Postcondition Checking

Per-phase postcondition verifiers were removed in the control-plane collapse. Postcondition checking collapsed into the external-truth `done()` reads. When a `<promise>` is seen, `fno agent loop check` performs them: PR exists for HEAD + CI green + reviewed. Run the review and validate phases thoroughly. The loop-check command verifies the outcome against the world, not against state booleans.

#### Atomic Commit Discipline (NON-NEGOTIABLE for M/L)

For Medium and Large size profiles, each completed task or wave MUST produce an atomic commit before moving to the next. Do NOT accumulate all changes into a single kitchen-sink commit at the end of execution.

**Rules:**

1. After completing each task in `fno:execute waves`, create a commit scoped to that task's files. Use a conventional commit message referencing the task
2. If a wave has multiple sequential tasks, commit after each task
3. If a wave has parallel tasks (subagent mode), each agent commits its own work
4. Commit messages follow the project's `commit_style` from config.toml
5. Never `git add .` or `git add -A` - only stage files relevant to the task

**Commit message format:**

```
feat|fix|refactor(scope): what changed

Task {N.M}: {task title from plan}
```

**Why this matters:** Large undifferentiated diffs are hard to review, hard to revert, and break `git bisect`. Atomic commits per task make the review phase more effective and let the user revert individual tasks without losing everything.

**For Small (`-S`) size:** Atomic commits are encouraged but not enforced. A single feature can have only one logical commit, which is fine.

**FORBIDDEN:** Deferring all commits to the end of execution. If you reach the review phase with a single commit covering multiple tasks, that is a failure of commit discipline.

#### Phase Bodies

The clean phase (3.5), review phase (4) deferred-gate semantics, and direction-alignment check (every 2 phases) all live in [references/phase-bodies.md](phase-bodies.md).

#### Failure Recovery

When validation fails or the same error fires repeatedly, target has structured recovery. It has validation-failure recovery (rollback to checkpoint after 3 same-phase failures). It has a circuit breaker (rotate approach after 3 same-error failures). It also has standard error responses for /execute waves and review failures. See [references/failure-recovery.md](failure-recovery.md).

#### Secondary Repo Inline Commit

When a plan task touches a secondary repo (e.g., a frontend plan with a backend migration), branch+commit+PR inline before returning to the main repo. See [references/secondary-repo-commit.md](secondary-repo-commit.md). For >3 files or meaningful parallel work, model the other repo as its own backlog node (linked by `blocked_by`). Let spawn-into-project dispatch it.

#### Auto-Merge Mechanics

If `auto_merge_approved: true` in target-state.md, Phase 6a runs `rebase-resolve.sh` before `/fno:ship pr create`, and Phase 8a runs `pr-merge.sh` after `external_review_passed` succeeds. See [references/auto-merge-mechanics.md](auto-merge-mechanics.md) and the cross-skill protocol in [references/auto-merge.md](auto-merge.md).
