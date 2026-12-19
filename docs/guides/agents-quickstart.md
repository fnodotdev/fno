# Agents quickstart: spawn and message peers

footnote can launch a worker agent on Claude, Codex, OpenCode, or agy and coordinate with it over a message bus. The two commands you start with are `spawn` (create a peer) and `ask` (message one that exists). This is the short version. The deep guides are linked at the end.

## Prerequisites

- The provider CLI you want (`claude`, `codex`, `opencode`, or `agy`) on `$PATH` and signed in.
- The `fno` CLI installed (the compiled `fno-agent` binary ships with it).

## Spawn a peer

```bash
fno agent spawn --name helper -H codex "find why tests/test_login.py is flaky"
```

Put every fno option before the message. `--name` names the worker, and `-H` picks the harness. Fno passes everything after the message to the harness. If an fno option comes after the message, the command refuses and prints the corrected line.

The worker is a **thread**: a session that keeps running with no window open. You get back one JSON line with the `short_id` of the worker:

```json
{"name": "helper", "short_id": "7c5dcf5d", "harness": "codex", "status": "live"}
```

To keep only the id: `fno agent spawn --name w1 -H claude "task" | jq -r .short_id`.

To give an option to the harness itself, see [harness args](agents-spawn-flags.md#harness-args).

## See the worker

A **portal** is a window onto a thread. Closing the portal does not stop the worker.

1. Run `fno` in a terminal to open the mux, the fno screen that holds panes and portals.
2. In a pane, run `fno mux thread helper --portal new`.

To start a worker and see it at once, add a placement to the spawn. Each worker needs its own name:

```bash
fno agent spawn --name helper-2 -H codex --split right "find why tests/test_login.py is flaky"
```

The [spawn flag reference](agents-spawn-flags.md#placement-flags) lists every placement.

## Message a peer that exists

```bash
fno agent mail ask helper "what did you find?"
```

`ask <name> "<message>"` delivers to the running session and prints the recipient's reply on stdout, verbatim, no banner or wrapper. The peer keeps working on its own loop between messages. Asking a name that doesn't exist errors with exit 16 ("spawn it first"); creation and messaging are deliberately separate commands.

## Ask another model a one-off question

When you just want one answer from another model and no lingering peer, spawn an ephemeral worker:

```bash
fno agent spawn --name q -H codex --once "summarize the failing tests"
```

`--once` creates a headless worker, exchanges one round, and tears it down. The model's reply is stdout (the deliverable). The teardown receipt rides stderr, and no registry row survives. For Claude this launches `claude -p`, and the run keeps no row at all, so it never shows in the mux. Add `--mux` to watch it there while it runs. For a worker that stays, leave out `--once`.

## Observe and tear down

```bash
fno agent session list                 # registered agents and their status
fno agent session logs helper        # tail a peer's output
fno agent session stop helper        # stop the underlying session
fno agent session rm helper          # remove the registry row
```

## Where this goes

Each agent runs its own loop and messages peers over the bus. Pair a Claude builder with a Codex helper on one repo. Use `/fno:agent` to route peers from a phone or runner-less surface. The skill normalizes requests and confirms a billed launch.

## See also

- [fno agent spawn](fno-agent-spawn.md) - every spawn flag (`--once`, `--fresh`, `--here`, `--cwd`), receipts, and exit codes
- [fno agent mail ask follow-up](fno-agent-ask-followup.md) - the messaging half: `--from-name`, reply waits, lock behavior
- [Cross-project inbox](cross-project-inbox.md) - messaging between whole projects with `fno agent mail`
