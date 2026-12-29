<!-- style-exception: mechanical command rename preserves pre-existing prose -->
# Phase Invocations

**Load when:** dispatching a phase. Covers the phase routing table, invocation logic, scratchpad writes, confirmation check, Linear status sync, and the validate-phase artifact write.

## Phase Invocation Table

Each phase runs a fixed skill or command:

| Phase | Skill or command |
|-------|-------|
| plan | `fno:blueprint` |
| execute | `fno:execute waves` |
| review | `fno:review` |
| validate | The project's own test command |
| docs | `fno:ship-docs` (runs BEFORE ship so docs land in the same PR) |
| ship | `fno:ship pr create` (docs and browser testing done or skipped first) |
| external | `fno:ship pr check` |

A person's own skill joins the loop as a registered reviewer, not as a phase swap. See [own-skills.md](own-skills.md).

## Phase Invocation Logic

For each phase:
- If the phase runs a skill (its name contains `:`): invoke it via the Skill tool
- If it runs a bash command: run it via Bash
- If a skip flag in the manifest covers it: skip the phase
- `/think` is not a pipeline phase (operator ruling). It is a research command outside the delivery path. It never runs automatically here. Run it only as a deliberate choice before `/blueprint`.

## Phase Details Table

`/think` is not a phase in this table : a bare idea routes directly to Plan below, which self-grounds via its own discovery gate. Run `/think` beforehand only as a deliberate choice, never as an automatic step 1.

| Phase | Condition | Skill |
|-------|-----------|-------|
| 1. Plan | idea OR no plan bound yet, on opus, fable, gpt-5.6-sol or gpt-6-astra. Any other model scopes the node itself and runs no blueprint (D1065), see init-state.md | `fno:blueprint` |
| 2. Execute | `cross_project: false` (all new plans) | `fno:execute waves`; load `fno:test-audit` authoring mode beside `fno:tdd` for the execute phase, and before review run its prune (audit) mode over the test files that own each changed production file, so the PR body lands cuts or an `Audited owners:` line (pr create refuses an unaudited code PR, exit 5) — the prune demand applies only where `docs/test-audit/scopes.tsv` exists (the repo opted in), and a repo without the table never opted in, so its tests are never cut |
| 2. Execute | `cross_project: true` (legacy only) | Migration shim — the cross-project pipeline was removed. WARN + route to spawn-into-project (see SKILL.md "CROSS-PROJECT IS RETIRED"); then run `fno:execute waves` for this session's own project. Do NOT invoke a cross-project pipeline skill. |
| 2.5 Clean | Only with `clean` modifier | `/simplify` on changed files |
| 3. Review | Before `/fno:ship pr create`, on the final local HEAD | `/fno:review <size> --comment` (Codex `$fno:review`) runs in this session, or in one fresh reviewer when `review.posture` is `independent_review`; see [phase-bodies.md](phase-bodies.md) Review Phase (4). Size: medium under 300 changed lines, high above, xhigh for risky surfaces. Findings hold on branch and HEAD and post when the PR opens |
| 4. Validate | Always (BEFORE PUSH) | The project's own test command; CI green on the PR is verified by the loop-check command at promise time |
| 4.5 Docs | **Default: YES** (skip only with `--no-docs` or config) | `fno:ship-docs`; docs MUST land BEFORE ship so they ride in the same PR |
| 5. Browser | If `has_ui` (skip with `--no-browser`) | `fno:tdd` (browser-testing reference); advisory run-and-log, never gates completion and is not a loop-check input; run BEFORE ship so any findings ride in the same PR |
| 6. Ship | Default YES (skip with `--no-ship`) | `fno:ship pr create`; run AFTER docs + browser |
| 6a. Resolve conflicts | Only if GitHub reports a conflict | Merge `origin/main` as described in [ship-phase.md](ship-phase.md) |
| 7. External | **Default: YES** (skip only with `--no-external` or config) | `fno:ship pr check {pr_number}` |
| 7a. Post-review merge | Only if `auto_merge_approved: true` AND external review done | `fno do pr merge --invoker=target "$PR_NUMBER"` |

See [auto-merge-mechanics.md](auto-merge-mechanics.md) for the conflict resolution and post-review merge protocol.

## Pre-Invocation: Confirmation Check

Before invoking a phase's skill, check for `confirm: true` in its frontmatter:

1. If the phase runs a skill (its name contains `:`):
   a. Read the skill's SKILL.md frontmatter
   b. If `confirm: true` is present:
      - **Interactive mode:** Use AskUserQuestion with the skill's `confirm_message` (default: "About to run {skill-name}. Proceed?")
      - **Autonomous mode (claw):** Return BLOCKED with reason: "Skill {name} requires human confirmation (confirm: true)"
   c. If `confirm: true` is absent: invoke normally

2. If the phase runs a bash command: no confirm check.

This check applies to the review, validate, ship, external, and docs phases — any phase that runs a skill. The execute phase uses `/execute waves` which does not need confirmation.

## Linear Status Sync (optional - requires linear plugin)

If the linear plugin is installed and the plan has a `linear:` field in 00-INDEX.md, sync status at phase transitions:
- `/execute waves` start sets "In Progress"
- After `/review` syncs progress
- After `/fno:ship pr create` adds PR link comment
- After docs sets "Done"

If the linear plugin is not installed, skip all Linear sync steps.

## Validate Phase (external-truth gate)

`validate` is a bash command, not a skill invocation. Validate runs the tests that directly cover the files this run changed (`fno doctor test <changed test files>`, or the narrow rust `--lib <module>::` form), never the whole suite. CI runs every suite on every PR, and a missed downstream break is CI's job. When a whole-suite local run is truly needed, start it as a background task: it queues on `test:suite` and the turn never blocks. Run validate, and on a non-zero exit loop into the validation-failure-recovery flow ([failure-recovery.md](failure-recovery.md)) to either rollback to the pre-execute checkpoint or fix forward. The local run is the work - it is how failures get caught and fixed BEFORE pushing.

The `output_validated` GATE, however, reads external truth (control-plane collapse step 1): the stop hook checks `gh pr checks` on the recorded PR at promise time. There is no validate artifact, no provenance requirement, and no verifier to satisfy - CI green on the PR is the gate; CI red or pending blocks the promise regardless of any state boolean. Do not write `.fno/artifacts/validate-*.md`; nothing reads it.

After the validate command exits 0 the local run is done. The loop-check command verifies CI on the PR at promise time; there is no state boolean to write.
