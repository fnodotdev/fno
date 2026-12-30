# Dual-implementation inventory and the port protocol

The operator ruling. When any trigger fires, port a Python behavior to Rust.

1. DUPLICATION. One behavior is hand-written twice, in two languages. This is the original rule, and the dual-logic kind below.
2. PREVENTION. The port removes a class of defect that a type system makes unrepresentable rather than merely detectable. The qualifying classes are in the second-trigger section below.
3. PARITY GUARD. Writing a guard whose purpose is to force Python and Rust implementations to agree is itself the strongest trigger for a port. The guard is legitimate as scaffolding during the port, never as its end state.

The first two triggers do not reach a shared-vocabulary or a generated-artifact guard. Those stay excluded regardless of benefit, because porting them retires nothing and a generated-artifact tripwire is correct as built. The parity-guard trigger applies only when the guard pins two implementations of one decision, not when it checks shared vocabulary or generated data.

**Status: the Python runtime is gone.** This inventory records surviving duplication and generated copies. Completed port records are cut. Git history preserves their original citations. A former Python path is not evidence of a live second leg. Add a row only after measuring both current owners.

## The discriminator

A parity guard exists because two things can drift. Two implementations do not follow from that.

There are three kinds. Only the first is a port candidate.

**dual-logic.** Two hand-written implementations of one behavior, in two languages. A port deletes one leg. The guard then converts to a characterization test. This is the only kind the operator ruling is about.

**shared-vocabulary.** One concept declared, spelled, or stamped at many sites. The guard checks that the sites agree. Porting one site does not retire the guard. The concept still has to be spelled the same way everywhere it appears. Several sites are not code at all. A workflow YAML, a ruleset data file, and a setup-doc filename are all such sites. When a guard's surfaces include a non-code artifact, no port can ever retire it.

**generated-artifact.** One owner, a generated copy, and a freshness tripwire. This is correct and must not be "fixed". One owner, one generated artifact, one guard. A generated data file is not a second implementation. Every generated copy has a row in `generated-artifacts.tsv` or `skill-bundles.yaml`, and `scripts/ci/check-generated-manifest.sh` enforces this.

## The second trigger: prevention

Duplication is not the only reason a port pays. The second trigger is prevention: the port removes a class of defect that a type system makes unrepresentable rather than merely detectable. Detection-only fixes leave the wrong answer still writable. A type that cannot express the wrong answer ends the class. Every case below is one measured incident of the same failure class: an instrument returning a value indistinguishable from a real answer.

The provenance case. Two docstrings stated opposite meanings for one registry lookup: one said a hit proves the id is NOT ours, the other that it IS ours. Both were confident and both were load-bearing. They reconciled only on the provenance of the input, which nothing encoded. Three workers were refused their own node before anyone read both docstrings.

The exhaustiveness case. A capability table recorded agy and opencode as unsupported with no justification, while pi's row carried a measured reason. One word was doing two jobs, measured-absent and never-checked, and no reader can tell them apart.

The rename-safety case. The substrate vocabulary moved from `bg` to `thread`, and a literal comparison against `bg` survived the rename. Every autonomous dispatch then reported it went headless while it spawned a thread, and emitted a false fallback event with it.

Each case earns the port through the type system. Provenance moves into a type instead of a docstring. A closed vocabulary forces every entry to carry its reason. An enum turns a rename into a compile error at every surviving site instead of a false comparison at one.

The scope guard. Prevention is a trigger for porting, not a third kind of implementation. The parity-guard trigger is stronger still: once a guard is needed to force two decision legs to agree, the port has already earned priority. The discriminator above still decides what a dual implementation is, and its exclusions survive these triggers unchanged. Every port follows the same four-step protocol. Dependency order governs confirmed duals. A prevention-only case is scheduled on its own measured evidence.

## The live inventory

**The hold status line.** Two owners, one gap named. fno-agent's `mail_cli/hold.rs` owns every hold write and `--off`. The fno front door answers `mail hold --status` in process from `crates/fno/src/mail_hold_status.rs`. It reads the hold store, the registry row's `delivery_policy` and the self-identity copy. When the global config moves the state root, it hands the argv to fno-agent, because the front door resolves only `$FNO_HOME` and `$HOME/.fno`. The status wording and `canonical_handle` now exist in both files. The fno-agent `--status` arm stays until `status_line` has a generated copy, which needs a `cargo build` regen.

**The `attention_answer` row writer.** Dual, disposition dual-logic, live, port owed (2026-10-27). The fno-agent leg is `append_answer_row` in `crates/fno-agent/src/runtime/attention_arm.rs`. The file arm, the mux needs door, the chat lane and the HQ page lane call it, and each names its lane in `mapped_by`. The command page reaches it through the needs door with `--sink command_page`, so that lane adds no caller to the fno crate leg. The fno crate leg is `answer_row` in `crates/fno/src/serve/attention_api.rs`, the writer behind the HTTP answer endpoint. The fno crate does not link fno-agent, so it cannot call the shared writer. The two legs write the same row shape and the same first-answer-wins rule. The retiring change is the endpoint calling one shared writer, through a door or a shared module.

**The macOS process-table readers.** Dual, disposition dual-logic, port owed, not in this PR. Rust leg `snapshot_macos` in `crates/fno/src/sessions/process_admission.rs`: the admission census, which answers "may this spawn proceed" and refuses the whole reading over one unreadable row it can name as ours. Rust twin `process_table_libproc` in `crates/fno-agent/src/eval/census.rs`: the fleet census, which answers "what is on this machine", counts an unreadable row and carries on, and never gates a spawn. Both walk the same libproc table through the same syscalls with opposite error policies, and both are correct for their own question. A port here deletes an error policy, and each policy is the answer, so a port changes who gets admitted. Recorded, not taken.

**The Retarget line grammar.** Dual, disposition dual-logic, pinned. Rust leg `retarget`/`retargeted_from` in `crates/fno-agent/src/runtime/org_board/pr_closure.rs` (served through `pr-closure-parse`), bash leg the Retarget scan in `scripts/ci/check-pr-node-closure.sh`. Both parse the same one-line grammar. The keyword is case-insensitive with an optional colon. Then come exactly three tokens: two differing node ids and an `fmail-...`/`msg-...`/`d-...` approval. The last well-formed line wins. `tests/fixtures/pr-closure-cases.json` pins both legs: the Rust corpus test and the selftest's corpus loop read the same fixture. The merge owner refuses a live Retarget line until the graph binding has moved (`retarget_binding_refusal` in `crates/fno-agent/src/runtime/org_board/prs.rs`).

**The cargo build base.** Shared-vocabulary: `fno_build_base` in `crates/fno-agent/src/runtime/cargo_build_dirs.rs` and `cargo_build_dir_value` in `crates/fno/src/config/config_cli/leaves.rs` read the `cargo-build` row through their local `state_layout::place_dir` copies. The Python `cli/src/fno` surface has no `cargo-build` resolver.

**The ssh fast options.** Shared-vocabulary. `SSH_FAST_OPTIONS` in `crates/fno-agent/src/runtime/mail_remote.rs` and the option pair in `crates/fno/src/ui/client/remote_hosts.rs` `probe_argv` spell the same BatchMode + ConnectTimeout=5 probe prefix at two sites. The fno crate lists no fno-agent dependency, so neither site can import the other. A served constant door through an `fno-agent` read is the one-owner form. Until then the copy is named here, so the next audit counts it.

**The trusted config file.** Dual, disposition generated-artifact, live (2026-11-22). `crates/fno-agent/src/trusted_config.rs` is the one source. It names the file that can grant `web.invites` and `attention.sinks`, and it reads their rows. `crates/fno/src/trusted_config.rs` is its generated copy, listed in `generated-artifacts.tsv`, because the fno crate does not link the agent crate. Every reader of both keys calls it, and so does setup before it rewrites a list. The general config ladders stay for other keys. Do not read either key through them: they let a project file win.

**The lead manifest path formula.** Dual, disposition dual-logic, live, added deliberately (2026-11-13). The legs: `resolve_manifest_path`, `manifest_path` and `space_dir` in `crates/fno-agent/src/runtime/lead_reads.rs` and `crates/fno-agent/src/runtime/lead_state.rs` (the one resolver behind `fno agent hq chart manifest-path`), and the bash mirror `lead_manifest_path_for_row` in `hooks/context-nudge.sh`. The hook's orphan check needs the shape answer off a Stop hot path. The budgeted subprocess lost that race twice under fleet load and read a declared team as undeclared. The hook already holds the registry row, so the mirror computes the path in process. A layout the mirror cannot settle answers empty. The empty answer reads as no manifest, so the nag survives. The fixture helper `space_leads` in `tests/test-context-nudge-team-shape.sh` is a third spelling of the same formula. AC11 and AC12 pin the mirror against that helper's own derivation. Retire path: a registry row that carries the shape or the resolved path, or a served read the budget cannot starve. The mirror and the fixture helper delete together in that change.

**The delivery word.** Shared-vocabulary, kept. A bus row's legacy `delivery` mark (`durable`, `typed`, `hosted`, `cross-session`) and the `kind: state` rows spell one concept. `mail::state::DeliveryState::from_legacy` is the one mapping: `hosted` reads `accepted-new-turn`, `typed` reads `injected`, no mark reads `queued`. The Muse host (`crates/fno-agent/src/eval/muse/host.rs`) spells the same six words in its MSP tracker. The mail ladder parses its answer with `DeliveryState::from_json`. A word outside the six falls back to the answer's legacy `delivered` bool.

**The pane submit pair.** Dual, disposition shared-vocabulary. Rust leg `submit_pane` in `crates/fno/src/mux/mux_cli/pane_submit.rs`: the RAW `fno mux pane send --submit` door. That is a raw-command lane where envelope guarantees are nonsense. It keeps the bytes-written verdict plus a screen-marker confirm, and it never withdraws. Rust leg `confirm_or_withdraw` in `crates/fno-agent/src/runtime/mail_inject.rs`: the mail lane's typed contract. It carries the quiet gate, the one-line flattening, the one extra Enter and the bounded withdraw. The control.sock, keeper and pane lanes use it. They exist apart. A raw keystroke and a mail delivery are different promises. The raw door proves the keystroke was typed. Mail proves the message landed, and it cleans up after a miss. Mail falls back to the raw door only after its own pane lane misses before any byte lands. `pane_raw_retry_safe` in `crates/fno-agent/src/runtime/mail_cli/send/engine.rs` names those reasons. That receipt says `typed pane-raw`, not `delivered`.

**Thread permission answering.** Shared-vocabulary, live (2026-11-11). One ladder decides a thread worker's permission ask: `decide` in `crates/fno-agent/src/runtime/thread_permission.rs`, over `fnod::ask`. Each harness has its own transport. The opencode serve lane lists and replies in `crates/fno-agent/src/runtime/opencode_permission.rs`. The codex app-server approvals transport is owed by the codex half of this work and calls the same `decide`. The fnh thread host's `ask_answerer` (`crates/fno-agent/src/runtime/footnote_harness/thread.rs`) still parks and rejects on its own window. It is the next transport to adopt the ladder.

**The plugin-root resolver.** Dual-logic. `plugin_script` in `crates/fno/src/setup/cli_hooks.rs:173`, `plugin_root` in `crates/fno/src/cli/lead_refresh_canon.rs:54`, and `ladder_root` in `crates/fno-agent/src/gate/target_init.rs:482` still resolve plugin roots independently. Their environment hints overlap, but their pointer validation and fallbacks differ. The Python leg is gone. Retirement requires one shared Rust resolver.

**The gate config gap.** Dual policy inputs. `resolved_categories` in `crates/fno-agent/src/gate/review_findings.rs:480` extends the shipped categories from configuration. `gate_finding_blocks` in `crates/fno-agent/src/gate/disposition_gate.rs:24` calls the same typed blocking rule with only `shipped_allow`. The predicate is shared, but a configured harmless category still gets different blocking answers. The Python gate is gone. Retirement requires the producer and gate to consume one effective category set.

**The hooks.json hosts.** Dual-logic across runtimes. `runHooksJson` in `cli/src/fno/setup/assets/opencode/footnote.js:588` matches groups and runs hook commands. The fnh checkout's `src/hooks/mod.rs` loads groups through `HookHost::load` and executes events through `HookHost::fire`. Its `src/hooks/claude.rs` owns the Claude hook adapter. These are independent hosts of the same hook contract. Sharing event bodies does not retire the host runners.

**The native graph reader.** Dual-logic. `kanban_column` in `crates/fno/src/ui/backlog_view.rs:558` mirrors the keeper projection in `crates/fno-agent/src/backlog/projections.rs:56`. The mux reader takes typed rows and treats a live claim as In Progress. The projection takes graph rows and effective priorities. Both owners remain Rust. Vocabulary agreement alone does not prove their column decisions agree.

**The receipt handle readers.** Dual-logic. `resume_hint` in `crates/fno-agent/src/runtime/resume_receipt.rs:40` matches session id, short id and row name after lowercasing. `receipt_matches_handle` in `crates/fno/src/sessions/agents_history/resolve.rs:408` independently matches those fields. The history reader also accepts session prefixes of at least eight characters. The Python leg is gone, but both Rust matchers remain.

**The transcript row readers.** Shared-vocabulary. `crates/fno-agent/src/eval/lead_eval.rs:7` imports `ActivityFold` from `crates/fno-agent/src/runtime/session_activity.rs:194`. Its row loop calls the shared `claude_row_entries` and `codex_row_entries` in `crates/fno-agent/src/runtime/lead_hygiene.rs:644`. The ordinary hygiene readers call those helpers too. These consumers share row parsing, so no new parser port is owed.

**The chat event readers.** Shared-vocabulary with separate readers. `crates/fno/src/serve/chat_events/mod.rs:222` opens a conversation reader and polls mapped events. `crates/fno-agent/src/runtime/opencode_transcript.rs:509` renders transcript rows, while the lead eval folds activity and tool facts. Conversation events and activity counters answer different questions over the same harness row shapes. Both reader families remain live.

**The OpenCode plugin contract arms.** Shared contract with separate entrypoints. `.opencode/plugins/fno.ts:588` supplies `setupV2` beside its server arm. `cli/src/fno/setup/assets/opencode/footnote.js:1057` exports both `server` and `setup` for the installed bridge. The local plugin owns delegation and the orchestrator prompt. The bridge owns hook hosting. Both retain adapters for the two plugin contracts. Remove an arm only after its supported contract is retired and the surviving journey is verified.

## The port protocol

Use this. Do not invent another. The repo proved it on two migrations. The property that makes it good is simple. The safety net survives the deletion instead of dying with it.

0. **Measure both budget axes.** Count the seam crossings and the dual set before step 1. A port that raises either axis is refused, however clean its diff. The reason and the gaming path are in [the seam doc](rust-python-seam.md). This page's hand list is the second axis until the duplicate-discovery sweep lands.
1. **Differential parity while both legs exist.** Run both implementations over identical fixtures and assert byte-equality.
2. **Capture goldens from the old leg first.** Do this before touching it, while it is still proven correct. Under `FNO_CAPTURE_GOLDEN=1` the helper runs the old leg, writes the goldens, and asserts new equals old before freezing. Goldens live at `crates/fno-agent/tests/golden/<subject>/<case>.{exit,out,err}`, keyed by a slug of the case label.
3. **Delete the old leg and move its callers.** Both, in one change.
4. **Convert the parity test to a characterization test.** It asserts against the goldens from step 2.

Never delete a leg before proving it unreachable. Move its production callers in the same change. A characterization test keeps the frozen contract after the oracle is removed.
