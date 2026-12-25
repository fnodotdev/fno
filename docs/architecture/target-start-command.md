# `fno do target start` — one-command worktree cold-start

## Why

A background `/target` cold-start has to isolate itself before building. Done by hand that is five non-obvious moves across three competing mechanisms (harness `EnterWorktree`, raw `git worktree add`, the skill's attended worktree offer), and two of the moves are silent killers whose fix used to live only in agent memory:

- Project state used to live inside the tree, so a worktree's `.fno` arrived as a whole-dir symlink to canonical. `fno do target init` refused on what looked like a stale manifest. State moved into the repo's space under `~/.fno/spaces/`, there is nothing to symlink, and the heal step is gone.
- The worktree base is **behind `origin/main`** (branched off local HEAD), so the eventual PR shows phantom deletions of unrelated work, caught only at PR time. The fix is to branch off `origin/main`, never local HEAD.

`fno do target start <node>` collapses all of it into one idempotent command with a printed receipt, so a memory-less agent (OSS, or a weaker model) succeeds without knowing the folklore.

## What it composes

It does not reimplement worktree mechanics; it sequences pieces that already exist:

1. **Create / reuse the worktree off `origin/main`** via `fno agent workspace worktree ensure`. That command branches off `origin/main` (never local HEAD) and reuses an existing worktree idempotently. It refuses to nest inside a linked worktree, and prints the worktree path on stdout.
2. **Link shared non-fno state** via `worktree.py`'s `_run_setup_worktree_hook` (the setup-worktree.sh runner that the `shellout-drift` gate explicitly exempts). Project state needs no link: the space resolves identically from every worktree.
3. **Init the session from the worktree** via `fno do target init`. It writes the immutable manifest into the worktree's space slice and claims the node exactly once. `start` re-uses that one-call claim rather than claiming separately.
4. **Print a receipt:** `worktree=<path>  base=origin/main behind=<n>  node=claimed`. The base field carries a MEASURED distance. `start` fetches the remote branch first. `rev-list --count HEAD..origin/main` reads the LOCAL ref, and a stale ref answers 0 for a branch dozens of commits behind. When the fetch or the count fails, the field says `behind=unmeasured:<why>`. Never a silent zero. The whole receipt is whitespace-separated `key=value` tokens. So `<why>` is one hyphenated slug, never a parenthetical. `behind=unmeasured (fetch timed out)` splits into three tokens carrying no key.

## What is owed, and what is next

Init prints an orientation report. A start that reuses a manifest prints the same report: the caller's own claim, a successor and a child rebind. Its last lines tell the session what to do.

- `tests:` follows the repo. Some repos refuse a local cargo run: the cargo config uses the fno wrapper, or `build.agent_freeze` is set. There the line says that CI runs the cargo tests.
- `plan:` names the bound plan and its status, as `fno do plan rung` reads it. A plan that reads `idea` or `design` owes a ready plan first.
- `rules:` appears only in a tree that holds a live session on the node.
- `path:` says which references the session reads. `small` needs size S, `done_means` and a named file that exists. The difficulty must not be high, and the run itself must not be sized M or L. The plan has at most one wave and no open unknown. No blocker has landed, and no PR is open. Otherwise it prints `full, because` and the first fact that fails. The line changes only what is read. The node's size never reaches init, because a size S manifest makes the stop gate skip outside reviews. `fno do target status` leaves the line out.
- `owed:` lists what is still open. That can be Step 0, a ready plan, premise verdicts or open unknowns. It ends with the PR, its green CI and its review. The plan gaps come from the functions that `fno do pr create` refuses on. The line reads no network, so an open PR shows as its number.
- `next:` names one action. A fact that cannot be read prints `unknown` with the command that reads it.

A refused start prints `owed: unknown until a start succeeds` on stderr. Its `next:` is the step the refusal names, or the instruction to follow the refusal. `fno do target status` prints the report again at any time.

## Idempotency

- Run from **inside a valid (linked) worktree** → it prints `already isolated at <path>; nothing created` and never nests a worktree inside a worktree. Then it binds the session to this tree instead of returning empty-handed. A foreign live claim parks. The caller's own claim reports `node=already-claimed`. A dead predecessor's claim is re-acquired. A tree with no manifest falls through to init against the existing tree. That is how a session that lost its manifest gets its claim back with one command. Nothing is created in any branch.
- When the worktree **already has a manifest**, a re-run from canonical skips init (the manifest is write-once). It reports `node=already-claimed holder=<holder> state=<state>`, read from the live claim lockfile. When the claim is this worker's launch claim (`spawn-handover:<worker>`), start first swaps it to `target-session:<session id>`. When the claim names this session, a locked rebind replaces the predecessor’s session identity and owner fields in place. A session with no durable pid records `owner_pid: null`. The same rebind follows a successor claim re-acquire. A changed predecessor or claim skips the write with a named receipt. It never double-claims. This path does NO network work. Its base field reads `behind=unmeasured:idempotent-path-does-no-network`. An idempotent re-run that was pure-local must not pay a fetch. Naming what it did not measure costs less than measuring it.
- **A free claim on a tree with unfinished work** needs four reads about its last session first. Start looks for a live process, an open watch, a person park and a transcript under 15 minutes old. Any one of them holds the tree, and so does a read that fails. The refusal names the session and the reason, and it changes nothing. A session that resumes its own tree is never refused. The rebind receipt names the old session, so its lead can tell it that the tree moved.

## Binding a node that already has a PR

A node can already have a PR (status `in_review`). For that node, one native owner decides which node a run binds: `fno backlog target-binding` in `crates/fno-agent/src/backlog/target_binding.rs`. `start`, `init` and a direct `init-target-state.sh` run only forward their input. Each acts on the receipt, which names one of four verdicts. `start` forwards only an input with scope or the in-review allowance. A bare id goes through untouched, and `init` binds it in the tree it lands in. So the already-isolated no-op, the Desktop handoff and the dispatch-hold refusal behave for a bare id as they did before this command existed. A held parent refuses before any child is born.

- **continue.** The node has no PR. Bootstrap runs as before.
- **adopt.** The caller stands in the open PR's own worktree, on the PR's head branch, and the PR is OPEN. Init proceeds, stamps `target_adopted_pr: <n>` on the manifest, and prints an `ADOPTED` receipt. A CLOSED or MERGED PR, another branch, or an unreadable PR is never adopted. Prose given in that worktree is repair work on that PR.
- **forked.** The input gave follow-up scope: words beside the node id, as in `start "<node> <scope>"`. A child node is filed with the scope as its details. Its `parent` and `source_node_id` name the original. It copies no plan, PR, grant or completion field. `start` then goes on with the child on a fresh base. The branch, claim, manifest and `Fixes` line all name the child, and its merge leaves the parent open. `init` in an existing tree exits 3 and names `fno do target start <child>`. It adds `--no-merge` unless the parent's manifest (`<space>/worktrees/<parent>/target-state.md`) records `auto_merge_approved: true`. A missing or unbound manifest keeps `--no-merge`. A retry with the same scope reuses the same unshipped child, across sessions and concurrent calls too. A child that already shipped this scope refuses. No second child is minted.
- **refused.** The receipt names the missing fact and the follow-up form. Nothing is claimed and no manifest is written. These inputs refuse: a fresh dispatch with no scope, and the in-review allowance (`TARGET_ALLOW_IN_REVIEW=1`) with no scope. An unreadable graph, an unproven session identity, or a refused child birth refuse too.

The allowance no longer re-runs the parent. It forks a child with the given scope.

## Gate-safety

`start` is native now. The command runs in `crates/fno-agent/src/gate/target_start.rs` behind the `target-start` hidden door. The front door (`crates/fno/src/main.rs`) claims the literal `do target start` prefix and execs the door. It adds no new repo-root bash shell-out. It execs `fno agent workspace worktree ensure` for the tree. It calls the sibling binary's own `target-init` door for init. It reaches `setup-worktree.sh` only through a bounded runner that mirrors the exempt `worktree.py` one. The `shellout-drift` guard stays green.

## The `--steps` flag

`fno do target start <node> --steps` stamps the run as steps mode. Start forwards `--steps` to the init door. Init sets `TARGET_TURN_MODE=steps` for the helper process. The manifest carries `turn_mode: steps`. The stop gate then lets every stop through. The flag rides the argv, never the environment. Ruling D1970 put it there. An inherited `TARGET_TURN_MODE` can never stamp a run its caller did not ask for.

## Placement

`fno agent workspace worktree ensure` lands the worktree at the conductor location (`~/conductor/workspaces/<repo>/<name>`), so `start` inherits that placement. See [worktree-mechanics.md](worktree-mechanics.md) (Placement) for the full worktree-location contract.

## Recover a failed native cleanup

On macOS, a Trash wrapper named `rm` on `PATH` can reject cleanup of `.claim-err` or `.init.lock` in a restricted terminal. Init can leave a partial manifest after that error. A live claim does not make that failed admission valid.

1. Read the live claim with `fno agent claim status node:<node> --json` and identify your session with `fno whoami`. Confirm that the claim and partial manifest belong to your session before recovery.
2. If both records belong to your session, archive the partial manifest through the native state command. Then retry with system tools first on `PATH`. Replace the placeholders below with the partial manifest path and the node id.

```bash
export PATH="/usr/bin:/bin:/usr/sbin:/sbin:$PATH"
fno do state archive --path "<manifest-path>" --type target
fno do target init --input "<node>"
```

Init reclaims a stale init lock through its own recovery path. Preserve the claim and manifest controls throughout recovery. Do not remove locks, claim the node again, or edit the manifest by hand. Continue source work after init prints a successful orienter and the live claim names your session.
