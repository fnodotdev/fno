# How "done" is decided

A target run continues until the facts prove that it is done. The agent cannot approve its own work. This page is the user view. For the internals, see [the control plane loop](../architecture/control-plane-loop.md).

## The short version

Four questions are separate. A yes to one is not a yes to the next.

| Question | What answers it |
|---|---|
| Did CI pass? | The checks on the current commit of the PR. |
| Is the review complete? | Your review settings, and the verdicts recorded for the PR. |
| Is the run done? | The first two answers, plus the checks below. |
| Can the PR merge? | `ready_blockers` in `fno do pr status <number>`. Each entry names one condition that prevents the merge. The merge is yours unless you turn on auto-merge. |

A run ends as `DonePRGreen` only after all of these are true:

1. A PR exists, and it contains your latest local commit.
2. Each required check on that PR passed.
3. Each bot in `config.review.required_bots` reviewed the PR, or the PR used all its review rounds.
4. No blocking finding is open. [The review limit](#the-review-limit) has one exception.
5. If a person must approve, that person approved the current commit.
6. If the plan has `done_probes`, each of those commands passed.

### The review limit

`config.review.max_rounds` (default 2) limits the review rounds of one PR. At the limit, target stops asking for another review. Open findings from the review inside the session stay in the PR and no longer block the run. The limit does not clear a blocking finding from a review bot. Answer that finding or fix it.

### Green but not reviewed

If a review is required and no reviewer read the PR, the run ends as `DoneUnreviewed`. The PR is green, and target does not merge it. Review it and merge it yourself, or run `/fno:review` on the current commit.

### Green but not done

A plan can name `done_probes`. These are commands that prove the feature works, not only that the tests pass. Target runs them last, after CI and the review pass. For example, CI is green and the plan checks `curl -f http://localhost:8080/health`. If that command fails, the run cannot end. The stop hook names the failed command, and the agent continues the work.

## Watch a run that is still going

Read the PR's CI from outside the session:

```bash
fno do pr status <PR_NUMBER>
```

Read `verdict` for the CI result: green, red, pending, or unknown. Exit code 0 is green, 1 is red, 2 is pending. Exit code 3 means the result is unknown, so run it again. Read `ready_blockers` for the conditions that still prevent a merge. Some of them hold the merge only, and not the run. A green CI result with a pending review still reads green.

`checks.total` counts the whole rollup, which holds two different kinds of row. GitHub check-runs carry a `name` and come from Actions or a Checks-API app. Commit statuses carry a `context` and are posted to the statuses endpoint. `checks.check_runs` and `checks.statuses` split the total, so a total that disagrees with `gh api repos/OWNER/REPO/commits/SHA/check-runs` is legible rather than alarming: that endpoint returns only the first kind. On PR 994 the tally said 15, the endpoint named 13, and the two extra rows were fno's own `stacked-base-guard` and `fno/review-coverage` statuses.

That gap has a second cause, and it runs the other way. Every `checks` count is taken over the latest run per name, while the endpoint returns every attempt. So a PR that re-ran or force-pushed a job carries superseded rows the endpoint reports and the tally does not. Measured on this PR: 18 rows from the endpoint against a 14-row tally, where the extra four were re-runs a body edit had already replaced. Subtract `checks.statuses` alone and a gap survives. Read the endpoint deduped by name, keeping the newest, before either number is worth comparing.

A red is named for the kind of row that failed. Once a real check-run reaches a failing conclusion, `ready_blockers` carries `ci_red`. When every failing row is `CANCELLED` or `STALE`, it carries `ci_cancelled_retrigger`. The verdict and exit code remain red, but the name tells the caller to trigger a newer run. When every failing row is a commit status and no job failed, it carries `commit_status_red`. All three block. A concluded failure dominates a cancelled or stale sibling, so a mixed result remains `ci_red`.

A review that is still RUNNING blocks too. It carries its own names, apart from every other review signal. `review_coverage` answers what verdicts EXIST for a head. A review still writing its fixes has produced none, so it stayed invisible. When a review registers a hold on the PR's branch, `ready_blockers` carries `review_in_flight`. When that hold will not read, it carries `review_hold_unreadable`. When the local worktree on the branch says the merged code is not the code someone is editing, it carries `worktree_dirty`, `worktree_head_mismatch` or `worktree_probe_failed`. The whole reading rides in `review_activity` whether or not it blocked. So a clear answer shows up as a probe that ran, never as a silence. This conjunct is deliberately config-independent. A running review blocks whether or not the project requires any review. See [review-lanes](../architecture/review-lanes.md#the-in-flight-review-hold).

The answer can come from the coalescing cache. That cache keys one row per repo, PR and head, so a verdict never answers for a commit it was not computed at. A served answer says so in `cached`. It says how second-hand it is in `cached_at` and `cached_age_seconds`. The `head` field names the commit the verdict was computed at. To refuse the cache for one read, pass `--refresh` (`--no-cache` is the same flag). When a verdict looks wrong, use that flag by hand. Do not put it in a poll loop: the fleet's GitHub request budget admits every gh call against the shared secondary limit. `fno-agent fleet-incident gh-budget status` reads its ledger and names the last hour's top core spenders. `fno-agent fleet-incident gh-budget spend` prints the full per-caller and per-shape report.

Read the run's manifest:

```bash
fno do state show
```

It prints the inputs of the run: the node, the plan path, and the merge flags. For the live claim holder, check the claim:

```bash
fno agent claim status node:<id>
```

For full run orientation:

```bash
fno whoami status
```

## What "still going" usually means

A run that has not stopped usually waits for something real. CI is pending, a review bot has not posted, or a finding has no answer. The stop hook names the missing item in the session each time.

## Read the verdict, not the mood

The agent's own text is not evidence. "Almost done" in the transcript does not move the gate. The decision command reads GitHub. Trust `fno do pr status` for CI, not the agent's report.

## Stop it yourself

A run continues until it is done, until it reaches its cost or time limit, or until you cancel it. In the session, type `/fno:target cancel`.

From another terminal, run `fno agent workspace worktree status` to find the worktree of the run. Go to that folder and write the cancel file:

```bash
mkdir -p .fno
printf 'author: operator\nreason: stopping the run\n' > .fno/.target-cancelled
```

The file is a signal. The stop hook reads it at the next stop, ends the run as `Interrupted` and prints the author and the reason. A bare `touch` also works, and the line then names no author. The manifest stays in place, so never delete or edit it.

## The decision command

The command behind all of this is `fno agent loop check`. The stop hook runs it inside the session. [The control plane loop](../architecture/control-plane-loop.md) has the full mechanism.
