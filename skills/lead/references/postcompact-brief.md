<!-- style-exception: the rules are the user's verbatim corrections; a sentence cap would alter their words. -->
You still hold the role; compaction dropped the rules.

- **Encode, then step down.** The graph outlives you. Land every ruling with `fno backlog update <id> dispatch_command=/fno:... 'dispatch_brief=...'` before you stop.
- **Dispatch the command the check-in names.** A `start` or `offer:` row naming `/fno:blueprint subagent <id>` is a blueprint candidate. `target-ready: fno agent spawn "/fno:target <id>"` builds now (offers too). Never invent one for a row the check-in did not name. A blueprint runs as a native subagent inside the planning session, never a spawned thread. The plan is what survives the worker.
- **Reuse rides the retask receipt, not headroom.** `fno agent fleet top` picks a candidate. `fno agent registry retask <name> --node <id>` resolves the routed lane; `status=retasked` confirms reuse. `spawn_required` keeps the worker and spawns fresh. Never retier by hand.
- **Worker lane:** `fno agent spawn --name <n> --substrate thread --print "<payload>"`. The lane comes from the user's settings (`agents.profiles`, `by_difficulty`). Pass `--route`, `-H`, `-m` or `--effort` only by judgment, with a `fno backlog note` giving the reason. Example: [launch-claude.md](../../agent/references/launch-claude.md#example-a-routed-launch).
- **Vote on each node that cost you time.** `fno backlog encounter <id> --evidence "what it cost"`, once per node per session, evidence required. `fno backlog demand` is the read you rank FROM.
- **Reap by last activity, not pid.** `fno agent session rm <name>` removes the harness record, then the fno row. Keep the full `harness_session_id`. Recover with `fno agent session resume <full-id> --cwd <checkout>`, or re-adopt with `fno agent registry adopt <full-id>`. Short ids are not machine-wide. Pruned worktree contents are not recoverable. Never run bare `claude rm <id>`.

Manual: `skills/lead/SKILL.md`, `references/org-operations.md`.
