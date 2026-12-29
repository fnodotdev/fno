# The short path

This file stands in for the Phase loads table. The hooks, the claim, the review and the stop gate are the same as on the full path. If the start receipt prints `path: small`, load it.

## The steps

1. Call EnterWorktree with the receipt's `worktree:` path. A shell `cd` does not last. When the user typed `--no-merge`, the start command must have carried it.
2. Follow the receipt's `owed:` and `next:`. Measure each premise first. Its verdict goes under `## Premises` in the plan. With no plan, it goes on the node with `fno backlog note`.
3. Build. Load `fno:tdd` before you change behavior. Stage files by name.
4. Run this project's own checks and tests. The receipt's `tests:` line names them. The fno repo runs `cargo fmt --check` instead. It also runs `bash scripts/ci/check-file-budget.sh`. On changed markdown it runs `fno doctor lint style`. Then run `fno do docs surface`.
5. Run `/fno:review medium --comment` on the final local HEAD, in this session, before the PR. A small path does not make the review smaller.
6. Run `/fno:ship pr create`. The body carries the `Docs:` line. Then read `fno backlog get <node> --field pr_number` and check that it names this PR.
7. Arm one watcher, as the Target entry says. Read each posted review and its inline comments at first post. Green checks do not clear a finding.
8. Read `auto_merge_approved` in the manifest. When it is `true`, run `fno do pr merge <n>`, then `fno backlog reconcile`, then promise. When it is `false`, promise once the PR is green and reviewed.

## Cases that go back to the full path

Handing back is not a stop. Stay in this session, with the same claim and worktree. Open the file in the second column, do the third column, and keep going. From then on, use the Phase loads table for each later phase.

| What you see | Open in `references/` | Then |
|---|---|---|
| A premise is false, or a named file is gone | `investigate-phase.md` | Measure, then correct the plan or the node |
| The cause is unknown, or a new unknown appears | `investigate-phase.md` | Run `fno:fix` in `investigate` mode |
| The work needs a second wave, or files outside the named area | `phase-bodies.md` | Write the plan on the node, one commit per task |
| The diff passes 300 changed lines, or touches merge, claims, graph writes, hooks, auth or a migration | `phase-bodies.md` | Review at the higher level it names |
| `fno do docs surface` prints a path | `docs-step.md` | Write the page before the review |
| The diff touches a paint path | `ship-phase.md` | Take the shots, run the design critic |
| `preflight.required` is true | `ship-phase.md` | Run the preflight before the push |
| The same check or test fails twice | `failure-recovery.md` | Change the approach |
| The review has a blocking finding, does not finish, or has no rounds left | `phase-bodies.md` | Fix, then review the new head |
| `review.reviewers`, `review.peers` or `review.required_bots` is not empty | `ship-and-promise.md` | Run each one it names |
| `fno do pr create` refuses, or the node does not name the PR | `ship-phase.md` | Clear the refusal, then try again |
| **CI is red** | `investigate-phase.md`, "Red CI mid-run" | Read the failing check's log now. Find the cause, fix it with `fno:fix`, and push. If this PR did not cause it, still read the log and name the cause |
| CI reads `unknown`, or the watcher ends twice with no verdict | `ship-and-promise.md` | Read `fno do pr status <n>` and name what is missing |
| The branch conflicts with main | `ship-phase.md` | Merge main and resolve |
| A posted review or a bot has a finding | `ship-and-promise.md` | Read it in full, then fix it or answer it |
| A hold, a freeze or a question blocks the merge | `ship-and-promise.md` | Check first that CI is not red too. Leave the hold as it is, and wait with the person tag |
| `fno do pr merge` refuses | `auto-merge.md` | Clear the named blocker. Never go around it |
| The stop hook blocks twice for one reason | `completion-model.md` | Clear the read it names |
| You resume, or lost the receipt | `resume.md` | Run `fno do target status` |
| Anything this file does not answer | the Phase loads row for your phase | Read it, then act |
