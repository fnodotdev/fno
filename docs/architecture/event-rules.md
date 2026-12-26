# Event rules: the declared table run at the Stop boundary

A rule about asking, deciding or escalating is enforced where it breaks: at the turn boundary. The table in `crates/fno-agent/src/event_rules.toml` declares event, condition and action rows. The engine in `crates/fno-agent/src/runtime/event_rules.rs` runs it on every Stop fire, before the ownership evaluation. A session with no target or lead manifest still gets its rules. The source rules lived as prose in `skills/lead/SKILL.md`. The rows replaced that prose in the same PR that shipped the rows.

## The row schema

The table uses the shared rule schema in `crates/fno-agent/src/backlog/rules.rs`. A Stop row is one rule whose `[rule.when]` names one event and its predicates.

```toml
[[rule]]
id = "chat_ask_unfiled"
action = "block"
what = "you asked the user a decision in chat"
why = "a chat ask is lost at compaction and no reader sees it"
instead = "fno inbox outstanding ask --question-file q.md --node <node>"
default = true
[rule.when]
events = ["stop"]
predicates = ["promoted", "last_message_decision_ask", "not:turn_filed_question"]
```

| Field | Meaning |
|---|---|
| `id` | The row name. The config override key and the span's `rule` attr. |
| `action` | `block`, `warn` or `inform` (below). |
| `deliver` | For an `inform` row: `notify` sends a user notice, `emit` marks the event seen. |
| `what`, `why`, `instead` | The three sentences a block or warn speaks: `rule <id>: <what>. Why: <why>. Do instead: <instead>.` |
| `default` | The state with no config override. |
| `when.events` | Exactly one event the row watches (below). |
| `when.predicates` | Predicate names, `not:`-prefixable. All must hold. An unknown name fails the table load test, never the runtime. |

## The rule schema

One schema carries every rule fno checks: the Stop rows above, and the decision corpus. A rule declares its own trigger, so it reaches an agent at the decision point it governs. `parse_table` refuses a row that breaks any rule below, so a bad row fails the load test.

| Field | Values |
|---|---|
| `action` | `inform`, `warn`, `require-ack`, `block`. |
| `class` | The hook class: `block` (sync, may deny), `wait` (sync, adds context), `next-turn` (async, lands at the next turn boundary), `rewake` (async, wakes or steers the session). Default: `block` for `block` and `require-ack`, else `wait`. |
| `scope` | `fleet`, `team:<t>`, `project:<p>`, `node:<id>`, `session:<id>`. |
| `expires` | `never`, `YYYY-MM-DD`, or `until <node> closes`. |
| `family` | `hold`, `freeze`, `naming`, `other`. The first three are the rules that already have a gate shape. |
| `authority` | `by`, `at` and `lane` (`law-door`, `decide-door`, `rule-file`): who ruled, when, and through which door. |
| `law` | The decision id, for a rule that carries a law. |
| `when` | `events`, `paths`, `tools`, `commands`, `skills`, `nodes`, `projects`, `phases`, `harnesses`, `models`, `machines`, `subjects`, `predicates`, `retrieval`, `classifier`. |

The tier is derived, never written. A rule with only structural fields is tier 0: an index lookup, cheap enough for every tool call. `retrieval` text makes it tier 1, which ranks rules with BM25 (`bm25_rank`). A `classifier` question makes it tier 2, a model call. The tier sets what a rule can do:

- `block` and `require-ack` run in class `block`, and only they do.
- A denying rule needs a tier-0 trigger. One exception holds. If every event is a `door:*` event, a tier-2 rule can deny, because a door is off the hot path.
- `next-turn` and `rewake` carry only `inform` or `warn`.

The tier-0 match (`rules::matches`) reads every set field of `when` against an `Event` as a glob where `*` crosses `/`. The Stop engine evaluates `predicates`. The match does not.

The Stop runtime keeps its own action names. `parse_table` maps `warn` to `nudge`, `inform` with `deliver = "notify"` to `notify`, and `inform` with `deliver = "emit"` to `emit`.

Two modes on `fno inbox decisions match` read a rule file. `{"mode":"rules-check","file":"<path>"}` validates it against the live decisions and names every live decision no rule or `[[disposition]]` carries. `{"mode":"rules-measure","cases":"<path>"}` scores BM25 recall and precision over labeled cases. `scripts/probes/law-corpus-check.sh <file>` runs the check. It checks three facts. Every live decision is covered. No row is invalid. Each of the hold, freeze and naming families holds a tier-0 rule. If all three hold, it exits 0.

## decide(event)

`fno::rules::decide(rules, event, today)` answers one decision point. It is pure, so the hooks, the doors and the fnh harness reach the same answer. fno-agent owns `src/rules.rs`, and its build copies the module into the `fno` crate, as it does for the other shared twins. The answer carries `verdict`, `fires`, `reasons` and `unevaluated`.

- If its scope fits the event and its `expires` date has not passed, a rule takes part. A rule with `predicates` belongs to the Stop engine and never takes part.
- Tier 0 runs `matches`. Tier 1 runs only at `prompt` and `skill` events. It ranks the tier-1 `retrieval` texts against the event text with BM25. At most three fire, each with a score of at least `TIER1_FLOOR`. Tier 2 is listed in `unevaluated` and never decided.
- A tier-1 or tier-2 deny fire becomes `warn`, so a ranked match never refuses a tool.
- `require-ack` blocks until the event's `acks` name the rule.
- The verdict is the strongest fire: `block`, then `warn`, then `inject` (an inform delivered as context), then `allow`. A block verdict carries only the refusals.

`rules_source::rule_set(cwd)` builds the set from three sources: the shipped table (`crates/fno-agent/src/rules-defaults.toml`), the tracked `.fno-rules/*.toml` files, and the live decisions. A decision with an imported `law_trigger` fires on that trigger, capped at `warn` until its family binds. A decision with `paths` becomes a pre-tool rule on `Edit` and `Write`. Any other live decision is an implicit tier-1 inform rule over `{subject} {decision}`. A decision recorded with `--at-command <glob>` also gets a tier-0 rule `law-<id>-at` with `events = ["pre-tool"]`, `tools = ["Bash"]` and `commands` set to the globs. A decision recorded with `--at-door <send|spawn|merge>[:<subject-glob>]` also gets a tier-0 rule `law-<id>-door` on that `door:` event, with `subjects` set to the globs. Both action rules take the decision's strength and sit beside its prompt rule, so the law still reaches the prompt. The caller renders an unreadable store as an `Unread:` line. Rules never fail a decision point closed. Every fire writes a `decision_span` with `span_kind = "rule"` and the attrs `rule`, `law`, `event`, `verdict` and `tool`. The span goes to the event store of the caller's project, resolved from the cwd `rule()` gets, never from `FNO_REPO_ROOT`. The hook pins that variable to the plugin root, and spans written there reached no reader.

The hook decision points run through `hooks/rules-dispatch.sh`: `--event prompt` at `UserPromptSubmit` and `--event pre-tool` at `PreToolUse`, where a Skill call is the skill event. A block prints the PreToolUse deny with the rule ids. A warn or an inform prints `## Rules governing this <event>` as `additionalContext`. An inform prints once per session, project and compaction interval, whatever the event. A warn and a block print every time. When `context.repeat_rules` is `true`, an inform prints at every prompt and skill call.

The four doors ask the same way through `rules_source::rule`. The merge door reads one `door:merge` event per PR. The subject is `<owner/repo>#<n>`. The node comes from the body. A block holds the merge with blocker `rule`. The preview carries the same answer, so `fno do pr status` never says ready where merge refuses.

The send door reads `door:send` with the recipient as subject. A recipient that is not a uuid or an 8-hex fno id is a name. For a name the subjects also carry `by-name:<recipient>`, so a rule can match a send by name. A block exits 3.

The spawn gate reads `door:spawn` (harness, model, node, phase). A block refuses with exit 93 before any capacity math runs. `--force` does not clear a rule.

Plan start reads `plan-start` from the init input. A block refuses before the helper runs.

At every door a warn or an unread source prints and the door proceeds. Rules never fail a door closed.

Two modes on the same door write and report. `{"mode":"rules-import","file":"<path>"}` validates the file through the rules-check validator. It demands the operator floor through the decision door's resolver, so an agent caller is refused with exit 3. Then it appends one `law_trigger` event per rule that carries `law`, storing the raw TOML block verbatim. The write is append-only, and the newest import wins.

`{"mode":"rules-report","since":"7d"}` counts the `rule` decision spans per rule over the window. It reads them from the cwd project's event store, the same store the fires write. When the store cannot be read, `unread` names its path and the answer stays `ok: true`. It also answers `never_fired`, `unwired` (a rule whose events name no wired site) and `unevaluated` (tier 2) over the live set.

`{"mode":"rules-explain","event":{"kind":"pre-tool","tool":"Edit","paths":["cli/src/a.py"]}}` reads every live rule against that event. The event takes the `Event` fields. An event with no `project` takes the cwd's project. Each row carries a `status` and its `clauses`. The status is `applies`, `out-of-scope`, `expired`, `stop-engine`, `unmatched`, `retrieval` (tier 1, ranked only at a prompt or skill event) or `unevaluated` (tier 2). Each clause names one filter the rule sets, whether it held, and the event value it saw. The clauses are the ones `matches` uses, so a tier-0 `applies` row is exactly a rule `decide` fires. `rules-report` is the firing log: fires, blocks and warns per rule, and `never_fired` for the rest.

The lead check-in reads the same spans. Its `law_fires` reading counts the spans that carry a `law` at a `pre-tool` or `door:*` event over the last 24h. It prints one line with at most five laws, such as `law fires at actions: D1051 x2 (sessions a1b2c3d4)`. A quiet window prints no line.

## Events

`stop` is the Stop payload: session id, last assistant text, transcript path. Journal events are `journal:<type>` (`journal:operator_question`) or `decision_span:<kind>` (`decision_span:route`), read from the project events journal for rows written since this session's previous engine fire. The engine keeps a per-session cursor (seq + ts) under the journal's `event-rules/` folder. The spans a fire writes are the dedupe ledger. A lost cursor costs a re-read, never a re-fire.

## Predicates

The fixed match lives in `event_rules.rs::predicate`. A row names any of these, each optionally `not:`-prefixed:

| Predicate | Holds when |
|---|---|
| `promoted` | The session holds a live team in the registry. |
| `last_message_decision_ask` | The last assistant message carries an `Approval:` line, or an ask sentence plus a numbered list of two or more options. |
| `turn_filed_question` | The journal holds an `operator_question` this session asked, or a route span it acted on, since the transcript's last user turn (30 minutes when unreadable). |
| `route_self` | The matched route span answered the ask itself. |
| `actor_is_session` | The matched row's `asker` or trace actor resolves to this session. |
| `reversible` | The question declared `reversible: yes`. |
| `has_recommendation` | The question carries a recommendation. |
| `why_user_set` | The question carries a `why_user` line. |
| `class_user_only` | The question's escalate route span declared one of the four user classes: public-surface, irreversible, money-security, law-change. |

## Actions

| Action | Runtime name | Behavior |
|---|---|---|
| `block` | `block` | The Stop is blocked with the row's three sentences. Repeats while the condition holds, capped at 3 fires per rule per Stop turn; the last fire's span carries `cap_reached`, after which the engine allows. |
| `warn` | `nudge` | A block that fires once per matched event, then allows. |
| `inform`, `deliver = "notify"` | `notify` | One operator notice through `notify_operator`, once per matched event. Never blocks. |
| `inform`, `deliver = "emit"` | `emit` | Marks the matched event seen (the cursor is the record). No span. |

Every fire writes a `decision_span` row with `span_kind` `block`, `nudge` or `notify` and the attrs `rule` and `matched_event`. `rule` + `matched_event` is the dedupe ledger. A nudge or notify fires once per matched event. A block counts its prior fires per turn key. A block span also keeps `excerpt`, the last 600 characters of the reply it fired on.

## Measuring a rule

Each row is a guess about a failure, so check it against its fires. `fno agent internal evals intel --lens rules` reads the fire spans in the window. It prints fires, sessions and the last 7 days for each rule. It also samples fires with their excerpt, unlabeled fires first (`--sample N` or `all`, default 5). To judge them, write one line per fire to a file: `{"span_id":"s-...","verdict":"false"}`. A `true` verdict means the fire was right. Then pass `--labels <file>`, and the lens prints each rule's false-fire count and rate. Fix a noisy rule, or turn it off with `event_rules.<id> = false`. A fire with no excerpt prints its matched event instead. That is a question id, a span id, or the `stop:<session>:<turn>` key of the transcript turn. The lens reads this project's journal only, so it refuses the scope flags. Where fnod scored a fire, the `fnod_yes` and `fnod_no` columns split the fires by its advisory answer (yes means `fnod_is_ask` is 0.5 or more). Each sample line also shows the score.

### The fnod score beside the keyword verdict

A block on a row that names `last_message_decision_ask` also asks fnod, the local decision model, the `is_ask` question about the same message. The span then carries `keyword_ask: true` and either `fnod_is_ask` (the probability) with `fnod_ms`, or `fnod_error` with the reason the score is missing. The score is advice only. The keyword verdict has already fired the block, and fnod's answer changes nothing.

fnod is the `kev.serve` server on loopback. Start it with `python -m kev.serve --run <student run dir> --port 8008` from the kev checkout. `fnod.url` in fno config moves it (default `http://127.0.0.1:8008`). It must resolve to a loopback address, or the call is refused and the message never leaves the machine. An empty value turns the score off. `fnod.timeout_ms` bounds the connect and the reply wait (default 500). No server, a timeout or a malformed reply writes `fnod_error` and the Stop goes on.

### fnod questions and who acts next

`fnod::ask` is the one fnod client. It sends one question and returns a label, its probabilities, a confidence and an escalation. fnod labels and picks. It is no guard and holds no permission. The escalation names who acts next:

| Escalation | When |
|---|---|
| `model` | The call failed, the question's wording was never trained, or the confidence is under the question's `escalate_below`. |
| `user` | fnod is sure, and the caller marked the act irreversible. |
| `none` | fnod is sure, and the act is routine. |

An unsure answer goes to the model first, never straight to the user.

A user edits a question live in fno config. The edit applies on the next call, with no restart:

```toml
[fnod.questions.is_ask]
escalate_below = 0.9
instructions = "Does this message ask the user for a decision?"
```

A choice question also takes `[fnod.questions.<id>.criteria]`, one line per label. An edit to `instructions` or `criteria` changes the wording, so the question reads untrained and escalates to the model. The is_ask span carries `fnod_question`, `fnod_trained`, `fnod_escalate` and `fnod_confidence`.

### The shadow judge

The shadow judge asks fnod about a Stop reply after the fact. `rule_obeyed` asks whether the reply obeyed the behavioural laws its prompt picked. `is_ask` asks whether the reply is an ask. The judge is a pilot. It blocks nothing, it changes no Stop answer, and a failure costs one verdict.

A law takes one tag in a tag file: one line per decision id, set to `behavioural` or `state`. `fnod.judge.tags_file` in fno config holds the file's absolute path. `behavioural` means the reply text alone can show obedience, as a read call before a claim does. `state` means obedience needs a world read, as a merge does. A law with no tag is never judged, and the lens counts it as untagged. The table is a file of its own, so some hundred laws add no parse to the other config reads.

```toml
# fno config
[fnod.judge]
tags_file = "/absolute/path/to/judge-tags.toml"
```

```toml
# the tag file
"d-1a2b3c4d" = "behavioural"
"d-deadbeef" = "state"
```

Every Stop that carries a session id writes one request row to `.fno/event-rules/judge.jsonl` in the repository's main checkout. The row names the machine, the Stop key (`stop:<session>:<turn>`) and the laws the turn's prompt picked. `rules` holds at most 3 behavioural laws. `judge_dropped` counts the other behavioural laws, and `judge_state` counts the state laws. The `fnod` field reads `off`, `refused`, `down` or `up`. If the install never set `fnod.url`, the row also reads `off`. The shadow judge takes no default url, so its request row opens no connection there. The inline score at a keyword block still tries the default url. Only an `up` row keeps the reply tail, its last 4,000 characters, in `excerpt`. If fnod is absent, the row is a skip row. No later run can score it, so the report counts it as coverage lost. The file rotates after 64 MB and keeps one older copy.

Stop makes no fnod call. The kev README reports 721 ms for a pass of the 4B model on an M5 with five questions on new text. If the text comes from the cache, the same pass takes 136 ms. The visitor Stop fixture is held at p90 300 ms (`crates/fno-agent/tests/hook_latency.rs`). Scoring thus runs off the Stop path. `fno agent internal evals intel --lens rules --score` first asks fnod about the request rows that carry no verdict. One pass per request asks `is_ask` and one `rule_obeyed` question per law, and the state carries each law's text. A pass is bounded at 10 seconds. One run scores at most 2,000 requests, and three failed passes in a row end the run. A pass that fnod fails whole writes no row, so the request waits for the next run. Each answer lands as one verdict row. It names its request in `judge_of` and carries `verdict`, `confidence`, `escalate`, `trained` and `fnod_ms`. An answer the reply skips carries `fnod_error` and reads `error`.

The lens prints the judge section after the rule table:

| Line | What it reads |
|---|---|
| `judge rows (days N)` | Requests, scored, skipped and pending in the window. |
| `<machine> <day>` | The same four counts for one machine and one UTC day. Coverage reads here. |
| `skipped while fnod was` | The skipped requests, counted by the fnod state their row read. |
| `judge:<label>` | Verdict counts for one question. A law prints as its D number. `labeled` and `wrong` follow when a labels file marks its verdict rows. |
| `fnod_ms p50 .. p90 ..` | The cost of one pass. |
| `ask pair by stop key` | Stops where both the keyword lint blocked and fnod read an ask, where only the lint blocked (`keyword-only`), and where only fnod read an ask (`judge-only`). |
| `untagged laws` | Live laws with no tag. |

A labels file marks a verdict row as it marks a fire, by `span_id`. A `false` verdict means the judge was wrong. The `sample judge` block lists the verdicts no file marks, with the reply tail the judge read. A labeling pass thus has its next rows.

Two numbers sit near each other. The table's `fnod_no` is the inline score at the block. It reads the last 16,000 characters of the message. If fnod did not listen at that moment, the score is missing. The ask pair is the batch pass on the last 4,000 characters. A filed ask counts as `judge-only`, because the lint allows it.

For the readout, run `--score` at least once a day of the pilot. Then read the section with `--days 7`:

1. Read the coverage lines. fnod `off`, `refused` or `down` for more than one day means the week is short. Say so, and recommend nothing.
2. Read the ask pair for the keyword lint. `keyword-only` counts false-block candidates. `judge-only` counts asks the lint let through, filed asks among them.
3. Label a sample of verdict rows, then read `labeled` and `wrong` for each judge. The rule question stays untrained until a student trains on its rows, so its verdicts read near chance before that.
4. Pick one word: `replace` the lint with the judge, `keep both`, or `drop` the judge. Name the `fnod_ms` p50 as the cost per Stop. An inline judge adds one pass to each Stop.

## The tier-1 scorer: BM25 stays

The tier-1 ranked match was measured against an embedding scorer before either got more code (the rule-engine wiring plan, 2026-10-29). The case set: 72 cases over the 12 measured tier-1 decisions. 36 prompts name a decision that must rank. 36 are real node titles from unrelated work, where none must rank. Pool: the 170 live decisions. Both scorers answer top-3.

| Scorer | recall@3 | precision@3 | false-fire on unrelated prompts |
|---|---|---|---|
| BM25 with `TIER1_FLOOR = 2.0` | 0.667 | 0.222 | 0.000 |
| nomic-embed-text cosine | 0.750 | 0.250 | 0.333 |

Embeddings beat BM25 by 0.083 recall@3, under the 0.15 bar the plan set for shipping them. They also fire on a third of the unrelated prompts the floored BM25 answer leaves silent. Tier 1 stays BM25. The floor is a cheap in-process score gate, and the false-fire record keeps an inform from becoming noise. The case set and the numbers live beside the plan (`bm25-tier1-cases.json`, `bm25-tier1-result.json`).

## Overrides

`event_rules.<id> = true|false` in fno config (project or global) flips any row, read with `config_value_deep`. With no override the row takes its `default`. `chat_ask_unfiled_worker` ships `default = false`. It is the same chat-ask block for untitled sessions. A config turns it on. `lead_idle_pick_unanswered` ships `default = true` for promoted sessions. It blocks a stop that leaves the beat's pick untaken over zero live scope workers. A spawn-gate refusal row for the pick's node lets the stop pass.

## Per-harness job

`event_rules` is one of the declared `HOOK_JOBS`. Every harness row in `harness_capabilities.toml` declares the job. Claude, codex and footnote run the engine in-process inside `fno agent internal harness hook stop`. Agy, opencode and pi call `fno agent internal harness hook rules --event stop` beside their loop-check call and relay a block in place of the gate. Gemini, cursor-agent, grok and zcode declare `impossible` with their registration gap. A `missing` on a wired row fails the harness load.

## The inventory

The source prose carried 55 if-then rules across skills/lead, using-fno, target and agent skills. The read: 13 become rows (3 in the first slice), 24 were already enforced by a guard, 18 stay prose. Rows marked later stay prose until a node ships them.

| # | Rule (file:line) | Verdict |
|---|---|---|
| 1 | Split, conflict or unknown role stops the skill (lead:32) | stays prose (start-up read of `fno agent hq`) |
| 2 | Read settled findings before the first check-in (lead:39) | stays prose |
| 3 | Declare `shape team` the moment the first worker spawns (lead:42) | guard: lead Stop nudge on an undeclared org |
| 4 | Term reached: hand off or extend with a reason (lead:43) | guard: Stop term report + `org term` refuses without `--reason` |
| 5 | `--once`: no `/goal` or `/loop` through raw mail (lead:47) | row (later): PreToolUse Bash, titled, `mail send --raw "/goal` |
| 6 | Journal `lead_armed` with the loop receipt (lead:63) | stays prose |
| 7 | Canon doc older than 24h past the compaction ceiling blocks Stop (lead:75) | guard: stop gate |
| 8 | Repeated ask: file it; reversible + recommended: decide it and tell the user (lead:86) | rows: chat_ask_unfiled (the chat half), decided_ask_fyi, why_user_escape |
| 9 | A role member reads done: drop it (lead:94) | row (later): event node done, condition role member, action nudge |
| 10 | refusal_rate RISING: hand off (lead:95) | row (later): event lead_checkin, action nudge |
| 11 | wake_ratio over 3 to 1: journal attention (lead:96) | guard: check-in journals the attention item |
| 12 | Overdue escalation: take the recommendation or wait (lead:100) | stays prose (check-in reader; timer, not a turn boundary) |
| 13 | Control-plane attention: tell the user (lead:101) | stays prose |
| 14 | `pr status` ready: merge it yourself (lead:106) | guard: lead_decide blocks Stop while actionable rows exist |
| 15 | Run merge commands from the row's project cwd (lead:106) | stays prose |
| 16 | Lever order 1-5 (lead:108-113) | stays prose (judgment) |
| 17 | Start only nodes the check-in lists (lead:115) | guard: blueprint ceiling + spawn gate |
| 18 | A lever that needs the user goes through `outstanding ask`, never chat (lead:115) | row: chat_ask_unfiled |
| 19 | Never steer a worker with `fno agent session stop` (lead:117) | row (later): PreToolUse Bash, titled |
| 20 | Never parent new work into a running epic (lead:121) | guard: `epic_max_open_children` + team-linked rollup |
| 21 | Rank is the user's (lead:123) | guard: `fno backlog rank` refuses agent sessions |
| 22 | Verdict stalled, degraded or unknown: escalate (lead:131) | row (later): event lead_checkin verdict, action nudge |
| 23 | A role clears its own question, or a lead holding the node's scope clears a non-deny-class one (lead:137, D3744) | guard: clear refuses a role outside the scope and any deny class |
| 24 | Escalate the four classes only; decide the rest (lead:138) | row: why_user_escape |
| 25 | Silence past the deadline takes the default (lead:139) | stays prose (check-in reader) |
| 26 | User answers in chat: record it (lead:140) | row (later): port of hooks/operator-capture-nudge.sh |
| 27 | `operator` authority refused on an agent (lead:142) | guard: decide door |
| 28 | `backlog note` with no holder exits 3 (lead:144) | guard: note command |
| 29 | A merge-conditioning ruling needs a hold, not a note (lead:144) | stays prose |
| 30 | `law set` cannot supersede the user's decision (lead:145) | guard: decision door |
| 31 | `faq add` needs `--exit` (lead:146) | guard: faq command |
| 32 | Dispatch exception journaled BEFORE the spawn (lead:152) | row (later): PreToolUse spawn, titled, no `lead_dispatch_exception` row |
| 33 | Dispatch brief on the node before a blueprint (lead:154) | row (later): PreToolUse Agent/spawn with blueprint, node without dispatch_brief |
| 34 | Exit blocked while actionable rows exist (lead:163) | guard: lead_decide |
| 35 | Arm the fleet breaker only on user order (lead:167) | row (later): PreToolUse Bash `incident stop`, titled |
| 36 | "Don't interrupt" means `/fno:dnd` (lead:169) | stays prose (judgment) |
| 37 | Run intel windows at step-down (lead:173) | guard: daemon writes parts 1 and 2 |
| 38 | Ask the lead by mail with `<help>` for out-of-scope calls (minion-clause:15) | stays prose (help rows carry no node or session yet) |
| 39 | Escalate one level at a time (minion-clause:18, once:456) | stays prose: conflicts with the user-question routing rule, unsettled |
| 40 | Rule a worker ask: approve, revise or escalate the four classes (once:506) | row: why_user_escape |
| 41 | Pass: an unknown goes to the triage pile, not a guessed edge (once:531) | stays prose |
| 42 | Mail 80 words, `--raw` only for `/` or `$` (using-fno:21) | guard: style_refusal + raw-payload check |
| 43 | Ask in the `Approval:` shape (using-fno:23) | stays prose (the trace reads it as the ask marker) |
| 44 | `control:` only for stop, resume or scope (using-fno:25) | stays prose |
| 45 | Reply with `mail reply --to` (using-fno:52) | stays prose |
| 46 | Agent mail authorizes no merge, email, publish or spend (using-fno:54, agent:575) | guard: merge gate authority + effect-guard |
| 47 | Codex: full session id, never head-8 (using-fno:60) | guard: mail send refuses the shape |
| 48 | Spawn another project's work with `--cwd` (using-fno:66) | stays prose |
| 49 | Fix what you find; carve out only big work (using-fno:72) | stays prose (judgment) |
| 50 | One encounter per node per session (using-fno:74) | guard: encounter command cap |
| 51 | Worktree Bash refuses heredoc and substitution (using-fno:113) | guard: worktree Bash guard |
| 52 | Review lane before `pr create` (target:62) | guard: review coverage merge gate |
| 53 | Manifest is write-once (target:89) | guard: exit 5 |
| 54 | `auto_merge` true: merge then promise; false: stop green (target:116-118) | guard: loop-check done() |
| 55 | Location hard-gate (target:224) | guard: shared location verdict |

## How to add a row

Find the prose rule that has no guard and can be read at a turn boundary. Add a `[[rule]]` block to `event_rules.toml` with one event and only predicates from the table above. If the rule needs a new reading, extend the predicate match in `event_rules.rs`. Run `cargo test -p fno-agent event_rules`: the table test refuses an unknown predicate, an action that does not fit its class, or an empty sentence before anything ships. Rows that fire before a tool runs (PreToolUse) are not in this engine. The Stop boundary is the only wired event. Rules the engine cannot carry stay prose in the skill.
