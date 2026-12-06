# Usage Detail

**Load when:** the user invokes target with no arguments (interactive mode wizard), OR you need the full execution-mode comparison, OR you're explaining context lifecycle (interactive vs unattended).

## Interactive Mode (no args)

When invoked with no arguments, use AskUserQuestion wizard:

**Input type:**
1. **Idea** — describe, `/blueprint` will write the plan
2. **Plan by path** — you have a plan file or folder ready
3. **Pick from backlog** — run `/triage` inline and propose the top-ranked pending node from `~/.fno/graph.json` with rationale. Requires the `triage` skill.

For option 3, run the triage flow:

```bash
fno backlog triage context > /tmp/triage-ctx.json
# Spawn triage subagent to produce proposal JSON, validate it, then pick
# the first ready node (no open blockers, highest priority) as the top
# recommendation.
```

Present the top-ranked node via AskUserQuestion: `Tackle ab-xxx "Title" - {rationale}? [Y/n]`. On yes, exec `/target {plan_path}` for that node. On no, fall through to option 2 (manual plan-by-path selection).

Then collect: execution mode (subagent/main thread), PR strategy (one/separate), optional skips (external review, docs). Skip wizard entirely if arguments provided.

## Execution Modes Table

| Mode | Subcommand | Git | Agents | Best For |
|------|------------|-----|--------|----------|
| **Main Thread** | (none) | Same branch | Sequential in main | Small features |
| **Subagent** | `agent` | Same branch | archer via Task (foreground) | Medium features, parallel waves |
| **Worktree** | `fork` | Separate branches | archer in worktrees (background) | Multi-plan, git isolation needed |
| **Cross-Project** | `cross-project` | Per-project branches | Parallel per project per step | Multi-repo features |

### Subagent Mode (`agent`)

Dispatches to archer agents via Task tool (foreground). Main thread coordinates, sees failures immediately. Parallel execution within waves, all on same branch.

### Worktree Mode (`fork`)

Same archer agents, but each runs in background in separate worktree. Git isolation per plan (own branch/PR). Tradeoff: target workers can get stuck.

See [multi-plan.md](multi-plan.md) for worktree details.

### Multi-Plan Mode (`fork`)

Creates **separate worktrees and atomic PRs** for each numbered plan file:
- Requires `fork` subcommand + folder path
- Only processes `[0-9][0-9]-*.md` files (excludes `00-*`)
- Each plan gets its own worktree, branch, and PR
- Outputs `<promise>` only when ALL plans complete

See [multi-plan.md](multi-plan.md) for the detailed protocol.

## Context Lifecycle Modes

This skill runs in **interactive mode** — the stop hook keeps the session alive. For autonomous (walk-away) execution, run target unattended via the external loop wrapper (`scripts/run-target-loop.sh`).

| | Interactive (`/target`) | Autonomous (unattended) |
|---|---|---|
| Session type | Interactive terminal | Print mode (`-p`) |
| Context management | Stop hook keeps alive | External loop restarts fresh |
| Compaction strategy | Context monitor warns user | Never compacts — exits before limit |
| Human intervention | User types /clear at breakpoints | None — loop handles everything |
| Exit signal | `<promise>` only | `<promise>` OR `<restart>` |
| Cost profile | Higher (compactions) | Lower (cold starts only) |
| Best for | Watching/monitoring work | Walk-away, overnight, agents |

## Override Flags

Negation flags stay as `--no-*` flags on top of any size. See [flag-migration.md](flag-migration.md) for the complete list.

Common overrides:

| Flag | Effect |
|------|--------|
| `--no-docs` | Skip docs (already off in S) |
| `--no-external` | Skip external review (already off in S) |
| `adversarial` (positional) | Add adversarial challenge (already on in L) |
| `combo <name>` (positional, 2 tokens) | Route via a provider combo (Plan B). Validates the combo via `fno config accounts combos list`; sets `TARGET_COMBO=<name>` in the env so spawned loop and target subprocesses inherit the routing. Resolution priority (highest first): per-agent pin > skill modifier > env > settings active_combo > active provider. |
| `--no-browser` | Skip browser testing (already off in S, M) |
| `--no-ship` | Skip PR creation (work stays local) |

## Model Optimization

Opus stays inline for phases 1-4 (plan, execute, review, validate), and for a deliberate `/think` preceding them too, because:
- These need full conversation context and deep reasoning
- Cached input tokens (90% discount) make inline Opus cheaper than fresh agents
- 1M context window prevents freezing on long sessions

Ceremony phases (6-9) use cheaper models via spawned agents because:
- They don't need the parent's cached context
- Their tasks are self-contained with small, targeted input
- Fresh agents with 5-10K tokens of context work fine on Sonnet/Haiku
- Avoids the 200K freeze: keep agent context small, not the model choice

**When spawning ceremony agents, pass ONLY what the agent needs:**
- create-pr: branch name, commit log, PR template
- ship-docs: feature name, changed files, affected roles
- PR comment responses: review text, relevant code snippets

Do NOT pass full plan files or conversation history to ceremony agents.

## Moved from SKILL.md: usage, loop wrapper and rare-branch bodies

## Usage

```bash
# Size profiles (primary interface)
/target S "fix the login bug"            # small: do + PR, no ceremony
/target M "add user auth"                # medium: waves + docs + external
/target L "rebuild billing"              # large: everything including adversarial
/target "add user auth"                  # no size = medium (default)

# From existing plan or graph node
/target path/to/plan                     # default size (M)
/target L path/to/plan                   # override: run with full ceremony
/target M                    # graph node ID resolves to plan_path

# Execution modes (combinable with sizes)
/target agent "feature"                  # subagent dispatch
/target fork path/to/plans-folder/       # worktree isolation per plan
/target bg ab-A ab-B                     # dispatch-and-continue: ready node(s) as claude --bg /target workers, unsupervised (US5)
/target bg --all-ready                   # dispatch every ready, non-deferred node; planning session keeps going

# Modifiers
/target beastmode <node>                 # walk-away authority: decide judgment calls, never stall
/target beast <node>                     # same thing (also accepts a mobile-autocorrected "beast mode")
/target clean "feature"                  # run /simplify after execute
/target adversarial "feature"            # add adversarial challenge
/target auto-merge "feature"             # auto-merge after external approves (needs auto_merge.enabled or TARGET_AUTO_MERGE=1; the word alone grants nothing)
/target --no-merge "feature"             # disable auto-merge for this run (the flag is the sole carrier)
/target combo my-stack "feature"         # route via a provider combo (Plan B)

# Controls
/target --max-iterations 20 "feature"
/target --budget 25 "feature"
/target resume
/target cancel
```

For the full execution-mode comparison, interactive-mode wizard, override-flag table, and context lifecycle (interactive vs unattended), load [references/usage-detail.md](usage-detail.md).

| Subcommand | Name | Executor | Ceremony |
|------------|------|----------|----------|
| `S` / `small` | Small | do | Build + PR only |
| `M` / `medium` (or omit) | Medium (default) | `waves` | + external, docs |
| `L` / `large` | Large | `waves` | Everything: research, adversarial, browser, clean |

Load [references/size-profiles.md](size-profiles.md) for the full capability matrix and [references/flag-migration.md](flag-migration.md) for the override-flag list.

For walk-away / overnight execution, run target unattended via the external loop wrapper (`scripts/run-target-loop.sh`); fresh-context restarts are governed by `config.target.restart_after_n_turns`.

## Optional: external loop wrapper

For walk-away / overnight execution, drive this skill from a terminal via the external loop wrapper:

```bash
bash scripts/run-target-loop.sh path/to/plan/
```

The wrapper re-invokes the CLI until the session terminates (DonePRGreen, Budget, NoProgress, or Interrupted). The in-Claude-Code interactive experience remains the recommended default for walk-up feature work. Note: the legacy `fno loop` command is removed (step-5 group 3); `fno agent loop check` is the stop authority and `fno agent loop run` is the loop runtime.

## Process

### 0. Cancel / Override

If `cancel` is passed: run the `/fno:cancel-target` command (display current state, drop a session-keyed `.fno/.target-cancelled-final` tombstone, remove `target-state.md`, exit). The tombstone lets the orphan detector allow a clean exit instead of re-blocking. If no state file exists, report "No active session."

If `override <reason>` is passed: the operator-override machinery was removed in the control-plane collapse (no gates to bypass, no status field to flip). Override is no longer a supported subcommand. To close an off-ceremony session manually, touch `.fno/.target-cancelled` (which signals `Interrupted` to the loop-check command), then run `fno backlog done <node-id>` to mark the backlog node complete. Acknowledge this to the user and stop.

### 0a. Background dispatch (`bg`) and batched mode (`batched`)

**only if** the argument leads with `bg <node...>` / `bg --all-ready` (dispatch ready nodes as unsupervised `claude --bg /target` workers - each keeps an agent-view row and an attachable pane, so "unsupervised" not "headless") or `batched <node>` (a batch-lane member run on a shared branch): neither is a normal pipeline. Load [references/bg-and-batched-modes.md](bg-and-batched-modes.md) for the constrained flow before doing anything else.

### 0b. Reconcile mode (`--reconcile <manifest>`)

If ARGUMENTS carry a `--reconcile <manifest-path>` token, this is a **G4 de-stub pass** for a `contract` dependent whose blocker just merged (spawned by `fno backlog advance` / `backlog.reconcile_dispatch`). It is a constrained `/target`: pull main, run the executable drift gate (`fno do pr stub-manifest reconcile-validate`), de-stub + finalize + flip the EXISTING draft PR ready on authorize, or refuse (carveout + draft-held PR comment) on drift/missing-manifest. It never creates a new PR and never merges. Load [references/reconcile-mode.md](reconcile-mode.md) for the full contract before proceeding.

### 3f-pm. Plan Mode Front Door (Mode 1, Claude Code only)

**only if** a Claude Code native Plan-Mode plan was just approved AND the run is attended: after init and before preflight, back-fill the approved native plan into an executable one. This whole step is a no-op on CLIs without the capture hook, in any unattended / headless run, and whenever no fresh sidecar exists - so `/target` behaves exactly as today there (US4). Full procedure (detection results, backfill adapter, synthesize-validate-confirm): [references/plan-mode-frontdoor.md](plan-mode-frontdoor.md).

## Model Fallback (Interactive)

If the API returns a rate-limit or overload error during execution, present the user with wait/switch/pause options via AskUserQuestion. See [references/model-fallback.md](model-fallback.md).

## Resume

```bash
/target resume   # Continue from target-state.md
```

Reads state, skips completed steps, continues from last position. After every resume, re-read `project.vision` and `project.goals` from config.toml — context lost during compaction is reconstructed there. See [references/resume.md](resume.md).

## Settings

Configuration lives in `.fno/config.toml` (project-local) with `~/.fno/config.toml` as global fallback. The full schema (project topology + execution defaults + worktree config + autonomous defaults) is in [references/settings.md](settings.md).

## Other references

Reached by name from a phase or a failure, not by a table row: [agent-mcp-config.md](agent-mcp-config.md), [blocked-reasons.md](blocked-reasons.md), [iteration-loop.md](iteration-loop.md), [metrics.md](metrics.md), [postmortem.md](postmortem.md), [verification-patterns.md](verification-patterns.md).
