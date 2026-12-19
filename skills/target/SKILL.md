---
name: target
description: Take a feature or existing plan through implementation, review, and a green pull request.
argument-hint: "[S|small|M|medium|L|large] [agent|fork] [beastmode|beast] [clean] [adversarial] [steps|ordinary|regular] [combo <name>] [resume|cancel] [expertise] <ab-xxxxxxxx | feature-description | plan-path> [--max-iterations N] [--budget N] [--no-ship] [--no-external] [--no-docs] [--no-browser]"
# bare Read: fresh installs gate reads under the plugin cache, and path-scoped Read rules get no ${CLAUDE_PLUGIN_ROOT} substitution in tool rules.
allowed-tools: Read
metadata:
  internal: true
  requires:
    binaries:
      - "fno >= 0.1"
      - "gh >= 2.0"
      - "git >= 2.30"
    harness:
      - loop
---

<!-- style-exception: this file's established "- **only if** <condition>: <action>" bullet heading, used by dozens of pre-existing bullets below, puts "if" after "only" rather than leading the sentence (rule 5). Rewriting that file-wide convention is out of scope for, which only touches one such bullet's body. -->


# Target

**Get it done.** From idea to a green, reviewed PR.

When `$CODEX_THREAD_ID` is nonblank, before any routing or work, Print exactly once:
`codex posture: target uses the native Stop loop on the main thread; delegated work uses spawn_agent; bg dispatch runs on claude and opencode.`

## The spine (happy path - read this first)

```
resolve node  →  fno do target start <node>   worktree off origin/main + claim + init prints the orienter
              →  Step 0 (only if STALE)     orienter says boundary-reconcile: STALE -> read blocker diffs, append landed-facts sections
              →  premises                   load fno:verify-footnotes; write a verdict per premise under ## Premises in the plan (pr create refuses without it)
              →  investigate                settle each open `- [ ]` unknown in the plan, append `chosen:` under ## Routes
              →  prior-work search          fno backlog find "<topic>" (the graph spans projects) + the sibling plans under the project's plans dir; prints matches; a read, never a gate
              →  implement                  edit the plan; atomic commits as you go
              →  validate                    cargo fmt --check, bash scripts/ci/check-file-budget.sh, fno doctor lint style  (no local build or test pre-push; CI builds and tests - decision D3323)
              →  docs step                   fno do docs surface --diff-base origin/main; a non-empty list is a user-facing change, so run the docs step (references/docs-step.md) before review; the ship phase puts `Docs: fno-web#<n>` in the PR body
              →  review                      /fno:review <size> --comment on local HEAD, in this session (held; posts when the PR opens); a named config.review.reviewers entry replaces this step - run its invocation, then emit
              →  fix + re-review             only when the round raised findings; one clean round is enough
              →  /fno:ship pr create                  runs inline in this session; the body carries the reviewed-at line
              →  <promise>MISSION COMPLETE...  PR green + reviewed = done; merge if config.auto_merge.enabled
```

The fno skills ship together. At each moment in `references/toolbag.md` (a red test, an unknown cause, a behavior change, a paint diff) reach for the skill by name. A reach is a call, never a copy. Load `fno:tdd` before the production edit of any behavior change.

A person's own skill joins the loop as a registered reviewer: `references/own-skills.md`.

When a backlog node or plan is already bound, that is the whole job. `fno do target start` prints an orientation report (node, worktree, tests, `done-when`). Read it and go. Each phase and branch below names its reference.

**Which path you are on is a READ, not a guess** - dispatch off the node's real state (`fno backlog get <id>`), never self-classification:

- **ready node** (a plan is bound and its frontmatter reads `status: ready`): you are on the spine above. The idea-first work (think, blueprint, discovery) is already done - do not re-open it or load its references. The **size profile** (S/M/L) still sets the post-build phases. M adds docs + external. L adds adversarial, browser, clean (`references/pipeline-and-philosophy.md`). Multi-wave plans continue in this session across wave boundaries. A flat single-file plan also skips `ph_write`.
- **design-rung node** (a plan is bound, frontmatter still `status: design`): take the `/blueprint`-first branch in init-state.md, then the spine.
- **bare idea** (no plan): take the init-state.md branch for your model (D1065), then the spine.

- **A `<help>` starts a workflow, never a stop.** Emit the `class` attribute. The classes: stale-plan, missing-prereq, ci-red, stuck, held, wait, env-denied, gate-deadlock, gate-unsatisfiable, question, budget. Take the routed step. The router blocks the in-session classes with their next move. It mails the off-session ones to the rung that owns them. It climbs the question ladder until a named owner rules. STOP only for irreversible, money, public surface, or taste. The class table: [help-routing.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/help-routing.md).
- **Workers ask the lead, never the user.** A spawned, `bg`, or unattended worker never opens `AskUserQuestion`. Nobody sees it, so the worker idles. Every "present to user via AskUserQuestion" step in the references below means, for a worker, `fno inbox outstanding ask`. It goes to the lead first. The lead rules it or climbs it to the user. Keep working on other work while it waits. An attended session in the user's own terminal can still ask directly.
- **A filed question is async.** Say it once in the reply that files it, then keep working on other work. If no other work exists, block. Do not restate it in later replies. The hooks carry it. If its state changes (answered, overdue, or asked about), say so.
- **only if** `.fno/target-state.md` already exists for this session: you are **mid-loop** - re-verify the world and re-emit `<promise>`; do NOT re-init or rebuild.

---

<HARD-GATE>
NEVER edit ~/.fno/graph.json directly via Edit/Write tools or `jq -i`/`sed -i`.
ALWAYS use `fno backlog` commands or call `locked_mutate_graph()` from Python.
Direct edits are blocked by `hooks/write-gate.sh`.
</HARD-GATE>

<HARD-GATE>
NEVER hand-edit `.fno/target-state.md` after init via Edit/Write/Bash.

The manifest is WRITE-ONCE for agent tools: `fno do target init` writes it at session start. Three native writes stay legal: the plan_path first-fill via `fno do state set --field plan_path`, the claim-handover refresh, and the child rebind. The child rebind fires on the fork receipt's remedy (`fno do target start <child>`). It lands the child claim in the parent's worktree and re-points the node lines at the child. When a `--handover-from` acquire lands for this node, the refresh drops the stale line and appends the real claim lines. Any other field write exits 5.

There are NO gate booleans, NO `current_phase`, NO `status` field, NO `quality_check_passed` or similar. Do not attempt to write them.
</HARD-GATE>

> **Multi-CLI:** On a CLI other than Claude Code, see `references/cli-tool-mapping.md` for tool equivalents.

## Gotchas

Environment-specific traps that defy reasonable assumptions. Read these before you hit them.

- **`fno doctor test`, not bare `pytest`.** `fno doctor test [paths...]` pins the worktree `PYTHONPATH`, bypasses the rtk tee wrapper, and returns the real exit code. Bare `pytest` in a worktree imports the wrong `fno` and can report a false green; `cmd | tail` masks the real `$?`.
- **Read the RESOLVED `auto_merge_approved` from the manifest, never `fno config get auto_merge`.** Init folds config with this run's modifiers. `/target bg` injects `--no-merge` by default. The raw config tells you to merge against an explicit per-run prohibition.
- **`git checkout -- <file>` destroys uncommitted work** and is NOT stash-recoverable. In a stale-base worktree, `git add -A` can revert an unmerged merge - stage named files, never `-A`.

## When another node costs you time

A target run that loses time to a node it does not own is exactly what the demand signal records. `fno backlog encounter <node-id> --evidence "what it cost you"` votes that node up the demand read; evidence is required, and the cap is one vote per node per session (a session may vote on many nodes). Vote when it happens, from the session that paid the cost - a retold vote is someone else's transcript.

## Completion: what you do

When the PR is up and CI is green, emit `<promise>MISSION COMPLETE: ...</promise>`. **Promise early** (one exception: an approved auto-merge merges FIRST, see ship-and-promise.md). The external reads hold it. An unsatisfied read just blocks-and-retries naming what is missing. A premature promise never short-circuits the gate. **With nothing to do while an async check runs, arm ONE watcher and idle on a `<watching>` tag** (protocol: [How to end every turn](#how-to-end-every-turn)). Never re-read the poller and re-post the same status on a nudge. That is pure noise. **Read the manifest's resolved `auto_merge_approved` before you promise** - merge authority is config-driven, NOT bg-vs-attended, and nothing in the merge path checks attendance:
### How to end every turn

The stop hook reads your final message and makes ONE decision from it. There are exactly three clean ways to end a turn, and one to never use. The "Stop hook error: continue working" line you see is simply the hook **blocking** a turn that ended without one of the first three - it is not a failure, it is the block signal, and it never appears when you end cleanly.

1. **Done** -> `<promise>MISSION COMPLETE: <what shipped></promise>`. Emit it as soon as the PR is up and CI is green (promise early). Once a promise is accepted the loop has terminated: do NOT reflexively re-emit it or re-post the same status on later conversational turns - answer what is asked and stop.
2. **Waiting on an async check with nothing to do** (CI pending, or a bot review not yet posted) -> arm ONE **harness-tracked** watcher whose command carries a hard timeout, then end with the tag and NOTHING else. Both waits are ONE plain command polling REST at a 60s interval; NEVER `gh pr checks --watch` or a `gh pr view` loop - those spend the per-USER GraphQL quota every session on the machine shares, and a fleet of GraphQL watchers is what starves the merge guard. The plain-command shape is also the only one a worktree session's Bash isolation always admits: an inline `while`/`$(...)` watcher loop is refused there as too complex to verify, which wedges the very turn the watcher was meant to unblock:
   - CI: background Bash `fno do pr wait <N> --until settled --expect-head HEAD --timeout 15m`. This is the sanctioned watcher, armed after the push. Every tick rides the coalescing cache, so N waiters on one PR cost one network read per TTL. It rides out a rate-limit backoff. It exits on the POSITIVE settled marker. `--expect-head HEAD` pins it. The watcher exits 6 rather than answering settled for a commit the PR is not testing. A merged PR's head stops moving while your branch does. A red verdict cancels the head's runs still in flight and wakes it at once. A red made only of cancelled runs, or left by the attempt before a rerun, is no verdict. So is a red that is only the pr-hold label failing the ci-required aggregate. The wait keeps polling until the hold releases and cancels nothing, so a rerun can land. `--until red` names that fail-fast wake. `--until green` waits for green: a settled ci-required aggregate anchors it over running siblings. A rate-limited read answers `settled: false`, so an unanswered API keeps the wait going. Exit code is the status command's: 0 green, 1 red, 2 unsettled at the bound. Exit 6 names a head mismatch. Never hand-roll a `while/sleep/grep` loop in its place. Each one is an uncoordinated poll against the shared quota. The daemon also reads every head `fno do pr push` lands at 1, 15, 30 and 55 minutes. A red that is not a known flake cancels the head's runs. The daemon then mails you the failing checks and the logs command, with or without a watcher.
   - review: background Bash `fno do pr wait <N> --until review --timeout 15m`. A new review wakes it, and so does the 15m bound. The command reads the review count with per_page=100. gh api fetches ONE page, and the default 30 saturates the count. Exit 0 means a review posted. Exit 2 means the bound fired with none. Never use a checks watcher here. It exits the instant CI is green, so on a review wait it wakes at once and re-blocks.
   - then: `<watching reason="ci|review|merge_slot|outside_hold" pr="<N>" timeout="15m">`. merge_slot fits a PR that is green, shipped and fully reviewed. Its sole blocker is another PR that holds the merge slot. Its watcher is `--until slot --timeout 15m`. It reads the claims locally and spends no GitHub budget. Once the slot and the merge lock are free, it wakes. outside_hold fits a PR whose only failing check names an outside hold. That is an install-channel row freed by an external deploy, not by any commit on this PR. The red keeps the promise blocked and cancels nothing. When the deploy has not landed yet, the settled watcher is the heartbeat. It is `--until settled --expect-head HEAD --timeout 15m`. It exits 0 once the deploy greens the PR. Until then the 15m bound re-arms it.

   loop-check renews the node claim lease over the window and idles the session to ZERO re-invocations until the watcher fires. That idle reads no PR state, so the tag must name what you actually wait on. The watcher MUST be harness-tracked (background Bash / Monitor). A detached process (`nohup`, `disown`, a trailing `&` on the task itself) exits without waking anyone. The session then idles forever. When the watcher exits settled, proceed. When the bound fired with the check still pending, re-arm and re-emit. A watcher dies with its host, so after a resume arm a new one. Wait on a pid with `kill -0 <pid>`, never on a `pgrep` pattern that another shell can match.

   **A wait on a machine gets a watcher. A wait on a person gets the person tag and nothing else.** Each of these ends only by somebody's act: a question, an order from your lead, a merge freeze. End the turn with `<watching reason="person" on="<question id>|lead|freeze">`. If a PR is yours, add `pr="<N>"`. The gate checks that the named thing is still open, then parks you with no timer. The answer, a mail or a new head wakes you. If you give the same wait twice with nothing changed, the gate raises one blocker to your lead, and your watcher keeps running.

   **Never name `timeout` in a watcher.** It is GNU coreutils. A stock macOS ships neither it nor `gtimeout`. The command then dies with `command not found` before `gh` runs. The watcher does nothing, nothing wakes you, and the session idles forever on a wait that never started. This section exists to prevent that failure. Bound the wait with shell builtins or a command flag (`--timeout 15m`), as above. Both are always there, so no fallback branch can go wrong.
3. **Still working** -> just take the next action (a tool call). The stop hook only fires when you STOP, so mid-work turns never reach it.

**Never** end a turn with tag-less prose while the mission is incomplete. That is the ONLY thing that blocks - the hook re-invokes you with "continue working" for zero progress. If you have nothing to add and are not done, do not post: arm-and-tag (2) or take the next action (3).

**Residual-turn austerity.** The arm-and-tag turn (and any timeout re-arm) must be near-empty: the tag plus at most one short line. No status recap, no "waiting for it to settle", no restating what you armed. The transcript is the user's review artifact. The wait machinery's job is to be invisible in it.

## Phase loads

Entering a phase, Read its reference now. A rule that a hook or refusal does not enforce lives only there.

| Phase | Enter when | Read now |
|---|---|---|
| start | `fno do target start` printed the receipt | `references/init-state.md` |
| investigate | before the first source edit | `references/investigate-phase.md`, `references/boundary-reconcile.md` on STALE |
| build | the first commit | `references/phase-bodies.md` |
| validate | before any push | `references/ship-phase.md` |
| docs | `fno do docs surface --diff-base origin/main` prints a path | `references/docs-step.md`, `references/phase-bodies.md` |
| review | the final local HEAD is built | `references/phase-bodies.md` |
| ship and wait | `/fno:ship pr create`, a watcher, or the promise | `references/ship-and-promise.md`, `references/pre-promise.md`, `references/ship-phase.md` |

## Rare branches

Each fires on an argument or a state, never on a normal ready-node run.

| Branch | Trigger | Read |
|---|---|---|
| cancel, usage, flags, loop wrapper | `cancel`, `override`, a size word, `resume` | `references/usage-detail.md`, `references/size-profiles.md`, `references/flag-migration.md` |
| bg, batched | argument leads with `bg` or `batched` | `references/bg-and-batched-modes.md` |
| reconcile | `--reconcile <manifest>` | `references/reconcile-mode.md` |
| plan mode | approved Plan-Mode plan, attended | `references/plan-mode-frontdoor.md`, `references/plan-mode-backfill.md` |
| beastmode | `authority: full` | `references/beastmode-authority.md` |
| steps, follow-up fork, bare idea, design rung | argument or node state | `references/init-state.md` |
| resume, model fallback | `resume`; rate-limit error | `references/resume.md`, `references/model-fallback.md` |
| settings, manifest | config or manifest question | `references/settings.md`, `references/state-schema.md` |
| pipeline, stop hook, handoff | M/L run; stop-hook question | `references/pipeline-and-philosophy.md`, `references/completion-model.md`, `references/self-handoff.md` |
| multi-plan, kill criteria | multi-plan run | `references/multi-plan.md`, `references/phase-handoff.md`, `references/kill-criteria.md` |
| auto-merge, failure recovery | `auto_merge_approved: true`; repeated failure | `references/auto-merge.md`, `references/auto-merge-mechanics.md`, `references/failure-recovery.md` |

## Known Limitations and Deferred Work

- Sandbox enforcement can fail open on some hosts. See [LIMITATIONS.md](LIMITATIONS.md).
