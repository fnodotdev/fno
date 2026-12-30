# Launch an opencode worker

Plain opencode is opencode 2.x on every fleet machine. The `opencodev2` wrapper and its side-by-side `~/.opencode-v2` tree are retired. One binary reads the default XDG roots. 2.x keeps its credentials in the data root's `opencode.db` (`credential` table), not `auth.json`. Pick the host by who watches.

An unattended teammate runs on fno's opencode serve lane. Spawn starts one shared `opencode serve`. fno writes no permission config into the serve, so the user's own opencode rules bind on both contracts. On 2.x fno mints the session with `POST /api/session` and the worker rules. It starts the turn with `POST /api/session/:id/command` or `/prompt`, and the receipt names the session id. On 1.x fno mints the session with `POST /session` and the worker rules. On both, the turn driver (`fno agent internal runtime worker --opencode-turn`) answers each permission ask the user's rules leave open. On 1.x it also sends the turn:

```bash
fno agent spawn -H opencode -m zai-coding-plan/glm-5.3-flash --name <name> --node <node> '/fno:target <node>'
```

An earlier run recorded the 1.x-route lane working on opencode 2.2.2 and 2.0.19. The 2.2.7 source serves no `/global/health`, so the lane now picks its routes by contract. The 2.x routes follow the 2.2.7 protocol source. No live 2.x journey has run against them yet: run `FNO_JOURNEY_OPENCODE=1 FNO_JOURNEY_OPENCODE_CONTRACT=2.x cargo test -p fno-agent --test opencode_serve_journey` on a 2.x host to prove them. The manual v2 line stays unmeasured. The 2.x help lists `--server <url>` in place of `--attach`. Spawn never runs `opencode run --attach` on either contract. Whether `run` expands a leading `/fno:target` is unmeasured, so prefer spawn.

## The payload

The payload starts with `/fno:`. `-m` takes opencode's own `provider/model` id (`zai-coding-plan/glm-5.3-flash`). A bare name refuses at the spawn door. opencode declares no efforts, so leave `--effort` off. The one permission mode is `auto`. `--add-dir` is rejected.

## What fno does around the line

- **Gate.** The PreToolUse Bash hook reads the line and asks the spawn gate.
- **Record.** The hook writes a launch record. It reads the name from `--title`.
- **Adopt.** fno's opencode plugin reports `session.created`, and fno mints the row.

The loop closes through a JS extension fno installs, not a shell hook. A `/fno:target` payload therefore needs a current install. The loop gate checks it before the spawn.

## Get the result back

- `fno agent session list` and `fno agent session peek <name>` read the row and its latest turn.
- `opencode session list --format json` lists sessions on the serve.

## Known refusals

`closes its loop through a fno-installed extension that is absent or stale`. The text in parentheses names the cause:

- `opencode binary was not found`: fno looks at `FNO_OPENCODE_BIN`, then `~/.opencode/bin/opencode`, then `opencode` on PATH. Set the variable or install the binary.
- `installed X vs source Y`: the extension is behind the plugin source. Run `fno config plugin install opencode`.
- `the opencode contract changed since install`: opencode crossed a major version after the install. Run the same install command.
- `spells its model provider/model`: the launch passed a bare model name like `glm-5.3-flash`. Pass the provider-qualified id, e.g. `zai-coding-plan/glm-5.3-flash`.

Back to [the harness choice table](../../../skills/agent/SKILL.md#launch-a-worker).
