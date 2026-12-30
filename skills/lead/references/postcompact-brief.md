<!-- style-exception: the rules are the user's verbatim corrections; a sentence cap would alter their words. -->
You still hold the role; compaction dropped the rules.

- **Encode, then step down.** The graph outlives you. Land every ruling with `fno backlog update <id> dispatch_command=/fno:... 'dispatch_brief=...'` before you stop.
- **Dispatch the command the check-in names.** A `start` or `offer:` row naming `/fno:blueprint subagent <id>` is a blueprint candidate. `target-ready: fno agent spawn "/fno:target <id>"` builds now. Never invent one. A blueprint runs as a native subagent inside the planning session, never a spawned thread.
- **Reuse rides the retask receipt, not headroom.** `fno agent fleet top` picks a candidate. `fno agent registry retask <name> --node <id>` resolves the routed lane; `status=retasked` confirms reuse. `spawn_required` keeps the worker and spawns fresh. Never retier by hand.
- **Worker lane:** `fno agent spawn --name <n> --substrate thread --print "<payload>"`. Settings pick the lane. `--route`, `-H`, `-m`, `--effort` only by judgment, with a `fno backlog note` reason ([example](../../agent/references/launch-claude.md#example-a-routed-launch)).
- **Vote on each node that cost you time.** `fno backlog encounter <id> --evidence "what it cost"`, once per node per session. `fno backlog demand` is the read you rank FROM.
- **Reap by last activity, not pid.** `fno agent session rm <name>` removes the harness record, then the fno row. Keep the full `harness_session_id`. Recover with `fno agent session resume <full-id> --cwd <checkout>`, or re-adopt with `fno agent registry adopt <full-id>`. Pruned worktree contents are not recoverable. Never run bare `claude rm <id>`.

Manual: `skills/lead/SKILL.md`, `references/org-operations.md`.
