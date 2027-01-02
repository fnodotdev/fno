# Quickstart: your first PR with fno

## Is this page for you?

You installed fno and want to see it ship something. This page takes you from an installed plugin to your first PR. You run a few commands, and one agent does the work while you are away. Run time depends on your repo and your CI: one small fix in fno's own repo took 1 hour 53 minutes, most of it CI.

Not for: installing fno. If `fno --version` fails, start at [install](install.md).

## Before you start

Check three things:

```bash
fno --version                  # prints a version
fno config setup run --check   # names each missing piece and its fix
```

Inside Claude Code, type `/fno:` and `target` appears in the autocomplete. If a check fails, [install](install.md) has more detail.

Run the one-time setup and accept every default:

```bash
fno config setup run --yes
```

## Ship your first feature

These steps use Claude Code. On another harness, see the [command matrix](harness-command-matrix.md) for its form of the command.

On a machine with no work yet, the `fno` status row names this step: `Next: run claude here, then type /fno:target with one small task`.

Your repo needs a GitHub remote, and `gh` must be signed in. Check with `gh auth status`.

Your repo also needs CI. With no checks on the PR, the loop blocks and says so, because it never reads "no checks" as green. A one-job GitHub Actions workflow is enough.

Open a Claude Code session in a git repo you can push to. Point the loop at a small task:

```
/fno:target "add a health check endpoint that returns server status"
```

Target plans the change, implements it with TDD, reviews its own diff, and opens the PR. Watch it or walk away. When it ships, the PR URL prints.

The internal review is the configured inline lane: one head-pinned reviewer by default (`config.review.posture` floors at `self_review`), with at most `config.review.max_rounds` rounds (default 2). With no `config.review.github_apps` set there is no external-bot gate. Name a bot there to make target also wait for that review.

## How you know it is done

The run ends at the PR, not at a merge. A stop hook checks that CI passed on the latest commit and that the required review is complete. It also runs any check the plan names. A green CI result alone does not end the run. [How done is decided](guides/how-done-is-decided.md) explains each check.

Target merges on its own only with `config.auto_merge.enabled` (default `false`). Otherwise it stops and the merge is yours.

## Drive it step by step instead

To read the findings and the plan before any code, run the steps yourself:

```
/fno:think "where does a health check endpoint belong?"   # writes findings to one file, prints its path
/fno:blueprint <path>                                     # adds the plan to that file
/fno:target <path>                                        # builds the plan and opens the PR
```

Use the path that think prints in both later steps.

## Fix a broken run

- [Troubleshooting](troubleshooting.md): the failures first runs hit, with the fix for each.
- [Best practices](best-practices.md): habits for reliable, cost-bounded runs.

## Next

[Workflows](workflows.md) maps each daily task to its command.

Track the work in GitHub Issues or Linear instead of the built-in store?

[Bring your own tracker](guides/external-tracker.md) connects one.
