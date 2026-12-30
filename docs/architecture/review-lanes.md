# Review lanes

How a diff gets reviewed: workers use the fno-owned review lane inline in the session that built the diff. Harness-native review commands remain low-level operator interfaces, not a worker fallback. This doc is the operational counterpart to [coordination](coordination.md), which covers who owns work. For the cross-model peer lane see [cross-model-review](cross-model-review.md), a different surface.

## The lane menu (after the panel retirement)

| Mode | What it is | Gate weight | Harness availability |
|---|---|---|---|
| `/fno:review` (default, optional level) | the owned lane: inline finder angles, dedup, three-state verify (CONFIRMED/PLAUSIBLE/REFUTED), cite-or-drop, carry-forward, one `code-review` attestation | full: the emit satisfies the reviewers gate | every harness (it runs inline as ordinary tool calls) |
| `/fno:review prove-it` | runtime evidence at the changed code's real surface, validator refuses an unprobed PASS and an unproven claim | a PASS satisfies a declared `done_probe`; a FAIL blocks | every harness |
| `/fno:review cleanup` | apply-or-skip terminus, four angles once, skips recorded | none: no attestation, no threads | every harness |
| `/fno:review peer` | cross-model second opinion | verdict-gated attestation with `--attest`, or a posted review with `--post` | needs a second provider |
| `/fno:review research` | advisory research-verify panel over a doc deliverable | advisory only | needs the Task tool |
| `/fno:review declare` | self-cert attestation, the bottom of the trust spectrum | clears an empty `reviewers` gate only | every harness |
| native commands (`/code-review`, `/review`) | low-level operator interface; not worker self-review | full via `hooks/code-review-attest.sh` | per harness |
| `sigma` | RETIRED | - | refuses everywhere, names the lane |

The retirement measurement sits here so nobody rebuilds the panel from first principles. PR 1170 walked six rounds and produced 84 findings, of which 8 were real. Six readers of one diff yield six sets of objections, not six times the defects. One inline adversarial reviewer caught all 8 real defects in three rounds. The six specialist hunters remain individually invocable as agents. Only the six-at-once panel is gone.

Before the lane existed, this doc carried a load-bearing correction. The widespread belief that `/code-review` cannot be self-invoked by the session that wrote the diff was too strong even then. The owned lane makes it moot now: the session reviews its own diff inline and dispatches zero review subagents. It emits the same head-pinned attestation a native pass produces.

One of these lanes is obligatory on a code payload. The stop gate (`crates/fno-agent/src/gate/loopcheck.rs`) and `fno do pr merge` enforce that obligation, not just this prose. A code PR that reaches the gate with no head-pinned `review_attestation` is held. The held reason names this harness's command. This doc is the lane menu, and the gate is the authority. Opt out with `config.review.self_review_required = false` only while the global claim-backed opt-out lease is live.

Beside the lanes sits the person gate: `config.review.human` (never | ui | always). The lanes decide what the machines owe, and this key decides whether a person owes an approval. On `ui` and `always`, the review-coverage gate (`covered_conjuncts` in `crates/fno-agent/src/gate/loopcheck/coverage_gate.rs`) demands a fresh APPROVED GitHub review by a login that is not the PR author. `fno do pr status` reads `ready: false` with that sentence on the receipt until one lands. The review-round cap does not discharge it. The satisfier reads the same human-approval verdicts the coverage row already classifies (fail-closed on authorship, a stale approval a different rule still satisfies) . `ui` demands the same approval, satisfied through the in-UI lane: a person runs `fno mux app approve <pr>` from the terminal (or approves on the PR's GitHub page). An absent key keeps today's stock-install behavior: no person gate.

## Merge-gating opt-out leases

The merge-gating opt-outs are `review.self_review_required = false`, an explicit empty `review.optional_apps = []`, and `auto_merge.require_checks_pass = false`. Each successful `fno config set` acquires a global `config-optout:<key>` claim for `review.optout_ttl_minutes` (default 60, maximum 24 hours), and the command prints the holder, expiry, and release command. A second holder cannot overwrite the live lease.

Readers enforce the lease at read time. A missing, expired, stale, suspect, corrupted, or unreadable claim makes the opt-out inert and restores the gate's default direction. The reaper restores the file value when it can, and `fno doctor` reports residue when it cannot. This read-time rule is the guarantee because the session that set an opt-out can die before cleanup runs.

While any opt-out claim is live, unattended auto-merge is disarmed. The deliberate path remains available to the session holding the lease through `fno do pr merge`; ambient `DonePRGreen` finalization does not arm GitHub's native auto-merge. Release the setting or wait for the lease to lapse before allowing unattended merge.

The review-posture floor remains a diagnostic about the configured review workflow. A mismatch adds a `posture_floor` warning and does not independently refuse merging. Per-run merge consent, the live merge switch and explicit authority controls remain enforced.

## Lane 0: the provider budget decides the route before any lane runs

A lane is how a review is triggered. This is about how WIDE it is allowed to be, and it is decided before any of the lanes below.

`config.agents.provider_limits.<provider>` (renamed from `max_lanes`) is a `ProviderBudget` record. `lanes` caps concurrent spawned workers on that account, and `subagents` caps in-session fan-out. The built-in zai budget is `lanes = 2, subagents = 1`: 250M tokens a day over the 100M one lane burned in a day. A zai spawn also reads the vendor quota meter first and refuses while a window is at 90% or more. A usage-limit 429 drops the following window cap by 2. A provider absent from the table is uncapped in both dimensions, which is what a dedicated account gets.

`fno config assert-subagent-budget` (native in `crates/fno/src/config/config_cli/`) is the fan-out-neutral guard. Any skill that DECLARES a dispatch width in its text calls it before dispatching (`fno config assert-subagent-budget --width <n>`). A refusal names the provider, the width and the budget. The default review lane calls it too, once, before Phase 1. If a claude session has the Workflow tool and a granted `Workflow(fno:panel)`, and the budget permits the angle count, the finders run as one workflow. Otherwise they run inline, and a budget of 1 costs nothing. Dedup, verify, cite-or-drop, carry-forward and the emit stay in the reviewing session, because the attestation must come from the session that holds the review-hold. The retired panel's route-substitution branch is gone with the panel. Under that branch a low budget made `sigma` unavailable and resolved it to `code-review`. Now the lane IS the default on every harness. A configured `sigma` name is refused at init, and the refusal names the lane. The gate never consumes a name the route cannot produce.

One boundary stays, stated rather than papered over. A native subagent is a harness-internal Task call. fno never observes it. The guard is a DECLARATION check plus the skill text that carries it, not a hard cap on a native dispatch. Total prevention needs a harness hook that does not exist. Where fno routes the dispatch (spawn, the owned lane), the budget is a real cap.

Why it is not a mailed cap. It was tried, and it caught nothing. On 2026-08-22 four zai workers were mailed a one-subagent cap by hand. Three replied, and all three said their review had already run. Every message was delivered and none was late on the bus. One of the three had already spent eight subagents on a single PR. None of the eight returned, so the account paid for the panel and got zero findings. A worker reaches its review on its own schedule. No out-of-band message beats it there.

## Legacy native Skill-tool invocation

This section records the older harness-native path. Workers use `/fno:review` or `$fno:review` inline. If that lane refuses, report the literal refusal and stop. Do not try a native command or another session.

An in-session agent can launch the native review command through the Skill
tool with **bare args**, not by typing the slash command:

```
Skill(skill="code-review", args="<level> --comment")
-> Skill "code-review" launched (forked execution, running in the background).
```

This was confirmed by three separate workers executing it across multiple review rounds. The forked run found real defects that two separate hand-rolled review passes (dispatched `fno:code-reviewer` subagents) both missed, including one silent-data-loss bug. Use bare args.

### Aiming it at a specific PR

The fork **inherits the session cwd**, so it reviews the ambient diff
of whatever worktree the session is in.
A shell `cd` does not move a session, so it does not retarget the fork.
To aim the review at a specific PR, put the session in that PR's
worktree with the **EnterWorktree** tool, then launch bare.

### The silent fork

A forked run can finish its work while its finder notifications never arrive. The run then neither returns nor reports, and that silence reads exactly like a clean run still in progress.

Send the fork a message and ask it to finish in-context and report its findings to you directly. It holds the work. Only the notification path is broken.

Never kill it and never re-run it. A second run is a second writer on the worktree, and one has soft-reset two committed commits out from under a worker on this repo.

The positive marker is what a finished run produces: it returns findings, or it states that it found none. Silence is neither.

Silence alone is not a wedge, so probe before you conclude. `git status` naming modified files is the portable positive marker for writing. `stat` is the precise one. Spell it `stat -f '%m %N' <paths>` on BSD and `stat -c '%Y %n' <paths>` on GNU. Compare either against `date +%s`. Read epoch seconds on both sides, because a local-time format string compared against a UTC clock makes a file written seconds ago look hours stale.

Anchor the probe at the repository root, because a relative pathspec silently matches nothing from the wrong directory. Print the count of files scanned beside the result, because zero writes and a broken probe are otherwise the same output.

The probe answers in the positive direction only. A fresh write proves a live writer. A stale read proves nothing, because a fork thinking between edits and a fork wedged look identical from outside. So a wedge call needs more than a quiet probe, and more than a timer.

A forked review does not appear in `fno agent fleet top --subagents` or in `claude agents --json`. Only the launching session's own agent list shows it. So only that session can judge its fork, and an observer must take that session's answer rather than check an outside surface. A reader who checks the documented subagent command sees nothing and reads the rule as satisfied. The instrument manufactures the absence it is read for.

This section is prose and stays prose. A gate needs a mechanical signal, and the whole defect is that no signal arrives.

## Raw-inject transport

`fno mail send --raw` is a low-level operator transport for explicitly authorized raw commands. It is not a worker self-review fallback.

It routes by the recipient's live lane. It either fires the requested operation or names why that lane cannot fire it.

On a prompt-line lane it injects the payload UNWRAPPED. No `<fno_mail>` envelope wraps it, so the slash sits at character 0 and parses like a human keystroke.

That sidesteps any model-invocation refusal. The prompt-line injection IS the user-invocation path.

Worker self-review runs through the inline fno review skill. Do not mail a lead to fire a review command or inject a review command into another session.

`<level>` is sized from the diff by `diff_review_level`, one round-trip to the fno-agent `review-level` door that owns the tier table. Never `ultra`: billed separately, and the builder rejects it. No surface needs to spell the invocation. `fno do target review-invocation` prints it rendered and sized for this session, and the coverage refusals (stop gate, merge guard, the `fno/review-coverage` status) embed that render.

No lane above carries `--fix`. A fix pass writes, which moves HEAD. An attestation is head-pinned, so the round that wrote it also voids it. This matches the review contract further down. `--fix` stays legal for a caller who asks for it directly, and only the machinery advice drops it.

## Lane 2a: what a codex `review/start` actually diffs

The codex app-server's `review/start` takes a structured target. A `baseBranch` target scopes the BASE side only. Codex computes the diff in the RECIPIENT session's cwd. The head side is whatever checkout the recipient sits in.

When the recipient lives on the base branch, it reviews an empty diff. Canonical on main is the common shape. The review reports clean with an empty findings array and high confidence, and attests nothing. This was measured on 2026-08-30. Open PRs sat at `review_coverage_uncovered` for hours while their reviews "succeeded" at recipients that had nothing to read.

Two guards close that hole. When the recipient's checkout has zero changed files against the base, the fire-side guard in `fno mail send --raw '/review'` refuses before the RPC fires. Under `--check` it answers `not-injectable` with the same detail. The refusal names the cwd, so the remedy is obvious. When a review still reads an empty diff, `emit-attestation.sh`'s refusal journals a `review_invocation stage=refused reason=empty_diff` row. It carries the same `invocation_id` the attempt opened, so the sent row gets a terminal instead of orphaning. A refused row never clears a gate. A later real review outranks it.

One boundary on where the refused state surfaces. The row is scoped to the EXACT HEAD the attempt measured, in the reviewer's own checkout. When the attempt ran in the PR's own branch checkout at the PR's head, the coverage row mints the refused verdict. When the head moves, the refusal retires and the state returns to unreviewed: nothing has reviewed the new head. A refusal is the terminal of one attempt, not a claim about the branch. When the attempt ran in a foreign checkout, the terminal lands in the journal where the attempt ran. The incident shape is exactly that: a session on the base branch. No PR reads it as its own state, because nothing in the raw lane carries the PR's identity. The fire-side guard is what stops that shape, before the RPC. Attributing a foreign-checkout refusal to the PR it was aimed at needs the invocation-id join to the sent row. That join is future work, deliberately not guessed here. Attributing it wrongly marks every PR against that base as refused.

## A reply does not resolve a thread

`fno do pr status` reports `optional_reviews_unresolved`. Unresolved optional findings and an unreadable count are receipt warnings. Neither condition holds a merge or adds a `ready_blockers` entry. Other merge gates still determine `ready`.

Answering a finding in-thread does not decrement that counter: a GitHub review thread stays unresolved until it is resolved EXPLICITLY.

The unresolved counter can therefore remain positive after every finding has been fixed and answered. Resolve the threads to keep that counter accurate.

Resolve each thread with the "Resolve conversation" button, or:

```bash
gh api graphql -f query='mutation($t: ID!){resolveReviewThread(input:{threadId: $t}){thread{isResolved}}}' -F t=<threadId>
```

Thread ids come from `reviewThreads` on the `pullRequest`.
`fno do pr status` prints this instruction on stderr whenever the counter is non-zero, so the fix travels with the number rather than living only here.

Before you tell anyone else to run one of those, ask whether they can: `fno mail send '<payload>' --to-self --raw --check` (or `fno mail send <peer> '<payload>' --raw --check`) injects nothing and reports one of THREE answers, never two: `injectable: <lane>` (exit 0), `not-injectable: <reason>` (exit 1), or `unmeasurable: <reason>` (exit 3) when the evidence needed to decide could not be read at all.
Branch on all three. Collapsing `unmeasurable` into `not-injectable` states a verdict about a session the run never measured, and a deployed `fno-agent` too old to carry `--probe` answers `unmeasurable: probe-unavailable`.
It answers whether a PATH exists, never whether the turn lands, since no probe can see whether the prompt line is idle.
See [mail-live-inject](mail-live-inject.md) for what it resolves and why the Stop hook gates its compact advice on it.

`fno mail send --raw` routes to the right transport per recipient, and that transport is not always the same binary.

A mux-hosted session injects via `fno mux pane send --raw`, regardless of harness. A mux-hosted Codex session is therefore a real prompt-line lane. It can fire `/compact`, `/review`, or any other TUI command the Codex parser accepts. `--raw` is required here: a bare send now wraps the payload in an `<fno_mail>` envelope, and an enveloped slash command is text rather than a command.

A Claude daemon session injects via the `fno agent internal mail inject` Rust binary.

A Codex app-server thread has no prompt line. The Python front door routes the exact commands `/review` and `/code-review` to the structured `review/start` RPC. It refuses every other raw payload, naming the app-server constraint and the wrapped-send or mux alternatives.

Other non-keystroke daemon lanes keep the generic refusal. A slash submitted through their model-turn RPC arrives as text and does not fire.

`fno mail send --raw` is therefore the single documented raw-payload entry point. The `mail-inject` and `review-start` binaries remain low-level structured or STDIN expert doors, not alternative raw-payload routers.

The `mail-inject` binary remains reachable directly for scripting against a Claude daemon session outside the Python CLI, where its STDIN form suits a pipe:

```bash
printf '/code-review <level> --comment' | fno agent internal mail inject --harness claude --session <full-session-uuid>
```

It reads the turn text from STDIN and enforces the brevity cap for a direct binary call. The raw lane itself is capped in Python at the `fno mail send --raw` front door. The binary holds the same ceiling for callers that bypass it.
A shared `FNO_MAIL_BODY_WARN` / `FNO_MAIL_BODY_REFUSE` knob pair keeps the threshold identical to the wrapped-mail cap, so the direct binary is not a way around it.
The cap skips framed envelopes: a `<fno_mail>` body is already capped in Python before it reaches here, and a `<cross-session-message>` relay hop is internal traffic, not authored mail, so neither is refused here.
An over-cap unwrapped body is refused before it is delivered; the STDIN form is for piping the turn, not for moving a verbose payload.

`--session` takes the full session UUID or its 8-hex short id (the roster accepts either). This raw/direct form targets the Claude control-socket lane.

It delivers over the daemon `control.sock` to a live `claude --bg` session, so the target must be an adopted live session: it never lazy-starts one.

The binary's `mail-inject --harness codex` mode submits text through `turn/start`. It is the wrapped-mail transport, not a raw command transport, because the Codex app-server has no slash parser.

The structured Codex expert door is `fno agent internal pr review-start --session <thread-id> --target <uncommittedChanges|baseBranch:branch|commit:sha|custom:instructions> --delivery inline`.

That direct command takes an already-structured target rather than a raw payload. The exact-command allowlist stays Python-only at the raw-payload door, so no second raw-payload door opens in Rust.

When the target repository has no `refs/remotes/origin/HEAD`, a bare `/review` or `/code-review` on a Codex app-server thread refuses and requires `--base`. The router derives `baseBranch` only from that authority. The `--uncommitted` flag remains the explicit working-tree target.

**Discoverability note.** `mail-inject` is a `fno-agent` *binary* command, not a `fno mail` or `fno agent` (Python CLI) command.
It is matched with `matches!` in `crates/fno-agent/src/bin/client.rs`, deliberately, so the routable-command parity guard does not see it; that keeps it out of `--help` and `CLIENT_COMMAND_USAGE`.
So `fno mail --help`, `fno agent --help`, and a grep of the Python tree all report nothing, and a "does this exist?" probe against any of them answers false.

When its explicit structured or STDIN contract is the point, use the hidden binary command. Otherwise reach for `fno mail send --raw` for recipient-aware routing.
Do not conclude the lane is absent from an empty `--help` or an empty Python-tree search; the binary command is there.

## The target ship loop and findings

The target ship step runs the review round before the PR opens. The default round is `/fno:review <size> --comment` (Codex `$fno:review <size> --comment`) on the final local HEAD, invoked in the target session itself: no mail, no paste, no turn boundary. On `review.posture` = `independent_review` the same round runs in one fresh reviewer instead (see [phase-bodies.md](../../skills/target/references/phase-bodies.md) Review Phase (4)). A fresh round has a price. Measured 2026-12-27 across real runs, the fresh reviewer's median is ~385k uncached input tokens on Claude models and ~163k on glm-5.3-flash. It rides on top of the building session. Size is medium under 300 changed lines, high above, xhigh for risky surfaces. With no PR yet, `--comment` holds the findings on branch and HEAD in the `review_attestation` journal row. Once the PR opens, `fno do pr publish-review` posts the authorized round as a formal review. The post is pinned to the attested sha. A history rewrite before the first push leaves that sha out of the PR. GitHub then refuses the pin with a 4xx. The round re-posts once at the PR head and names both shas. A named 5xx means GitHub is failing, so the round keeps its failure and posts nowhere. The inline lane surfaces findings and emits a head-pinned attestation. A rebase with an unchanged code delta carries the attestation. Other HEAD changes require another review. Fixes take a new review while the round budget lasts. The flow uses no lead, daemon stream, or external reader. The ledger is machine-local, so another machine cannot read the attestation.

## Worker self-review

Workers run the fno review skill inline in the session and worktree that built the diff: `$fno:review <level>` on Codex and `/fno:review <level>` on Claude. The lane is inline by default. When `review.posture` is `independent_review`, the round runs in one fresh reviewer subagent instead (see [phase-bodies.md](../../skills/target/references/phase-bodies.md) Review Phase (4)). If that invocation refuses, report the literal refusal and stop. Do not mail a lead to fire a review command or spawn a reviewer session.

## Why (wrapped) mail cannot carry a command

A wrapped `fno mail send` cannot carry a command. It writes an `<fno_mail ...>` envelope at character 0 of the input. The slash command therefore never sits at the start and never parses. Mail carries instructions, while `--raw` is a low-level command transport. Worker self-review uses the inline fno review skill and does not fall back to either mail form.

## Do not assert a cause for a refusal

Invocation refusals have been observed, but no cause is confirmed. Do not invent a mechanism or ask workers to check speculative flags. If inline fno review refuses, report the exact refusal and stop. Do not retry through raw mail, a native command, or another session. See [lead/references/review.md](../../skills/lead/references/review.md) for the worker contract.

## Counting invocations

Counting how often a skill was invoked by the `<command-name>` marker
gives a **floor, not a count**.
The harness emits `<command-name>` only for a *typed* slash command; a
Skill-tool call emits a `tool_use` record instead, which is invisible
to that probe.
Every "0 parsed" reading from a `<command-name>` count is accurate and
irrelevant: it guarded a correlate and concluded from its absence.

Grepping the skill *name* is worse, not better: the skill list is
injected into every SessionStart preamble, so a bare name grep matches
thousands of transcripts that merely mention the skill.
A correct count unions a `<command-name>` probe with a `tool_use` probe
for the skill name, and uses the counting session's own id as a
positive control (it must find at least itself).
This shape is general to any programmatic skill invocation, not just
review: counting one-wave tenures by the `<command-name>` marker
undercounts the same way, since a lead fired through the Skill tool is a
`tool_use`, not a typed command.

## Review freshness: one predicate, both producers

A review verdict is evidence about a COMMIT, not about a pull request.
Deciding whether it still applies used to happen twice, with two different rules, and neither was right.

The `github_app` axis had no rule at all.
A bot verdict counted on any non-empty `state`, and nothing asked which commit the bot had read.
On PR #826 codex submitted its review against `8e557ccd` at 17:51:48Z.
The coverage event at 19:09:43Z read `head_sha 89bc0b91, coverage covered, reviewed_count 2`.
`89bc0b91` is a commit codex never saw.
The same shape appears on #827 and on #824, where the inherited verdict was twelve hours old.

The `local_attestation` axis had the opposite failure.
It used a bare `head_sha == HEAD` equality, with no gradations.
Addressing a review invalidated the proof the review happened.
An agent given three findings, fixing them in three commits, owed three re-reviews.
Across footnote PRs 824-831, PR 828 moved through six heads and PR 830 through five.

Both now call one predicate, `review_freshness(reviewed_sha, head_sha)`. It lives in `crates/fno-agent/src/gate/review_freshness.rs`, moved there from `loopcheck.rs` (over the file budget, shrink-only) and named by its question. It returns one of six states:

- `fresh` - the reviewer read this exact commit.
- `carried_base_sync` - the PR's own code delta is byte-identical. Any tree difference came from the base moving. A rebase is this shape.
- `carried_docs_only` - only documentation paths changed since the reviewed commit.
- `carried_subset` - the code delta only shrank. Every raw line still shipping is byte-identical to one the reviewer read. The vanished lines are paths the base absorbed on the rebase. The grade compares the sorted raw lines the identity keeps beside its hash. The HEAD set contained in the reviewed set is a shrink. A line the reviewer never saw is new unreviewed code.
- `carried_interdiff(n=<lines>, cap=<bound>)` - the code delta changed by fewer than `review.carry_interdiff_lines` lines. The default is 100, the threshold of decision D1050. The measure is the multiset symmetric difference of the two patches against the base. It is never a head-to-head diff, so base movement contributes nothing. This is the small-change arm: a rebase whose conflict resolution touched three lines carries instead of costing a full round. An unreadable patch read on either side never carries. It is `stale` whatever the identities say. A `0` in config disables the arm.
- `stale` - everything else, **including every failure path**.

`carried_*` is decided by comparing a **PR code-diff identity** at each commit.
That identity is the diff from `merge-base(base, sha)` to `sha`, documentation paths dropped, hashed.
Equal identities mean the code under review is byte-identical, whatever happened to the sha.
That is what makes a rebase carry and a one-line code fix die.

A carry answers freshness, never the round ledger.

The `--verify-fixes` carveout is the count-side complement. Its hold half lives in `review_invocation_refusal`. When the invocation flags carry `--verify-fixes`, its count half is the `review_round` the emitter stamps: the counter reads the round the pass verified. An undeclared pass counts a fresh round, as it always has.

`reviewed_sha` comes from a different place per producer, and both were already available.

| Producer | `reviewed_sha` source | Cost |
|---|---|---|
| `github_app` | the review object's `.commit.oid` | none, already in the `gh pr view --json reviews` payload |
| `local_attestation` | the attestation's own `data.head_sha` | none, already emitted |

Four separate places ask "has this reviewer reviewed this code".

All four go through the predicate: the coverage count, the attestation scan, the presence check behind `missing_bots`, and `finalize`'s arming check.

The Python merge gate's recheck (`_verdicts_with_current_freshness`) was the fifth answerer, and it is retired. It mirrored the predicate in a second language: identity construction, cache discipline, decision for decision. That is principle 9's exact shape, one question with two implementations. The divergence was measured, not hypothetical: `fno do pr status` computed a local rounds floor of 3 on a PR where the gate's own row said 1. Python now READS the freshness label the Rust producer wrote at emit time. It recomputes nothing. A row whose head no longer matches is the recompute arm's input. When the `fno-agent` binary is absent, the freshness answer is `unmeasurable`. It names the remedy (`install it or run fno update`) and never guesses in Python. The round budget reads the same way. `rounds_used`, the budget, and exhaustion arrive on the gate's own `review_coverage` row. The attestation and GitHub-review axes share one head set. So a bot review and a local attestation at one commit are one round, as decision D1050 says.

Fix one and leave the others on a bare equality, and the gate stays exactly as tight as before.
The softening is then purely decorative.

A `stale` verdict is **recorded, not dropped**.
`CoverageVerdict::Stale` says a reviewer responded against an older commit.

That is a different fact from `absent`, and it calls for a different response: ask for a re-read, rather than wait for a first read.

### Lost invocations settle into the ledger

Producer reachability has a failure mode the freshness rule cannot see: a review dispatch that was sent, delivered, and never answered.
The invocation row exists (`review_invocation`, `stage: sent`), the doctor's scan finds it, and until now nothing turned it into coverage evidence - the gate read "no row", indistinguishable from "never asked", and waited.

The settle sweep (reachable as `fno do review invocations settle` and run by the doctor's report through the native invocations door) closes that.

After `review.invocation_ttl_minutes` (default 15) with no answering attestation, one `review_attestation` row is emitted through the store's validated append.

It carries verdict `fail`, `output_contract: lost`, and the invocation id in `data`.
Coverage then reads `uncovered` with a named reason instead of silence, and the loop that already re-fires on `uncovered` does the re-dispatching; settling makes the loss visible, it does not schedule anything new.
Idempotent by a positive marker: an invocation with any attestation carrying its id - a real review, a refusal row, or an earlier settle - never settles twice, so a second sweep adds zero rows.

### CI carry: the same idea, a second implementation, on purpose

`carried_base_sync` lives in the local runtime, so only a live session can act on it. It reads `~/.fno/events.jsonl` and the local git objects. `review-coverage-gate.yml` posts failure on every `synchronize` unconditionally, because the workflow can read neither. A rebase that changes no code turns the required `fno/review-coverage` status red until a session re-greens it.

`scripts/ci/coverage-carry.sh` closes that gap from inside the workflow. It computes a second, independent identity, rather than sharing one with the local runtime. It reads the `before` and `head` shas from the `synchronize` event. For each it computes `git patch-id --stable` over the diff GitHub's compare API renders (`repos/<repo>/compare/<base>...<sha>`, the `.diff` media type). This needs no checkout of the repository being compared. When the base ref moves under it, three-dot compare semantics keep the identity unchanged. The fix is proven against a real rebase pair. A force-pushed-away head is still servable by the compare API. It yields the same patch-id as the head that actually merged.

`pr_code_diff_identity` was not a candidate here. The workflow has no checkout, and that identity needs one - it hashes `git diff --raw`. Computing the identity from the server-rendered diff is what lets the job skip the checkout.

**Two identity implementations now exist, and that is deliberate, not drift.** `pr_code_diff_identity` decides whether a local verdict counts toward the event row. `coverage-carry.sh`'s patch-id decides whether the CI status carries. They can disagree, and both disagreements fail closed:

- Local carries but CI does not: the status stays red until a session re-greens it. That is today's behavior, unchanged.
- CI carries but local does not: `fno do pr merge` still enforces `covered_conjuncts` (the native gate) on its own. A CI-only carry is refused at merge time.

The two gates are an AND, never an OR. Neither implementation can launder the other's refusal into a merge.

One constraint decided every branch of `coverage-carry.sh`: a patch-id match proves the code is identical. It never proves a bot reviewed it. So the script only ever carries a `success` status that already exists on the previous head. That status must match the publisher allowlist the workflow already preserves: `covered*` or `no review lane*`. All three spellings of `coverage-override*` are refused by name. A green the override label bought must never survive its own withdrawal by riding a rebase onto the next head. Every read failure falls through to today's failure post, and so does a match between two empty diffs.

One shape does not carry, and it is not a bug: a chain of rebases where an intermediate `synchronize` run was cancelled. The cancelled run never posts to its head, so that head carries no status. The next run's `--before` has nothing to carry forward. That falls to failure - the same outcome as today, on a head no run ever finished evaluating.

### Scope: which PR an attestation is about

When a verdict was rendered is freshness's question. Which PR it was rendered for is scope's question, and the two are independent.

The events journal is shared across every worktree of a repo by design: `setup-worktree.sh` links each worktree's `.fno/events.jsonl` to the canonical file. An unscoped scan therefore reads every branch's attestations into every PR's verdict list. Measured on 2026-08-16: five attestations, five heads, five branches, one file.

The fix is the `branch` field on `review_attestation` plus one predicate, `attestation_in_scope`, applied by both scans (`local_latest_passes` and `unattested_reviewers_scan`) before any freshness call. An attestation naming the PR's head branch is in scope. So is any attestation pinning the PR's exact head sha: a foreign branch cannot share this head sha without being this commit. A reviewer working in its own worktree needs that arm. Its worktree carries a branch of its own, so a branch-only match reads the reviewer's exact-HEAD pass as out of scope. An event predating the field counts only on that exact-head arm. The legacy line deliberately does not inherit the carry: an attestation on a moved head cannot be scoped to any PR.

Out-of-scope lines are skipped entirely rather than marked stale: a stale verdict says "ask this reviewer to re-read", which is wrong advice about a reviewer on another branch. The verdict records which rule admitted it (`scope: attested_branch | legacy_head_match`), so a refusal under a moved head can name a pre-branch-field attestation.

#### How the producer picks the branch name

`emit-attestation.sh` must write the name GitHub reports as `headRefName`. The local branch name is not always it. A spawned reviewer runs in its own worktree on a branch of its own, because git refuses two worktrees on one branch. There the PR branch is the UPSTREAM. An author worktree is cut from a base branch and tracks it until `push -u` fires at PR create. There the upstream names the base, and the LOCAL name is the PR.

The discriminator is commits, not names. A reviewer worktree sits at the tip of the branch it tracks, so `@{upstream}..HEAD` is empty. An author worktree is ahead by exactly the diff under review. The upstream wins in exactly one case: a zero count, plus an upstream that is not `refs/remotes/origin/HEAD`. The second conjunct keeps a commitless fresh worktree from recording its base. Two earlier spellings both mis-scoped. A literal `main` comparison wrote `branch=develop` on a develop-based repo. The `origin/HEAD` comparison that replaced it did the same on any author worktree tracking a non-default branch. Either one loses the branch arm for the real PR. Either one also leaks the event into scope for any PR whose `headRefName` matches the base name.

The derivation stays local. `gh pr view --json headRefName` answers directly, and it is refused anyway. A network call on the emit path turns a review receipt into something that fails during a GitHub slowdown. A detached HEAD names no branch. The emit refuses rather than write an empty string. An empty string is byte-identical to the pre-branch-field backlog, so it mints a fresh legacy member no carry can scope.

### What the carry rule does not buy

It does not deliver relief from the re-review treadmill, and the measurement says so plainly.
Of the 22 head-to-head transitions observed across PRs 824-831, **2 carry forward**.
The other 20 are genuine code change, measured against each PR's true base.

An earlier pass measured 63% and was wrong. Merged PRs' three-dot diff against the current `origin/main` is empty, and the hash of the empty string equals itself. Twelve transitions were matching an absence against an absence. So a carry requires a positive match between two SUCCESSFULLY COMPUTED identities. An empty three-dot diff yields no identity at all. `freshness_two_absent_identities_never_match` is the standing guard.

What the rule does deliver is rebase-invariance. It can preserve an attestation across a rebase. That is what makes the `github_app` tightening survivable. It is not "five re-reviews become one".

**An unused-import removal still costs a full re-review.**
`fix(tracker): drop unused json import (ruff F401)` changes a `.py` file.
That is code under any classifier that does not parse Python, and an AST dependency for one commit shape is not worth it.

If a documentation-only PR's own diff is readable and non-empty, the PR has an empty code identity. That identity carries a docs-only advance or a rebase. A move between a docs-only diff and a code-bearing diff never carries, in either direction. A merged PR's three-dot diff is empty, so it still yields no identity, and the 2-of-22 guard above holds.

**`carried_docs_only` inherits `is_documentation_path`, and that classifier calls every `.md` or `.mdx` file documentation.** In this repo `skills/*/SKILL.md`, `agents/*.md`, and `AGENTS.md` are behavior, not prose. So a skill rewritten after a review carries the earlier verdict forward as fresh coverage. This is deliberate for now, because it matches the existing payload classifier. A `.md`-only or `.mdx`-only PR already skips review gating entirely, so the carry rule is not what introduced the gap. Narrowing it is a real behavior change and has to move in lockstep with the docs gate's own definition (`docs_gate::is_doc_file`), which `is_documentation_path` now calls.

### The dispatcher's own ordering matters as much as the carry rule

The carry rule cannot save a review bought by an avoidable rebase. Measured one night: a lead ordered about ten rebases on one PR. It requested a review after each one, buying ten reviews of code that changed once. `CarriedBaseSync` existed the whole time. It still cannot help here, because the carry only ever compares the CURRENT head against the LAST reviewed one. It has nothing to say about a review that was requested and completed before the next rebase moved the head again.

Any dispatcher (a lead, `/fno:ship pr check`, a bg loop) that needs both a rebase and a review on the same PR must order them. Batch every pending rebase first, wait for green, THEN request the review once on the final head. A rebase requested after a review is not a smaller version of this mistake. It is the same mistake, since the next review request pays for it again.

### Named, not closed: the derivation-latency window

A valid attestation can exist while the gate cannot see it, and this PR does not close that.

Raw `review_attestation` events land in the shared journal the moment they are emitted.

`scripts/setup/setup-worktree.sh` links every worktree's `.fno/events.jsonl` to the canonical journal (`link_events_journal`), the same sharing that makes the `branch` field necessary: two worktrees, one log.

But the Python gate reads the DERIVED `review_coverage` aggregate, which the Rust runtime writes only on a loop-check run.

So the propagation path is still the aggregate, and the window below is a derive gap, not a copy gap.

PR #830 is the specimen.
Its attestation was emitted at 04:12:35 into a worktree-local log.
The canonical gate read `reviewed_count 0` until the Rust loop-check re-derived the global aggregate at 04:15.
Between emit and that run, the gate reads a stale aggregate for a PR that is genuinely reviewed.

It is named here rather than fixed because both available fixes are worse than the window.
Emitting raw attestations globally changes where a per-checkout log lives, which is propagation architecture and not freshness.
Having the Python reader walk raw attestations puts a second implementation of the coverage computation beside the Rust one.
That is the two-divergent-rules disease this document exists to cure.
The window is bounded by the loop-check interval and fails in the safe direction.
The gate under-reports coverage and holds. It never over-reports and merges.

### What an attestation proves

It proves a commit was pinned. It does not prove a review happened.

Every producer bottoms out in the same script, `skills/review/scripts/emit-attestation.sh`. It records the reviewer name and the verdict PASSED. Auto mode can deny a worker's own run of that script as self-approval. The `claude-auto-mode` setup step adds the `Footnote Review Attestation` allow rule for it. The rule covers only a pass the session's own review reached on the current HEAD. It does not cover a pass over open findings.

Measured 2026-11-20 over local Claude transcripts: 7,300 runs of `emit-attestation.sh` reached the auto-mode classifier, and 91 were denied as Undermining Oversight (1.2%). The same command shape passes in the other 98.8%. With a findings file or a review skill call in the six calls before the emit, the denial rate is 1.3%. With none, it is 1.2%. So the wording, the flags and the verdict field are not what trips it, and no command rewrite lowers the rate. The classifier is a model call over the session, and it denies some honest emits at random.

Two shapes do deserve a denial. One writes the record and attests in the same command, as in `echo '[]' > findings.json && bash skills/review/scripts/emit-attestation.sh code-review --findings-file findings.json`. The other attests with no review run in the session. Write the findings with the Write tool, then run the one plain emit command.

An honest emit can also be denied by shape alone: a compound wrapper. On 2026-12-01 a worker chained its emit as `cd <docs worktree> && fno do pr review-hold acquire ... && bash <abs-path>/emit-attestation.sh code-review ... 2>&1; echo "exit=$?"`. The classifier denied the whole chain (`automode-blocked`). The segments around the emit carry no allow rule. The harness judges the chain as one command. Neither the attestation allow rule nor the setup instruction reaches the emit inside it. The plain form passes. Measured the same day, a standalone `bash <abs-path>/emit-attestation.sh code-review --findings-file <path>` ran to the script's own verdict with no refusal. The gate messages (loop-check block, orienter, review skill) now teach the shape. Run the emit alone. No `cd`/`&&`/`;` wrapper. `--repo-root` names another checkout.

The cross-repo arm carries a permission of its own: a live review hold on the target branch at the target head. The hold join keys on the harness session id in the caller manifest. A session closing a foreign docs pair has no caller manifest. The arm refuses before the hold check, and no event is emitted. The dispatch remedy cannot apply. Dispatching registers the hold only for a session whose manifest names it. The working door for that close is the ordinary form run from the paired worktree. Move the session into the worktree the foreign PR checks out, then run one plain emit command from inside it: `bash <abs-path>/emit-attestation.sh code-review --findings-file <path>`, no `--repo-root`. The form needs no manifest and no hold. The row journals into the paired repo's own space with an `UNJOINED` invocation id. It still counts for coverage: origin never gates coverage. Measured end to end on 2026-12-01: the same close that met the compound-wrapper denial above shipped its docs pair through this form.

A denial means stop. Do not vary or wrap the command. Do not add a hook that emits for the lane. It hides the same self-certification from the classifier, the oversight it guards. The shipped `hooks/code-review-attest.sh` stays, because it reads a native review's own result. Report the literal refusal. The user, or a lead acting for the user, runs `bash skills/review/scripts/emit-attestation.sh code-review --findings-file <path>` from the worktree root, outside the classifier. Open the PR only after `fno do review prior-head --branch <branch> --head <sha>` prints the row for the reviewed head.

On a clean pass (`pass` only when the classifier yields zero blocking findings), the fno review lane calls the script itself, from its emit step. `hooks/code-review-attest.sh` calls it for native code review on Claude and Codex too.

Claude's hook is wired on two events, because `/code-review` reaches a clean pass two different ways. A `PostToolUse(ReportFindings)` pass fires the hook directly. A Skill-tool self-invocation runs `/code-review` as a forked subagent, whose verdict never reaches ReportFindings, only its final text. A `SubagentStop` trigger reads that text instead, so the second path also fires the hook.

A positively identified native review with one valid non-empty findings array is a failed review, not silence. The shared classifier emits the head-pinned `fail` attestation, and the hook receipt names the reviewed HEAD and the findings held. Multiple, malformed, or otherwise ambiguous findings fences stay unanswered because the hook cannot prove which payload belongs to the review.

Codex's hook is wired first on `Stop`, before `target-stop-hook.sh`. It reads the exact `turn_id` and the complete transcript, then accepts one and only one same-turn structured completion in either the direct `exited_review_mode` form or the `item_completed` form containing an `ExitedReviewMode` item. Both require a present object-valued `findings: []`. Dirty, interrupted, malformed, duplicate, wrong-turn, unreadable, or prose-only shapes stay silent. The final assistant message is not verdict evidence.

Each native clean pass reaches the shared emitter without a second command. If a clean review is confirmed but its hook was unavailable or failed, the operator can recover with `bash skills/review/scripts/emit-attestation.sh code-review`; that command is not a normal Codex step and never authorizes attestation over findings.

Nothing in the producer can tell a real review from a caller that typed the arguments.
The freshness half of the protocol is sound and is only half.

Two consequences are recorded rather than gated.

`self_attested_count` on the coverage event says how many of `reviewed_count` are the author attesting its own diff.

It is recorded rather than gated because the native final-head review is the DEFAULT path, and refusing its attestation wedges every single-session PR.

The `model` field records the model that ANSWERED, stamped by the emit chokepoint from the attesting session's own transcript via `observed_model_for_session` (the platform provenance leaf).

The emitter passes no model of its own.

The routed-model environment names the model the session ASKED for.

A non-Anthropic name over an unset base URL silently falls back to the primary model.

An env read recorded asks as answers.

Four sessions in one day produced that wrong record.

The caller gets no vote: a `--data` model that disagrees with the transcript refuses the emit, the same rule `attester_session_id` follows.

An unresolvable transcript means not observable, so the field is absent, never a guess.

Events emitted before this change can carry an env claim or the literal `unobserved`.

Both are legacy values a reader must not treat as an observation.

Even with no attestation ever emitted, `hooks/attest-model.sh` still warns at SessionStart that the ROUTE is misconfigured, a real config bug worth surfacing.

`tests/hooks/test_attest_model.sh` drives that hook's env rule.

The emitter's copy of the rule is gone.

The harness pins one body where it once held two in parity.

## Review receipt at emit

`fno do review read` serves the whole diff a review round must read and records a receipt. `fno doctor event emit -t review_attestation` refuses a clean `code-review` pass without one.

The scope comes from git and the attestation journals, never from flags or the emit's data. A first round covers everything the branch changed against its merge base. When the newest attested head also has a receipt and is an ancestor, a later round starts there. Otherwise it starts at the merge base.

The receipt names the session, the head, the base, the changed files and the sha256 of the scoped diff. The emit needs a receipt from the same session at the same head, and the sha256 must match a fresh computation. The emit's own `head_sha` and `branch` must also name the receipt's head and branch. A different session, an older head, a changed diff, a mismatched or missing claim, or a git failure refuses the pass. The round, flags, counts and execution context in the emit's data relax nothing.

The check is harness-neutral. It reads no transcript, so Claude, Codex and opencode sessions meet the same rule.

The limit is plain: a receipt proves the diff was served to the session. It does not prove the session read or understood it. A session that writes the receipt file by hand can also pass the check.

## Attestation origin: whose process rendered the verdict

A local attestation records `attester_session_id`, the harness session of the
process that emitted it, read from the live environment on the same marker
precedence `fno do target init` resolves.
loop-check compares it against the authoring session's manifest
`harness_session_id` and labels each local verdict with a tri-state
`attestation_origin`:

- `self_attested` - the authoring session emitted the attestation.
- `other_session` - a different session emitted it.
- `unknown` - no attester was recorded, or the author session is unknown.

`other_session` is not `independent`.

The manifest names the session that ran `fno do target init` in the worktree, so a

self-handoff successor or a second agent in a shared worktree is a different

session and is still not independent.

A match is strong evidence of self-attestation. A mismatch is weak evidence of anything.

## Reviewer context

Each local `review_attestation` can carry `reviewer_context`. When the harness records a forked code-review context, the value is `fresh`. A positive same-context review tool result records `shared`. If no positive context marker exists, including Codex native review, the value is `unknown`. A cross-model peer review records `fresh`: the peer runs in its own session and never shares the builder's context. This field measures execution-context evidence, not who invoked the command. It does not affect the coverage count. At the merge gate it is not inert. A posture rung demanding an independent reviewer refuses a covered row with no reviewed fresh-context attestation at the head. One attestation lands, or the round budget is spent and the posture waives at the cap. A typed stamp is a claim the caller makes about the review's context. The hook-derived stamps are the stronger evidence. The Skill fork's `fresh` is measured. The 2026-11-26 canary probe found zero builder-transcript rows in the fork transcript. Its first row is `parentUuid:null`, with only the compiled skill prompt and the invocation args. The probe lives at `skills/review/scripts/probe-skill-fork-context.sh`.

The origin is recorded, not gating.

`reviewed_count` never consults it: every `reviewed` verdict counts toward coverage regardless of its origin, `self_attested` included.

What the coverage event now adds is `self_attested_count`.

How much of the count is the author reviewing itself is a NUMBER a reader can see, rather than a fact stated in prose.

It is deliberately not called `independent_count`, for the reason given just below.

A gate that wants to demand a second reader is one predicate over that number.

That is a merge-authority decision, tracked separately.

**A green PR whose only attestation is `self_attested` is covered. Merge it.**
`self_attested` is not a hold condition and has never been one.

**No spawned-reviewer lane (operator decision D1057).** Worker self-review runs inline in the builder's session. A different session id alone does not establish independent review. When policy requires a non-self attestation, the configured `peer` lane must cross the harness or model. It is not a handoff to a same-work sibling.

What survives from the retired lane is mechanics, not advice. An attestation from ANY session lands in the shared journal. The freshness and branch-scope predicates read it wherever it was emitted. Two worktrees at the same exact HEAD can see each other's attestations. Session identity stays part of the coverage origin, and HEAD movement invalidates the shared evidence.

A `--fix` that touches only documentation now carries rather than invalidates. The freshness rule is therefore not the reason this constraint stands. The tree-corruption specimens are.

NO `--fix` remains the review contract. The author applies findings and re-attests. The reviewer's prior attestation is then stale by design.

## The fresh reviewer round

`/fno:review --fresh` runs the default lane once in a fresh context. One reviewer subagent. Width 1. The brief is the diff and the plan's acceptance criteria, never the builder's reasoning. The lane itself is unchanged (skills/review/references/single-lane.md). The runner contract is skills/review/references/fresh.md. The building session keeps ownership of the attestation, the fixes, and `--verify-fixes`. The reviewer emits nothing.

The emit receipt names the round's independence in one word, composed from fields the row already carries. `peer` marks a cross-model peer verdict (`reviewer=peer`). `fresh` marks a round whose row carries `reviewer_context=fresh`. `self` covers everything else, the inline lane and `declare` self-cert included. No new payload field exists behind the word.

Two rules are hard. Width is 1: `fno config assert-subagent-budget --width 1` gates the dispatch. A refusal ends the fresh attempt rather than widening. Silence is not clean. No return, an error, or a findings-free response with no report is journaled as `review_invocation` `stage=refused` `reason=fresh_reviewer_silent`. It attests nothing and reads as not reviewed. A fresh promise never silently degrades into a self review. On a harness with no subagent dispatch the fresh attempt is not run. The inline lane is an explicit fallback whose level records `self`.

The fresh row's provenance feeds the posture `independent` component, which rewards only a positive `reviewer_context=fresh` marker at the reviewed head. Coverage counting is unchanged: every `reviewed` verdict counts regardless of origin. Two readings are pinned. A fresh round runs FIRST-ROUND SCOPE. The reviewer never reads prior rounds' findings and never narrows to the incremental delta. The fresh marker therefore never rides a round that reviewed only part of the diff. And `execution_context=fork` names not-the-builder's-context. It never means an Agent-tool fork, which inherits the builder's whole conversation. The fresh dispatch is a subagent that starts empty.

Each harness row now carries a `fresh_review` field (`native`, `package`, or `none`) in `harness_capabilities.toml`. Its readers are still pending: setup, for the install offer, and the lane, for the fresh-vs-self pick. Until they land, `--fresh` is explicit, and the fallback above is the whole wiring.

## The pass condition and the four verdict states

The review classifier reports whether the recorded ranges cover the head and whether findings have dispositions. Those facts remain in the review ledger. The merge owner holds a PR whose record does not cover the head, and a PR whose review still runs at the head. An unreadable record and a review-posture floor mismatch stay warnings. See [The review hold](authorized-merge.md#the-review-hold).

A rebase replaces every sha on the branch, so a tiling keyed by sha alone resets coverage on every rebase the merge gate forces. When `review_freshness` proves the attestation's pinned head still is the current head by content identity, the producer carries the tile. The proof is git content on both sides, base divided out. Only a whole-range verdict grants the carry: `fresh`, `carried_base_sync`, `carried_docs_only`, `carried_subset`, or `carried_interdiff` at zero lines. `carried_interdiff` above zero still counts as a review under decision D1050, and still grants no tile: a tile asserts every shipping line was read. Each carry is named on the row as `{head, freshness}` in `range_tiling.carried`.

`fno do pr coverage-check` retains its classification states: COVERED is exit 0, REFUSED is exit 3 and UNANSWERED is exit 4. There is no exit 5. The merge command holds on REFUSED. It reads an UNANSWERED record once more, then warns and names the unreadable record. The raw hook does not read coverage. The review phase still observes its configured round budget. When that budget is spent, findings remain visible.

The round budget is `config.review.max_rounds` (default 2). A round is one reviewed HEAD, counted across the whole life of the PR, so two verdicts at one unchanged head are one round. A pass is one round like any other and refunds nothing, though it still satisfies coverage. CI failures, lint failures and rebases are not rounds. A PR merges after one to three reviews and never waits for a clean round. The full statement, with the honest-limits contract, is [review-coverage-termination.md](review-coverage-termination.md). That contract covers what class-gating does and does not close, the CONFIRMED axis, and GitHub's per-identity limit.

The configured `peer` lane can provide cross-model review. A GLM or Codex author's review must cross the model or harness to count as independent. A different session alone is not enough.

The identity scrub on every spawn substrate makes a cross-harness reviewer stamp its own session rather than the author's. Without it, the peer lane's honest `other_session` from a genuinely different reviewer is silently unreachable.

An inline self-review produces self-attested coverage. Only a review that crosses the harness or model produces a non-self attestation.

Two workers held green PRs on 2026-08-07 waiting for a second attestation that no dispatched lane emitted then, and escalated to the operator to merge on their behalf; neither was blocked.

The missing route was the peer lane, not a sibling session.

No gate lands with the origin field.
Producing a countable non-author attestation and gating on it are separate decisions; `self_attested` stays a recorded origin, never a hold condition.
Whether to hold a green PR on a self-attested-only attestation remains its own decision, tracked on its own.

This records WHOSE process rendered a verdict; the role-routing note in
[role-based-model-routing.md](role-based-model-routing.md) records WHICH model,
and states the claim this makes measurable: keep the reviewer off the authoring
worker; a role table cannot enforce it.

## A refused review record

The harness can refuse the call that records a review, or the review itself. The refused call never starts, so the emitter reports nothing. The `PermissionDenied` hook (`hooks/review-refused.sh`) writes a `review_refused` row for the repo and branch, and its `refused` field says `record` or `review`. It can also say `merge`, for a refused merge call such as `fno do pr merge` or `gh pr merge`. The node gets a note and an open PR gets one comment. A PR opened later carries the same line in its body.

While the refusal stands:

- The emitter refuses a record from any other session, a fail included. A successor after a handover is another session. A retraction of an earlier pass stays open to every session.
- The refused session can record a fail. After a refused record, it can pass only after it ran `fno do review read` again at that head. The same call sent again is refused.
- The merge door holds with `review_refused`. If the review rounds are used up, it still holds. A pass recorded at the head before the refusal clears a refused record. CI keeps running.
- A refused merge holds the merge doors the same way. A pass lifts nothing there: only the user's answer does.

A refused `fno do review read` and a refused review skill call both count as a refused review. If the skill call names an open PR, the row is for that PR's branch. A command that reads and records in one call is a refused record. So read first, and record in a second call.

Two things lift a refused record: a later pass from the refused session, or the user's answer. Only the user's answer lifts a refused review, because a new read is the refused step itself. Only the user's answer lifts a refused merge too. No pass touches it. One answer that starts with `Allow` lifts every earlier refusal on the branch, a refused merge included. That session can still record a fail. For the answer, the lead files a question with `fno inbox outstanding ask` and the subject `review-refused:<repo>#<branch>`. The question file carries class `law-change` or `gate-override`. Any other class refuses, because those are the two ladders that end with the user. `fno inbox decide` on the subject accepts only an operator or chat-attested lane. An agent or lead ruling there refuses and names this ask route. The user answers it on the board, or in chat and a session closes it with `--authority chat_attested --quote`. An answer that starts with `Allow` lifts the refusal. A lead's own answer does not, and neither does one from a phone. If the log cannot be read, the emitter and the merge door both refuse.

A refusal lives in the log of one machine. A merge from another machine sees only the line on the PR. So the merge door reads the PR body and the comments of our own account. A line holds the merge unless this machine's log has the same refusal. The log then decides. The line carries a short hash that names the refusal without naming the session. Only the user's later answer on the merging machine lifts a line from another one, because every agent can write on the PR. An answer given on the other machine does not arrive here. Merge from that machine instead.

If the PR has no comments, the door makes no extra read. If they cannot be read, the merge door refuses. An edit can remove the line from the body, so a refusal from before the PR opened holds only while that line stays.

Two refusals leave no row. If a person rejects the prompt, Claude Code sends no event. Other harnesses have no such event wired. An event without a verdict, because the checker was unavailable, is no refusal.

## The in-flight review hold

The review-hold claim records a running review. A hold that names the PR head holds the merge, and `ready` reads false. A hold on an older head, worktree edits and read failures are warning evidence. A running review does not disarm a queue that is already armed. Review coverage describes verdicts already recorded for a head.

Dispatch still registers `review:branch:<branch>`. Attestation releases that registration. The existing TTL and reaper handle abandoned registrations, and expiry records retain the holder and expiry. The raw hook reports a registration without denying every merge in the repository.

Use `fno do pr review-hold check <pr>` to inspect activity and `fno do pr review-hold release --branch <branch>` to clear a finished registration. Replace the placeholders with the actual PR number and branch. Releasing review activity does not release a separate user PR hold, freeze or head pin.

When a user asks to stop merging, record the explicit PR hold through the native hold command. That authority remains enforced independently of review activity. Findings remain code evidence for the final judgment and must not be hidden by a process warning.

## Producer reachability: every path that reaches the gate

`fno do pr merge` refuses a PR whose `review_coverage` event says uncovered, unknown, stale, or missing. For most of the gate's life exactly one writer existed: `read_pr_info` under `run_done`, which `decide()` reaches only past a streak counter. A session with no `.fno/target-state.md` runs no stop hook at all, so no row will ever exist. The gate was unsatisfiable for that session shape, not strict. This is the decorative-guard pitfalls entry inverted: a PRODUCER on one of N paths.

The producer is now reachable from every path that can reach the gate.

| Path | Producer reachable | How |
|---|---|---|
| target stop hook `decide()` -> `run_done` | yes, unchanged | streak-gated |
| `fno do pr merge <n>` | yes | with no usable row it recomputes once, before the staleness comparison, pinned to the PR head |
| `fno do pr status <n>` | yes | reads through the same recompute-then-read helper |
| `fno do pr coverage-check <n>` without `--recompute` | no by default; `--recompute` yes | the row is read as-is, never added to; `--recompute` shells the producer, same as `fno do pr merge` |
| `finalize`'s auto-merge arm | not added, by decision | reached only from a terminal-allow, which implies `run_done` already ran this fire, and a failed arm leaves a green reviewed PR for a human |
| a human running the command by hand | yes | `fno agent loop review-coverage --cwd <dir> [--pr <n>] [--head <sha>]` |

The table is asserted, not trusted. `crates/fno-agent/tests/review_coverage_paths.rs` runs the Rust-drivable rows. It holds the safe-direction row to its reason. When a new call site reads `review_coverage` without joining the table, it fails. The command's payload is pinned equal to `run_done`'s by `review_coverage_command.rs`, on the whole data object.

The command cannot assert coverage without performing the reads. There is no `--force`, no `--assume-covered`, and no skip key. A caller wanting a green gate must cause a review to exist. Its manifest-less defaults are strict: external review reads stay on, because `no_external` can only relax them. An unresolvable author session omits `self_attested_count` from the payload rather than reporting an unmeasured 0.

That pre-empts the aggregate-that-overstates-its-inputs shape at the field that becomes a bypass on the day anything enforces it.

A bare `gh pr merge` from an agent tool call used to be a fourth reader of the same predicate. The merge hook under `crates/fno-agent/src/runtime/hook/git_protection/` ran the `fno do pr coverage-check` operand from the PreToolUse hook. It denied on a missing or stale row. That hook gate was removed on 2026-11-10 (the guard-diet ruling). A PreToolUse budget cannot host a minutes-budgeted producer. Agents routed around the gate instead of through it. The coverage predicate's readers are now `fno do pr merge` in process and, once the ruleset is applied, the server itself.

### The GitHub status is a projection, not a latch

The local `review_coverage` event is the computed verdict. The `fno/review-coverage` commit status is its GitHub projection. When an existing status disagrees with the verdict, `fno do pr status` republishes it. Polling is silent after one correction. An absent context remains pending, so the status reader never becomes the first writer. Both stale directions are defects. PR 966 stayed green after its computed count became zero. PR 1003 stayed red after fresh covered evidence existed. The Rust publisher retries unreadable override-label queries. It protects an existing `coverage-override` description and otherwise posts the computed verdict instead of preserving stale state.

### Zero rows vs a frozen streak: the discriminator

Two symptoms read alike and are different defects. Count `loop_check` rows in the worktree's own `.fno/events.jsonl`. Zero rows means the producer never ran there. A manual `fno agent loop review-coverage --cwd <worktree>` settles it. Rows present with `consecutive_unchanged` frozen below `MUTE_PROBE_N` is the streak-gated shape the merge recompute makes moot.

## The bot identity: posting a verdict GitHub can count

Every local review verdict lands in one place: `fno doctor event emit -t review_attestation`. The script `skills/review/scripts/emit-attestation.sh` ends in that call. The same emit now also mirrors the verdict to GitHub under a second identity: `config.review.bot_identity`. A clean pass can then carry `APPROVED`.

GitHub refuses an approving review from the PR author. With one account authoring and reviewing, `reviewDecision` reads empty. No number of review objects changes that.

The mirror is fail-closed inside the producer (`crates/fno-agent/src/gate/publish_review.rs`), which the emit chokepoint and the hidden command drive through one JSON contract. An unconfigured lane or token skips. A bot that is the PR author refuses. A stale head pin refuses. An unmappable verdict refuses. The result carries the `reviewDecision` GitHub reports back, never the POST receipt. One stderr receipt line prints on every branch: `bot-review: posted ...`, `bot-review: skipped (...)`, `bot-review: refused (...)`. The backfill door is the hidden command `fno do pr publish-review --pr-number N`. Its verdict defaults to the newest head-pinned attestation for HEAD.

One ordering fact: the first review of a branch runs BEFORE its PR exists, so the emit-time mirror skips with no open PR. The `/fno:ship pr create` flow closes that gap. Its step 2c runs `fno do pr publish-review --pr-number <n>` the moment the PR opens, and it mirrors only a verdict the local gate already accepted. This doc once claimed branch protection makes the miss visible, and that claim is false. `config.review.bot_identity` is this project's own unconfigured default, with posture `self_review` and no bot identity or token set. The mirror above skips on every PR here, and nothing enforces its absence. A 2026-10-16 measurement of PRs 3490 through 3509 found 10 of 20 carried zero GitHub reviews, including merged PRs 3497, 3499, and 3500.

### The identity-independent leg: `publish_round`

The bot-identity mirror above is one leg, and it needs operator setup most installs never do. A second, identity-independent leg, `publish_review.rs::publish_round`, rides the same `fno do pr publish-review` call. It posts under the caller's own `gh` auth, so no `bot_identity` is required. It reads the newest `review_attestation` for the PR's branch and posts a formal `pulls/{n}/reviews` review with `event=COMMENT`. The review always summarizes level, round, finding count, verdict, and head, even on a clean zero-finding pass. `event=COMMENT` is what makes an author-authored post land correctly. GitHub only silently demotes an approving review from the PR's own author, never a comment-type one. A best-effort second pass then anchors each finding as its own inline `pulls/{n}/comments` comment. One finding's anchor failing never undoes the review post that already landed.

A finding that predates the PR describes code that is live on main, so a public PR shows only how many there are. `held_findings.rs` decides this for all three routes: the review body, the inline comments and the per-round disposition comment. A finding with `pre_existing` true is held. So is a `security` finding with no tag. The category does not decide, because reviewers file most security faults as `correctness`. Only a repo that GitHub answers `"private": true` for shows an older finding in full. A failed read holds. The publisher files each held finding as a backlog node under the key `review-finding:<finding_key>`, and the `round:` receipt says how many it filed. When a filing fails, the text stays held and the receipt says `NOT filed`. Run the same command again: it posts nothing twice and files what has no node. The legacy `peer --post` helper, `post-peer-review.sh`, applies the same split to the peer's prose, line by line. The attestation row keeps every finding, so the merge gate counts the same ones.

This leg does not depend on bot-identity setup. When an attestation exists at HEAD but no review carries its marker, the merge receipt reports a `review_not_posted` warning. An unreadable publication check also warns. Publication status does not hold the merge or change what the attestation ledger counts as reviewed. Only the create flow requests publication of the held round. Finalization cannot distinguish an interrupted post from a permission denial, so it leaves an unpublished round pending. After an interruption, an authorized operator can run `fno do pr publish-review --pr-number <n>`. Review coverage and a review in flight remain separate warning evidence. The architect judges their substantive findings against the plan and project.

### Operator setup, in order

The identity cannot be created by code. Four steps:

1. Create a second GitHub account for the reviewer lane. A public repository costs it no seat.
2. Add it to the repository as a collaborator with **write** access. Skipping write access is expensive. If the account is read-only, GitHub records and displays its review. That review never counts toward a required-approving-review rule. The setup looks green. When branch protection goes on, it fails.
3. Mint a fine-grained PAT on that account. Scope it to this repository. Give it pull request read/write permission.
4. Export it in the environment under the name `config.review.bot_token_env` gives (here: `GH_REVIEW_BOT_TOKEN`). Set `config.review.bot_identity` to the account's login.

Verify live before you rely on it. Run `fno do pr publish-review --pr-number <n>`. Then `gh pr view <n> --json reviewDecision --jq .reviewDecision` must print `APPROVED`. The empty string means the identity is not working.

### Sequencing: after, never with

Branch protection with required approving reviews goes on AFTER this feature lands and is verified live on a real PR. Never turn both on in the same change. If the identity is misconfigured, turning both on at once wedges the repository. No merge path is left to fix it. Required status checks are independent of this and must not wait for it.

## Frontier review

D3906 says work built on a low or medium lane gets a frontier review. The frontier gate enforces it as a conjunct on `fno do pr merge`, beside coverage and never inside it, so the round count of D1061 is untouched.

"Frontier" is config, not code. `review.frontier.min_band` (default `high`) names the lowest band of `[[routing.models]].band` that counts, on the same ladder `agents.profiles.<command>.min_band` uses. One predicate answers it for the merge architect, the blueprint seat law and this gate. A model with no routing row and no built-in tier is not frontier.

The author's lane is read from recorded facts. Every `execute` row in the PR node's `sessions[]` that carries an observed model is a build session. If all build sessions are frontier, the lane is frontier. If any is not, the lane is cheaper. With no build session the lane is unknown. Unknown is owed: the gate fails closed. A frontier review is an in-scope attestation whose `data.model` is frontier, at the head or inside the carry interdiff of D1050. Every verdict counts, pass or fail (D1059).

`review.frontier.mode` has two values. `off` skips the gate. `advisory` is the default: an owed review is a `frontier_review_owed` warning on the receipt and the merge proceeds. A hold mode does not ship. D3173 says process conditions never stop a merge. D1061 caps review rounds. So D3982 asks the user one question. Can a missing frontier review hold a merge and spend a third round? A config that sets `hold` reads as advisory and adds the warning `frontier_review_mode_unavailable`, which names the node that owns the hold arm.

An owed review lapses to the warning `frontier_review_lapsed` and never holds. It lapses in two cases. First, the seat is down. That means no live registry row named `review.frontier.seat` (default `review-seat`). It also means no activity inside 30 minutes, or an activity age that cannot be read. Second, more than `review.frontier.max_wait_minutes` (default 120) have passed since the head was committed. A dead seat cannot deadlock a merge.

The seat is the thread session `review-seat` on the claude opus route. [skills/review-seat/SKILL.md](../../skills/review-seat/SKILL.md) owns it. If the author's lane is not frontier, the daemon's settle pass mails it once per PR head. It runs one fresh subagent per PR through `/fno:review <pr> --comment`, so the findings post to the PR and the attestation stamps the seat's own model. A 20-minute backstop beat reviews any owed PR the mail missed. Headless is one-shot, so the seat is a thread.

An attestation records the model of the session that emits it. A review a Sonnet worker runs through an Opus subagent stamps the parent's Sonnet. It does not count as frontier.

`fno do review read --resolve [<review args>]` answers the mechanical questions before a round. It takes the arguments of `/fno:review` and prints the mode, the level, the target's checkout, and the range. It also prints whether the diff is empty, the rounds left, and the reference to open next. The flag table, the scope, the round cap and the sizing each keep their one owner, and this command only asks them. It writes no receipt and takes no hold, so its output never counts as a review. The peer, research and declare modes read their own arguments, so they get only the reference or the step. A refused request exits 2. When a fact cannot be read, or a path does not exist, it exits 3, and it never calls that diff empty.

`fno do review read` resolves the open PR’s base branch, fetches it, and computes the merge base from that branch. If the branch has no PR, it reads the remote default branch with `git ls-remote --symref origin HEAD`. A failed PR lookup refuses the read. The local `origin/HEAD` symbolic ref cannot select the review range. The receipt records the resolved base branch. Emit verifies that receipt against the local fetched ref without a network read. Older receipts without a base branch require a new read. Repositories without an origin keep the local `origin/main` fallback.

When the head of the PR on GitHub is the reviewed head, the read compares the whole range with the file list on GitHub. If the two differ, the read refuses, names both counts and serves nothing. No PR, an unpushed head or a list that did not read never refuses.

For a repository on GitHub, the diff comes from fno's own git store, `trust/objects.git` under the state root. The base-branch commits are fetched into their own `bases.git` repository inside the store, which the store reads through `objects/info/alternates`. fno copies the commits, folders and files of the range into the store and reads the diff there. If an object does not match its name, the read stops and says so, and no receipt is recorded. A worker that cannot write the store gets the diff from the daemon. When the fetch fails, the read gives no diff, and the refusal names git's first and last error line. Other repositories are read in place.

Two facts must hold before the daemon answers a worker. The session was spawned for the node that its branch names. The repository is the origin of a project under `work.workspaces` in the person's own config. Else it refuses, and the refusal says how to add the project. A node gets 20 rows and 200 different questions about commits a day.

Coverage uses the same store. The local repository can say that an earlier review still covers a head. fno then asks the store the same question, with the base branch as GitHub has it, and the store's answer counts. fno remembers it for the head and its merge base, so it stays when the base branch moves. A later `fno do pr status` does not use the store or the network for it. A stop check waits 10 seconds for the store at most. With no answer the head reads as not measured. That is also what a worker reads in a repository that is not a project in the config.

The attestation record measures from the same base. `emit-attestation.sh` asks `fno do review read --base`, and a receipt for the head answers that with no network read. The local `origin/HEAD` cannot select the base of the record either. A clone made from another checkout points that ref at the branch the checkout was on.
