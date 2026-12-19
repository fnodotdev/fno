<!-- style-exception: mechanical command rename preserves pre-existing prose -->
# Initialize State (Steps 1-3f)

**Load when:** starting a fresh target run (Step 1 onwards). All steps run sequentially before pipeline execution.

This reference covers config load, state initialization, input-type detection, cross-project detection, Linear auto-detection, plan validation, discovery gate, pre-execute checkpoint, and kill-criteria check.

## Step 1: Load Workspace Config (MANDATORY)

Check for `config.toml` in `.fno/` (project override) or `$HOME/.fno/` (primary). Extracts: `worktree_base`, testing auth shortcuts, project gotchas. Store config path and current project in target-state.md. If not found, cross-project features are disabled.

## Step 1b: Load Project Config (AUTO)

Source `scripts/lib/config.sh` and apply defaults for any unset flags:

- `expertise` → `get_config "expertise" ""`
- `max_iterations` → `get_config "max_iterations" "40"`
- `no_external` → `config_is_true "no_external"`
- `no_docs` → `config_is_true "no_docs"`
- `no_browser` → `config_is_true "no_browser"`
- `no_how_to` → `config_is_true "no_how_to"`
- `no_clean` → `config_is_true "no_clean"`
- `no_ship` → `config_is_true "no_ship"`

CLI flags always take precedence over config values.

## Step 1c: Resolve Size Profile (AUTO)

After loading config, resolve the size profile:

1. Check arguments for `-S`, `-M`, or `-L` (mutually exclusive, last wins)
2. If no size flag: read `default_size` from config.toml (`get_config "default_size" "M"`)
3. Load [size-profiles.md](size-profiles.md) and apply the resolved profile's flag template
4. Individual CLI flags and config values override profile values (CLI > config > profile > size default)

The size profile sets the base values for all toggles. Individual flags then override specific toggles on top. For example, `M adversarial` starts with the Medium profile and adds adversarial.

**Executor resolution:** If the resolved profile sets `executor: do`, invoke `/execute` instead of `/execute waves` for the execute phase. This is the key behavioral difference between Small and Medium/Large.

**Plan resolution:** If the resolved size is Small and `input_type == idea`, invoke `/blueprint quick` instead of `/blueprint` for the plan phase. Small features get a single-file plan that feeds into `/execute`. Medium and Large get the full folder plan.

**Skip flag provenance (ENFORCED):** Flags are set by (in priority order):
1. CLI flags (`--no-external`, `--no-docs`) and positional modifiers (`adversarial`, `clean`)
2. Project config (`.fno/config.toml`)
3. Size profile (from resolved -S/-M/-L)

**FORBIDDEN:** Setting skip flags to `true` based on your own judgment (e.g., "this project doesn't need docs" or "no external review needed"). If no CLI flag, config, or size profile sets it, the phase MUST run.

## Step 1c-blast: Blast-Radius Modulation (AUTO, opt-in)

When `config.target.blast.enabled: true` and the input is a plan or node with a File Ownership Map, `fno do target init` reads blast radius before writing the immutable manifest. It checks the plan's touched paths and adjusts the size from Step 1c. This runs inside the command with no LLM call. Tell the agent that `target_size` can differ from the user's size or the default. The command prints an announce line to stderr.

- **high blast** (touched surface matches the blast map: the loc-ratchet control-plane globs plus a general auth/migrations/sql/infra/billing list, extended by `config.target.blast.high_blast_globs`) → ceremony is **floored at `M`**, non-overridable downward even over an explicit `S`. Announce: `blast: high (<matched-path>) -> floor M ...`.
- **low blast** (known paths, no matches) **and no pinned size** → **downgraded to `S`** (do + PR, fast path).
  - Never downgrade an explicit user size. Announce: `blast: low -> fast path S ...`.
  - When `config.target.blast.downgrade: false`, suppress the downgrade. This is safety-only mode: size can rise, never fall.
- **unknown** (empty/unparseable map, classifier error, or `fno do target blast-check` failure) → **no change**, fail-safe to the Step 1c size. A blast read never blocks init.

Disabled (the default) is byte-for-byte the pre-feature behavior. Inspect a plan's verdict directly with `fno do target blast-check <plan>` (prints `{verdict, matched_paths, reason}`; `--quiet` for the bare token).

## Step 2: Initialize State

First, invoke the init helper with an explicit trigger so the state file is created (if missing) with fresh provider capability detection and scratchpad scaffolding. The helper is guarded: it only acts when `TARGET_START=1` is set, which prevents ambient tool uses from spawning stub state files in unrelated projects.

Pass `TARGET_INPUT` and (if the input is an existing plan path) `TARGET_PLAN_PATH` in the same invocation. The helper writes them into the initial state file so the stop hook's stub detector never mistakes a just-starting target for an abandoned empty state.

Also pass `TARGET_SIZE` (the size resolved in Step 1c - `S`, `M`, or `L`) so the helper renders the live skip-flag block and the `skip_flags_initial` provenance snapshot from the same source. This is REQUIRED for the snapshot to match the resolved profile; without it, the snapshot freezes to the legacy `M`-shaped defaults and the drift detector will block any later phase-skip the size profile actually requires (the failure mode that produced the BLOCKED-reject loop in inbox msg-b5312b / PR #500).

Pass `--beastmode` / `--beast` (or `TARGET_BEASTMODE=1`) when the invocation carried the `beastmode` / `beast` modifier, so init stamps `authority: full`. Without it the field is absent and the session keeps the default stop-and-ask posture. See [SKILL.md §Authority](../SKILL.md#authority-the-beastmode-grant).

Pass `--steps` to `fno do target init` when the invocation carried the `steps` / `ordinary` / `regular` modifier, or a trailing `--steps` token, so init stamps `turn_mode: steps`. Only the literal `steps` stamps; the other two are input synonyms. Without it the field is absent and the run keeps the looping stop-gate default. In steps mode the stop hook allows each stop without releasing the claim or finalizing, so an outer skill advances the run one instructed step at a time.

Per-flag CLI overrides from Step 1c (e.g. `--no-docs`) can be layered on top via `TARGET_NO_EXTERNAL`, `TARGET_NO_DOCS`, `TARGET_NO_SHIP`, `TARGET_NO_BROWSER`, `TARGET_NO_CLEAN`, `TARGET_NO_HOW_TO`, `TARGET_NO_MEMORY` (any of `1` / `true` / `yes` to set the flag, empty / unset to keep the profile default).

```bash
TARGET_START=1 \
TARGET_INPUT="{user-input}" \
TARGET_PLAN_PATH="{plan-path}" \
TARGET_SIZE="{resolved-size-S-M-or-L}" \
bash "${CLAUDE_PLUGIN_ROOT}/hooks/helpers/init-target-state.sh"
```

Then read or overwrite `.fno/target-state.md` with the session-specific fields below. If a prior `status: COMPLETE` or `status: BLOCKED` file exists and you are starting a new run (not resuming), delete it before writing the fresh state so the helper does not short-circuit. See [state-schema.md](state-schema.md) for full schema.

> **Note :** The example below shows a PRE-WEDGE manifest. The current manifest has no `status`, `current_phase`, `iteration`, or `completion_gates`. See `references/state-schema.md` for the current field list.

```yaml
---
# PRE-WEDGE FORMAT - for historical reference only
input: "Add AI chat feature"
input_type: idea | plan
execution_mode: main | agent | fork  # How to dispatch tasks
status: IN_PROGRESS           # removed in
current_phase: think          # removed in
iteration: 1                  # removed in
mode: interactive              # interactive | autonomous
---
```

## Step 3: Detect Input Type

First resolve any graph-ID argument via the shared helper so `ab-xxxxxxxx` is transparently swapped for the node's `plan_path` before input-type detection:

```bash
source "${SKILL_DIR}/scripts/lib/graph-resolve.sh"
input=$(resolve_arg "$input")
```

`resolve_arg` echoes non-ID arguments (paths, descriptions) unchanged and soft-fails on unknown IDs (stderr warning + echo arg as-is), so downstream detection stays identical whether the user supplied an ID, a path, or a feature description.

```bash
if [[ -f "$input" ]] || [[ -d "$input" ]]; then
  input_type="plan"   # Skip think/blueprint phases
  plan_path="$input"  # Set plan_path for artifact archival
else
  input_type="idea"   # Run full pipeline
  plan_path=null      # Set after /blueprint creates the plan
fi
```

**IMPORTANT:** Update `plan_path:` in target-state.md whenever the plan directory is known:
- For plan input: set immediately from the input argument
- For idea input: set after `/blueprint` creates the plan directory

`fno agent loop finalize` uses `plan_path` to stamp the plan frontmatter on ship. Session-state files (HANDOFF.md, SUMMARY.md, STATE.md, target-state.md) are transient and are NOT archived. The durable record is the plan frontmatter stamp, the run rows, git history, and any beastmode COMPLETION.md ledger.

## Step 3a: Cross-Project Is Retired (migration shim)

The `scope: cross-project` parallel-worktree pipeline has been removed.
There is no longer a cross-project detection step that forks a separate
pipeline. A session works only in its own project; multi-repo features are
modeled as one backlog node per project (linked by `blocked_by`), each
shipping its own PR. See the "CROSS-PROJECT IS RETIRED (migration shim)"
section in SKILL.md.

`fno do target init` still persists `cross_project: false` by default (the
manifest schema field is retained for back-compat with already-stamped
legacy plans, whose graduation timing `fno agent loop finalize` still honors).
A legacy plan carrying `scope: cross-project` (or a `cross-project`
subcommand) sets `cross_project: true`; that no longer forks the pipeline,
it only triggers the SKILL.md deprecation warning + spawn-into-project
routing.

## Step 3b: Linear Ticket Auto-Detection (if linear plugin installed)

For plan inputs: find `00-INDEX.md`, check for `linear:` field. If the linear plugin is installed and the field is missing, auto-create via `/linear --from-index`. Store `linear_ticket` and `linear_url` in target-state.md. If the linear plugin is not installed, skip this step.

## Step 3c: Pre-Execution Plan Validation (MANDATORY for plan inputs)

If `input_type == plan`, run the plan validator before spending tokens on execution:

```bash
bash "${CLAUDE_PLUGIN_ROOT}/scripts/validate-plan.sh" "$PLAN_DIR"
```

**On ERROR:** STOP. Report the validation errors. Do NOT proceed to /execute. The plan needs fixes first.

**On WARN:** Log warnings in target-state.md under `## Plan Validation Warnings`, then proceed.

**On PASS:** Proceed to /execute.

**Why here and not just in /blueprint?** Plans can be:
1. Created by `/blueprint` (validated at creation)
2. Written manually by the user
3. Created in a previous session
4. Modified after creation

Running validation at execution time catches all four cases.

## Step 3d2: Discovery Gate (idea input only)

When `input_type == idea`, run the discovery protocol before plan to surface unknowns before planning. This is the most important touch point - it prevents target from silently assuming its way through ambiguity. `/think` is NOT a step here (operator ruling): it is a research command outside the delivery path, never an automatic prerequisite. When no prior `/think` doc exists, the discovery protocol (and `/blueprint` after it) self-grounds via `fno do think inspect`.

```
DISCOVERY GATE -> plan -> execute -> review -> ship
```

Load the protocol: `${SKILL_DIR}/../blueprint/references/discovery-gate.md`

| Mode | Condition | Discovery behavior |
|------|-----------|-----------------------|
| Interactive, idea input | (default) | Ask 3-5 questions, wait for answers |
| Autonomous, idea input | `mode: autonomous` | Self-answer from context, log assumptions |
| Any mode, plan input | `input_type: plan` | Skip (plan already exists) |
| Small size | `-S` | Skip (too lightweight for ceremony) |

For autonomous mode, self-answers are written as an `## Assumptions` section in target-state.md so the human can audit what target decided on its own.

**Skip detection:** If /think already produced a design doc with a `## Discovery` or `## Assumptions` section, skip this step. Check `scratchpad_path/think-findings.md` for these sections.

Update target-state.md:

```yaml
discovery:
  status: pending | answered | self_answered | skipped
  questions: []     # the questions asked
  answers: []       # human or self-generated answers
  skip_reason: null  # "plan_input" | "small_size" | "think_already_ran"
```

## Step 3e: Create Pre-Execute Checkpoint

Before invoking `/execute waves`, create a git checkpoint so we can rollback if execution fails repeatedly:

```bash
source "${CLAUDE_PLUGIN_ROOT}/scripts/lib/checkpoint.sh"
CHECKPOINT=$(create_checkpoint "execute" "${CURRENT_WAVE:-0}")
```

Update target-state.md checkpoint section:
```yaml
checkpoint:
  latest_ref: stash@{0}              # from CHECKPOINT output
  latest_name: target-checkpoint-execute-wave-0
```

If `create_checkpoint` returns `:clean` suffix, no changes to stash - skip checkpoint tracking update.

## Step 3f: Kill Criteria Check (AUTO, every iteration)

Evaluate the plan's `kill_criteria:` block before executing the pipeline. If any predicate fires, emit `<aborted reason="{name}">` and stop - the stop hook treats `<aborted>` symmetrically to `<promise>`: clean exit, state archive, ledger entry tagged `aborted`.

```bash
PLAN_PATH=$(sed -n 's/^plan_path:[[:space:]]*//p' .fno/target-state.md 2>/dev/null | head -1 | tr -d '"')
if [[ -n "$PLAN_PATH" && -f "${CLAUDE_PLUGIN_ROOT}/scripts/lib/kill-criteria.sh" ]]; then
    source "${CLAUDE_PLUGIN_ROOT}/scripts/lib/kill-criteria.sh"
    if ! KC_OUT=$(check_kill_criteria "$PLAN_PATH"); then
        FIRED_LINE="${KC_OUT#KILL_CRITERIA_FIRED }"
        KC_NAME="${FIRED_LINE%%|*}"
        KC_REASON="${FIRED_LINE#*|}"
        echo "target: kill_criteria fired — $KC_NAME: $KC_REASON" >&2
    fi
fi
```

Evaluator is backward compatible: plans without a `kill_criteria:` block return exit 0 (no abort). Malformed predicates log WARN to stderr and are skipped (never abort on an unparseable criterion).

When an abort fires, the agent's user-facing text MUST include the literal tag `<aborted reason="{name}">MISSION ABORTED: {reason}</aborted>` in place of the `<promise>` tag. Do NOT output BOTH tags - if both appear, the stop hook treats the abort as winning (safer default) and logs the ambiguity.

See [kill-criteria.md](kill-criteria.md) for predicate syntax and examples.

## Moved from SKILL.md: start phase and run modes

**Enter the worktree after the receipt (harness step, do this before implementing).** The `fno do target start` receipt names a `worktree:` path and ends with a `cd <path> to continue` line. A shell `cd` does not persist across tool calls. Prefixing every later command with `cd <worktree> &&` is the failure this step prevents. Instead call the harness **EnterWorktree** tool with `path` set to that receipt worktree line. The session then runs from inside the worktree and every file edit is worktree-relative. This is location-agnostic. Any path in `git worktree list` is enterable on first entry. It works the same for a configured `worktrees_base`, the deprecated conductor base, or the harness-native `.claude/worktrees/` default. Never hardcode a base path, read it from the receipt. Two caveats apply. **ExitWorktree never removes a path-entered worktree.** It only returns you to the launch dir, and removal is `scripts/setup/archive-worktree.sh`'s job. After entering, **same-session switches to another worktree are restricted to `.claude/worktrees/`**. That is irrelevant for a one-node session. Trying to hop worktrees mid-run is the only surprise.

**Pass a `--no-merge` flag from the invocation through to `fno do target start` (or to `fno do target init`).** The flag is the sole prose-level carrier of a refusal. `start` resolves its argument to a bare node id before calling init, and the fold reads no free text. A `no-merge` word in the argument sets nothing. There is deliberately no `--auto-merge` twin: granting stays on config / `TARGET_AUTO_MERGE`.

If the invocation carries a leading `steps`, `ordinary`, or `regular` word or a trailing `--steps` token, run steps mode. It is a non-looping target an outer skill advances one instructed step at a time. The driver passes `--steps` to `fno do target init`, which stamps `turn_mode: steps` on the manifest. Only the literal `steps` stamps. The other two are input synonyms. The stop gate allows every stop, class `steps-mode`, without releasing the node claim. It does not finalize, so state survives for the next step and the loop-check never runs. The seed resolver whose port was once owed here died with the Python module that held it. A fresh handoff of a steps-worded command resolves through the driver's own pass-through.

- If you are already inside a worktree, `fno do target start` is a no-op there. It reports `already isolated` and `nothing created`. Run `fno do target init --input "<original arg>"` instead. Add `--plan-path <path>` for a plan and `--no-merge` for the refusal posture. `start` is the cold-start-from-canonical command. `init` writes the manifest, claims the node, and prints the orienter.
- **Follow-up work beyond an existing PR (node in_review):** run `fno do target start "<node> <one-sentence scope>"`. The binding check files a child node with that scope as its details, and start goes on with the child. The child gets the branch, claim, manifest and `Fixes` line, and the parent stays open. A bare `start <node>` on such a node refuses and names this form. An init that prints `target binding: FORKED` exits 3 and names `fno do target start <child> --no-merge`. Run that line. Never retry the parent, set `TARGET_ALLOW_IN_REVIEW`, or edit state to get past it.
- If you were handed a bare idea (no plan) on opus, fable, gpt-5.6-sol or gpt-6-astra, run `/blueprint "<idea>"` directly, then implement. On any other model (glm, for one) run no `/fno:blueprint`: a blueprint decides everything downstream and D1065 keeps it off cheaper models. Write the ask as short checkable lines and the unknowns on the node with `fno backlog note`, then build (D1338 lets a low node carry its own small plan). If the work turns out to be high difficulty, raise the band with `fno backlog update <node> difficulty=high`, emit `<help class=missing-prereq>` naming the architect step (`/fno:blueprint subagent <node>` from a lead), write no plan, and stop. The remainder of this bullet is for the blueprint-capable session. `/think` is a research command outside the delivery path (operator ruling), never an automatic prerequisite to `/blueprint`. `/blueprint` self-grounds a bare idea through its own discovery gate ([references/discovery-gate.md](../../blueprint/references/discovery-gate.md) in the blueprint skill). That gate runs `fno do think inspect` for a receipt and asks its own unknowns. It does not require a `/think` doc. When a question needs deeper investigation than the receipt gives, run `/think` first, as a deliberate choice.
- If the node's rung is `design`, run `/blueprint <plan_path>` FIRST, then implement. A plan IS bound, but its frontmatter still reads `status: design`. It is a `/think` doc never blueprinted. A bound `plan_path` alone does NOT mean the plan is executable. `/blueprint` appends the Execution Strategy and flips the doc to `ready`. Skipping it here builds off a design doc that has no execution plan. Autonomous selection never hands you this rung (it is gated). Only a human naming the node reaches it. That IS the consent to carry it through.
- If `$TARGET_BRIEF` is set in the environment, read it as extra mission context. A dispatcher passed a per-node brief via `dispatch_brief` (US3). It holds the scope/"why" the dispatcher wanted this worker to carry. It is plain text (capped at 8 KB). It travels via env, never the command line. Treat it as guidance for this node, not as a command to execute.
- If the run carries `authority: full`, a judgment call that otherwise emits `<help>` and stalls is decided and recorded instead. It is invoked as `/target beastmode` and surfaced on the `attended` line of `fno do target status`. See [references/beastmode-authority.md](beastmode-authority.md).

- If dispatching nodes to run unsupervised (`bg`) or running a batch-lane member (`batched`), see [references/bg-and-batched-modes.md](bg-and-batched-modes.md).

### 1-3f. Initialization

The full initialization sequence lives in [references/init-state.md](init-state.md). It loads workspace config, project config, size profile and init state. It detects the input type, cross-project work and Linear. Then it runs plan validation, the discovery gate, the checkpoint and the kill criteria.

Quick summary:
- **HARD-GATE (location), resolved from policy, never asked:** Before invoking `init-target-state.sh`, consult the shared location verdict. It is the SAME one `/execute`, `/fix`, and the SessionStart heads-up use, so there is no per-skill drift:

  ```bash
  PLUGIN_ROOT="${CLAUDE_PLUGIN_ROOT:-${CODEX_PLUGIN_ROOT:-$(cat "$HOME/.fno/install/plugin-root" 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null)}}"
  LOC_HELPER="$PLUGIN_ROOT/hooks/helpers/check-impl-location.sh"
  [[ -f "$LOC_HELPER" ]] && bash "$LOC_HELPER" || echo "verdict=ok"
  ```

  On `verdict=canonical-protected` in the output, run `fno do target start <node>`. That verdict means you are on the canonical checkout's protected branch, where sibling terminals share `.fno/`. Continue the pipeline from the `worktree:` path in its receipt. This holds for attended and unattended runs alike, so there is nothing to ask. `/target <node>` is itself the consent. Worktree-first is principle 0. `.claude/rules/worktrees.md` is the single place that settles where the worktree goes. `fno do target start` is the documented one-command cold start (worktree off `origin/main`, no hand-rolled `git worktree add`, no hardcoded base path). It is exactly what a canonical-protected verdict calls for, and it never prompts. The helper emits no attendance signal. It runs before `fno do target init` (the only thing that resolves attendance). A branch on attended-vs-unattended here has no machine input to branch on, so resolve unconditionally instead of asking.
  - **Refusal backstop:** `init-target-state.sh` itself refuses a canonical-protected branch and prints the worktree / `git checkout -b feature/<slug>` / `TARGET_LOCATION_OK=main-acknowledged` options. See backlog.
- **MANDATORY:** Bootstrap the session with `fno do target init --input "<original arg>"` (add `--plan-path <path>` for plan inputs). This discoverable command wraps the canonical `hooks/helpers/init-target-state.sh` (with `TARGET_START=1` + `TARGET_INPUT`/`TARGET_PLAN_PATH`). It records the `owner_cwd` worktree binding and REFUSES to write a stub. Do NOT substitute `fno do state init`. It writes an empty stub the stop hook archives (and redirects you here). If `fno` is unavailable, run `hooks/helpers/init-target-state.sh` directly with `TARGET_START=1` and `TARGET_INPUT` set. This is a DEGRADED path, and the degrade is not free. The wrapper does eight things the script does not do on its own. The script now delegates two of them back to `fno`, leaving six genuinely uncovered. All eight are listed so the cost is stated once where you decide to take it:

  | Wrapper-only behavior | Covered on the direct path |
  |---|---|
  | `config.review.reviewers` capability refusal | yes - the script calls `fno do target check-review-gate` |
  | `config.review.github_apps` reachability refusal | yes - same call |
  | `TARGET_BEASTMODE` scrub (never self-grant from an inherited env) | **no** - set it explicitly, see below |
  | retro-triage dispatch preflight | **no** |
  | blast-radius size modulation | **no** |
  | node -> `plan_path` back-fill | **no** |
  | `TARGET_UNATTENDED` derived from `FNO_AGENT_SELF` / `FNO_BG` | **no** |
  | `--no-merge` carrier | **no** |

  The script shells back to `fno` for the two review refusals, so they are covered. If `fno` is genuinely absent rather than merely unwrapped, it prints a note saying the capability gate was not checked and proceeds. That is the honest limit. The verdict tables are Python, so a truly `fno`-free bootstrap cannot run them at all. On this path you MUST also set `TARGET_BEASTMODE` explicitly. If the invocation carried the `beastmode` / `beast` modifier, set it to `1`. Otherwise leave it empty. The helper reads the bare env var and cannot tell an explicit grant from one inherited from an ancestor shell or a spawning parent. `fno do target init` scrubs that for you, and this path has no such scrub.
- **`fno do target init` owns the node claim. Do NOT claim it yourself.** Init acquires `node:<id>` via `fno agent claim` (TTL-anchored to the durable session PID). On success it records `target_claim_key`/`holder`/`ttl` in the manifest. A `note: legacy graph-claim skipped (non-fatal)` line is EXPECTED and is not a failure. The authoritative `fno agent claim` runs right after it. Never run `fno agent claim acquire` manually to "fix" it. A claim from a transient shell PID dies instantly and goes `stale`, clobbering init's good claim. To confirm, run `fno agent claim status node:<id>`. Check that the live `holder` equals your own session_id (`fno whoami` prints it). Do NOT trust the `target_claim_*` manifest fields for this. They are an init-time SNAPSHOT and can lie after the supervisor PID is respawned. The live lockfile holder is the only ownership truth. A `suspect` state (TTL-unexpired but dead pid) still belongs to your session. It is never up for grabs.
- If the bound plan carries `join: auto`, init hands out the remaining tasks. The native probe is `fno backlog join width <plan>`. The dispatch command is `fno backlog join <node>`. If the plan carries `join: manual`, no automatic join runs. Manual is the default. A person or titled lead runs `fno backlog join <node>` for the remaining waves. Exit 2 names no live node claim. Exit 3 names width one. Exit 4 names no usable plan. Exit 5 names an existing join. Each refusal is nonfatal to init. The joiner contract is in [execute waves](../../execute/references/waves.md).

- **Rulings govern the run from init.** Obey rulings in the stage block and the plan's `## Gate records` `decisions_acknowledged` entries. Never re-derive or re-ask them.
  - Challenge unsupported directives from the user or lead once.
  - Name the alternative and each side's cost. Follow the answer.
  - A second challenge on the same subject in one session violates this rule.
- For every plan input, run `validate-plan.sh` against the resolved plan file or folder, including single-file quick plans.
- For idea inputs, run the discovery gate before /blueprint.
- Evaluate the plan's `kill_criteria:` block every iteration (see [references/kill-criteria.md](kill-criteria.md)).

### 3g. Preflight Check (MANDATORY unless --skip-preflight)

After `init-target-state.sh` completes and before any pipeline phase fires, run the environment preflight:

```bash
if [[ "${TARGET_SKIP_PREFLIGHT:-0}" != "1" ]]; then
  bash "${SKILL_DIR}/scripts/preflight/run-checks.sh" || {
    PREFLIGHT_EXIT=$?
    # Touch the cancel sentinel so the loop-check command terminates with Interrupted.
    touch .fno/.target-cancelled
    echo ""
    echo "preflight failed: one or more environment checks failed."
    echo "Fix the issues listed above, then re-run /target."
    echo "To skip preflight (not recommended): /target --skip-preflight \"...\""
    echo "<promise>MISSION BLOCKED: preflight failure - fix environment checks then re-run</promise>"
    exit 0
  }
fi
```

**Override:** Pass `--skip-preflight` to bypass (not recommended - blocks surface real problems): `/target --skip-preflight "my feature"`. A skip is recorded in target-state.md, so it is auditable.

**What gets checked:** See [references/preflight-checks.md](preflight-checks.md) for the full check catalog (working tree clean, branch state, deps installed, auth valid, disk space). Checks that produce `warn` or `unknown` do not block - only `fail` status blocks.

### 3h. Phase Handoff Artifacts (best-effort)

**Flat single-file plans skip `ph_write` entirely** - it is scaffolding a one-shot change never misses (G4). For a multi-phase run only, each phase can write a small structured artifact and read the prior phase's. A transition then has a clean handoff without reconstructing context from the full transcript. It is best-effort, never a gate: `loop-check` never reads these, so a missing artifact never blocks completion. [references/phase-handoff.md](phase-handoff.md) holds the helper, per-phase write/read schema, prior-phase map, and concurrency note. If the run spans phases, load it. Otherwise skip it.

## Moved from SKILL.md: runs that owe no PR

When a run owes no PR, see [Runs that owe no PR](https://github.com/fnodotdev/fno/blob/main/docs/architecture/unified-loop.md#runs-that-owe-no-pr) for the init flag, plan gate, completed-node rule, and delivery evidence path.
