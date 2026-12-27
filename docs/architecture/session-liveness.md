# Session liveness

footnote answers two different questions with two different truth families.

Family 1 is `fno agent fleet truth`, backed by `crates/fno-agent/src/runtime/session_truth.rs`.
It reads the resolved transcript tail and content-aware activity age to answer whether a session is alive or working.

Family 2 is `truth_status` plus the target orienter's `manifest-live` check.
It reads claim liveness and loop-check recency to answer whether a session owns work.

Neither family substitutes for the other: a session can be alive without a current claim, and a claim can remain visible while its worker is not producing transcript activity.

## Wait and graph-lock decisions

`fno agent session wait --state done` treats a live Claude hook report of `done` as a candidate, not completion. Before wait returns success, the existing family-1 transcript probe must also report `done`. Working, watching, your-move, stalled, unknown, malformed, and failed probes keep waiting until timeout. Pane exit remains authoritative. Non-Claude rows do not pay for the Claude probe.

Graph entries use top-level `locked_at` for the graph lock mirror. At the read seam, legacy top-level `claimed_at` copies to `locked_at`. The next locked mutation removes legacy `claimed_at`. Nested claim records and `sessions[*].claimed_at` retain their meaning. Timestamp age and unreadable values are diagnostics only. They never clear `locked_by` or `session_id`. The claim lifecycle clears those fields after it confirms release or reap. It then rechecks the exact node claim path, so a new owner wins the race.

## Worktree-local activity advisory

The SessionStart peer note uses a worktree-local observation cache, not a third truth family.
The existing PostToolUse heartbeat touches `<absolute-git-dir>/fno/live/<session_id>` at most every 30 seconds before any target-manifest or claim-holder gate, so a hand-started session contributes activity even when it owns no target claim.
Git gives each linked worktree its own administrative directory, which keeps this cache local even on the registered Claude WorktreeCreate path that can share the checkout's whole `.fno` directory.

The same hook keeps its pre-init spawn-handover throttle at `<absolute-git-dir>/fno/claim-handover-heartbeat.stamp`, because a linked worktree has no checkout `.fno` to hold it.
The shared `hooks/helpers/worktree-live-peers.sh` reader emits a note only when another session's stamp is less than 120 seconds old; self-only and stale handoff stamps are silent.
Claude reaches the reader through `hooks/worktree-peers-session-start.sh`, while Codex reaches the same helper through its existing `hooks/session-start.sh` wrapper because the two harness manifests do not share a SessionStart carrier.

This cache answers only whether another session recently touched this worktree.

It never establishes death, orphaning, work ownership, or completion, and it is not registered on `PreToolUse`, so it cannot refuse `Edit`, `Write`, or `Bash`. Missing, malformed, or unreadable stamp state fails open to silence. Stale files are harmless because the reader judges only mtime and needs no retention sweep. The advisory includes the stable `fno-overlap-observed` marker. Both SessionStart carriers route that one observation through `fno agent workspace worktree overlap-record`. The machine-global event journal, not the transcript, is the durable, countable record. Read recurrence with `fno agent workspace worktree overlaps [--since DAYS] [--json]`. The carrier is advisory-only and always exits zero. A missing or old CLI, a rejected payload, lock contention, or a degraded fold surfaces `[fno-overlap-unrecorded]` or `[fno-overlap-count-unavailable]` rather than refusing a tool call. The shared predicate stays read-only and is never registered on `PreToolUse`.

This note stays advisory. The write-time refusal is the `worktree-owner-guard` leg of the PreToolUse hook gate (`crates/fno-agent/src/runtime/hook/worktree_owner_guard.rs`). It covers an `Edit`, a `Write`, and a Bash `git commit`, `git push` or `fno do pr push`. The target is a worktree whose target manifest names another session. When `predecessor::live` finds positive evidence that this session still runs, the guard refuses. That evidence is a claude process, a loaded codex thread, an open watch or park, or a transcript that moved within 15 minutes. A failed read, a missing manifest, or a path outside every worktree base allows. A writer whose transcript `derived-from` lines name the owner is the owner and writes. A `/clear` or a forked resume leaves such a line.

A claude id change follows the transcript's `derived-from` record, read in one place: `crates/fno-agent/src/runtime/session_lineage.rs`. `/clear` and a fork mint a new id. Only a `clear` entry continues a conversation, so only `clear` moves a row. A fork is a copy, because claude forks only a session that still runs, and the parent keeps its row even after it stops. A `launch` or `subprocess` entry names the session that started this one, and `resume` and `compact` keep the id. The guard only allows, so `derives_from` follows `clear`, `fork`, `launch` and `subprocess`: a helper the owner started writes in the owner's tree. The SessionStart report hands the new id to `spawn_follow`, because claude writes the record only after the SessionStart hooks return. The follow moves the row that holds the parent to the new id, then re-points that row's target manifest, its `target-session:` node claim and its lead manifest. It moves them only when exactly one row holds the cleared parent and no claude `<pid>.json` record names it. An unknown parent, a live parent or an unreadable roster moves nothing. `claude --bg --resume` of a stopped session keeps its id, so it needs no move.

The writer is the claim-heartbeat leg in `crates/fno-agent/src/runtime/hook/front/post_tool.rs`. Its unit tests cover the holder gate and renewal. Verify the reader contract with `bash tests/hooks/test_worktree_live_peers.sh`.

## What is proved and what is assumed

Every liveness word the fleet renders is one of two things. A measurement, which some code actually took. Or an inference, which some code drew from evidence that does not entail it. The words look identical in a row, so this table says which is which.

| Record | What a reader takes it to assert | What the code probed | Proved? |
|---|---|---|---|
| claim `live` | the holder process is running | pid exists on this host, and its create time predates the claim | yes |
| claim `stale` | the holder is dead | the TTL lapsed and the pid is not live | yes |
| claim `suspect` | something is wrong with the holder | one bit: `is_live` returned false | no, five causes share the word |
| `liveness_origin` `survivor` or `resumed` | the pid started with, or after, the session | `created_at` and `pid_start_time` inside a 600 second band | yes |
| `liveness_origin: null` | no origin could be established | one of five named causes, in `liveness_origin_basis` | yes, since the basis names it |
| roster `live` from a spawn receipt | the worker can do work | a process started and a seed was accepted | no, it cannot show the model runs |
| roster `orphaned` | the worker died | a family-1 `done` or `stalled` verdict | yes for `stalled`, an inference for `done` |

`claim suspect` is the one row where a reader cannot recover the cause. `is_live` in `crates/fno-agent/src/runtime/claims.rs` returns false for five distinct situations. The claim is on another machine. The OS does not report the pid. The pid was reused. Permissions refused the inspection. Or the holder was never a long-lived process. `claim_status` returns the raw inputs but no basis, so every caller reads one word for all five. A PreToolUse hook exits immediately, so every hook-registered hold sits in this state permanently and looks the same as a crashed worker.

### The claim classifier has one leg

`classify` in `crates/fno-agent/src/runtime/claims.rs` is the one implementation of the rule, including the hybrid and suspect arms. The Python twin is deleted. `crates/fno-agent/tests/claim_classifier_parity.rs` holds the verdicts it froze.

`liveness_origin` still has two producers, and a shared corpus guards them. Both producers read one corpus, `schemas/agents-row-contradiction.json`, asserted from Python in `cli/tests/agents/test_row_contradiction.py` and from Rust in `row_contradiction_fixture_matches_python_projection`. <!-- doc-claims-ok: deleted with the Python runtime, kept as the design record -->

That corpus is worth reading before trusting any parity claim here. It existed and drove both languages while the two producers still disagreed, because none of its cases carried the one row shape that separated them. A corpus blind to a divergence reads exactly like a corpus proving there is none. Add the case that fails before you add the rule that passes.

### `pid_start_time` is an opaque token, not a clock

Do not read this field as a wall clock. At least three writers fill it, in at least three conventions. `daemon.rs::process_start_time` writes Linux clock ticks and macOS microseconds. `spawn_gate.py::_process_start_time` does the same split. `claude_adopt.rs` passes through whatever claude's own roster recorded.

The column is compared only for equality, against a value captured for the same pid, which is why the mismatched units never mattered. `pid_is_ours` and `_pid_alive` both do that. Converting one writer to epoch time breaks those comparisons across writers, and a failed comparison reaps a live worker.

`liveness_origin` does read it as a clock, and that is why it reports null on Linux. A tick count sits below the epoch-micros floor the row parsers accept. The basis says `pid-start-unreadable` there, which is the true answer. A consumer that needs a real start time needs its own field.

One sharp edge in that floor. It separates a token below roughly 1e12 from one above, which sorts ticks from microseconds. It does not sort microseconds from milliseconds. A millisecond stamp parses as a date in 1970 and can yield a confident `survivor` with a null basis.

## Read-side dispositions

| Surface | Disposition |
|---|---|
| `fno agent fleet truth` | Keep as the canonical `alive?` verdict. |
| `truth_status` and `manifest-live` | Keep as the canonical `owns work?` verdict. |
| `discover_live_sessions` | Keep for enumeration; every caller routes only after family 1 classifies the row. |
| `peek` | Keep; it already shares the transcript reader with family 1. |
| claim PID and TTL classification | Keep inside family 2 only. |
| `control.sock` 250 ms probe | Keep only as a fast delivery pre-filter; a miss is not death. |
| recovery `state.json` | Keep for phase and error metadata; it is not a liveness oracle. |

No production path may declare a session dead or orphaned from socket miss, `state.json`, registry status, process-sidecar, daemon-row, or discovery-mtime evidence alone.
An inconclusive family-1 read makes no new death or orphan verdict and fails live routing quietly; only a family-1 `done` or `stalled` verdict establishes death.

### Terminal suppression needs family-2 artifact authority

Family 1 maps any terminal assistant `<promise>` to `done`, which is right for the `alive?` question and wrong as a completion verdict: a worker can promise and then die before shipping anything.
So the recovery watchdog's `SKIP_TERMINAL` (`recovery.classify`) does not suppress on that verdict alone.
It also reads the mission's external artifacts in the graph via `recovery.mission_complete`: for a `/target` mission, node `status: done` or a PR ref; for a *birth* `/think` design pass, a linked non-empty `plan_path`.
Only a birth pass is certified that way, because a lifecycle or conversational pass runs on a node that already carries the link and a retro is dispatched only once the node is `done`, so those artifacts predate the worker and describe the node rather than the invocation; they read unverifiable until an ownership lease can date them.
Only positive evidence of an *unfinished* mission relaxes the skip, and the candidate then falls through to the normal staleness gate, so a fresh promise mid-finalize is never acted on while fresh.
Claim state is deliberately not the authority here: claims are PID-anchored, so a finished worker and an abandoned one both read `suspect`/`stale`, and design-pass workers hold no node claim at all.
Which node a worker is on resolves from its manifest first, since the runtime wrote it and a worker name is only a convention; the exception is a `think-` named worker, which writes no manifest but runs with `--cwd` on the node's canonical root, where an unrelated `/target` session's manifest can sit.
Every probe failure (unreadable graph, unresolvable node, node-less thread) returns `None` and keeps the family-1 verdict, so the gate can only ever relax a `done`, never manufacture one.

## Identity stores

A session's identity has more than one answerer, and they disagree (a 2026-09-08 audit measured six stores answering the question with one unlocated). This section names every store the resolvers consult, with the exact reader.

| Store | Reader | What it answers |
|---|---|---|
| `~/.claude/projects/<proj>/<uuid>.jsonl` | `_reachable_from_transcripts` (`cli/src/fno/agents/discover.py:2239`), directory from `default_projects_dir()` (`:125`) | Every claude session that ever ran under this HOME. The broadest source, no recency cutoff: staleness is what makes a session asleep rather than absent. | <!-- doc-claims-ok: deleted with the Python runtime, kept as the design record -->
| `~/.fno/agents/registry.json` | `_reachable_from_registry` (`discover.py:2301`) via `fno.agents.registry.load_registry` | fno-adopted rows for every provider, including dead-pid and exited ones. |
| `~/.claude/daemon/roster.json` | `_reachable_from_roster` (`discover.py:2353`), directory from `FNO_CLAUDE_DAEMON_DIR` | The claude daemon's own worker roster, including exited stamps. |
| `node.sessions[]` in `~/.fno/graph.json` | `_reachable_from_graph` (`discover.py:2407`) via `fno.graph.load.load_graph` | The weakest source: a session proven to have existed for some phase of some node. |
| Harness native stores (codex, opencode) | `_reachable_from_harness_stores` (`discover.py:2470`) via `fno.agents.store_fallback.complete_store_hits` | Codex threads and opencode storage the fno registry never adopted. |

`resolve_reachable` (`discover.py:2486`) merges all five, keyed on `(harness, session_identity_key(sid))`. The first source to claim a key supplies its `source` label, later sources only fill a missing cwd. An ambiguity refusal lists every candidate uuid with the store that supplied it, on stderr since 2026-09-08. The refusal is diagnosable from its own transcript.

`discover_live_sessions` (`discover.py:2606`) is the listing counterpart. It unions pid-file sidecars (`~/.claude/sessions`, from `default_sessions_dir()` at `discover.py:122`), the same transcript stores, daemon rosters, and the registry, then attaches family-1 truth per candidate. It answers "who is alive", never "does this token exist": the liveness gate deliberately drops asleep sessions, which is why the token resolvers also consult the durable stores.

The 2026-09-05 incident this section closes: `fno mail send` refused session `01a06886-9405-74a1-8afd-5b67baf89604` as ambiguous while 0 of the registry's rows carried the id. A one-token refusal naming two candidates can only arise across sources. Two distinct identity keys matched one token, and the unlocated "sixth store" was `~/.claude/projects`, already the transcripts row above. The attribution line turns the next such refusal from a mystery into a reading.

## Mail boundary

The codex app-server daemon must predate a codex session for live mail injection to reach it.
An embedded codex session without that daemon is pane-only reachable, and durable mail addressed to it has no drain owner.
