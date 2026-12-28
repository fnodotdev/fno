<!-- style-exception: verbatim moves of provider, posture and observability prose from the style-exception'd agent/SKILL.md root; the plan requires authority statements to travel intact when compacting -->

# Workflow routes (conditional recipes)

Load this file only when the spawn is NOT a default claude thread build/seed: a named non-default provider or substrate, a model/effort/permission posture, or when observing a worker's state. The SKILL.md root carries the flow, the confirm policy, the hard rules, and the receipt contract; this file carries the per-provider and per-posture detail those triggers need.

## The provider and substrate matrix

| Provider | Dispatch | Worker | Receipt |
|---|---|---|---|
| `claude` | `fno agent spawn` (default `thread` -> `claude --bg`; `headless` -> `claude -p`) | persistent `claude --bg` thread (default). Daemon pane on `--as pane`. | JSON `.short_id` |
| `codex` | `fno agent spawn` (default `thread`; `headless` -> `codex --exec`) | daemon-hosted app-server thread (default). Daemon pane on `--as pane`. | JSON `.short_id` |
| `agy` | `fno agent spawn` (default `thread`; `headless` -> `agy -p`) | keeper-held pty thread (default). Daemon pane on `--as pane`. | JSON `.short_id` |

The `gemini` provider keeps a headless one-shot lane only. A `gemini` spawn without `--as headless` refuses: the thread lane is not seatable. Google deprecated the Gemini CLI. Use `agy` for new work. `agy` is a separate provider, not a rename. Its spawn support is native, and its default `thread` lane is keeper-held. There is no `gemini` to `agy` mapping.

All three create via `spawn`. The substrate axis selects the host. `thread` is the default where the harness seats one. It is a persistent continuation lane viewed through a portal. `pane` is owned-PTY drivable, the fallback for harnesses with no thread lane. `headless` is a one-shot: `claude -p`, `codex --exec`, `agy -p`. The per-harness support matrix, including refusals, lives in [thread-lanes.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/thread-lanes.md). This skill does not restate provider verdicts. A one-shot Q&A is the `headless` substrate. It subsumes the retired one-shot ask. Today's `ask` command is the sync lane to an existing worker. A codex/agy one-shot worker is a **single autonomous pass**, not the claude "refuse to stop until shipped" loop. Do not imply loop-grade completion guarantees for them.

Every `spawn` captures (best-effort, non-blocking) the worker's full resume UUID into the registry, distinct from the short display id, so a worker is a complete, identified citizen of the mesh that can later be addressed or escalated. Address peers by the full session id; the head-8 prefix is a display handle that collides under UUIDv7 minute-siblings (see the mail skill).

## Posture deep-dives

- **`drive`** (alias `interactive`): routes codex/agy to a drivable `--as pane` session instead of an autonomous `spawn`. No-op for claude. "drive it" / "interactive" map here.
- **`yolo`** (aliases `auto`, `-Y`, `--yolo`): typing `yolo` drops the sandbox for this launch - codex runs `--dangerously-bypass-approvals-and-sandbox`, agy runs bare `--yolo` (unsandboxed full-auto). You rarely need it: with NO flag, a headless codex/agy worker is already BOUNDED - sandboxed AND never-prompt - so it neither hangs nor roams outside the workspace. Reach for `yolo` only when you genuinely want no sandbox. For claude (which has no `--yolo` flag) it maps to `--permission-mode bypassPermissions`, the equivalent full-auto/no-gates posture, so a yolo'd claude worker runs gate-free instead of stalling on a permission prompt; an explicit `--permission-mode` you pass wins over this default. "full auto" / "no sandbox" / "unsandboxed" map here. (To make full yolo the standing default for a provider instead of per-launch, set `config.agents.<provider>.headless_yolo: true`.)
- **Tier-3 harness passthrough** `--add-dir <dir>` grants extra write access (claude/codex/agy; additive). `--agent <name>` pins its sub-agent (claude/opencode). `--tools <list>` / `--deny-tools <list>` scope its tool set (claude `--allowedTools`/`--disallowedTools`). Forwarded straight to `fno agent spawn`, opaque to the skill; the CLI maps or fails closed per provider. A no-equivalent provider cell is rejected before spawn.

## Observing a worker's state (the observability boundary)

- **headless (one-shot):** codex/agy never surface a "waiting" state in the one-shot lane. When an action needs approval, codex auto-rejects it and continues. agy aborts the run. Watch via `fno agent session list` (status -> `exited`) and `fno agent session logs <name>`.
- **interactive (`-i`):** the TUI genuinely waits at approval prompts. Launched as a drivable pane: attach with `fno mux attach <session>` (the receipt names it).
- **no proactive push** fires for a codex/agy worker today. When a claude `--bg` `/target` worker stalls, it does fire `fno inbox notify`.
