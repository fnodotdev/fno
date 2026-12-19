# The target pipeline

Target takes an idea or a plan and works until the pull request (PR) is green and reviewed. It runs in your agent session. In Codex, type `$fno:target` where this page shows `/fno:target`.

## Start a run

> **Warning:** Target edits files, commits, pushes a branch and opens a real PR. It spends tokens on your account while it runs.

| You have | Command |
|---|---|
| An idea | `/fno:target "add user authentication with OAuth"` |
| A plan file | `/fno:target path/to/plan.md` |
| A backlog node | `/fno:target <node-id>` |
| A run that stopped early | `/fno:target resume` |

A plan is one Markdown file. [Think and plan](think-and-plan.md) shows how to write one.

## What happens during a run

| Step | What target does |
|---|---|
| Plan | From an idea, blueprint writes the plan file. With a ready plan, this step does not run. |
| Investigate | It measures the facts that the plan lists as unknown. |
| Build | It writes a failing test, makes the test pass and commits. |
| Review | One reviewer reads the whole diff in the same session. |
| Ship | It opens the PR and waits for continuous integration (CI). |
| Finish | It proves the run is done, or it fixes what is missing. |

### The review

`/fno:review` runs one reviewer in the session by default. It records its verdict against the current commit. Two other forms exist:

- `/fno:review --fresh` gives the same review to one subagent that did not build the change.
- `/fno:review peer` asks a model from another vendor for a second opinion.

`config.review.max_rounds` sets the number of review rounds for one PR. The default is 2. [Review](review.md) compares the forms.

## Choose a size

The size sets how many extra steps a run takes. Put it before the idea. Medium is the default.

| Size | What it adds |
|---|---|
| `S` | Build, review and PR. |
| `M` | Documentation and the external review. |
| `L` | An adversarial review, browser checks, a cleanup pass and a how-to guide. |

```
/fno:target S "fix the link in the footer"
```

No setting stores a default size, so give the size each time you want `S` or `L`.

To change one step, add its word or flag:

```
/fno:target L --no-browser "rebuild billing"
/fno:target M adversarial "change the login flow"
```

| Flag | Effect |
|---|---|
| `--no-docs` | Skip the documentation step. |
| `--no-external` | Skip the wait for an external review. |
| `--no-browser` | Skip the browser checks. |
| `--no-ship` | Keep the work local and open no PR. |
| `--max-iterations N` | Stop after N tries. `config.target.defaults.max_iterations` sets the default, which is 40. |
| `--budget N` | Stop when the run has spent N US dollars. |

## How a run ends

The agent cannot end a run by saying that it is done. Each time the session tries to stop, a stop hook reads the PR, its CI and its review. If something is missing, the hook names it and the session continues. At the budget or the try limit, the run ends and says so, and the work is not done. [How done is decided](how-done-is-decided.md) lists each check.

Target opens the PR and leaves the merge to you. If `config.auto_merge.enabled` is `true`, target can also merge the PR after the review and CI pass.

## Inspect a run

When a run starts, target writes a manifest. The manifest records the inputs of the session: the node, the plan path and the merge setting. It does not record progress, and nothing updates it as the run moves forward. Never edit it.

```bash
fno do state show      # the inputs of this run
fno whoami status      # what this session is working on
fno do pr status 123   # the CI result of PR 123
```

Use `fno do state show` instead of opening the file. The manifest is in the fno state folder of the project, outside your checkout. An old install can still have it at `.fno/target-state.md`, and the command also finds it there.

## Cancel a run

Type `/fno:target cancel` in the session. The command writes a cancel signal, and it keeps the manifest. At the next stop, the stop hook reads the signal, ends the run as `Interrupted` and releases the backlog node.

If you work from another terminal, use [the cancel file](how-done-is-decided.md#stop-it-yourself).

## Work through a backlog

The backlog holds features, their order and the features that block them. Target builds one feature at a time.

```bash
fno backlog next        # the next ready feature
fno backlog get <id>    # its status and details
```

Then run `/fno:target <node-id>`. The [backlog guide](../backlog-usage.md) covers the rest.

## Related commands

| Command | Use it when |
|---|---|
| `/fno:execute path/to/plan.md` | You want the code from a plan, with no review and no PR. |
| `/fno:fix` | The build or a test is red. |
| `/fno:fix investigate "the bug"` | You do not know the cause yet. |

## Next steps

- [How done is decided](how-done-is-decided.md)
- [PR lifecycle](pr-lifecycle.md)
- [Troubleshooting](../troubleshooting.md)
