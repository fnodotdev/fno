# How-to: create a peer agent with `fno agent spawn`

`fno agent spawn [--name <n>] [--harness <h>] "<prompt>"` creates a new peer agent. The prompt is the trailing positional. The agent name is minted unless `--name` supplies one. Spawn flags ride before the prompt: every token after the prompt is harness argv, never parsed. It is the creation half of the de-overloaded command pair from the cross-agent message bus epic: **`spawn` creates, `ask` messages**. An `ask` to a name that does not exist errors with exit 16 ("spawn it first") instead of silently creating - see [fno-agent-ask-followup.md](fno-agent-ask-followup.md) for the messaging half.

Use this guide when an orchestrator (script, LLM session, CI job) needs to launch a worker agent and capture a machine-parseable receipt.

## Prerequisites

- `fno` CLI installed, with the compiled `fno-agent` binary.
- The CLI of the harness you want, on `$PATH` and signed in.

## The axes: harness and route

A spawn picks two fno-owned axes. Confusing them is the mistake this surface exists to prevent.

| Axis | Flag | Short | Values | Means |
|---|---|---|---|---|
| **harness** | `--harness` | `-H` | `claude`, `codex`, `opencode`, `muse` and [the rest of the roster](../harnesses/command-matrix.md) | The CLI **binary** to launch. |
| **route** | `--route` | - | `vendor/model` (`zai/glm-5.3-flash[1m]`), `vendor,model`, or a declared lane name | The model **vendor and model**, one string. |

`--harness` defaults to the invoking harness, then `claude`. `--route` names the vendor and model in one string. `--provider`/`-P` is a tombstone and exits 2. The message: "was split at the axis rename: the CLI binary is `--harness/-H`; a model vendor is only routable at spawn via the lane template."

The harness-native flags (`--model`, `--effort`, `--permission-mode`) pass through to the harness (D2276). They are shorthand for the same flag behind it, not fno axes.

Two shorts moved. `-H` takes a harness value. It used to mean headless. `-p` now means headless, mirroring the harnesses' own one-shot short (`claude -p`). A one-shot is `--headless`, `-p`, `--once`, `-o`, or `--as headless`.

```bash
fno agent spawn --name worker --harness codex "fix the failing test"         # binary only
fno agent spawn --name worker --model opus "fix the failing test"            # harness-native model (shorthand passthrough)
fno agent spawn --name worker --route zai/glm-5.2 "fix the failing test"     # routed
```

## The default substrate

A spawn with no `--as` seats a **thread**. Thread is the persistent lane: closing a view never ends the worker. Nothing opens a pane by accident. A placement flag (`--workspace`, `--split`, `--tab`, `--from`) opens a portal onto the thread. Three inputs refuse and name `--as pane`. The first is `--at`. The second is a `--` fence token the thread lane cannot carry. The third is a harness with no thread lane.

## Routing a worker to another vendor

`--route <vendor>/<model>` (or `vendor,model`, or a declared lane name) points a claude worker at a different model endpoint. The vendor must be a known `model_routing.providers` record with a resolvable key. An unknown, non-anthropic-compatible, or keyless vendor is refused before anything spawns, so the node stays dispatchable.

```bash
fno agent spawn --name glm-worker --as thread --route zai/glm-5.2 "fix the failing test"
```

Routing is claude-only and reaches the `thread` and `headless` substrates only. The route is applied by writing a `0600` claude `--settings` file and passing `--settings <path>`. The claude daemon forks the session's serving process and drops per-spawn `ANTHROPIC_*` env before the first model request. A settings file is read by the session process itself, so it survives that fork. `pane` is not a routed lane and is refused rather than silently running the primary model.

## Persistent claude peer (plain spawn)

```bash
fno agent spawn --name frontend-worker --harness claude "/target --no-merge"
```

This shells `claude --bg --name frontend-worker <message>` (the subscription lane - never `-p`/`--bare`, which would move billing to the API-credit pool and strip hooks). The peer persists; follow up later with `fno mail ask frontend-worker "..."`.

stdout is exactly one compact JSON receipt line:

```json
{"name": "frontend-worker", "short_id": "7c5dcf5d", "harness": "claude", "status": "live"}
```

A claude thread reads `live` only after claude records the prompt as `intent` in its job state (`~/.claude/jobs/<short_id>/state.json`). If that record does not appear, the receipt reads `"status": "spawning"`, adds `"seed": "unverified"`, and adds a `seed_unverified` reason that names the file it read. The spawn still exits 0.

A claude thread spawn with no message is refused before launch. Claude starts that session with no prompt, and it waits for one forever. Reviving an existing row is `fno agent session resume <name>`: the spawn `--resume` fork door is retired.

Pipe it: `fno agent spawn --name w1 -H claude "task" | jq -r .short_id`.

## Codex and gemini lanes

Plain `spawn` defaults to the thread lane. Each harness seats that lane under its own contract in `crates/fno-agent/src/harness_capabilities.toml`.

A codex thread lives on the shared `codex app-server daemon`. It survives mux death and daemon-lane death, and resumes with `fno agent session resume`. The pane lane seats through the codex pane arm. The headless lane runs one-shot `codex --exec`. All three codex doors pass a `--dry-run` probe.

A codex pane receipt that says `seed: unattempted` means the task was not delivered: fno found no Codex session in the pane, so it sent nothing. Read the pane with `fno mux pane read <pane_id>`, close it, and remove the row with `fno agent session rm <name>`. Then spawn again with `--as thread`.

A gemini thread is refused: `the gemini thread lane is not seatable; add --as headless`, exit 2. A gemini pane is refused on a real spawn. The Gemini CLI was deprecated 2026-07-27. Google's successor is Antigravity. Spawn agy instead. Because the dry run exits before lane seating, a gemini `--dry-run` pane probe still answers exit 0. Only the headless one-shot lane runs a gemini job. `--once` lands there too.

## Place a pane in a mux workspace

A worker in a pane can join an existing mux workspace and tile beside another pane. Name the pane shape with `--as pane`:

If a pane exits before binding, spawn returns nonzero and writes no registry row. The error includes its exit result and final screen output.

```bash
fno agent spawn --name helper \
  -H codex --as pane --workspace helpers --split right "fix the failing test"
```

Without `--as pane`, the same flags start a thread and open a portal. See [Place a thread through a portal](#place-a-thread-through-a-portal---portal).

`--workspace` (short `-s`) selects a workspace by the same visible name shown in the mux sideline. `--split` (short `-x`) accepts `left`, `right`, `up`, or `down`. Omit it to create a new tab in that workspace. Omitting both options preserves the cwd-routed new-tab behavior. Placement does not change the worker's cwd. The command refuses these options for `headless` and `cloud`, which have no mux geometry.

The workspace does not have to exist first: the first placement into a name creates it, so there is no separate create step. A blank name is an error rather than a silent fall back to the default.

Migrating an older command: `--squad` is a hidden deprecated alias for `--workspace`.
It still resolves, and `--workspace` wins when both are passed, whatever the order.
Rewrite the flag anyway; passing both is just a half-finished migration.

The lower-level equivalent avoids option punctuation entirely: `fno mux pane run workspace reviews split right echo ready`. It also accepts `--workspace` / `-s` and `--split` / `-x`.

It behaves the same as the option form on the two things worth knowing: an absent named workspace is created rather than refused, and a split that would make a pane too small falls back to a fresh tab rather than failing. Both refuse a blank name, and both refuse an ambiguous one (two or more matches, never a silent pick). Neither leaves a child process or a half-applied layout behind on a refusal.

Note this non-strict fallback is exactly what `--at current` opts out of: strict placement refuses instead of minting a tab, which is what makes it safe for automation.

## Place a watch-only agent from the mux sideline

The flags above are the scripted form; the same placement is available interactively.
In the `fno mux` sideline selector, either Enter or `p` on a watch-only agent row that has no pane yet opens the placement picker, so the operator chooses the geometry rather than getting a hardcoded split.
Inside the picker:

1. Press a workspace number (`1` through `9`) to select the destination.
2. Press `h`, `j`, `k`, or `l` to place the pane left, down, up, or right of that workspace's focused pane.
3. Press `t` for a new tab in the selected workspace, or Enter/Space to attach *here*, repointing the calling pane's own focused pane.
4. Press Esc or `q` to cancel without changing the layout.

Enter/Space is route-anchored: it attaches at the current route and deliberately ignores the digit-selected workspace, so it is the one key that does not need a live target.
Every key revalidates that the agent is still attachable before sending; every key but Enter/Space also revalidates that the target workspace still exists.
Either check failing reports a notice instead of acting.
A repeated attach focuses the existing pane and reports `already attached`; it never creates a duplicate or moves the pane.

## Place a pane next to the calling pane (`--at current`)

A bare `--split` anchors on the caller's own pane (FNO_PANE), not on whatever the workspace has focused, so focus races cannot redirect it; a pane-less caller names `--from <cell>` or is refused naming the flag. `--at current` pins the new pane to the calling pane (the one the command runs inside) the same way, and both spellings exist because `--at current` predates the split default.

```bash
fno agent spawn --name digger \
  -H codex --as pane --at current --split down "investigate the failing test"
```

`--at current` resolves the calling pane from the `FNO_PANE` environment variable the mux server sets in every pane, and requires `--split` and `--as pane`. This placement is strict, and the spawn exits nonzero in three cases. The calling pane is gone. A selector names a workspace or tab without that pane. The split cannot fit the minimum pane size. The spawn never picks another pane or opens a new tab instead.
The mux server never creates a tab and never steals the viewer's focus on this path.
On a strict spawn the `--json` receipt carries `placement` with the server-committed `anchor`, `direction`, `fallback` (`refuse`), `squad` (the receipt's field name for the workspace), and `tab`, so automation captures real identities instead of predicting pane ids.
A provider that exits before it is ready is treated as a launch failure: the spawned pane is reaped, the split collapses through normal tree normalization, and no agent registry row is written.
The lower-level equivalent is `fno mux pane run --at current --split down -- <argv>`, which resolves `current` the same way.

## Arrange a local stack at the calling pane (`--at current` + layout graft)

For a multi-pane topology instead of one adjacent pane, `fno mux layout graft` realizes a typed H/V subtree at the calling pane while preserving the rest of the tab. See [mux-layout-templates.md](../architecture/mux-layout-templates.md) for the schema and the `apply` vs `graft` ownership split.

## Place a thread through a portal (`--portal`)

A spawn is a paneless thread: a DEFAULT never opens a view. An explicit placement flag is the ask that creates one, human or agent.

### Spawn and place in one call

```bash
fno agent spawn --name w2 --as thread --portal 1 \
  "fix the failing test"
```

When the command completes, portal 1 is open and already shows the new worker. The last stderr line names the portal, the workspace, the tab and the split. A bare spawn seats the thread and opens nothing, inside a mux or out. The index runs from 0 to 255. Each index holds one portal, and each portal shows one thread. `--portal new` also works in the spawn itself. The server picks the next free index, so two callers racing on the same number cannot repoint each other's portal. `--tab`, `--split`, `--from` and `--workspace` each ask for a new portal. `--portal` is then optional.

```bash
fno agent spawn --machine buildbox --tab 1 --portal 2 --split down "fix the failing test"
```

With `--machine`, the worker runs on that host and the portal opens in your own mux. The portal shows `name@host` through the link.

A spawn with no `--machine`, node or account can go to the machine of your fleet with the most free session slots. That machine is asked first, for 8 seconds at most. The questions are: does ssh let this machine in, is `fno` there, and does the `--cwd` folder exist there? When the answer is no, one line names the machine and the reason, and the worker starts here. A machine you name with `--machine` is not asked, and a failure there ends the spawn.

After the birth, a placement that fails never changes the exit code. The last stderr line then reads `launched, not shown: <reason>` and gives the command that shows the worker.

### Choose the geometry

```bash
fno mux thread w2 --portal new --split right --from portal 0
```

`--portal new` opens the next free index. If N is not open, `--portal N` opens it. If N is open, the reach tunes it. A `--split DIR` finds its cell in this order. The cell `--from` names is first. The focused pane of the `--tab` tab is second. The caller's own pane is last. A split with none of these refuses and names `--tab` and `--from`. A `--from` cell with no tab brings its own tab and workspace. `--from` takes `portal 0`, a worker name, or `current`. When the command runs inside a pane, it resolves `current` itself. Split right from portal 0, then down from portal 0, then down from portal 1: that is the 2x2.

A `--split` beside an open `--portal N` halves N and opens a new portal. The agent in N keeps showing. N is then the cell of the split, so it needs no `--tab` and no `--from`. A `--tab` that does not hold N refuses and names N's tab.

With no `--split`, a reach to an open portal tunes it. The portal keeps its geometry. The server says which flags it did not use, as in `portal 2 was open: it now shows w2; --tab was not used`.

### What the spawn refuses

Every refusal below exits 2 before the worker starts, and each message names the fix. A running mux answers the tab, anchor and workspace rows. With no mux, or an older one, the spawn goes on and its last line says that the worker is not shown.

| You passed | The refusal says |
|---|---|
| `--portal` with a pane or headless substrate | a pane hosts its own geometry, and headless hosts no session |
| `--tab new` with `--split` | drop one of the two |
| `--split` with no tab, no `--from` and no calling pane | names `--tab` and `--from` |
| a `--from` cell outside the named tab | the cell is not in the target tab, and the flag to change |
| `--split` with an open `--portal N` and another `--tab` | the tab that holds N |
| `--split` with an open `--portal N` and another `--from` | drop `--from`, or pass `--portal new` |
| `--portal` with `--once` | a one-shot hosts no session to show |
| `--portal` with `--bounded-placement` | a portal takes no placement lease |
| `--at` on a thread | name the cell with `--from` |
| an index outside 0 to 255 | the index range |
| `--tab 7` when tab 7 is gone | the tab count of that workspace |

### Give a running thread a portal

A thread that already runs gets tuned with `fno mux thread <key>`. No flag focuses the row's open portal. With none open, the door's own portal 0 serves it. `<key>` is the agent name, or the full `session` id `fno agent registry whoami` prints. A thread-shaped Codex row answers to the full id. Claude answers to its printed `short_id`. The door matches one live row exactly and never creates, resumes, or duplicates a worker. Zero matches, or several rows answering the same key, refuse and spawn no worker. The broad selector tiers belong to `fno mux view`, `fno mux where` and `fno mux pane focus`, not to this door. In the sideline, Enter on a paneless live row reaches it. `P` opens the next free index. A row already shown through a portal takes focus with Enter. the reseat command tunes the named portal to that worker: `fno mux thread reseat <name>` with the portal index.

Portals persist across a restart as slots, not live panes. The restored screen sits parked on its channel while the thread keeps running. A reach, a focus, or an explicit `fno mux workspace restore` fills it. The model is the whole of [portals.md](../architecture/portals.md).

The TV model, the transient view, and the restore prune live in [portals.md](../architecture/portals.md).

## Reasoning effort (`--effort`)

`--effort` tunes reasoning without changing the selected model. Omit it to keep
the provider default.

```bash
fno agent spawn --name planner --harness claude --effort high "analyze the migration"
fno agent spawn --name verifier --harness codex --effort medium "check the invariants"
```

The accepted user-facing vocabulary is `minimal`, `low`, `medium`, `high`,
`xhigh`, and `max`, but each provider supports only its native subset:

| Provider | Supported effort values | Surface |
|---|---|---|
| Claude | `low`, `medium`, `high`, `xhigh`, `max` | pane, bg, headless |
| Codex | `minimal`, `low`, `medium`, `high` | pane, headless |
| OpenCode | superset, subject to the selected model | pane; persists the model variant |
| Gemini | none | rejected before spawn |
| Agy | `low`, `medium`, `high` | pane, headless |

Unsupported pairs fail with exit 2 before a pane or worker is created. For
OpenCode, the selected effort becomes the persisted variant for that explicit
`provider/model` in `~/.local/state/opencode/model.json`, matching OpenCode's
own variant toggle behavior.

## Ephemeral one-shot (`--once` / `-o`)

```bash
fno agent spawn --name tmp1 -H codex --once "summarize the failing tests"
```

Create, exchange, tear down: stdout is the model's reply verbatim (the deliverable). The teardown receipt rides stderr (`once: tmp1 (codex/<session-id>) torn down`), and no registry row survives. This is the explicit home of what `ask`-on-a-new-name used to do implicitly. For Claude, `--once` selects the `headless` substrate and launches `claude -p`.

- If teardown fails after a successful exchange, the peer is NOT silently leaked: a loud stderr warning names it and points at `fno agent session rm <name>`, and the exit stays 0 (the exchange succeeded).
- An empty initial message defaults to a `"hello"` probe on the once paths.

## Canonical-root cwd (`--fresh` / `--here`)

By default a spawned worker inherits the caller's working directory. When the caller sits inside a git worktree that leaks the worktree into the worker, and a `/target`-class worker started there fights other sessions over the shared `.fno/` session state (manifest, claims, STATE), because a worktree's `.fno/` is symlinked back to canonical. `--fresh` resolves the worker's cwd to the **canonical main checkout** (the parent of `git rev-parse --git-common-dir`) regardless of where the caller runs:

```bash
fno agent spawn --name w1 -H claude --fresh "/target ab-1234abcd"
```

Precedence is `--cwd` > `--fresh` > caller cwd. An explicit `--cwd` always wins; `--here` (alias `--in-place`) opts back out of `--fresh` and keeps the caller cwd. `--fresh` is a no-op when the caller is already at canonical, and falls back to the caller cwd (the safe side) when resolution is ambiguous: a bare or `--separate-git-dir` checkout, or no `git` on `$PATH`. A real redirect prints one stderr line so it is never silent.

`--fresh` is opt-in at this layer, so plain interactive `ask` / `host` / `spawn` keep the caller cwd. The policy that turns it on lives one layer up. For autonomous single-repo target-class work, `/target bg` (via `dispatch-node.sh`) defaults a node with no recorded cwd to `--fresh`. Cross-project dispatch and non-target commands are exempt.

## Errors you will see

| Condition | Exit | Message shape |
|---|---|---|
| Name already registered | 2 | `agent '<name>' already exists; use 'fno agent session rm <name>' first or pick another name` |
| Unknown harness | 2 | `unknown harness '<p>'; the capability contract knows: <harness roster>` |
| Unsupported provider/effort pair | 2 | names the provider's supported effort values |
| Registry unreadable | 12 | `registry read failed: ...` |

`crates/fno-agent/tests/spawn_routing.rs` tests these receipts and messages.
