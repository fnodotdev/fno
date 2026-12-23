# Launch a Muse Code worker

Muse Code supports a persistent thread or one-shot headless work:

```bash
fno agent spawn -H muse --as thread --name <name> 'Summarize the open PRs.'
```

Muse has no pane lane. The thread host holds one `muse serve` session over MSP. Use `--as headless` for one `muse exec --json` turn. Select a lane explicitly. A spawn without `--as` refuses.

Every token after `--` reaches `muse serve` or `muse exec` unchanged. Use it for `--provider`, `--model` or `--preset`. Muse refuses a flag it does not know.

## The payload

Write the task as plain text. A message that starts with `/<skill>` goes to Muse as a skill part, and Muse resolves the skill by its bare name. Muse loads fno's skills from the plugin that `fno config plugin install muse` registers, in any repo. Without that install a `/target` payload fails with `skillNotFound`. A personal skill of the same name wins the bare selector and shadows it. fno installs no Muse stop hook yet, so a looping `/target` dispatch refuses.

## The sandbox

The default Muse sandbox refuses writes outside the workspace, `~/.fno` included. A worker that must run `fno backlog` or send `fno agent mail` needs `-- --yolo` after the fence. On the thread lane fno maps `--yolo` to `muse serve --disable-sandbox --trust-workspace` and approval mode `allowAll`.

## Get the result back

- `fno agent mail ask <name> "<text>"` submits a turn and prints the delivery state.
- `fno agent mail ask <name> --answer allow_once|deny` decides a pending approval.
- `fno agent session stop <name>` interrupts the turn and leaves the session.
- `muse resume <session-id>`, run from the session's own cwd, opens it in the TUI once no host holds it.

## Known refusals

- `sessionInUse`: another host, such as a Muse TUI, holds the session.
- A spawn with no `--as`: select `--as thread` or `--as headless`.
- An unmeasured substrate, such as `--as pane`. Spawn names it and stops.

Back to [the harness choice table](../../../skills/agent/SKILL.md#launch-a-worker).
