# Investigate phase

The blueprint names routes and unknowns. It does not pick the route. This phase settles every unknown and picks the route before the first source edit. It runs in this session, between init and implement.

## Triggers

- The bound plan has a `## Unknowns` section with a `- [ ]` line.
- The node, the plan or the brief asserts premises about the code or the product. Reach for `fno:verify-footnotes` and run its Premises section over them before step 1.
- The node is a bug, or the plan lists the cause as an unknown. Then reach for `fno:fix` in `investigate` mode for the cause before anything else.
- No plan is bound and the node details state a cause or a caller set that nobody measured. Measure it first, and say in the first commit body what you measured.

A plan whose `## Unknowns` reads `none: <why>` skips to implement.

## The prior-work search

Before measuring, search what already landed. `fno backlog find "<topic>"` reads every project's nodes. Done nodes rank last, so live work reads first. The sibling plans under the project's plans dir carry the design context. The board's live cards are the same graph read. Print what matched. The search is a read and never a gate: a zero is a result, not a refusal to build.

## The steps

0. List the premises the node, the plan and the brief assert. Measure each with the Premises section of `fno:verify-footnotes` (load the skill, never work from memory). Write each verdict as one line under `## Premises` in the plan. `fno do pr create` refuses (exit 6) a plan created after 2026-11-16 without that section. A REFUTED premise takes the step 5 door. A premise no read can settle gets UNMEASURED and goes to the question door before any build.

1. For each `- [ ]` line, run its `measure:` command or read. One unknown at a time.
2. Write the finding in the plan: `- [x] <question> - settled: <finding, with file:line or the command output>`. A finding that contradicts the plan is the point of this phase. Record it. Do not bend it to fit the plan.
3. A measurement that opens a new question adds a new `- [ ]` line. Settle it the same way.
4. Under `## Routes`, append `chosen: <n> - <why>`. Name the settled unknown that ruled out each other route.
5. When no route survives, emit `<help class="stale-plan" reason="no route survives the measured facts" evidence="...">`. Never invent a fourth route in silence.

The plan is the record. A later reader sees what was measured and why the route won, without the transcript.

## The ship gate

`fno do pr create` reads the session's bound plan and refuses with exit 6 while one `- [ ]` line stays under `## Unknowns`. The refusal names each open line. Settle them. Never delete a line to pass. A deleted unknown is an unmeasured fact shipped as a measured one.

## Red CI mid-run

When CI goes red after the PR opens, reach for `fno:fix` (see [toolbag.md](toolbag.md) for how to load it). It makes one fix per iteration and reverts on regression. It names the root cause before any defensive check. The skill loads inside this session, so the claim, the manifest and the loop stay yours.

## Moved from SKILL.md: investigate bullets

- **Never guess the audience.** A node filed without a scope names nobody. If the who is unclear, pass `--audience ask`. The row stores `audience?`. One question goes to the lead with the node linked, and `next` holds it until the scope lands. **Investigate before code.** The blueprint lists routes and unknowns, never the route. Before the first source edit, measure each `- [ ]` line under the plan's `## Unknowns`, write `- [x] ... - settled: <finding>`, and append `chosen: <n> - <why>` under `## Routes`. A bug node, or a plan that lists the cause as an unknown, reaches for `fno:fix` in `investigate` mode first. A red CI run after the PR opens reaches for `fno:fix`. `fno do pr create` refuses (exit 6) while an unknown stays open. Procedure: [references/investigate-phase.md](investigate-phase.md). Premises (what the node, the plan and the brief assert) measure first, with the Premises section of `fno:verify-footnotes`. The prior-work search runs first. Run `fno backlog find "<topic>"`: the graph spans projects, and done nodes rank last. Check the sibling plans under the project's plans dir. The search prints matches and never gates.

- **only if** the orienter printed `boundary-reconcile: STALE`: perform **Step 0** before any code commit - for each stale blocker, read its merged diff (`gh pr diff <n>`) and append a `### <blocker> landed ... - boundary reconcile` landed-facts section to the plan/brief. This is a *different* thing from de-stub reconcile below (hard-serialized dependent vs a stubbed contract). Full procedure + section format: [references/boundary-reconcile.md](boundary-reconcile.md).

- If init printed `target: premise:` or `target: plan:` verdict lines (`fno backlog freshness`): advisory warnings, never a stop. On `premise: shipped` or `plan: void`, read the named PRs and note the reading on the node. On `plan: drifted`, re-read every named file at the plan's cited ranges before trusting a line number. On `premise: changed` or `partly_shipped`, read the named PRs and say in the first commit body why the work stands. No `<help>` and no refusal: v1 warns only, so a measured false-positive rate decides a later refusal upgrade.

- If the seat order says to build first, make the first source edit before any blueprint amend ([Amend](../../blueprint/SKILL.md#amend-a-plan-that-is-already-ready)). After 20 minutes with no edit, the daemon burn arm mails your lead.
