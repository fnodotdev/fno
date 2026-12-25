# `fno agent spawn` flag reference

The long-form prose behind the `--help` one-liners. The CLI carries the one line that decides a pass or a refuse. This page carries the full contract.

## Placement flags

A spawn with no placement flag starts a thread and opens no window. `--as` picks another session shape.

| Session shape | What a placement flag does |
|---|---|
| `thread` (the default) | It opens a portal, a window onto the thread. Closing the portal does not stop the worker. |
| `pane` | It places the pane that holds the worker. Closing the pane stops the worker. |
| `headless`, `cloud` | The command refuses. These workers have no window, so a tab or a split means nothing. |

A thread with a portal beside another worker's cell:

```bash
fno agent spawn --name helper -H codex --split right --from lead "fix the failing test"
```

A pane beside the pane you run the command in:

```bash
fno agent spawn --name helper -H codex --as pane --at current --split down "fix the failing test"
```

`--workspace/-s` names the workspace. Without it, the worker goes to the workspace of the current folder.

`--split/-x` takes `left`, `right`, `up` or `down`.

`--tab` picks a tab. A number is the visible position, starting at 1. `id:<n>` is the stable tab id. `name:<s>`, `ordinal:<n>`, `active`, and `new` are explicit forms. Do not combine `--tab new` with `--split`.

`--from` names the cell to split: `portal 0`, a worker name, or `current`.

`--portal N` shows the thread in portal N. `--portal new` takes the next free number. Portals work with threads only.

`--at` works with `--as pane` only. On a thread, the command refuses it and names `--from`. `--at current` finds the calling pane from `FNO_PANE`, so run it inside a mux pane. It needs `--split`. If that pane is gone, the command refuses.

`--bounded-placement` (hidden) is the spawn-side lane for automated placement, such as the outage handoff's successor spawn. Placement serializes under the mux lease. The selector picks a stable tab with room. At most four panes per tab are enforced.

## Identity and routing

`--harness/-H` names the CLI binary to launch. The default is the invoking harness, then claude. The declared harnesses get the full lane. Any other binary on PATH also spawns, into a pane with fno as the viewport. Pass its init flags directly. A separate `--` fence is optional. `-H` no longer means headless. For a one-shot use `--as headless`.

`--provider/-P` is retired. Name a model vendor through `--route provider/model`. The CLI binary is `--harness/-H`.

`--route provider/model` bypasses the `--role` table and wins over any configured lane. It fails closed: an unknown provider, a protocol the harness does not speak, or a missing key refuses the spawn. Claude takes an anthropic route. Codex takes an openai route on `--as headless` only.

`--role` selects a routing role. If configuration names a secondary provider, the auxiliary roles (coordinate, tidy, orient, consolidate, post-merge) and the delivery lane route to it. Production roles and the default stay primary.

`--model/-m` is forwarded as-is to the provider's own CLI. There is no fuzzy resolution. In a pane, every provider honors it. On thread or headless it reaches claude, codex, and agy.

`--agent` names an agent definition the launched session runs under. claude takes `fno:<name>` on every lane and also resolves a bare name. opencode takes it on the pane lane only. An unknown name exits 1 before launch. The launched main thread gets the agent body but not its `skills:` list, so footnote's agents carry no `skills:` list. An agent that needs a skill loads it from its body with the Skill tool. codex, agy and gemini refuse the flag, and the codex refusal names the `.codex/agents/<role>.toml` role and the `spawn_agent` `agent_type` that replaces it.

## Harness args

Everything after the prompt is harness argv, never parsed. A spawn-owned flag there refuses and prints the corrected line. Before the prompt, an unowned flag passes only in the `--flag=value` form. The space form refuses and names the legal positions. The `+flag` spelling is the short form. `+flag` and `+flag=value` fold to their `--` spelling before the boundary reads the line. `fno agent spawn --name w claude fix the bug +model=opus` rides `--model=opus` as harness argv with no `--` typing. A token that is not flag-shaped never folds: `+1`, a lone `+`, and a quoted phrase stay prompt text. The payload after `--` or `--argv` stays byte-exact, with nothing folding there. When the fold is not enough, `--harness-arg <value>` pushes a token verbatim.

## Credentials

`--account` pins ONE worker to a registered claude account. The daemon-wide active `~/.claude` slot stays untouched. An account with its own config_dir sets `CLAUDE_CONFIG_DIR`, which bills right. A managed account that IS the active occupant rides the shared slot. Any other managed account is refused, with a pointer to config-dir registration: the setup-token env lane bills the wrong account. claude only, fail-closed.

`--dispatch-account` carries a provider RECORD id for the spawn's account overlay. Its dispatch env rides for ANY harness, which is what a claude-to-codex cutover needs. The record id travels on argv. Its credentials never do. An unknown or unstageable record spawns nothing.

## Session shape

`--as` picks the session shape: `thread`, `pane`, `headless` or `cloud`. `thread` is the default: persistent, viewed through a portal. `pane` is the mux-hosted PTY, the closable fallback. `headless` is a one-shot. The old `--substrate` spelling answers as an alias for one release and prints a notice.

`--resume/-r` seeds a NEW claude session from an existing transcript. The content carries over. The session id does NOT: the result is a new id, a new agent-view row, and a new fno binding. To revive a session under its OWN id use `fno agent session resume`. The value is a full uuid or the 8-hex short id. It implies thread. claude and thread only.

`--session-phase` stamps the sessions row that a node-bearing spawn opens on the node. Empty infers from the message through the command table (`crates/fno-agent/src/spawn_phase.toml`): the first token's command names the phase in its bare, `/fno:` and `$fno:` spellings. A `--node` spawn the table cannot label is refused before any worker launches. Pass the phase explicitly. A dispatch command from `dispatch.command_registry` declares its phase in the descriptor (`session_phase`), and the resolver attaches it. A spawn with no `--node` writes no row.

## Roles

`--promote <scope>` grants an orchestrator role over the named territory. Repeat it with epic id(s) to promote a Director over the set. One project name promotes a project lead. Several projects promote a portfolio. The altitude derives from what you name. There is no `--level`. A node that is not an epic is refused, because implementers get no roles. The grantor derives from THIS session and is never self-declared. Roles work on the pane and thread substrates. Thread roles work on every thread lane: after launch, the team is stamped on the row the lane wrote. Headless refuses, because its one-shot exits before it can lead. If the caller already holds the named territory, or a live holder occupies it, add `--hand-off`. From an agent's own session, that flag transfers the agent's own role to the successor, stripping it atomically in the same write. It cannot take over a role another live agent holds. An attended shell (no agent identity) with `--promote <scope> --hand-off` transfers the role from any live holder, because a human can grant any scope. Without `--hand-off`, a titled spawn over a scope another live row holds refuses before launch instead of stranding a successor with no role. A live role over overlapping territory refuses the spawn too, with or without `--hand-off`. A spawn over one epic of a live epic-set role never launches. So does a spawn over a set that shares an epic with a live role. `--hand-off` hands down only an identical role. A project or portfolio role above the scope is the new lead's org, not a rival, so it does not block. If the holder changed since the check, even to a new session under the same name, the successor launches untitled. The registry rechecks the holder at the write and prints `role declined`.

`--take-over "<why>"` is the door for the case `--hand-off` refuses. A lead whose own team contains the target scope moves that sub-team to the spawned colleague in one write. It proves nothing about the holder's state. The value is the reason. It is required, journaled as `team_succession_taken_over`, and mailed to the old lead by name. The caller keeps its own seat. Guards: the flag needs `--promote` and never combines with `--hand-off`. The colleague carries a fresh person name: `--name <Name>`, or `--name redraw` to take the machine's draw. An equal territory reads as your own team and names `--hand-off`. An unrelated lead is refused. A user ruling staged on spawn still forbids it.

`--dry-run` plans the spawn and prints the plan: the drawn name, the role scope and whether it is a hand-off. It launches nothing, writes no registry row and settles no promotion. The name draw stays pending, so the next real hand-off offers the same name. Run `fno agent spawn --promote <scope> --hand-off --dry-run` to see the successor's drawn name before you commit to the hand-off.

## Scheduling

`--when <time>` queues the spawn for the daemon to fire through the normal gate at that time. The row, not a worker, is what a schedule creates: `--list-scheduled` shows rows with both zones, force, node, grace and the last gate reading; `--cancel-scheduled <id>` drops one row and names the list command on an unknown id. Time input accepts local, a named IANA zone, PT/ET/CT/MT, UTC (`20:00Z`) and RFC 3339. A past bare `HH:MM` rolls to tomorrow and the echo says so. A DST-ambiguous wall clock refuses naming both UTC candidates.

`--every <interval>` re-queues the row after each fire (`hourly`, `daily`, `weekly`, `30m`, `2h`). `--on <command>` polls the command each arm pass in the row's cwd under the 60s bound. The row fires when the command exits 0. An `--on` row's grace counts from creation (7 days default).

`--grace <duration>` bounds the retry: a refused fire retries every 5 minutes inside the grace (60 minutes default for a timed row), then the row reads `missed` and one mail goes to the scheduler. `--force` recorded at schedule time skips at fire time exactly what `spawn --force` skips now (seat caps, `--at` placement anchor aside), and never lifts the memory or disk axis. Rows due in one minute fire in live node priority order. A pending row holds the daemon's idle exit, never drift retirement. The gate is `config.schedule.enabled` (default true).

The daemon fires a row with its own environment, so the calling pane is gone by then. At schedule time, a schedule flag refuses beside `--from current`, or beside a split with no `--tab`, `--from` or `--portal N`. Name the anchor with `--tab <N>` or `--from <portal N|worker name>`. A row stored with such an anchor before this refusal fires as an unshown thread, and the fire row records why. It never refuses at fire time, so one fire cannot end an `--every` series.

## Kits

`--kit <id>` reads `<fno plugin root>/plugins/*/plugin.yaml` for the one pack that declares a kit of that id. It resolves the kit's skills and starts the worker with a second `--plugin-dir` beside fno's own, a small folder holding only those skills. A kit grants nothing: no hook, no permission, no MCP server travels with it. A skill id is one safe path component, or `plugin:skill`. A bare id reads from the user's own `~/.claude/skills/<id>`, then `~/.agents/skills/<id>`. The first folder with a `SKILL.md` wins. A `plugin:skill` id reads only from the installed plugin record, `~/.claude/plugins/installed_plugins.json`. A skill that declares `hooks` is left out. So is one that pre-approves tools with `allowed-tools`. So is one that carries its own hook, MCP, or plugin file. So is one that holds a symlink. So is one that reaches outside its own folder, naming `CLAUDE_PLUGIN_ROOT` or `../` in `SKILL.md`. The spawn line names each left-out skill and why. A required skill that does not load stops the spawn at exit 2 before any worker starts. Claude only: a sandboxed, cloud, `--print`, or non-Claude lane refuses `--kit` outright. A spawn with no `--kit` carries today's argv, token for token. A scheduled or relayed spawn resolves the kit at fire time. That resolution runs on whichever machine actually launches the worker, never the one that queued it.

## Misc

Without `--name`, an adjective-noun slug is minted. The one positional is the prompt, not the name. A prompt from `--prompt-file <path>` or `--prompt-file -` is read once before admission and naming. Do not supply an inline prompt beside a prompt file.

`--sandbox-write-policy` names a JSON policy file. Its `sandbox` block composes into the worker's ONE `--settings` file, beside the hook layer's `deny_edit` list. The pane substrate refuses it, because mux_spawn reserves `--settings` for its hook server.

`--node` exports FNO_NODE, FNO_SLUG, and FNO_PLAN into the pane, so the prompt renders provenance. Ad-hoc spawns omit it. FNO_SLUG and FNO_PLAN resolve from the graph. `--slug` and `--plan` override that read.

`--headless/-p` is a shortcut for `--as headless`. `-p` mirrors the harnesses' own one-shot short. The vendor axis therefore takes the capital `-P`.
