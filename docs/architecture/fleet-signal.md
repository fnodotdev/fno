# Fleet signal table

Every fleet problem is a condition: one row in a table, and one store that decides whether the condition speaks. A condition speaks on three events: its key opens, its state changes, or its receipt deadline passes with the state unchanged. Every other repeat is quiet. The rows and the store live in `crates/fno-agent/src/runtime/signal.rs`.

## The rows

| Condition | Key | Speaks again when | Resolves when |
|---|---|---|---|
| `help` | `help:<node, else session>:<class>` | the reason changes, or the class's route still climbs | a different reason lands |
| `notice-route` | sha256 of the warning's `kind:node:cause` | 24 hours pass (`receipt_s = 86400`) | the receipt window passes |
| `provider-cap` | `provider-cap:<provider>:<reset epoch>` | never, for one reset | the lane returns after the reset |
| `lane-headroom-low` | `lane-headroom-low:<provider>:<reset epoch>` | never, for one reset | the window resets |
| `session-zombie` | `session-zombie:<row label>` | never, for one row | the row retires |
| `node-stale-before-dispatch` | `node-stale-before-dispatch:<node>` | never, for one node | the node closes |
| `ask-not-surfaced` | `ask-not-surfaced:<question id>` | never, for one state | the index holds the row, or the asker files it again complete |
| `merged-not-live` | `merged-not-live:<deployed crates rev>` | never, for one deployed rev (a merge moving the source rev does not restart the grace); a failed install opens `install-failed` and retries after a publish cycle | the deployed build matches the source rev |

Each row also declares what detects it, the holds it respects, its owner, its severity, and its remedy. The table in the source is the full row.

## Help repeats

A worker that restates one help on every turn files one `blocked` row, so the fleet feed shows one notice. The key spans the node, so two sessions on one node share it. A route that still climbs writes every row, because the rung count is the climb. An in-session class climbs until its rung cap, and a budget timer climbs to the lead. A quiet `wait` repeat keeps the session's re-check armed at the longest backoff.

## Provider caps

A cap is one provider and one reset. A member with no account record lands on a `<provider>:unknown` lane beside the account's lane, and both lanes alert once between them.

## Merged, not live

A merged crates/ change is live only once the deployed `fno-agent` carries it. The daemon's `merged_not_live` arm reads the lead beat's install-drift reading every 10 minutes. A stale reading opens the key and waits one CI publish cycle (30 minutes). The post-merge sync installs the build itself, so the grace lets it go first. The arm also waits until the daemon has been up 2 hours, because each start runs the costly sweeps again. A failed install, or a daemon that crashed in the last 2 hours, waits for the cycle alone. Then the arm runs `fno doctor update --published --no-restart`, which installs the newest build CI published and never compiles. Main's head build rarely publishes, because every merge cancels the build in flight, so the arm never waits on it. A pass that moves the deployed rev sends one notice. The daemon then restarts with `fno agent restart --if-drifted` where `autonomy_policy::restart_allowed` reads auto, and the arm's `control_plane_tick` row says `self-restart from <rev> to <rev>` first. An update that a person or a lead runs still restarts the daemon at once. Where policy holds the restart, the notice names the command. A pass that moves nothing means no newer build is published yet, so the key waits another cycle without a notice. The newest published build can predate the fix, and the key then stays open until a build carrying it publishes. The arm compares the deployed build with the local source checkout, so a checkout that trails `origin/main` reads fresh.

## Config

The rows are built in. A project or the global config overrides a row's receipt:

```toml
[signal.conditions.help]
receipt_s = 86400
```

`receipt_s = 0` waits for a state change. The help row reads the session's project config. The notice-route and provider-cap rows read the daemon's config.

## Lane headroom

With `accounts.quota.observe` on, a lane whose quota read is LOW (a binding window at or above `accounts.quota.defer_threshold_pct`) or EXHAUSTED gets no new autonomous spawn. The dispatch reroutes to the next healthy member of the active combo, which needs `dispatch.on_exhaustion = "failover"`. A pinned launch, a p0 node, and a window that `defer_dispatch` already defers all keep their behavior, and a lane with no fallback stays put. The reroute lands in the `dispatch_failover` event with reason `lane-headroom-low`. Its `first_on_lane` field is true for the reroute that opened the condition for that lane and reset window, and false for the repeats.

## Session zombies

A registry row can be served as `orphaned` or `harness_error`, quiet for an hour, on a done or unclaimed node. Its held claim stops the retire pass from reaping it. Each daemon retire tick first looks up the holder by the row's name and session id. It releases those claims before the registry sweep runs, so the same tick reaps the row. A holder whose pid still answers keeps its claim. The `agent_stop_claims_released` event, tagged `session-zombie`, names the reading that kept it. Open work on the node keeps the row. The event fires once per row key.

## Stale nodes

Before advance spends a worker on a bug node, it reads the node's freshness verdict. The node must be over 7 days old. A merged PR must have changed its cited paths, at least 2 days ago. The node's refusal must not have recurred in the correction journal since that PR. Then it closes with the PR named as the reason. The dispatch skips it with reason `stale-before-dispatch` and the next tick picks another node. Only a refusal-fold node has a recurrence the fleet measures. Any other bug node, and an unreadable journal, keeps the worker. A refused close also keeps the worker, and the condition does not retry. `fno backlog reopen` reverses a close, and the reopened node is dispatched because the condition already spoke for it. The proposal's second leg is the probe. A bug node declares one with `fno backlog update <id> probe="<shell command>"`. The command exits 0 once the bug is gone. It runs in the node's cwd with a 60 second bound. A passing probe closes the node with `probe passed: <command>` as the reason, with no age or PR needed. A failing, timed-out or unrunnable probe keeps the worker. A probe runs a shell command the graph holds, so it carries the trust of `dispatch_command`.

## Ask not surfaced

The ask door writes the project journal, then the machine index, and the board reads the index only. An index write that fails leaves an open ask in the journal with no board row. Every 60 seconds the daemon reads each graph-named project journal. It writes the index row for an open ask older than 5 minutes, through the fold `fno inbox outstanding reindex` runs. It writes only a complete question, one the board never prints as `missing:`. The asker gets one wake either way. The wake says the ask is on the board, or names what the ask lacks and asks for a complete refile. An incomplete ask never reaches the board.

## The store

`agents/conditions/open.json` under the agents home holds one entry per open key. Each entry names the condition, the state it last spoke, its owner, its open time and its last speak time. Every write runs under a file lock and prunes keys past their receipt and keys quiet for 7 days. A lock that cannot be taken speaks, so a stalled store never swallows a notice.

## Later weeks

Receipts that climb a ladder, and holds such as a lead's park lease, join the table as rows. The proposal is the Fleet Signal System epic.
