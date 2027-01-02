# Attention items

Questions and pins reach a user away from a terminal, and the answer returns. One model, no new store: an attention item is a read-time projection over the question journals, the escalation notes and the user lane. When the socket answers, screens ask the daemon's `agent.needs` request. When it does not, they fall back to `fno agent fleet needs --items --json`. The daemon's `attention` arm delivers it. The answer returns through `fno inbox outstanding clear`, the same door the mux overlay uses.

Question pages need no setup. The attention arm writes one page per open question or pin into the vault's questions folder whenever it beats. Resolve it with `fno agent internal target state path questions`: with obsidian enabled it is the project's questions folder under the vault's internal tree, without it `<space>/questions`. One page per question, a `done/` folder for closed pages, a `questions.md` index, and a `questions.base` Obsidian Base over the folder. `[[attention]]` and `[[reach_me]]` md rows are retired: a row still in config.toml is ignored and named once per beat in the tick detail.

## Is this page for you?

The stakes are the user's attention and the fleet's unblocking: a delivered question the user cannot answer holds work.

Not for: one-way event pushes to phones and webhooks. Those are the status fanout in [status-fanout](../status-fanout.md). For the mux's own needs overlay, use the mux.

## The model

| Kind | Meaning | Closed when |
|---|---|---|
| `question` | Someone waits for an answer. | `fno inbox outstanding clear` |
| `pin` | An action the fleet left for the user; nobody waits. | the same, with answer `done` |
| `mine` | The user's own lane line. | ticked, linked or parked |

A fleet pin is an `operator_question` with no options and an `ask` line. Agents stop hand-writing `#jc` lines for fleet pins and run `fno inbox outstanding ask` instead. A question is filed only with every field filled. A pin names its `--node` and carries `## Blocked because` and `## Not thought through` in a question file. A status or warning with no decision is an operator notice (`fno inbox notify`), never a question.

## What is not a question

A machine chore whose row names the command that clears it is a `fleet_task`, not a question. It lands in `~/.fno/questions.jsonl` beside the questions and never reaches the question pages. See `crates/fno-agent/src/runtime/fleet_task.rs`.

## The ten context fields and the readiness gate

The context fields: `asker`, `node`, `blocked_because`, `options_rationale`, `recommendation` (the pick, its reason, its downside), `options` (each with next, pros and cons), `unknowns`, `reversible`, `cost_if_wrong`, `meanwhile`. `reversible` is `yes`, `costly`, or `no`. Two fields sit beside them, not inside the readiness gate. `audience` names who the question serves, read through the stored-row alias (an unset row renders the `audience?` chip in the mux). `job` names the persona jobs the ask named. A question missing a required field is `ready: false`, and `fno agent fleet needs --items --json` prints the `missing` list so the asker can re-ask with the fields. The re-ask door: the same asker passes a full question file with `--question-file` on the same subject and node. The open question amends in place: fresh context, same id. The row keeps what the file does not name. A different asker still refuses as a duplicate. If the row has a `person`, the `asker` object carries it: the user the asking machine's certificate proves, else its `fleet.owner`, else its login name. On a question row it is display only, and no gate reads it.

## Who asks: the ladder, by default

A worker's question goes to its lead first: the lead that started it, on whatever machine that lead runs. Only a lead files to the user's board, after it tries the answer itself (decision D2625). `fno inbox outstanding ask` places the row on a rung: the asker's parent lead, the node's lead, its higher-up, or the least-loaded lead. See [A lead on another machine](#a-lead-on-another-machine). The holder gets one wake. The holder answers with `fno inbox outstanding clear <qid> --authority role`, or climbs with `fno inbox outstanding climb <qid> --evidence "<what it checked>"`. Each climb adds one `via` hop. A row shows on the user's board at the user rung. A row its holder has not answered climbs on the holder's beat. The clock is the first beat after the row arrived, plus 10 minutes. It never runs past one `lead.checkin_interval` plus 10 minutes. It goes to the nearest live lead above, then to the top lead. Only a class in the `deny` list goes on from there to the user's board. The top lead keeps any other row and hears it again each beat. A row two intervals old with no climb shows on the board, so a stopped daemon never hides a question. If only the user rules its class, a lead's own ask starts at the user rung. Otherwise it starts at the lead above. An ask with no live lead starts at the user rung, except a merge question on a machine that has a lead.

With `auto_merge.enabled` on, a merge question is the team's, never the user's. With it off or unreadable, the merge is the user's own act. The ask door and the sweep then leave the question as they do any other. The close after a merge applies either way. `merge_ask` in `crates/fno-agent/src/backlog/merge_ask.rs` names one, and the ask door, the sweep and the ladder all read it. It holds one PR and one question, and that question is to merge it, approve it, or read it before the merge. A look question, a review-refused subject, two PRs or any doubt make it no merge question. The ask door files a merge question on the node's lead rung, else on the top lead, as class `gate-override`. With no lead live it waits on the lead rung. Some merge questions stay with the user. The ladder can be off, or the user can hold the node or the PR. A permission refusal named in the row also keeps it there. The close reads no refusal words. The door or the sweep stamps the row `team_merge`, and the ladder reads only that stamp. A stamped row never climbs to the user's board. With no live lead holding it, `fno inbox outstanding` prints its number. Its top-lead asker runs `fno do pr merge <n>`. That lead can ask the user with a `why_user` naming a user-only class. `irreversible` does not count. A machine with no lead at all keeps the ask on the user's board. The hourly sweep moves each merge question already on the board to a lead. Sometimes every lead of a machine is gone for a day. Its merge questions then go back to the user. A row that a lead on another machine holds stays there.

A worker blocker never starts at the user rung and never climbs there. It is a row with a `blocker:` subject, class `gate-override` and no options. The stop gate, the park sweep or the help router files it. It needs no `deadline` or `on_silence`, and it can have no node. A help from a session with no node is keyed on that session and its reason, and the least-loaded lead holds it. With no live lead it waits with no rung. The daemon then gives it to the next live lead, and `fno inbox outstanding` prints one count of such rows. The setter of a hold decides what a repeated wait on it raises:

| Who set the hold | What the second identical wait raises |
|---|---|
| A live lead | Nothing. The lead knows its own hold. |
| The user | A card with two choices, lift or keep, on the user's board. |
| Nobody on record, or a lead that is gone | A worker blocker to the node's lead. |

The setter is read from the live `pr-hold:<repo>#<n>` decision, then from the node's `dispatch_hold`. The user's card belongs to the hold and not to a worker or a commit. One card serves every worker the hold stops, and an answer settles it until a new hold. When the hold ends with no answer, as after a lift in chat, the park sweep closes the card with the reason `the hold ended`. A record that does not answer closes nothing. A worker parked on its live lead's order raises no row either. After two silent beats, that lead gets one mail. If the lead is gone, the park becomes a worker blocker. A merge freeze is the user's to lift, so the parks on one freeze raise one two-choice card.

A lead can withdraw an ask in its scope that nobody needs. `--duplicate-of <id>` closes a copy whose twin is open or answered. A worker parked on the copy then waits on the twin. `--expired --evidence "<what was checked>"` closes a dead one, and refuses while its asker is live. A withdrawal writes no answer and no decision, so it is open to a user-only class too. For a copy from another machine, the withdrawal and the user's `chat_attested` answer travel to the machine that asked. A chat answer mints no merge grant and no law retraction there.

A worker that waits on a row parks with `<watching reason="person" on="<id>">` and no timer. The daemon compares each park with the local stores every 60 s. Once the row closes, it wakes the session. The wake carries the answer, or the closer's reason when the row closed with no answer. A session whose node is done gets no wake.

The knob is `questions.route` in `.fno/config.toml`:

| Value | What happens |
|---|---|
| `ladder` (the default) | The row sits with the asker's lead first. `fno agent hq escalate` sends no relay mail. |
| `direct` | The row goes to the user's board at once, with no rung. |
| `triage` | As `direct`, and `fno agent hq escalate` keeps the triage lead's mail copy. |

An unknown value reads as `ladder`, and the escalate nudge names it. The read lives in `crates/fno-agent/src/runtime/lead_escalation.rs`, so the default needs no config entry.

`questions.rules` sorts each class into one list. The intake door refuses an ask whose class the asker can decide itself:

| List | Default classes | Who rules |
|---|---|---|
| `allow` | none | The asker decides and logs. The ask is refused. |
| `ask` | `public-surface`, `gate-override` | The rung holder can rule. |
| `deny` | `irreversible`, `money-security`, `outside-reach`, `taste`, `law-change` | Only the user. The holder's clear refuses and names the climb. |

A class in two lists, or an unknown class word, refuses the config read. A ladder row reads ready only with `class`, `deadline`, `on_silence` and a `## Tried` section. An ask without them skips the ladder and goes to the board at once, and intake names the missing fields. A worker blocker is exempt. A climb to the user's board refuses a row with no `## Tried`.

## A lead on another machine

The ladder reads the parent lead from the asker's spawn record, `spawned_by_session`. `fno agent spawn --spawned-by` names it for a spawn over ssh. That name only chooses who is asked. It grants no right to answer. A parent holds the row in two cases. It is a live lead here, or the fleet map shows it as a lead on its own machine. With no parent lead, a node lead on any machine takes the row before a local stand-in does.

A lead on another machine reads as live in one case. Its machine reached the store within a day, and this machine's question bus beats. A bus is silent after five minutes without a clean pass, and the ladder then reads local leads only. An unknown state keeps the row on that lead for one check-in interval and the grace, 65 minutes by default. It then climbs as any unanswered row.

A lead answers a copy with `fno inbox outstanding clear <qid> --authority role`, and the check is the same rung-holder check as for a local row. The answer travels to the asking machine as a withdrawal that names the ruling. It records no decision and grants no merge. The asking machine compares the question, its options and its class with what the lead read. A change to any of them refuses the ruling. So does a class that only the user rules. After a refusal the lead reads the question again and can rule it again. Only a session with a live lead role can rule a copy. A machine on an older build takes no ruling, and the refusal says to answer there. Until the asking machine closes the row, `fno inbox outstanding` shows the ruling as sent. After one check-in interval the lead gets one mail. A copy does not climb. The refusal names the two commands to use instead.

## Rows from another machine

When a machine's pinned key signed a question, answer or withdrawal, another machine applies it. The question bus accepts a key the user confirmed: `fno agent internal mail remote key pin <host> <key>` confirms one, and `key forget <host>` removes it. The first read after an upgrade confirms the pins that stand then, and one notice names them. A first use by mail pins a key and does not confirm it. A row that does not apply waits, the question stays open, and `fno inbox outstanding` says which machine it came from and what to do. A signed answer shows the machine that sent it, never the user, so it grants no merge. The confirmed keys are in `machine_pins_confirmed.json` in the agents home, beside the pins.

## Asking with context

The fields ride a question file handed to `--question-file`:

```markdown
---
recommend: 1
answers_ask: s-1a2b3c4d
class: irreversible
deadline: 2026-11-01T09:00:00Z
on_silence: wait
---
Is a net-zero Python repair legal with no grant?

## Options
1. Yes, net zero or less needs no grant.
    What happens next: unblocks four fixes today
2. Stay strict.
    What happens next: every Python fix waits on a grant

## Blocked because
the reconcile fix and the merge fix are both Python edits

## Why these options
the three readings leads have acted on

## Downside
a repair can hide a feature

## Recommendation
Option 1, the narrowest door: every later fix needs it.

## Not thought through
whether a net-zero move between files counts

## Tried
read the file budget gate and the two grants it names

## Evidence
scripts/ci/check-file-budget.sh refuses any added Python line

## Reversible
costly

## Cost if wrong
the push allowance drops to 0

## Meanwhile
stops
```

### The probe key

A question that names one mechanical external action can carry a `probe:` frontmatter key. The daemon then reads the action every five minutes. When the action is done, it closes the question with the observed evidence.

The six kinds:

- `run:<id>` is a GitHub Actions run. The probe is done after the run completes.
- `tag:<vX.Y.Z>` is a release. The probe is done after the tag exists.
- `pr:<n>` is a PR. The probe is done after the PR is merged or closed.
- `node:<id>` is a node. The probe is done after the graph reads done or superseded.
- `host:<name>` is a host name. The probe is done after the name resolves.
- `worker:<handle>` is a session. The probe is done after the session reads finished.

`probe: none` turns derivation off. If the question text names a run or a tailnet host only as context, use it.

Without the key, derivation scans the question and subject sentences only. It never scans option or context text. A run URL or `run <9+ digits>` yields a run probe. A `.ts.net` token yields a host probe. Two different candidates of one kind yield no probe.

The first reading is the baseline. A probe whose baseline already reads done was done before the ask, so it never auto-closes. The receipt names the derived probe. Every surviving hook and check-in line ends with a `(checked ...)` suffix or `(not machine-checkable)`. The questions board adds the check time to a row that carries a reading.

The first line after the frontmatter is the question. Each numbered option carries a `What happens next:` clause. Run:

```
fno inbox outstanding ask --question-file q.md --node <node-id> --subject <subject> --blocks <blocked-node-id>
```

`fno inbox outstanding ask --question-file template` prints this template filled. Edit the slots and pass it with `--question-file`, so the file starts gate-clean.

When options are present, `--node` is required: an ask is one line plus a node pointer. The port refuses an incomplete question and names each missing section. Where a value was present, the refusal quotes it against the shape it wants. It names the `class:` frontmatter line, each option lacking its `What happens next:` line, and the Reversible word. That word must be exactly one of `yes`, `costly` or `no`. Any extra text under the heading reads as missing. The template above carries every section the gate reads. A half-checked question used to record with exit 0 and then never render: the mux lists only ready items.

```
outstanding: refused: a question needs <the missing sections>. Write a question file (docs/architecture/attention-items.md, "Asking with context") and pass --question-file. One action with no choice is a pin: pass --ask "<the action>".
```

Flag options (`--options a --options b`) carry no per-option next, so the door refuses them for questions and points at the question file. The fno-agent binary can be missing on a broken install. The fallback then still records the question. It prints a NOT VISIBLE line: without the readiness gate the row can land not-ready, and the mux will not show it.

The page renders only the sections above. If a question file carries another `## ` heading, the intake records the question and prints a warning that names the heading. Put a long table on its own vault page and link it from `## Why these options`.

Pass a screenshot with `--image <path>`, once per file. The intake copies each file to `<questions dir>/screens/<qid>-<n>-<name>` before it records anything, and the page embeds each copy under a `## Screens` heading. The intake accepts a png, jpg, gif or webp file. It refuses any other path (`image`). A question that can clear a visual-approval hold must carry an image, or the intake refuses it (`screens`). That covers the gate's own subject, `visual approval PR <n> at <head>`, and a title that names a PR and the visual hold. The user cannot judge paint they cannot see. `fno mux serve --snapshot` has no image protocol. When its frame paints an image, it stamps the png with a `tEXt` chunk (`fno-snapshot`, `no-image-protocol`). Such a shot shows half-blocks, never the kitty image. A visual-approval ask whose every shot carries that stamp is refused (`screens_protocol`). Add one capture from a real terminal.

In the mux question view, the shots show as thumbnails under the page. A terminal with the kitty graphics protocol (Ghostty, kitty, WezTerm) shows the real image. Any other terminal shows it in half-block cells. Left and right pick one, and Enter or a click on a thumbnail expands it to the whole view. Left and right step through, and Esc goes back to the page. A file that does not decode shows its name only, and Enter hands it to the open router (`mux.open_with`). An `inmux` route goes to the platform opener there, because the question view covers the in-mux viewer.

A reversible question that carries a recommendation is one the asker must decide itself. The port refuses it too, with the decide door first: `fno inbox decide <node> "<ruling>"` as the asking session or its lead, then continue. It reaches the user only with a user-only reason in a `why_user:` frontmatter key. The five reasons are: irreversible, spends money or a credential, reaches outside the machine, changes a decision (write `law-change`), or a product or taste call. The user sees a decide-it-yourself ruling only as a one-line FYI in the check-in, never as a question.

The two trace keys name the hop the question answers. `answers_ask:` is the ask span id. Any other id reads as the ask mail's message id. The intake reads that row off the bus and re-derives the ask span. An unresolvable id still routes, only parentless. `class:` is one of public-surface, irreversible, money-security, law-change, gate-override, none. The intake turns `answers_ask:` into the escalate route span and stamps the question row's trace (docs/architecture/decision-record.md, "Traced decisions"). The ask span id also prints on every Approval: send as `mail-record: ask span <id>`.

A lead with measured evidence against a live decision files a challenge. The command is `fno inbox outstanding ask --challenges <decision-id> --question-file <path>`. The file puts the evidence read under `## Evidence` and the alternative path in `## Options`. The cost of each side goes under `## Downside`. The subject becomes `challenge:<decision-id>`. The decision stays live until the user answers. The intake refuses a second open challenge on the same decision and names the open one, so a challenge reaches the user once.

## Finding the question of a PR, node or worker

`fno inbox outstanding <PR number, node, worker or D number>` prints each open question that matches. It shows the D number, the question, its PR and node, the machine that asked, and the answer command. A question with a `review-refused` subject prints two lines, and each names its case. The first is `--answer Allow`, which lifts a refused record, review or merge. The second is the worker, its machine and `claude --resume <session id>`. It helps a refused record only: the same session can read the diff again and record a pass. For another auto mode refusal, an answer here does not reach the prompt. The lookup then prints the chat line only. If nothing matches, it exits 1. A question holds the PRs its text names and the PRs of its node. The plain list shows 10 questions and ends with how many it left out. `--all` prints them all. The code is `crates/fno-agent/src/backlog/question_lookup.rs`.

A lead's reply that says a PR, node or live worker waits on the user must carry that question's D number. The Stop hook sends the turn back without it. The refusal names the open question, or the command that files one. If joined PRs are the only work that the ask names, as in `PR 1990 and PR 2004`, each PR needs its own number. In any other ask one number is enough, because another PR there can be context. A PR that reads merged or closed passes, in the reply or in the graph. An unclear reply, such as `not merged PR 1990`, reads as open. A done node passes too. The hook makes no network read. If the board cannot be read, the turn ends and a message says that the check did not run. If nothing matches here and the board is not synced, the turn ends the same way. The hook also checks for an unread ask and a repeated ask. Those two also count a release version and a D number as work. An ask that names no work passes all three. The check is `unnumbered_ask` in `crates/fno-agent/src/runtime/hook/stop/lead_turn.rs`.

## The machine close

When its subject resolves, an open question closes by itself. These rules run in order, and the first match wins.

- `pr-merged`: a node the question points at reads `merge_status: merged` for PR P. The subject names P: `PR P` or `#P` in the text, head-scoped spellings included. A head-scoped ask about another PR never closes. This rule ignores `why_user`. The reason reads `pr-merged: PR P merged (node N)`.
- `pr-merged` also closes a question that asks for one PR's merge, whatever class or `why_user` it holds. The PR reads merged or closed through the asker's cwd. A node of the row that records the merge in that repo also counts. A removed worktree reads its repo from the nearest directory that still exists. The reason reads `pr-merged: PR P merged or closed`.
- `superseded`: the subject is head-scoped. Another open question on the same node re-asked the family at a different head later. Ties go to the larger id. This rule ignores `why_user`. The reason reads `superseded: <id> re-asks at head <head>`.
- When every node the question names is done or superseded, the sweep applies `node-closed`. The reason includes known merges, as in `node-closed: N done (PR P merged)`. Without a merged PR it reads `node-closed: N done`. Questions that need a user answer stay open.

- `decided`: a live decision names the question by its question id. A newer decision on the same subject also closes it, unless that subject is a node id. The reason reads `decided: <decision id>`, so the closed page links that decision. A user-class ask never closes here either.

A user-class ask whose filing node closed stays open, and the node's lead gets one message asking whether it still stands. `question-nudged.json` under the agents home keeps that message from repeating.

The sweep recognizes a machine blocker by its `blocker:` subject, `gate-override` class and lack of options. It closes the blocker without checking who asked or nudging the lead. PRs quoted in the blocker do not delay closure. A question that offers options on the user board stays open. Manual `clear --expired` still refuses to withdraw a live asker's question.

For other questions, the node-closed rule waits on any PR the question names, in its subject or its text. A node can close under a different feature while its PR stays open, and that PR still needs the answer. The closing doors read each such PR through the asker's cwd. A PR that reads merged or closed lets the rule close. A PR that reads open holds the question. The sweep then moves it to the node's lead once, with a wake and an `open-pr` hop in `via`. A user-only `why_user` keeps it on the user's board instead. A PR the sweep cannot read also holds the question, with no move. The attention read makes no PR reads, so a held row never shows `settled`.

A head-scoped subject names one commit. Its last token, after the last space or `@`, is 7 to 40 lowercase hex characters with at least one digit. `visual approval PR 7 at 05ea5bcc` and `merge-grant:footnote#3354@d2ad514d` are the two shipped spellings.

The derived close claims no authority. The row keeps the answer empty and puts the outcome in `reason`, so the page reads `closed`, not `answered`. No decision row, no grant, no answer mail. The machine close never answers for the user. It never touches a question whose subject has not resolved. A taste ask about rules on a live node stays open.

The close runs two ways: the daemon sweep every hour, and the bell's Questions-tab `c` key, which runs `fno agent fleet needs --clear-settled` on demand. A re-ask at a new head also closes the older head's question at the intake, so one open question stays per head family. Preview the read with `fno agent fleet needs --items --json`: settled items carry `settled: true`. Count them before the sweep or the key.

## Question pages

One page per question. The page name is `<ask date>-<question id>-<slug>-<node>.md`, for example `20260922-D3104-wont-do-deferral-kind-x-bbbb.md`. When the frontmatter `question_id` is the id inside the file name, the file is a page. A sync client's `q-1 (conflicted copy)` is ignored. Closed pages move to `done/<id>.md` (`<id>-2.md`, `-3.md`, ... when the name is taken). A lost close renames onto the one lost copy the id already has instead of minting a new `-N`. The arm drains duplicate lost copies at up to 200 a beat and keeps the newest.

Frontmatter carries `question_id`, `kind`, `status`, `title`, `ask`, `recommend`, `aliases`, `asked_at`, `created`, `updated`, and `project`. It also carries the routing facts `harness_session_id`, `session_name`, `harness`, `model`, `node`, `blocks`, `epic`, `role`, and `lead`. The delivery stamp `arm` (16 hex over the machine id and the agents home) rides beside them. Each option also renders a letter column (`a`, `b`, `c`, ...), and `answer` holds the typed cell. A close adds `answered_at` and `recorded_by`. An unmeasured asker fact reads `unknown` and an absent routing fact reads `none`, never a blank key. The renderer escapes `<` and `>` in every text field it writes, and the answer reader unescapes them. An unescaped `<stage>` reads as an open HTML tag and eats every checkbox on the page.

## Answering

The Base's Needs you view shows the ask, the option letters `a` `b` `c`, `recommend`, `answer`, created, updated, and an Age (d) column. It also shows the routing facts: session, node, role as the lead name, harness, and model. Answer from the Base: type a letter (a, b, c) into the answer cell, or a number, or words. The arm records only a typed value: an empty cell is never an answer. Answer from the page: tick one option, write words under `## Answer`, or tick a pin's `- [x] Done`. Two ticked options record nothing and earn one notice. After the settle window (120 s), a changed page restarts the window. A frontmatter stamp that only adds keys does not: the settle key mixes the body hash with the answer cell. First answer wins. When another writer changed a page since the arm's read, the close skips it (`skip_reason: file_changed`) and moves it into `done/` on a later beat.

The body holds the title and the question body. `## Options` carries one `- [ ] N. <text>. Next: <next>. Pro: <pros>. Con: <cons>` line per option, with empty parts omitted. `## Context` carries the blocked-because, the options rationale, `Recommended: N, because <why>. Downside: <downside>`, the not-thought-through list, reversible with its cost, and meanwhile. The body ends with `## Answer`.

`questions.md` is the index: one `[[<file stem>|<title>]]` wikilink per open page under `## Open (N)`, newest ask first, and the 20 most recent closed pages under `## Done`. `questions.base` filters `file.hasProperty("question_id")` and carries four views: Needs you, Open by lead, Open by node, and Board (cards grouped by status). Every view sorts newest ask first. Both files are generated. They carry a generated marker and are never written over a hand-authored file. The tick detail names it instead.

A close moves its row from `## Open` to `## Done` at once. The next beat rebuilds the whole index. The mux lists an open index row only while its own projection read is degraded or missing, and opens it with no question until a read returns the row.

## The arm

The `attention` arm beats every 30 s, reads the projection, routes each item to its role, writes pages, settles, records and closes. The settle state lives at `~/.fno/state/attention/questions.json`. The projection cache at `~/.fno/state/attention/items.json` gains `questions_dir`, which the lead check-in reads. `attention.enabled = false` is the kill switch: it stops every page write and answer read, checked on every beat. The arm computes routing once at page-write time and never refreshes it: a role titled later never sees older pages in its check-in. When the graph is unreadable the beat delivers nothing (`skip_reason: routing_unreadable`) and the next beat retries.

## The judge

A verdict closes nothing. The judge runs in shadow: it writes verdicts to `~/.fno/state/judge/verdicts.jsonl`, and it never writes to a question store, a page or the mail.

A one-shot reader with no tools reads a batch of open questions beside the record: the live decision rows and the answered pages under `done/`. A chat ruling reaches it only through a decision row whose `rationale` quotes the user. It gives each question one of three outcomes.

- `decided`: the record answers it. The verdict names one decision or answered page and quotes it. The check finds that quote in the source, or the verdict reads `held` with `citation_failed`.
- `sent_back`: the question goes back to its filer. A row that is not ready needs no model and names what is missing.
- `held`: the user answers it. The reason names why: `deny_class:<class>`, `irreversible`, `law_conflict`, `citation_failed`, `unclassified`, `no_answer`, `bad_outcome` or `no_record`.

A deny class never reads `decided`, whatever the reader says. A question with no class goes to the reader, which must name one. Most open questions carry no class, so holding them leaves nothing to measure. A decided verdict on the reader's class counts under `decided_on_read_class`, because that class has no filer behind it.

Turn it on with `fno config set -g questions.judge.enabled=true`. It is off by default because it spends tokens. It runs each hour. `questions.judge.model` (default `sonnet`) and `questions.judge.batch` (default 10) tune it. `fno inbox outstanding judge --once` runs one batch by hand.

Read it with `fno inbox outstanding judge --report --since 24h`. `agreement` compares each decided verdict with the answer the row later got, and each miss goes into the next prompt as a correction. `board_writes` counts closes by a judge run and must read 0.

## Config keys

The md config row is retired. There are two keys: `attention.enabled` (default true), the kill switch, and the `[[attention.sinks]]` rows above. The sink rows come from [the trusted file](#the-trusted-file) only. A `[[attention]]` or `[[reach_me]]` row still in config.toml is ignored. The tick detail names the retired row once per beat.

## Answer lanes

No file answer records as `operator`. A file tick records `authority: file_edit` in the `attention_answer` row, and its decision records as [unproven](authorized-merge.md#which-answers-prove-the-user). The durable row lands first, then the arm runs `clear`. If that clear times out, the row is already durable. The arm retries the clear and never writes a second row. First answer wins.

What a file answer can do: close the question, reach the asker, unblock the nodes in `blocks`. What it cannot do: become a standing decision, waive review coverage, supersede or retract a decision row. An unproven answer opens no gate until the user confirms it on the board, in chat through `/fno:decide` or at a terminal.

## Failure modes

- The Mac sync client is closed: a phone tick never arrives, the page stays open, the delay is unbounded. Nothing is lost.
- Any local process can tick a box. The answer carries no identity the machine can check. The `attention_answer` row names the lane, and section-style limits hold.
- A page with conflict markers is skipped every beat and named in the tick detail. An answer typed inside it never records until someone resolves the markers.
- Another writer changes a page between the arm's read and its close write. That page is skipped (`skip_reason: file_changed`) and the next beat closes it. Other pages still process.
- A sink whose posts keep failing used to fail silently. Every post now updates `sink-health.json` beside `deliveries.json`. The row holds the last success, the streak's start, the streak, and the last status or error text. At 3 or more consecutive failures with no success since the streak's start, the sink reads dead. One `dead_sink` line then prints in `fno agent session status`, the lead check-in, the arm_watch page and `fno doctor`. The line names the sink, the streak, the error and the host. The finding is the alarm, not a repair. The arm keeps resending under the retry rule above while the item stays open.
- A store loses a question's rows. A page then has no open row and no close row, so no beat can name its close. When every source reads clean, the arm closes such a page as `closed` and moves it to `done/`. The receipt reads `lost, no question row in the stores`. The close answers nothing, runs no `clear` and sends no mail. A page whose ask row is still there waits as before. An empty store also reads clean. So while any question store holds no row at all, no page closes as lost. The global events store holds rows but never a question, so it does not block the close. A lost page in `done/` carries `recorded_by: attention_lost`. It never blocks a redelivery. When the question reads open again, its page comes back. On 2026-10-18 this state held 110 pages open in the Base while the index listed 10. The close is owner-scoped. A page carries an `arm` stamp from delivery. The arm lost-closes only pages carrying its own stamp. A page stamped by another arm stays open. The tick detail names it once per beat (`foreign page ...`). Two machines on one synced vault each ran an arm. On 2026-10-22 that flap minted 2354 numbered copies in an hour. When `done/` holds a lost copy for the id, a page with no stamp stays open.

## The answer endpoint

`fno mux serve --attention-api` serves the contract's three paths on `127.0.0.1`, with its own router and port. `--attention-port` sets the port, default 8724. The endpoint runs beside the read-only web bridge, never inside it. `GET /v1/attention/items` lists the projection with `state`, `kind`, `ready` and `project` filters. `GET /v1/attention/items/{id}` returns one item. `POST /v1/attention/items/{id}/answer` records an answer. Remote reach is the user's own tunnel, `tailscale serve` on its own port. fno never binds a public address. The fleet read a paired phone makes goes through a different door, with per-device keys: [the remote door](remote-door.md).

A write or a chat read requires a bearer token that matches the `token_env` value of a sink in [the trusted file](#the-trusted-file). `GET /v1` requires it too. The token identifies the sink, never a person. A GET read takes the bearer header or, on the one-item route, the `t=` query form, because a phone tap cannot set a header. The tap link percent-encodes the token, so any sink token works in a tap. A refused request lands no row. The statuses are `401` for a bad token, `404` for an unknown id, and `409` for a closed item. `422` covers a bad shape, an out-of-range option, `done` on a question, and more than one choice.

The door also serves `GET /v1`, a version document that lists every `/v1` route, and `GET /v1/chat/{harness}/{session_id}`, a WebSocket of one worker's chat events. Both take the same sink token. [chat-event-stream](chat-event-stream.md#the-app-route) has the frame shape and the two auth forms.

An accepted answer appends the same `attention_answer` row the arm writes. The authority stays `sink`. The idempotency key and any Tailscale Serve identity header ride the row as provenance. The endpoint then runs `fno inbox outstanding clear --unproven`. The decision is [unproven](authorized-merge.md#which-answers-prove-the-user), because a token identifies a sink and never a person. First answer wins. A retry under the same `idempotency_key` replays the receipt and lands no second row. A different key lands a superseded marker that changes nothing. When a clear fails, the row stays durable. The question then needs a terminal close, and the arm retries its own lane.

## The HQ page answer

The question drawer on `/hq` answers in place. `POST /hq/answer/{id}?t=<token>` takes one of `{"option": n}`, `{"words": "..."}` or `{"done": true}`. A page cannot delegate: that key is refused. The route never writes a row itself. It starts the same door the mux uses, `fno agent fleet needs --answer <id> --sink command_page --email <login>`, so the writer stays `append_answer_row` and first answer wins.

The row carries `sink: command_page`, `authority: sink`, `email`, `person` and `machine_id`. An invite has no name beyond the login, so `person` is the login. The reply ladder reads every unsuperseded row whatever its sink, so the arm clears the question and delivers on its next beat. The decision is [unproven](authorized-merge.md#which-answers-prove-the-user). The bridge serves any request from this machine, so the login names a person and does not prove one.

The refusals come in this order, and none starts a process. A bridge not bound to loopback gets 403. A bad token gets 401. An Origin that differs from Host gets 403. A bad body gets 400, an unknown question 404, and a failed invite check 403. The door refuses the rest with exit 2, and the route returns that line with 409. A second click on an answered question gets that 409, because the question is no longer open. It lands no second row.

Identity comes from `Tailscale-User-Login` and counts only on a loopback bind behind `tailscale serve`. On a wide bind any client can send the header, so the bridge treats a wide bind as having no identity. `[[web.invites]]` rows in [the trusted file](#the-trusted-file) (`email`, `scope`, `role`) name who can do what. The route reads them again after its last wait, so a revoke during the request lands no answer. Roles rank viewer, commenter, editor, owner. Answering needs editor. A scope is `*` or a node id, and a node id covers that node and every node under it. When the list is set, a layer on the router checks every route for at least viewer. With no list, reads keep the token rule, the user on the local machine still answers, and a tailnet answer gets 403 naming `web.invites`. After a process sees a list or a config fault, no list means nobody until a restart.

## The trusted file

`web.invites` and `attention.sinks` grant access, so one file holds both. `crates/fno-agent/src/trusted_config.rs` names it. An absolute `.toml` `FNO_CONFIG` is that file. Otherwise it is the global config that `fno config set` writes. A relative or non-TOML pin names no file, and then neither key grants anything.

A project `.fno/config.toml` never grants either key, and `fno config set --local` refuses both. A reader opens a project file only to report rows it ignores. The report names the key and the file, never a URL, a sender or a token name. For project sink rows, the report shows in three places: the arm's tick detail, `fno config doctor` and the attention API's start. Such sinks stop, and their buttons get 401. To move a row, write the full list with `fno config set attention.sinks '<json list>'`. Then run `fno config unset attention.sinks --local` in that folder.

## The ntfy and webhook sinks

Sinks are `[[attention.sinks]]` rows in [the trusted file](#the-trusted-file), read by the arm's beat beside the pages. An ntfy row carries `name`, `type = "ntfy"`, `url`, `topic`, `token_env`, and optionally `answer_base_url`, `view_base_url` and `body`. The `url` is the server root. The body mode is `"title-only"` by default, because anyone who knows a public topic reads it. `"full"` adds the recommendation and the downside. A webhook row carries the same shape with `type = "webhook"` and the adapter's URL.

A sink's `token_env` resolves from the process env first, then from `~/.fno/.env`. A daemon that launchd starts never sees a var the user exported in a shell, so the file is the reliable place for a token.

When a sink's `answer_base_url` or `view_base_url` names a loopback address, the load refuses the sink. The tick detail names the refusal every beat. A phone cannot answer this machine's loopback. The supported setups are a tailnet address through Tailscale Serve, or a public URL behind the sink token. `fno config setup run --only attention-remote` writes the sink row, the `[[web.invites]]` owner row and the `tailscale serve` route in one pass. When a bridge is live, the step also prints the HQ link with that bridge's token. A bridge restart mints a new token, and `fno mux serve --web` prints the fresh link.

The arm delivers each ready question or pin once per sink. The delivery id is `sha256(sink, item id, event)`. A transient failure retries next beat with the same id. The transient classes are connect errors, 5xx, 401, 403, 408 and 429, the status fanout's retry classes. A permanent 4xx marks the delivery `dropped`. A dropped delivery whose item stays open resends at its `next_at`. The first resend waits 5 minutes. The gap then doubles, at most 6 hours and 8 tries. A beat sends at most 10 resends. Past the 8th try the row reads `abandoned` and never resends. When a delivered item leaves the open set, the arm posts `item.closed`. A returned `external_id` rides that body. Outbound posts run one `curl` child per call. The URL, the bearer header and the body never appear in argv.

ntfy shows at most three actions per notification. A question with an `answer_base_url` carries up to three `http` actions, with the recommended option first. Each action posts `{"option": N, "idempotency_key": "<delivery_id>:N"}` to the answer endpoint with the sink's bearer header. The tap target rides the `click` key. With a `view_base_url` the tap opens `{view_base_url}/hq?question=<id>`, the full question with every option, a words box and the recommendation. Without one the tap opens the `/v1` JSON route and carries the sink's token as `t=`. A view-only sink (no `answer_base_url`) pushes the page click and no answer buttons, because the page answers through `/hq/answer` with invites identity. When the item has fewer options, a literal `view` button fills a free slot and opens the same link. A pin gets one `Done` action.

A webhook sink receives the `Delivery` body. The body carries `delivery_id`, `event` (`item.opened` or `item.closed`), `sink`, and the item. A sink with an `answer_base_url` also carries the `answer_url`. The adapter's `external_id` returns on `item.closed`. fno ships no adapter. The contract and the endpoint are the deliverable.

### Where a push stopped

A sink 2xx is a server accept, not a device receipt. The Claude `PushNotification` tool answers "requested" and skips the push while the terminal is active. `hooks/push-receipt.sh` writes each answer to `~/.fno/agents/ask-push/receipts.jsonl`. `scripts/diagnostics/ask-push-delivery.sh <qid>` reads the hook claim, that receipt and the sink delivery row, and prints the first failing hop. No path returns a device receipt, so the device hop reads `unconfirmed`.

## Chat channels

A chat channel sends each open question to one chat as one message. A reply in that message's thread answers it. The channels are Telegram, Discord, and iMessage through a BlueBubbles server. Each one is off until its row exists in [the trusted file](#the-trusted-file). A project row never names who can answer. Keep the row's secret in `~/.fno/.env`, so the daemon reads it. `fno config setup run --only messaging` walks each channel, writes its row and its secret, and sends one test message. Setup also offers this step, and a skip prints the same command.

A chat row is an `[[attention.sinks]]` row with `type` set to `telegram`, `discord` or `bluebubbles`. Every row carries `name`, `type`, `machine`, `token_env` and `allow`. Telegram adds `chat_id`. Discord adds `channel_id`. BlueBubbles adds `url` and `chat_guid`, and its `token_env` names the server password. A loopback `url` is legal for BlueBubbles, because the server runs on the same Mac.

`machine` names the one machine that runs the row: the same platform id the claims carry in their `machine` field. A row with no `machine` is refused, and the refusal names this machine's id. Another machine's arm skips the row and names the skip in the tick detail. One owner is needed: Telegram allows one poller per bot, and two arms will each post every question. `allow` lists the sender ids that can answer. A row with an empty `allow` is refused. A reply from anyone else records nothing and gets one refusal line in the thread.

Each beat runs the chat stage after the ntfy and webhook sinks. It posts a close line for each delivered question that left the open set. It posts each new ready question once per row. Then it reads replies from a stored cursor. The state lives in `~/.fno/state/attention/chat.json`. It keeps the delivery rows keyed by the same delivery id as the sinks, and one cursor per row. A transient failure retries next beat in the same classes as the sinks. A failed read holds the cursor. The first read of a fresh row skips the chat's history.

A reply maps to its question by the thread or reply reference first. Otherwise a leading question id maps it, as in `q-9 2`. A message that maps to nothing gets one hint that lists the open ids. A single letter or digit picks an option, and any other text is words. `done` answers only a pin. An option not on the question is refused in the thread. The lane drops every message it sent itself. Telegram buttons carry `<id>:<n>`, and a tap answers like a reply.

An accepted reply lands one `attention_answer` row through the shared writer, with `authority: sink` and `mapped_by: attention_chat`. The reply ladder then clears the question and resumes the asker, the same as every other lane. The lane replies with the receipt in the thread. A chat answer has the authority of a phone tap. It can close a question and reach the asker. It records as [unproven](authorized-merge.md#which-answers-prove-the-user), so it can never become a standing decision. A chat row's secret never authorizes the answer endpoint. The endpoint skips chat rows as it loads its bearer tokens.

Discord needs Message Content Intent turned on for the bot. Without it Discord returns empty message text, and no reply can map. A BlueBubbles server without the Private API cannot thread its own sends, so the lane's replies post plain and name the question id. An inline reply the user makes still maps by its thread. Until questions move between machines, a channel carries the questions asked on its own machine.

## Checks the user's agent runs

`fno agent fleet needs --items --json` prints what the pages will carry: the items, their readiness and the named sources. The user runs no command.

## Delivery

The arm's mux pass runs on every beat beside the pages. Every unsuperseded `attention_answer` row drives one reply ladder from the persisted state at `~/.fno/state/attention/replies.json`. The send road does not matter: the mux overlay, the endpoint, the HQ page, the chat lanes. First the clear: while the item is still open, the tick runs `fno inbox outstanding clear` (the same retry cap as the file lane, five). A note item skips the clear, because no door closes an answer. Then the rungs, in order:

1. `mail` - the clear's mail leg. The posture line decides. A turn-record receipt (`accepted-*`) is the end: `rung: mail, outcome: landed`. A pane-only receipt (`parked`, `injected`, `typed`) reached the asker's input path. No turn record proves the bytes surfaced. The tick scans the asker's transcript from the pre-clear offset for the question id (raw or board label form). Seeing it reads `rung: mail, outcome: confirmed`. When the five-minute window closes empty, the rung does not read landed. It falls to the resume rung.
2. `resume` - the empty-window re-delivery. When the asker has a session id, the tick runs `fno agent session resume <session_id> --message <answer>`. This is the one resume door, with a 30 s bound and stdin closed. The message carries the question id and a dedupe line. A later beat looks for the question id (raw or label form) in the asker's transcript. The scan starts after the byte offset the resume saved. Seeing it confirms delivery (`rung: resume, outcome: confirmed`). Five unconfirmed minutes escalate.
3. `role` - five unconfirmed minutes, an exit-17 resume, a nonzero exit, a missing transcript, or no session facts. The arm mails the answer, wrapped, to the live role whose territory names the asker's node (`rung: role, outcome: sent`). With no role, the row reads `rung: none, outcome: failed` and the evidence names why.

Each item's ladder ends with one `attention_delivery` row in `questions.jsonl`. The panel shows the rung on the answered row for 15 minutes.

## Quiet questions: snooze, the default deadline, and saying a question once

A standing question is not news. Three rules keep each surface from repeating it.

`fno inbox outstanding snooze <qid>... --until <YYYY-MM-DD|RFC 3339|reply|now> [--quote "<words>"]` appends an `operator_question_snoozed` row to the project journal and the question index. A date means 09:00 local. `reply` holds the question until it is answered or withdrawn, and is refused on a take-recommended question. `now` ends a snooze. A malformed `until` reads as no snooze, so a bad row never hides a question. A snooze moves the silence default to the later of the deadline and `until`.

A question with no `deadline` gets one a day after it was asked, with `on_silence: wait`. `quiet_from` in `attention.rs` returns `Snoozed`, `BeforeDeadline` or `Due`. A `Due` question counts whole 24h windows past its deadline, so a `wait` question surfaces once per window.

The per-turn hook keeps one `seen.json` for the user, beside `items.json`. A turn lists only questions not yet shown, or whose window is newer than the recorded one. Otherwise it prints one count line. The check-in `held:` line keeps its own record, `seen-held.json`, keyed by scope and question id. It lists a due row once per 24h window and counts every other row as quiet. A row that says `overdue: take option N` lists every beat, because it is a work order. `fno inbox outstanding` still lists every open question, with a `(snoozed until <date>)` or `(quiet until <date>)` suffix.

## Paired-device answers

The remote gateway calls the existing needs door with `--sink remote --device <id>`. Its answer row carries the device ID and `authority: sink`. The gateway checked the device key, so the door records a trusted operator decision. The `answer` grant is not a merge grant. A device answer never grants a merge, lifts a dispatch hold, retracts a ruling or supersedes one. If the question asks for a merge or a retraction, the asker is told to ask again and have the user answer on the board. Permission asks are refused. The delivery worker closes the matching question and sends the answer to its asker. A different answer cannot overwrite the standing answer. The first answer wins, and a later remote answer records a superseded marker.

## Phone access on the attention door

`GET /app` serves the phone page. Its client calls `/v1` routes only. `GET /hq?question=<id>` redirects to the mount-relative `app?q=<id>`. The existing bridge's `/hq` remains on its own listener.

The caller is either a configured sink bearer or an invited phone login. A supplied bearer wins and an invalid bearer fails. A tokenless login needs a loopback peer and bind, exact tailnet Host, and a trusted owner invite with scope `*`. Every request reads the invite again. A sent Origin must match Host. Tokenless browser POSTs and WebSockets require Origin. Bearer requests can omit Origin and must pass token validation. `Sec-Fetch-Site: cross-site` is refused. No bearer and no login returns 401. Other login refusals return 403 and name the failed check.

An answer from a phone records sink `phone` and the login as `identity`. Its authority remains `sink`, and its decision is [unproven](authorized-merge.md#which-answers-prove-the-user). The existing idempotency receipt and first-answer rules apply. A phone permission answer is refused and asks the operator to answer at the Mac. Existing sink-token answers, including deny actions, remain available.

`GET /v1/fleet` returns `{v, measured_at, age_s, error, seats}`. Each seat names its machine, locality, name, role, harness, session id, title, node, state, state age, open question and chat availability. Questions sort first, then blocked seats, quiet seats by age, parked seats and writing seats. A failed read retains the last good data with its age and error. Chat availability names remote machines, unsupported readers and missing transcripts.
