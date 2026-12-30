# The decision record

Every door that takes a decision id also takes its short number: `D142`, `d142` or `d-142`. A question takes a number the same way: one record, one number, both letters resolvable on every door. See [Short numbers](multiplayer.md#short-numbers).

A ruling stated in chat dies with the context. Weeks later, the operator asks, "there was this thing we discussed, what happened with that?" This page explains recording, storage, and current-law queries.

Every ruling names who it serves: `--audience internal | customers | customer:<persona>` (no default). It carries the goal behind the ask (`--why`, the user's own words for a user-sourced ask). When the scope names personas, the ruling adds the persona job (`--job <persona>/<job-slug>`). An answer carries its question's scope and why. The receipt names the carry. Unsure? `--audience ask` stores `audience?`.

## The command

```bash
fno inbox decide pr-1234 "recall moves to a machine-wide index" \
  --rationale "the global journal rotates and a union read is 793 MB" \
  --option "global journal" --option "machine-wide index"

fno inbox decisions pr-1234  # newest first, superseded rows marked
fno inbox decisions --lane law         # only operator-entitled rulings
fno inbox decisions                     # the recent decisions across every subject
fno backlog decide-reindex                 # backfill records written before the index
```

A compatibility shim directs older callers to `fno inbox decide`.

A question judge verdict is no decision. It carries no authority and no index row. See [the judge](attention-items.md#the-judge).

## Two producers, both explicit

`fno inbox decide` records a ruling that has no question on file. `fno inbox outstanding clear --answer` records the answer to an open `operator_question`, because an answered question IS a decision.

Both are explicit on purpose. Automatic classification of "was that a ruling?" is judgment on a truncated view, which `docs/architecture/memory-system.md` records as deprecated for cause.

## Closing a question

`fno inbox outstanding clear <qid> --answer "..."` writes a graph decision, mirrors it to both decision stores, and closes the question in the project journal and question store. It prints an id receipt before node projection and mail delivery.

When the same answer is cleared again, the graph decision supplies the resume key. The transport reuses its id and fills missing mirrors or close rows. A different answer is refused with the existing decision id and the safe close or retract path.

When every id succeeds, clear exits 0. An unknown id exits 4, a different-answer refusal exits 3, and a write failure exits 1. The final line reports counts for closed, resumed, already closed, unknown, and refused ids. No line is a bare count.

## Authority lanes

Every read derives an authority lane in the engine. One lane function in `decision_index.rs` does it. `operator` and `chat_attested` authority is the standing lane, `law` in the `lane` field. Agent and role authority are both `coord`. `beastmode` authority is `grant`. The human list leads with `LAW`, `coord`, or `grant`. `--lane law|coord|grant|unattributed` filters at that same engine seam. The `lane` value keeps its stored spelling, so every reader of the field keeps working.

Every write door checks one enum: `operator`, `chat_attested`, `role`, `agent`, `beastmode`. `fno inbox decide --authority` takes the same values less `chat_attested`. Only the standing door and a chat-attested clear write that value. Any other value is refused, and nothing is recorded. The clear door alone writes `unproven`, on an answer it replays from a page or a row. That value sits in the `unattributed` lane. Pass `role` for a lead ruling inside its own role scope. The door checks the claim. An agent session must hold a live team in the registry. If the subject names a node, that node must sit inside the caller's territory. A caller with no session identity and no terminal is refused. The visual-approval gate clears on a role row at the PR's bound node. A role row from any other session is a hole in that gate.

Stored rows carry older spellings. A read maps `team` and the retired lead-tier names to `role`. The role migration table in `role_migration.rs` owns that list. So 607 role rows read `coord` and end with their subject. Any other value outside the enum reads as no authority, in the `unattributed` lane. The closed set is NOT in `schema.yaml`. A schema enum makes `fno backlog decide-reindex` reject the old spellings, and that drops recall for real rulings.

## Scope, expiry, delivery, selector and challenge

A decision carries a scope and three more settings beside its text.

- **Scope** says who the decision serves: `internal` (our own operation, never shipped), `customers` (every customer) or `customer:<persona>`. Every record door requires `--scope`, with no default. `--scope global` is refused, because global names every user. Where a decision binds our own sessions is a separate field, called reach (see Selector).

- **Expiry** is the moment a decision stops binding. By default, an answer to a question ends with its subject, in every lane. Its node closes, or the PR its door subject names merges. The door subjects are `merge-grant:`, `merge-freeze:` and `pr-hold:`. A coord row ends the same way. A standing decision from the standing door has no default end. Use `--expiry` to state another end: `node[:<id>]`, `pr[:<repo>#<n>]`, `date:<RFC 3339>` or `never`. Both `fno inbox decide` and `fno inbox outstanding clear` take it. The rule set and the store reader drop expired rows. They read only the node ids the rows name, so a prompt hook pays no graph scan. Five board answers predate `--expiry` and state a general rule. By lead ruling D3356 they read as `never`: D3199, D3029, D3024, D2965, D2809.
- **Delivery** is where copies live. Every row reaches the fno store. Use `--delivery rules,memory` on `fno inbox decisions set` to add copies. Claude gets an fno-owned file in `~/.claude/rules`. Codex, opencode and agy get an fno-owned block in `~/.codex/AGENTS.md`, `~/.config/opencode/AGENTS.md` and `~/.gemini/GEMINI.md`. Claude auto memory gets one file per decision, under the decision's project. fno never writes `~/.codex/rules`, which is codex exec policy. Each copy carries the decision id and D number. One sync rewrites every copy from the live set. It runs after each door that changes a decision, and on the hourly question sweep. So a decision that ends loses every copy.
- **Selector** picks the sessions that receive a decision. It has two parts: the scope layer and the filters. The scope layers are `global`, `user:`, `project:` and `machine:`. The filters are the keys in `law_filters.rs`, such as `type=bug`, `role=worker`, `project`, `lead` and `difficulty`. The daemon serves one built rule set to many sessions. So the hook judges filters in the calling session's own process. Use `--at-skill <skill>` to make a decision a tier-0 rule at that skill. Then it reaches every matching worker on every harness the rules hook covers. Ranked retrieval plays no part. Use `--at-command <glob>` (repeatable) to fire a decision at a Bash command. Use `--at-door <send|spawn|merge>[:<subject-glob>]` to fire it at a door. Each flag adds a tier-0 action rule beside the prompt rule. A law about an action then reaches the session at the action. Ranked prompt text no longer decides it. A file cannot test a session fact, so a filtered decision cannot take `rules` or `memory` delivery. The reach field stores the scope layer. `--reach global|machine[:<id>]|user[:<name>]` sets it, and a project decision needs no flag.

Example: workers on fno bug nodes get the fix route at `/fno:target`.

```bash
fno inbox decisions set bug-route "On a bug node, run /fno:fix investigate and the Premises section of /fno:verify-footnotes before the first source edit" --filter role=worker --filter type=bug --at-skill fno:target
```

A lead can **challenge** a live decision: `fno inbox outstanding ask --challenges <decision-id> --question-file <path>`. The question file carries the evidence read, the alternative path and the cost of each side. The decision stays live until the user answers. One decision has at most one open challenge. The intake refuses a second one and names the open one.

Every write door also checks for a near live ruling before it records. A near ruling shares six or more topic words with the new decision. Those words are also half of the shorter text, or more. In that case the door refuses until the writer names each near ruling. `--supersedes <id>` retires it, and `--keep <id>` keeps it. The user's own board answer is the ruling, so it is never refused. Near a live ruling it prints that ruling as a warning line and records itself as superseding it. A `--keep <id>` on the answer keeps that ruling instead.

The standing door (`fno inbox decisions set`) records conflict resolutions only. When the subject carries no live law and the call names no `--supersedes`, nothing conflicts. The door refuses and names the plain channel. `fno inbox decide` records the ruling instead. `--expiry never` makes a plain decision standing. A store that does not exist yet counts as no live law. The refusal holds on a fresh install, and the plain decision door bootstraps the store. A store that exists but reads damaged proves nothing. The gate skips, and the write never blocks on a broken read. A PR door subject (`merge-grant:`, `merge-freeze:` lift, `pr-hold:`) keeps the old path. It is a per-head machine contract the merge gates read, not a policy law. A ruling with no subject still records: the conflict read is per subject, and a subjectless row has none to read.

## Which field a reader can trust

A row is quoted far more often than it is read in the list, and a quoted row carries no lane column. So provenance has to survive on the row itself. Eight fields. `decided_by` is the one fact about who ran the command, and `user_sig` is the one fact about which user key stands behind the row.

| Field | Who writes it | What it means |
|---|---|---|
| `decided_by` | stamped from the ambient session, always, when one resolves | who recorded the ruling. This is the field to trust. It cannot be typed. |
| `attested_by` | only a caller with no session identity AND a terminal on stdin | a name a person stood behind, rather than a handle a process stamped |
| `proven` | the question board and `outstanding clear`, on an answer in the user's name | `true` when the lane that recorded it proves the user. It is not proof of a trust store row, so a gate must read the trust store instead. An older answer has no field, and the listing prints `before proof`. See [which answers prove the user](authorized-merge.md#which-answers-prove-the-user). |
| `needs_board` | the needs door, on a paired device answer | `true` when the question asks for a merge grant or a retraction. The device can give neither, so the user answers again on the board. |
| `relayed_by` | filled from `--decided-by` when the caller is not the decider | a name the caller supplied for someone else. A claim, not a stamp. |
| `session_provenance` | every decide door, when the caller resolves as a session | the full session id, the harness, the transcript path, and the user turn the row answers. `fno inbox decisions <subject> --provenance` prints it. |
| `user_cert` | the decision, retract, restore and renew doors, on a machine with a user certificate | the certificate: a user name and user key bound to this machine's key, signed by that user key |
| `user_sig` | the same doors, beside `user_cert` | the machine key's signature over the row except `subject`. A certified reader binds a wide row only when it verifies under its own user key. |

Three caller states decide which of those get written, and the third fails closed.

1. A session identity resolves. The handle is stamped into `decided_by`, and the row reads as coordination.
2. No identity, and a terminal on stdin. `attested_by` is written. With no `--authority`, the row records as operator decision, the same lane `fno inbox decisions set` gives this caller.
3. No identity, and no terminal. Superuser authority is REFUSED. `decided_by` says `unattributed-caller`.

Decision is defaulted in state 2 only, and only for the person at the terminal. A `--decided-by` name other than `operator`, or a mail origin below operator, is someone else's ruling and records with no authority. On 2026-10-23 a user's own `fno inbox decide` at a terminal recorded with no authority. It read `unattributed`, so the merge hold it answered refused it. A flag the decision door never asked for bought no protection, because the decision door already gives this caller the operator lane.

State 3 exists because state 2 used to be everything that was not state 1. That made attendance an ABSENCE, and `env -u CLAUDE_CODE_SESSION_ID fno inbox decide --authority operator` was enough to forge an attested row in the standing lane.

Say the residual limit out loud, because it is narrower than the rule it satisfies. A tty is OBTAINABLE: `script -q /dev/null <cmd>` reports one from a context with no person in it, measured on this machine. So the terminal raises the cost of forging decision and does not prevent it. Forging decision through this command takes one deliberate act, a wrapped tty, which is also the cost at `fno inbox decisions set`. It does not happen by accident.

### Session provenance

A `decided_by` handle is the first eight chars of the session id. The row also records the rest. If the caller resolves as a session, the row also carries `session_provenance`. The field holds the full session id, the harness, the transcript path, and the id of the user turn the row answers. The turn is the last real user turn the transcript held at write time. A relayed ruling stores the relaying session and the user turn it quotes. The turn pointer is pinned at write time because a transcript only grows. A later read cannot recover which turn the ruling came from.

`fno inbox decisions <subject-or-id> --provenance` prints the block. It prints `session:`, `harness:`, `transcript:`, and `turn:` with the quoted excerpt. The transcript line prints the stored path. With no stored path, it resolves from the stored session at read time. An unresolvable session prints `(unresolved - not-found)`. A row without the field prints nothing, so old rows read as they always did.

### Chat-origin probe

On 2026-08-24, Claude Code 2.1.241 emitted a real `UserPromptSubmit` payload for a disposable sentinel. The positive classifier matched `hook_event_name`, `prompt`, `session_id`, `transcript_path`, `cwd`, `permission_mode`, and the extra `prompt_id`. Its redacted shape digest was `03b48a08fb318830886b5dc8ac822ab7ca881a9c78da147efe3eb4f3ed17f329`. The verdict was `origin_provenance: not_exposed`. The payload carried no harness-authenticated human-origin discriminator. A disposable pane did not confirm live delivery of the separate mail sentinel, so no mail payload is claimed as empirical evidence. The permission-gated fallback that once stood on this finding is retired (`skills/decide/LIMITATIONS.md`). It refused a headless session and was waved through by an attended chat, which is the shape a mail injection arrives in. Recording is one user-invoked step now. The row says `chat_attested`, which claims a chat approval and never a human origin.

That claim is scoped to the command on purpose. The index is an append-only file that nothing authenticates. One raw line written into `~/.fno/decisions.jsonl` reads as decision, and `fno backlog decide-reindex` re-emits a forged journal row verbatim. No local signal proves a human is present, because a caller that owns the process owns every local signal. Proof needs an out-of-band attestation this command cannot mint for itself.

On 2026-08-19 an agent passed `--decided-by "J.N. Choi"`, and that name landed in `decided_by`. Five workers had been told to verify their orders by reading that field. Each did it correctly and got a fabricated yes.

The split closes that without deleting the honest case. An agent relaying a real operator answer still records the name, in `relayed_by`, where a reader sees who typed it.

## Looking one up

A decision id is a lookup key. A new decision's id is its number, `D<n>`. A row from before that keeps its hash until the migration runs. `fno inbox decisions D142` returns that decision whatever subject it was filed under, and `--json` says `matched_by: "decision_id"` so a machine reader is never confused about which key answered.

A subject is matched exactly, casefolded, and never guessed. There is no alias table. The checked-in repository catalog that declared one is deleted. So `handoff` no longer reaches `target-self-handoff`, and the honest answer is `none`. Do not add a fuzzy matcher in its place. A miss is a statement about the query. A wrong guess is a statement about the world, and that is the worse failure.

Every read of a subject also scans for near misses and names them with their counts. Without that scan, a ruling filed under the free-text subject `force-push policy` stays invisible to `--subject force-push`.

Even where the exact subject DID answer, the scan still runs. The case that cost a reader four rulings returned one row, not zero. A scan gated on an empty answer stays silent on exactly that case.

A miss never claims the store is empty. An argument shaped like a decision id that matches nothing is told it is shaped like one. Every miss is a statement about the query, never about the world.

The fixed cutover is `2026-08-21T00:00:00Z`, chosen to safely postdate every row produced by the old deployed writer. Before that point the writer stamped agent coordination as `operator`, so every pre-cutover operator-shaped row renders as `unattributed`, including rows that answered a question. This deliberately creates a narrow transition window in which a genuine operator ruling is not called law. That under-claim is safer than fabricating authority, and the append-only index is never rewritten. After the cutover, the engine guard makes `operator` an earned value, so new operator rows are decision even without a question.

There is no new recording gate, and none is needed. `crates/fno-agent/src/gate/loopcheck.rs` already holds a session that closed its own question with an answer and emitted no matching decision. Its refusal already names the command. That gate is starved, not missing: only two `operator_question` events exist across 194,109 events.

## Three local stores

| Store | What it is for | Path |
|---|---|---|
| Machine journal | Durability: the first write of a decide, standing-door or retract row | `~/.fno/events.jsonl` (store: `~/.fno/db/events.db`) |
| Decision index | Local project-policy recall | `~/.fno/decisions.jsonl` |
| Graph projection | The node view, for anyone reading the node | the subject node's `decisions` array |

Rust readers do not read the JSONL alone. `decision_index::default_store_live` reads graph.db decisions plus the JSONL rows the db lacks. The merge keys match `_read_index`, so a ruling the db holds is never invisible to a Rust reader.

One `fno inbox decide` call writes the journal, then the index, then the projection. A failed index write is not a success: the command exits 1, because a write the operator cannot read back is worse than a refusal.

It does NOT ask for a retry. The durable event has already landed by then, so a second run records one ruling twice under two ids. Both producers say so and name `fno backlog decide-reindex` as the recovery.

A failed PROJECTION does not fail the command at all. Both durable stores already hold the decision by then, so the ruling is recorded and recoverable. Only the node view is missing, and the command says which decision id it is.

The graph write gets a retry. A peer machine reads only the graph decisions table, so a refused row there never reaches it. A machine that shares its backlog runs a store beat. Once a minute, the beat replays each index row the table lacks, at most 50 per pass. The row keeps its own id and ts, and the next flush ships it to the primary. `fno backlog decide-reindex` runs the same replay at once and prints `graph_replayed` and `graph_refused`. A row the store refuses again stays in the index for the next pass.

## A ruling an agent makes about another node

Agents answer by default (ruling of 2026-09-14): an agent session records coordination decisions with `fno inbox decide`. Only the `operator` authority refuses an agent session there, because the superuser lane is not an agent's to claim. An agent that rules out another node's work records the verdict where that node's readers already look.

The one exception is the question clear door. `fno inbox outstanding clear` refuses every agent session on a question asked of the user. A role can clear only a question it asked itself, with `--authority role`. The question board is the user's answer lane, and the refusal names it. One exception covers a moot question. The lead's live team scope must hold the node. If the asker is gone or the node is done, the lead withdraws the question. If a newer ask in the same head-scoped family supersedes the ask on that node, the lead withdraws it too. A re-ask at a new head is a moot ask even while the asker reads live. The lead names its ruling in `--answer`. The close records `withdrawn by lead <handle>: <ruling>` as coordination. It writes no decision and mails nobody. A lead outside that scope is refused. A successor lead inherits the scope, so it gets the same right.

The plan frontmatter carries it. The blueprinter writes the rejected node and its reason under `consolidation.rejected`, beside the outcome. That key is the one store an agent session can still write a cross-node ruling into.

Four readers surface it. `fno inbox decisions <id>` prints the ruling before the index answer. The think inspect receipt carries it as `graph.plan_rulings`, where the blueprint Consolidation Gate reads it and halts. `fno backlog undefer` and `fno backlog unsupersede` print it to whoever reverses the node's park. The readers resolve the plans directory with `plans_content_dir()`, so the `.claude` plansDirectory override holds.

A plan ruling is coordination between sessions. It is never a standing decision: the standing lane stays operator-only, and nothing here changes that.


## Why the index is separate from the global journal

The first write of a ruling goes to the machine journal, under the state root. It went to the project journal until 2026-12-22. A sandboxed Codex worker can write the state root, but not the main checkout's `.fno` folder. So the first write failed and the worker recorded nothing, not even its own park order. The folder stays outside the worker's grants, because it holds the `config.toml` its gates read. An answer from `fno inbox outstanding clear` still mirrors to the project journal, beside its question. The stop hook and `fno backlog decide-reindex` read both places.

The event GC deletes rows classified `retention: ephemeral`. `operator_decision` carries an explicit `retention: durable` key, so the GC keeps it.

That key changes no behavior today, and it is not decoration. The schema default is already `durable`, so the record survived by inheriting it. The whole recall promise rested on a default three thousand lines away, one edit from not holding. The key states the guarantee at the entry instead.

Recall needs one machine-wide file, and two candidates were rejected.

- The machine journal holds every event kind, not only rulings. Its store is 2.3 GB on this Mac. A recall read wants one small file.
- Folding every project journal per read does not scale. The machine-wide graph names 83 project roots, and their journals total 793 MB.

So the index is its own file, it never rotates, and it holds nothing else. It carries the same `operator_decision` envelopes and is written with the same `append_event`, so it inherits validation and the mutex and needs no second parser.

## The subject convention

A decision subject names a topic. `fno inbox decisions set` refuses a bare node id or `pr-<n>` subject and exits 3. A ruling filed under the id of the work that prompted it is invisible to a reader who starts from the topic. That invisibility is the defect this page exists for. The node-id and `pr-<n>` convention stays for coord decisions recorded with `fno inbox decide`. There the id IS the recovery path.

When a node exists, use its id. Otherwise use `pr-<n>` or the canonical subject the standing query returns. Durable design work must use that exact spelling so a new synonym does not split history.

The reader takes every subject the writer takes. That is the defect this page was written for. The writer accepted free text while the reader resolved a graph node first, so a ruling about `pr-923` was written, receipted, and lost.

Both sides expand, not just the query. A subject that names a node answers to every spelling of that node: the id, the slug, any case. The operator records under whatever was in front of them. The receipt then prints the canonical id as the way back. A reader that expands only the query sends them to a command that returns nothing.

A subject that names no node matches itself and nothing more. A decision about `pr-92` never answers a query for `pr-921`.

A decision with no subject at all is reachable only through `fno inbox decisions` with no `--subject`. When the question names no node, that is what `fno inbox outstanding clear --answer` writes.

## Supersession

`--supersedes <decision-id>` overturns an earlier ruling. The older row stays and is marked `[superseded by ...]`, because a reader of an overturned decision must be able to tell it is not current.

The graph projection stamps that mark at write time under the lock. The index is an append-only history from the reader's perspective, so the reader derives `superseded_by` from the rows it scanned.

A same-subject decision supersedes the live decision on that subject by itself. A contradicting ruling can sit under another subject. On 2026-11-12 the lead ruling D3310 sat under a node id. It said fno-app versions in lockstep with fno. It stayed live beside the decision D3322, which gave fno-app its own version line. So `fno inbox decisions set` also reads every live decision and role ruling in the same scope, subject and decision text together. A ruling that shares six or more topic words, and half of the shorter text, is near. The door refuses until each near ruling is named, by `--supersedes <id>` or by `--keep <id>`. `crates/fno-agent/src/backlog/law_reach.rs` holds the bar and the measurement behind it.

## A decision reaches open work

After the write, the door finds the open nodes the decision touches. It ranks open nodes by the decision's words, rare words weighted higher, and takes at most five. It adds every open node whose text carries a `--sweep <word>`. Each node owned by a live session lock gets one mail from `fno/law-sweep` that names the decision, the node, its PR and its plan. A node with no owner session prints one stderr line for the recorder. The word match misses a node that names the changed thing in other words. The fno-web desktop guide never says `fno-app`. So the recorder passes `--sweep desktop`.

## The decision log

`decision-log.md` sits beside the project's plans dir, one level up from it. The decision door rewrites it after every write, retract, restore and renew. It lists every live decision and role ruling by subject, newest first, then the rulings retired in the last 30 days. `fno inbox decisions --log` rewrites it on demand and prints its path. The store stays the record. The log is where a person reads what was decided.

## Traced decisions

Every cross-rung ask is one traced decision. The ask, the lead's route (answer-self versus escalate, with the class), the question, the answer, and the correction all link by id. One hop is one `decision_span` row in the project journal, `<space>/events.jsonl` under the state root. Until 2026-12-23 the row went to `<checkout>/.fno/events.jsonl`, which a sandboxed worker cannot write, so its asks left no row. The rules report, the intel lenses, the freeze fold and the outside-merge check still read that old store for history. No span is written there now. Hops that already have a natural id (the question row, the decision row) carry the same `trace` envelope instead of a second row. The envelope is `{trace_id, span_id, parent_span_id?, actor_session?, actor_kind, comms, recipient_session?, recipient_kind?}`. When the session holds a live role, `actor_kind` is `lead`, and any other resolved session is `worker`. An attended terminal with no session identity is `user`, and daemon or scheduler work is `sweep`. A machine arm with no session of its own reads `sweep` through a launcher stamp. The daemon close sweep and the detached finalize queue stamp `FNO_ACTOR_KIND=sweep` on the child. Any other stamp value is ignored: the stamp names a sweep and never forges a session actor. The class enum is `public-surface`, `irreversible`, `money-security`, `law-change`, `gate-override`, `none`. The spans:

| Span | Row | Emitted by |
|---|---|---|
| ask | `decision_span` span_kind=ask | `fno agent internal mail record` at the mail send chokepoint, when the body opens `Approval:` |
| route | `decision_span` route=self or escalate, with the class | `mail-record --reply-to` (self), or the question intake on `answers_ask:` (escalate), or `fno inbox decide --answers-ask` (self) |
| question | `operator_question` + trace | the question intake; span_id = question_id, parent = the route span; the trace names the rung holder for a lead-rung card, else the user |
| answer | `operator_decision` + trace | `fno inbox outstanding clear` or the decide door; span_id = decision_id, parent = the question or route span |
| correction | `decision_span` span_kind=correction + `operator_decision.overturns` | `fno inbox decide --overturns <span-or-decision-id> --authority operator` |

One query reads the whole decision path for a node (read-only, immutable open, so a query never competes with a writer):

    sqlite3 "file:<events.db>?mode=ro&immutable=1" "select ts,type,json_extract(data,'$.trace.span_id'),json_extract(data,'$.trace.parent_span_id') from events where json_extract(data,'$.trace.trace_id')='<node>' order by ts"

The route span and the question row come back in parent order. The schema entry (`decision_span`) and the Python `validate` gate the enums. The Stop-boundary rule table ([event-rules](event-rules.md)) acts on these rows.

## Backfill

`fno backlog decide-reindex` makes the index a superset of what already exists. It folds the journals first, then every `decisions` array on the machine-wide graph, and appends anything whose `decision_id` the index does not already hold.

Journals win a tie because a journal holds the event as written. A projection row is derived and can be lossier: the oldest one on this machine dropped `subject`, the one field a recall query reads. A projection row with no subject falls back to the node it sits on.

The command is idempotent by decision id, so a second run adds nothing.

## Lifecycle and standing decision

The index remains append-only. A retraction is a new `decision_retracted` event, never an edit or delete: `fno backlog decide-retract D142 --reason "the decision no longer applies"`. The command resolves the target first, refuses a blank reason or unknown id, and requires the operator lane to retract an operator law. A session retracts a `chat_attested` decision with `--quote "<the user's words>"`, and the quote rides the retraction event. `fno inbox decisions restore <id>` undoes a decision retraction. It re-records the row under a new id with `supersedes: <id>` and `restores: <retraction id>`, so every reader sees the old id superseded by a live successor. `fno inbox decisions renew <id> --until <date>` re-records a live law with a new end date. Both copies keep what the law says and where it applies, including a reach changed by `rescope`. A copy that an earlier release wrote with no reach takes the reach of the decision it supersedes. Who recorded it and on what words come from the new call. The same lane rule applies: a session restores or renews only its own kind. If the project journal is durable but the recall-index append fails, the command names `fno backlog decide-reindex` and never recommends retrying the retraction.

Every row carries a derived lifecycle: `live`, `expired`, `superseded`, `retracted`, `unknown`, or `unscoped`. Human output leads with that marker, and JSON includes `lifecycle`, reason, and any positive closure evidence. `--state live|expired|superseded|retracted|unscoped|all` filters the same projection. If a coord row is stamped to a node, it expires only after that node's graph entry has positive closure evidence. If a repository-scoped PR row exists, it expires only after its exact graph binding is marked merged. A failed graph read makes the lifecycle `unknown`. The command names the unread graph on stderr, and every state filter keeps the row. Missing or ambiguous closure evidence is `unscoped`. Neither `unknown` nor `unscoped` is live. Decision does not expire because a node or PR closes.

The standing query is law-only and lifecycle-filtered: `fno inbox decisions <topic> --lane law --state live`. JSON adds the canonical subject and a `current_law.status` of `single`, `conflict`, or `none`. Human output prints `CURRENT LAW`, `LAW CONFLICT`, or `NO CURRENT LAW`. Only `single` is an actionable current answer. Conflict never chooses the newest, and a damaged index is a nonzero read failure rather than `none`. A live coord row, an expired coord row, superseded or retracted decision, and an unattributed row cannot authorize an outward or irreversible action.

## Decision carries a scope

Decision is recorded where it is made, and scope names who it governs. The vocabulary has four values: `global`, `project:<slug>`, `machine:<id>` and `user:<name>` (older rows read `person:<name>`). The slug is the settings project name, the same vocabulary a graph node's `project` field uses. A decision and the nodes it governs answer one resolver. The machine id is the claim store's id, and the user is the `identity.rs` resolver that [multiplayer.md](multiplayer.md#the-person-beside-the-machine) describes.

The decision door (`fno inbox decisions set`) stamps the recording session's project by default. Widening is explicit on the door itself, because decision is never inherited by silence. `--global` widens to every session. `--machine` and `--user` bind this machine or this user, and `--machine=<id>` or `--user=<name>` names another one. One decision takes one of the three flags. A global decision, or one that names another machine or user, needs a user certificate on this machine first ([multiplayer.md](multiplayer.md#the-user-certificate)). With none installed, the door refuses, names the two key commands and records nothing. A stated `fleet.owner` does not open the gate, because a name is not proof. A certified machine signs every row it records.

A decision also takes filters beside its scope. `--filter <key>=<value>` limits the decision to sessions where the fact matches, and `--not <key>=<value>` excludes them. A value is one choice or a comma-separated list, and a `branch` choice ending in `*` matches by prefix. The keys are `node`, `epic`, `project`, `priority`, `size`, `difficulty`, `domain`, `type`, `harness`, `provider`, `model`, `branch`, `role` and `lead`. The session answers each one. `FNO_NODE` gives the node. The node's graph row gives the epic, project, priority, size, difficulty, domain and type. `FNO_AGENT_HARNESS`, `FNO_ROUTE_PROVIDER` and `FNO_ROUTE_MODEL` give the harness, provider and model. The checked-out branch gives the branch. A session that holds a live team has the role `lead`. Any other agent session has the role `worker`. A rule can also name one session by its handle. The lead is the holder of the live team whose territory covers the session's node, by name or by session handle. Every filter must match before the decision applies. A session that cannot name a fact passes that filter. The keys `lane`, `pr_label` and `pr_over_lines` have no session fact yet, so the door refuses them. A repo outside the work map makes the door refuse and name the path it failed to place. The door fails closed so a guessed stamp never lands, while every reader fails open.

A decision also takes a guard, the end condition, beside its filters. `--until` sets it: `date:<when>`, `for:<30m|2h|1d>`, `event:<node>` (the node closes) or `set:<node>,<node>` (a set frozen at record time that drains as its nodes close). A `--read` command runs at record time, and its output is kept as an `expiry_ref` of kind `reading`. `fno inbox decisions recheck` re-runs each reading and reports a moved one as stale. With `--apply` it retracts a decision whose guard fired, and the retraction is the receipt. A date guard retires in the index read itself. The lead check-in runs the recheck on every beat.

Every decision reader filters. Global decision reaches every session. A project decision reaches only that project's sessions. A machine or person decision reaches only the sessions that resolve that id or name, with or without a resolved project. A session that reads no machine id fails open and sees a machine law. The retract, restore and history doors still reach every machine and person decision, so the owner can undo one from any machine. A restore re-records the decision, so restoring a wide decision meets the same certificate gate as recording one. No event carries an identity, so the rule set judges these two scopes at build time. A row with no scope reaches only fno sessions, because all 82 pre-scope rows were recorded in fno. The general ones are promoted by the rescope door, not a re-record. `fno inbox decisions rescope <id-or-subject> --global` (or `--project <slug>`) appends one `decision_scope_amended` event that sets the row's reach. The row keeps its id and text, and every reader applies the newest amendment through the reach preference. The audience values (`internal`, `customers`) live in the legacy `scope` stamp and survive untouched, because the door writes reach only. Widening or narrowing a law's reach is the user's call. The door demands the operator lane, or a `chat_attested` row carrying the user's own words. The lane is tty-attended, so a piped session cannot run it.

A machine that holds a user certificate also proves what it reads. `decision_index::read_store_rows` is the one store read, so every decision reader inherits the check. There, a wide row (global, machine or user) recorded since 2026-11-03 needs a signature from the machine's own user key to bind. A retraction or supersession of a proven wide row needs the same signature. A project row and an older row bind as before. `fno inbox decisions` prints the withheld count on stderr. `fno backlog decide-reindex` reads the store with no check, so a withheld row is never re-appended.

Readers return the count they withheld. The report's JSON rows carry `reach`, the amended value, so a rescope shows in every listing. The stage block lists a decision's scope on its line. A workspace tier (`workspace:<name>`) is a rung nobody has reached. The field is a free string, so adding it later needs a reader branch and no migration.

## The cold archive and the proposal page

`fno inbox decisions archive` copies every non-live decision row into `decisions-archive.jsonl` beside the journal at the state root, dry run by default and `--apply` doing the move. The move is a projection, not a delete. The store's append-only contract stands, and the default reads skip the archive's row keys, so listings stop carrying retired, expired and superseded rows. The citation gate joins the archive back in (`read_store_rows_everything`), keeping the predicate no-row, not no-LIVE-row: a moved row's id stays resolvable. A missing or unreadable archive reads as empty, the fail-open posture of every reader. The archive lines hold ts, type and data, and the db's `source` column is not carried. `fno inbox decisions rescope --proposal` prints every live law with its effective and proposed reach, and the evidence cited, for one-pass approval. The approved rows go back through the same door one rescope at a time.

## The pruning pass

`fno inbox decisions upkeep propose` reads every live row and writes `decision-retire-proposal.md` beside the decision log, or the file `--output` names. It proposes only what a measurement proves dead. A `merge-freeze:` row is never proposed, because its lift row overrides a freeze record that outlives it. Every line is an unticked box with its reason, and nothing retires on the write.

- A `merge-grant:` or `pr-hold:` whose PR GitHub reports merged or closed.
- A grant or hold on a PR that no longer resolves, once it is 14 or 30 days old.
- A release cut whose `v<version>` tag exists.
- A row whose text opens `WITHDRAWN`.
- A row whose node subject is done.
- The older rows of a freeze that a later `lift` row ended.

`fno inbox decisions upkeep retire --from <file>` retracts the ticked lines through the attended retract door, so the operator tty and the undo receipt are that door's. `--all` ticks every line. A grant recorded through `fno inbox decide` has no default end. A default PR expiry reads `unscoped` for a PR with no graph binding, and the merge gate then misses a fresh grant.

## Start, state and window

A decision can carry a start, a state and a window beside its scope. `--from date:<when>` or `--from event:<node>` keeps the decision off until that time or until the node closes. `--while <cmd>` keeps it on only while the command exits 0, and a decision takes the flag more than once. `--between HH:MM-HH:MM` keeps it on inside a daily window in the machine's local time, and the window can wrap midnight. All of them must pass. The row stores them under `when`. `--until YYYY-MM-DD` names the last day the decision binds, and the rule fires a heads-up in that last day. `fno inbox decisions renew <subject-or-id> --until YYYY-MM-DD` moves the end by recording a copy that supersedes the old row.

The rule set build never shells out, so it reads a cache at `law-when.json` in the state root. The record, match and stage doors refresh the cache, and a state reading younger than a minute is not re-run. A reading that cannot run keeps the last answer. With no answer at all, the decision stays on, as it does for every decision reader that cannot decide. The retract, restore and history doors ignore `when`, so the owner can undo a decision that is off.

## Where decision reaches a session

No session loads decision in bulk. The SessionStart decision read is deleted (ruling of 2026-09-14): it read every live row, blew the hook's ten-second bound, and delivered nothing. A decision reaches a session two ways, and neither loads all law. First, a decision the superuser confirms graduates through the `graduation` field every decision row carries. `enforced` with `doc:<rules file>=>marker:<text>` points at a rule file the harness loads whole. `enforced` with `gate:<cmd>=>marker:<text>` points at a refusal at the moment the decision applies. Second, `ask` keeps reading decision for one subject at ask time, so the decision door's refusal still fires where the question is asked.

## Gates that consume current decision

The review-coverage gate is the reference consumer. Its merge predicate, its `fno do pr status` readiness read, and the Rust stop gate all resolve two subjects: the standing `review-coverage-waiver` and the head-scoped `review-coverage-waiver:<owner/repo>#<pr>@<head>`. Python imports the engine's law-lane live read. Rust shells the canonical query above and parses only `current_law.status` plus the single row's decision value. Only `single` waives, and only a row whose decision equals the affirmative value the coverage-waive command mints counts as that single. Row existence carries no polarity: a note or a denial recorded at a waiver subject is no waiver. A single row with no readable decision is malformed authority and answers unknown, never none. `none` leaves the ordinary predicate untouched. A conflict, a damaged row, or a failed query is UNKNOWN authority. The gate answers UNANSWERED with the probe named, never permission and never a quiet `none`. A recorded waiver is a decision row like any other. Retraction, supersession, or head movement changes the verdict the next read returns, and a stale waiver green is replaced by the computed one. The full contract lives in [review-coverage-termination](review-coverage-termination.md).

## Decision at the review stage

The standing query reaches a reader who goes looking. The failure this hook closes is the session that never looks. Measured on the live set: 11 decisions govern review under 10 subjects, and two of those subjects are bare node ids. The same three rulings were re-derived twice in one day while agents rebuilt rules a live decision already carried. So the governing decisions are put at the decision point, not behind a search.

Two hooks reach the reader. `hooks/rules-dispatch.sh` runs `fno agent internal harness hook rules --event prompt` on `UserPromptSubmit` and `--event pre-tool` on `PreToolUse`. Claude matches `Edit|Write|Bash|Skill`, and codex matches `Edit|Write|Bash`. A Skill call is the skill event. Each fire asks `fno::rules::decide` (`docs/architecture/event-rules.md`) and prints a deny, the governing rules as `additionalContext`, or nothing. The stage read `fno inbox decisions stage` answers the same question for `scripts/validate-plan.sh`: it builds a skill event from the payload and renders the decision fires under `## Law governing <stage>`. The command is a nested group on the `fno` front, because D1101 bars new top-level commands. The stage block lists every fired decision: summarized under the 2000-byte cap, then one short id line per decision the cap cut.

A decision recorded with `--paths` becomes a pre-tool rule on `Edit` and `Write` of a matching file. An inform rule prints once per session at a prompt, a skill or a tool call. The entry in `rules-seen/<session>.json` holds the rule id and a digest of the project, the text and the alternative, so an edit or a project switch prints it again. A subagent sends its parent's session id with its own `agent_id`, so its set is `rules-seen/<session>.<agent>.json`. If a payload leaves that uncertain, the rule prints. A compaction or a clear removes the rule entries, because the text left the context. A resume keeps them. Unread sources and the premises notice share the file and stay. A warn and a block print every time.

The stage classifier names the commands. `code-review`, `review`, `review-changes` and `sigma-review` classify as review. These are the same four names `hooks/review-hold.sh` carries. `blueprint` classifies as blueprint, and `target` and `execute` as target. Which decisions surface is the rule engine's answer, not a keyword table. A decision with an imported trigger fires on that trigger. A decision with neither a trigger nor `paths` is an implicit tier-1 rule, ranked by BM25 against the skill name and its arguments. The old keyword table listed 63 decisions for one blueprint. The ranked read keeps the top three over a score floor.

A failed index read is a report, never silence. The block says the index `could not be read` and names `fno inbox decisions --lane law --state live` as the manual read. Damaged rows are counted. A review with a readable index and no matching decision renders nothing. That silence is the correct answer for that input.

Known limits: a forked review skill does not always see main-thread hook context. Verification records which review paths the block reaches. A decision whose index write failed stays missing until `fno backlog decide-reindex` runs. A topic subject shaped like a node id (`add-face`) is refused by the `law set` validator even though it names a topic.

## Review and export

`fno inbox decisions --review-list` is a non-mutating operator report. It groups canonical subjects with more than one unrelated live decision after alias resolution, supersession, retraction, and coord expiry have been applied. It names every candidate id, lane, timestamp, and decision, and never chooses a winner or writes the index. Its conflict membership uses the same combined projection as the direct standing query. Legacy subjectless rows remain visible under `(unscoped)` and are counted as data-quality findings. New answers to subjectless outstanding questions use `question:<question-id>` as their recovery subject.

`--output PATH` writes the complete requested report, ignoring the display limit. `.json`, `.md`, and `.markdown` infer the format. `--format json|markdown` is explicit, and conflicting or unknown formats are refused. The command prints a positive receipt with the exact path and byte count only after the file is written.

## The Decisions table

`fno inbox decisions --table` shows every recorded decision in one screen. Press prefix+m in the mux to open it full screen. The retract and overrule keys take their text on an entry line in the tab. Enter runs the decision door from the mux client, with no pane. The notifications panel also has a Decisions tab, and each row links to its question. Each row carries state, lane, date, who decided, a quote flag, subject, and text. The keys `l`, `s`, and `a` cycle the lane, state, and author filters. `u` shows the audit queue: unattributed rows and rows with no authority, minus the rows marked reviewed.

`r` retracts the selected row. `o` overrules it with new text. `v` marks it reviewed in `mux/decisions-reviewed.json`. The door reads a real terminal as the operator proof. The pane table inherits its own terminal. The mux tab runs the door with the client's stdin inherited. The tab reads keys only from that terminal, so the door gets the same proof. Decision rows go through `fno inbox decisions retract` and `law set --supersedes`. Other rows go through `fno backlog decide-retract` and `fno inbox decide --supersedes`, both with `--authority operator`.

The upstream provenance seam owns mail-origin classification, stamped carriage, and the decision chokepoint. The decision command owns decision recording and coord-to-law promotion. It owns no human-origin proof. No harness exposes a discriminator. So recording is one user-invoked step. The row says `chat_attested` rather than claiming an origin it cannot show. See `skills/decide/LIMITATIONS.md`. This lifecycle feature consumes those seams and owns expiry, retraction, review, export, and law-only reads. It does not add another origin classifier, decision command, promotion path, or decision store.

## The operator conversation queue

A session receiving an operator ruling can record it only as `chat_attested`. Measured result: it often records nothing at all, because mail arrives as a discrete event and operator conversation arrives as a stream. `fno inbox user` gives the stream the event boundary mail already has.

The queue is derived from the whole transcript by the Rust reader `fno agent registry compaction operator-turns` (`crates/fno-agent/src/runtime/operator_turns.rs`) and cached by a per-session scan cursor. The undispositioned turns are the user turns in the transcript minus the ids already acked. Nothing writes at capture time, so a remark from an hour ago still queues. The transcript is the system of record. `<session-id>.scan.json` next to the ledger caches how far the last read got. Deleting it only forces a full rescan from byte 0. Record first through the existing commands: `fno inbox decisions set`, `fno backlog capture add`, or `fno backlog idea --source-kind operator_request` for the origin line. Then `fno inbox user ack <turn-id> --outcome law:<id>|capture:<fu-id>|node:<id>|nothing` appends one `{turn_id, ts, outcome, ref, why}` row to the per-session ledger at `~/.fno/operator-capture/<session-id>.jsonl`. That file is the receipt and the watermark at once.

The ack attributes a turn to an outcome. It never upgrades the authority lane of what was recorded. A captured decision still lands `chat_attested`. The queue classifier decides only what surfaces for disposition, never the origin a decision row claims.

## The read that produced a code fact

Eight rulings in two days named a code fact that was false. A worker re-measured each one downstream. Every catch cost a review round against the two-round cap. The shape was constant: a measured claim and an assumed one are written identically. Nobody can tell, from the ruling alone, whether the fact was measured. Specimen: a "no cwd resolves both" claim that resolved together in all eight directories tested. Specimen: a `+167` diff chunk described as a function it did not contain. Specimen: a function measured without its call graph. The 159-line function dragged a 401-line dependency with zero Rust files.

The remedy is an attached receipt, not softer language, and no confidence score: every one of the eight was stated plainly and was plainly wrong. A ruling body asserting a code fact carries `--read`, the command that produced it. The command RUNS the command at record time (`sh -c`, 20s timeout, 5-command cap, `fno agent internal target evidence-gate`) and stores the exit code and output head on the row. A string nobody ran is prose. A row with an exit code is evidence. A non-zero exit with output is a measurement, not a failure - `grep -c` exiting 1 on a real zero is the read working.

Three rules bind the gate:

- **The exemption keys on the resolved authority.** An attended operator terminal (`authority_source == "operator"`) is exempt. This covers `fno do pr coverage-waive` by construction: its authority is hardcoded operator, and the command refuses every other caller. `_resolve_decider` refuses an operator claim from a resolved session. The population the gate is for cannot claim the exemption.
- **A zero needs a control.** An all-zero answer set refuses. The standing pitfall: assert a positive marker, never an absence. A second `--read` must ride along, aimed at something known to be present. Check the axes that can move the reading: symbol, age, directory. A green control on the wrong symbol still reads as proof.
- **A contradicted citation refuses whatever is attached.** The contradiction can be an untracked path. It can be an ambiguous basename or a line past EOF. The refusal fires before any read runs. The note lane (`fno backlog note`) splits on purpose. A contradicted citation refuses the note, even under `--quiet`. A claim with no read only warns: the note command advises and never refuses a body.

The gate lives inside `record_decision` beside the session gates, not in the command bodies. The library is importable. A check only the CLI enforces is a check anything using the library walks around. The claim vocabulary is two shapes and nothing else. One shape is a `path:line` citation over a source extension. The other is a count bound to a fixed noun list, negatives included: `lines`, `call sites`, `callers`, `consumers`, `usages`, `occurrences`, `matches`, `files`. The list lives in one constant in `crates/fno-agent/src/gate/evidence.rs`, so a reviewer audits it in one read. A false positive on ordinary prose is the failure that gets this gate disabled.

A decision id is a citable fact too. A worker once named a deletion-offset ruling that was never made, and only a hand read of the record caught it. The gate now refuses the citable shape. `check_decision_citations` refuses any `\bd-[0-9a-f]{8}\b` id that no ruling on this machine carries. The shape is case-sensitive, so the all-capitals form is the escape for an illustrative id. It runs on four surfaces. The note lane and the ruling lane cover `fno backlog note`, `fno inbox decide`, and `fno inbox decisions set`. The commit-message scan covers every `fno do pr push`. The PR check covers the title plus body at `fno agent internal pr body-check` before `gh pr create`. The predicate is no-row, not no-LIVE-row. Supersession history honestly cites retired ids, so retired ids stay known to the gate. A retired id presented as in force remains with review. Some surfaces stay uncovered. A ruling named in prose with no id stays with review. Mail bodies stay unchecked because the mail CLI is shrink-only. A body edited after create with `gh pr edit` is unchecked. A raw `git push` outside the guarded command is unchecked. `fno backlog update 'details+=...'` is unchecked. There is no CI arm: the decision store is local to the machine, so a CI copy refuses every real citation.

## The chat-law trade, measured

The one-step door (`fno inbox decisions set`) has no staged proposal, no content hash, and no resume path (ruling D1045). The old ceremony was deleted because it refused the honest headless path at the last step. An attended chat approved the same enactment without reading the hash.

The cost of that trade, measured rather than assumed: `require_marked_caller` answers `chat_attested` off `resolve_self_identity`, which walks process ancestry. The door is not "a mail-injected slash command". It is ANY process descended from a harness session. That includes an agent's own Bash call with no user-shaped text anywhere. The narrower mail shape is the one that cannot be detected. Across every transcript in this machine's claude project directory, 2173 user turns carrying an `<fno_mail>` envelope were recorded with `promptSource: "typed"` and 2439 with `origin: {"kind": "human"}`. `fno mail send --raw` strips the envelope that is the one remaining marker. The door is the standing LANE and never the `operator` VALUE: `_resolve_decider` still refuses an `operator` claim from a resolved session. The asymmetry buys honesty. A session can mint and retract its own kind of decision row. It can never retire an `operator` row, by retraction or by supersession.

One family is closed to the chat door entirely: subjects under `review-coverage-waiver`, the merge gate's waiver evidence. These refuse every non-superuser authority at the write chokepoint. A waiver asserts a person read the diff. No chat row can carry that fact. The attended `fno do pr coverage-waive` command is the only path.
