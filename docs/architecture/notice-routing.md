# Notice routing

Every session-start and hook notice carries a role audience: `worker`, `lead`, or `user`. Each notice reaches the session that owns it. A warning meant for no session is owned instead of broadcast. The design came out of the 2026-10-06 grill on notice noise. The measured evidence lives on the node.

## Role audience

| Notice | Audience |
|---|---|
| Fleet-incident holds | every role (grill ruling: audience stays all) |
| Own questions, own claim, own lead's mail | every role, own scope only |
| `Waiting on you` projection (UserPromptSubmit) | lead and user |
| Outstanding fleet total line | lead and user |
| Operator-capture orders | lead and user |
| Reconcile warnings (promise gate, canonical sync, orphan plans) | the owning lead, by mail |
| Waiting-on-you questions | the user's session only |

The session role reads from one resolver. A live team's `holder_session` makes a session a lead. A registry row with a node set makes it a worker. Anything else is the user. `fno agent internal session context-run --role <session_id>` prints the role word, so hooks outside context-run read the same answer. Every context-run producer runs with `FNO_SESSION_ROLE` set. A role read that fails reads as `user`, which is the pre-change behavior.

The producer declaration carries two optional keys. `audience` lists the roles a producer runs for. `warning` marks the reconcile banner the fold counts. Both are ignored by the Python census expander.

## Owner ladder

One module answers "who owns this" (`owner_ladder.rs`):

1. **NodeLead**: the deepest live team whose compiled territory holds the node (`territory::node_owners`).
2. **HigherUp**: the live teams one level above that lead. This is the level-minus-one rule the ladder itself owns as the shared `rung_up`. The lead-wake arm stopped consulting it: a missed beat wakes only the idle lead.
3. **LeastLoaded**: among live leads with a beat inside 7,200 s, the fewest held nodes plus open notices. A tie goes to the newest beat. Each pick records an `authority-router` decision.
4. **User**: no live lead qualifies. The caller files the question page.

A row that its holder does not answer moves by one rule, `climb`, which the question ladder and the help router both read. It goes to the nearest live team above the holder, and a gap in the levels is no stop. A holder that is gone hands the row to its scope's successor. The lowest level number keeps it. The clock is the holder's next beat, and `unanswered` is its one definition.

A rung whose holder session equals the asker is skipped, so a worker never routes to itself. An unreadable registry is `Err`, never an empty team list. The ladder never resolves out of a half-readable world.

## The notice_route arm

The daemon arm beats every 300 s over each workspace project root's `.fno/.reconcile-result.json` and `.fno/.orphan-plans-result.json`, plus the config root itself. A repo outside the workspace map still reaches an owner. Each warning resolves through the ladder. One deduped mail per owner goes through `fno/notice-router` (the system-sender lane, with the resume fallback). The mail carries the same cause text the hook printed. A held-node warning keeps the result row's refusal line verbatim as the cause. The node, the reason, and the remedy command then reach the reader. The dedupe store is the `notice-route` condition in `~/.fno/agents/conditions/open.json` ([fleet signal](fleet-signal.md)): a sha256 over the sorted `kind:node:cause` triples, kept 24 h. A durable-queued mail counts as delivered and records: the bytes sit in the worker's queue and land at the next turn. A busy lead's unchanged set sends once instead of once per beat. The arm renames each consumed result file to `.shown`, the rename the hook did before. A user-rung group files one question page through `fno inbox outstanding ask --question-file`. The page's title heading is the refusal line, and question-intake stores that heading as the question. The ask passes `--subject` with the same line, so the intake's subject+node dedup applies. A repeat pass over the same held node and reason finds the open page in the question index. It rewrites the page file in place instead of filing a new ask. This holds while the question stays open.

The session-start hook keeps only its trigger duty: the stuck-harvest advisory, the pr-watch self-heal, and the throttled reconcile fire. The advisory prints for a retro sentinel that is older than 24 hours or has no readable age.

## The repeat-failure and banner fold

An hourly pass reads the trailing 7 days of every `~/.fno/spaces/*/events.db`. A store nobody wrote in that time is skipped on its file time. The allowlist is event types ending `_failed` or `_dropped`. The key is type plus the normalized error. A type with no `error` uses its `reason`, then its `stage`. Digits, hex runs, uuids and absolute paths collapse to one token, capped at 160 chars. Rules:

- 3 rows of one key in 24 h file one bug node tagged `failure-key-<sha8>`. The details carry the first ts, the last ts, and the count. The fold asks the graph for that tag before it files, so one key never gets two nodes. An open node for the key takes one encounter instead, at most once per pass.
- A done node whose key recurs after `completed_at` reopens to triage. A key that reached its node through `superseded_by` acts only at 20 rows in 24 h. Below that a finished successor stays closed.
- A 24 h doubling at 20 or more rows mails the owner a question once per day. So does a 3-day-old node still growing.
- Steady-noise types (`transition_rejected`, `graph_status_drift`) file only past three times their 7-day daily average.
- A warning producer whose one content_hash reached 3 distinct sessions inside 24 h folds as `banner_repeated:<producer id>`. A producer that printed nothing never counts.

The fold ledger is `~/.fno/state/notice-route/fold.json`. The node still carries the tag a human can grep. A merge resets the count window to `completed_at` (the reopen rule reads it), and recurrence reopens.

## Urgency

A daemon notice to a lead is `act` or `inform`. An `act` notice goes live at once. An `inform` notice is stored as a `routine` bus row and starts no turn. The lead's next prompt shows it as one line per sender. When the stored write fails or the recipient holds no role, it goes live.

| Notice | Urgency |
|---|---|
| Lead-settle: green PR that GitHub reads clean | act |
| Lead-settle: green PR with blockers | inform |
| Lead-settle: merged and node closed | inform |
| `promise_unmet` that names PRs still unmerged | inform |
| `promise_unknown` | inform |
| `orphan_bound` | inform |
| Repeated failure filed as a node | inform |
| Every other reconcile warning and repeat-failure notice | act |

A new kind that nobody classified is `act`, because a stored notice waits and a decision must not.

## Parks after a hand-off

A park records the session of the lead it waits under. When that lead handed its team on, the park passes to the live holder of the same scope. When the scope was split again, it passes to the deepest live team that holds the park's node. The successor's two beats count from the hand-off, then it gets one mail and no question row. A park whose node no live team holds becomes a blocker as before. A park holds while a live lead has mailed the worker since it parked. A worker that waits on a line only the user can type parks with `on="user"`, and no lead is asked about it.
