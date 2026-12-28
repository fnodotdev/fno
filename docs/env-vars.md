# Environment variable registry

Every env var name either tree reads, one row each. The registry IS this table. `scripts/ci/check_env_registry.py` fails a read with no row, a row with no reader, and a wrong Read by. `--update` regenerates the table and preserves Meaning text.

A meaning not derivable from the read site stays `unclear: <file:line>`, never invented. A name read through an UPPER_SNAKE string constant resolves to its value. Any other variable stays unseen (scanner limit).

| Name | Read by | Meaning |
|------|---------|---------|
| `ANTHROPIC_BASE_URL` | rs | Overrides the Anthropic API base URL. |
| `ANTHROPIC_MODEL` | rs | Overrides the default Anthropic model. |
| `BUDDY_HOME` | rs | The buddy plugin root that `plugins/buddy/hooks/statusline.sh` exports; the native statusline reads its frames and heartbeat files under it, and prints nothing when it is unset. |
| `BUDDY_KEY` | rs | The cache key that statusline.sh computes from the input and width. The native statusline writes it beside its output, so the shell can reprint that output with no process start. |
| `CARGO` | rs | Names the cargo binary the `cargo_build_dirs` lane runs `cargo metadata` through; the PATH scan and `$CARGO_HOME/bin/cargo` are the fallbacks. |
| `CARGO_BUILD_BUILD_DIR` | rs | The fleet build-dir value the daemon, keeper, stream and stop-hook fills set for fleet-cargo checkouts, and foreign panes scrub; read it with `fno config build-dir`. |
| `CARGO_CFG_TARGET_OS` | rs | Cargo sets it for build scripts: the target OS the build compiles for. The shot's build script links the ScreenCaptureKit framework on macOS only (crates/fno-app/build.rs). |
| `CARGO_HOME` | rs | Cargo install root; the default is ~/.cargo. |
| `CARGO_MANIFEST_DIR` | rs | Cargo sets it on each process that it starts. The live-store fence then refuses to open a store under the operator home `.fno`. Only the admission call of the rustc wrapper removes it. |
| `CENSUS_DEFERRED_FILE` | rs | Overrides the census deferred set for a targeted run: crates/fno-agent/src/eval/test_census.rs |
| `CENSUS_KILL_BOUND_S` | rs | Ceiling for each census entry before its group is killed: crates/fno-agent/src/eval/test_census.rs |
| `CI` | rs | Any nonempty value holds the daily usage report and makes `fno doctor telemetry on` refuse (crates/fno-agent/src/eval/usage_report.rs); the wizard and splash also read it for raw mode (crates/fno/src/setup/wizard_term.rs:972). |
| `CLAUDECODE` | rs | unclear: crates/fno-agent/src/runtime/hook/stop.rs:440 |
| `CLAUDECODE_SESSION_ID` | rs | The claude session id name Claude Code retired in the rename to `CLAUDE_CODE_SESSION_ID`; `identity::claude_env_session_id` reads it behind the current marker so older installs keep answering. |
| `CLAUDE_CLI` | rs | unclear: crates/fno-agent/src/spawn/loop_dispatch.rs:186 |
| `CLAUDE_CODE_ENTRYPOINT` | rs | Claude Code's entrypoint. `sdk-cli` marks a `claude -p` or SDK run. The session report mints no row for such a run unless fno spawned it. |
| `CLAUDE_CODE_MAX_CONTEXT_TOKENS` | rs | The context window a spawn route sets for a session through `model_routing.providers.<name>.extra_env`; Claude Code honors it only for a model id it does not know that carries no `[1m]` suffix, and the meter applies the same gate (`context_window.rs` `env_window_override`). |
| `CLAUDE_CODE_SESSION_ATTENDED` | rs | The Claude Code attended flag: `0` marks an unattended session, the second agent-cargo marker at the cargo admission doors. |
| `CLAUDE_CODE_SESSION_ID` | rs | The current claude session id marker, first in claims' ambient table; `identity::claude_env_session_id` prefers it when it stamps an ask or a done. |
| `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` | rs | Consecutive Stop-hook block cap the harness enforces before it force-ends the turn (Claude Code default 9). The run records whether the env override or the default bound. |
| `CLAUDE_CODE_TMPDIR` | rs | Claude Code's temp base override. The mux also looks under its `claude-<uid>` folder for pasted images, and reads the value from the mux server's environment (crates/fno/src/mux/server/pasted_images.rs). |
| `CLAUDE_CONFIG_DIR` | rs | Overrides the Claude config directory for managed provider lookups. |
| `CLAUDE_DIR_OVERRIDE` | rs | Redirects the whole Claude config root. Read by crates/fno-agent/src/runtime/claude_roster.rs `config_dir` and crates/fno-agent/src/runtime/harness_reader.rs. |
| `CLAUDE_EFFORT` | rs | The effort level an encounter vote records, on claude only. |
| `CLAUDE_JOB_DIR` | rs | Set by Claude Code in a `claude --bg` job. Its `state.json` names the job, and the SessionStart launch claim reads that name to match the launcher's record. The write gate also falls back to its tmp dir in a refusal when the payload carries no session id; the payload's session wins when present. |
| `CLAUDE_PID` | rs | The pid of the Claude Code CLI that runs the hooks. On macOS the session report, both register doors and the first-turn bind read it to tell a hand-typed `claude -p` from an interactive session. |
| `CLAUDE_PLUGIN_ROOT` | rs | The plugin stage root the doctor's hook probes read. |
| `CLAUDE_PROJECT_DIR` | rs | Claude's project root for the hook. The claim-heartbeat leg of the hook front reads it as the cwd when the payload carries none. |
| `CLAUDE_SESSION_ID` | rs | unclear: crates/fno-agent/src/runtime/claims.rs:3690 |
| `CLI` | rs | unclear: crates/fno-agent/src/spawn/loop_dispatch.rs:198 |
| `CODEX_COMPANION_SESSION_ID` | rs | The Claude session id, exported by the openai-codex Claude plugin's SessionStart hook. Last fallback for the lazy mux server's owner stamp (crates/fno/src/ui/client/server_spawn.rs `resolve_owner_session`), after FNO_OWNER_SESSION and the client's own ambient harness session. |
| `CODEX_HOME` | rs | unclear: crates/fno-agent/src/spawn/accounts/store.rs:299 |
| `CODEX_PLUGIN_ROOT` | rs | A Codex plugin stage root. The Visual Log reader probe's script ladder reads it beside `CLAUDE_PLUGIN_ROOT` (crates/fno-agent/src/runtime/visual_log_reader.rs); hooks/context-run.sh exports it when unset for the codex-session-start-live group, so register-session-start.sh's harness ladder detects codex. |
| `CODEX_SESSION_ID` | rs | unclear: crates/fno-agent/src/runtime/hook/lead_guard.rs:654 |
| `CODEX_THREAD_ID` | rs | The codex thread id: codex sets it per thread in child tool env (the root session keeps CODEX_SESSION_ID), never in its own process env. Codex 0.180.0 hooks carry neither marker: the id arrives only in the hook payload's `session_id`, so the codex- live legs read it from the payload, set CODEX_THREAD_ID on the child and remove CODEX_SESSION_ID; the payload wins over any inherited environment. The rollout witness matches it against a daemon row at this cwd to complete a name_only pane's own identity. |
| `COLORFGBG` | rs | The rxvt-style `fg;bg` terminal color report; a background field of 7 or 15 reads as a light terminal, which picks the `footnote-paper` mux theme default, and anything else keeps `footnote-superscript`. |
| `COLORTERM` | rs | unclear: crates/fno/src/mux/mux_cli.rs:1508 |
| `COLUMNS` | rs | Terminal width in columns; the buddy statusline lays out its line to fit it. |
| `EDITOR` | rs | The editor the board's full description edit runs in; `vi` when unset. |
| `EVENTS_FILE` | rs | unclear: crates/fno-agent/src/gate/verify_evidence.rs:932 |
| `FNO_ACTOR_KIND` | rs | The launcher stamp a machine arm's parent sets on its child so `decision_trace::actor_kind` reads `sweep` for work with no ambient session (merge_close.rs `run_reconcile`, hook/stop.rs `spawn_finalize_detached`). Only the exact value `sweep` is honored; any other value falls through to session resolution. |
| `FNO_ADMISSION_RECEIPT` | rs | A file the cargo doors append one JSON row to (cargo pid, worktree, wait, signal) when a signal ends an admission wait (test_run.rs `admission_interrupted`). A caller sets it to tell an admission stop from a compiler failure. Unset, no row is written. |
| `FNO_AGENT_ANSWER_MINUTES` | rs | The conversation mail-hold backstop in minutes: a hold armed on the user's last real message ends this long after it, whichever comes first with the Stop grace. Unset, the global config's `mail.hold.answer_minutes` reads; unset too, the default is 10. A value below 1 coerces to the default, one above 1440 clamps to 1440 (mail_hold.rs answer_minutes). |
| `FNO_AGENT_BIN` | rs | Explicit override path to the fno-agent binary; unset, empty, or non-executable falls through to the search rather than failing. |
| `FNO_AGENT_DAEMON_BIN` | rs | unclear: crates/fno-agent/src/client.rs:125 |
| `FNO_AGENT_FAIL_STARTUP_RECONCILE` | rs | unclear: crates/fno-agent/src/runtime/daemon.rs:2093 |
| `FNO_AGENT_FIXTURES` | rs | Overrides the scratch sweep fixtures directory. |
| `FNO_AGENT_FRONT` | rs | unclear: crates/fno/src/checks/doctor/report.rs:125 |
| `FNO_AGENT_HARNESS` | rs | declared in crates/fno-agent/src/runtime/claims.rs (AMBIENT_IDENTITY_NAMES) |
| `FNO_AGENT_HOME` | rs | The agents home: the registry and each worker's socket directory. Default `~/.fno/agents`. It does not move spaces or sessions. Set `FNO_SPACES_DIR` or `FNO_STATE_DIR` to move those. |
| `FNO_AGENT_IDLE_EXIT_SECS` | rs | unclear: crates/fno-agent/src/bin/daemon.rs:67 |
| `FNO_AGENT_NAME` | rs | Worker name a note's thread row stamps as its agent_name when the writer's live claim carries no spawn-handover holder name (comment_identity, note_cli.rs). |
| `FNO_AGENT_NAME_MODEL` | rs | Raw model string; the agent-name mint appends its short code to the worker name. |
| `FNO_AGENT_NO_ROW` | rs | Nothing sets it, so a read means a stale leak or a forgery. The child's session report still honors it, and it joins the fleet without writing a registry row, so a leaked marker hides that child. |
| `FNO_AGENT_NO_STARTUP_RECONCILE` | rs | unclear: crates/fno-agent/src/bin/daemon.rs:87 |
| `FNO_AGENT_PROVIDER` | rs | Pre-cutover name for `FNO_AGENT_HARNESS`. whoami reads it only when the new name is unset, and prints one rename line on stderr. |
| `FNO_AGENT_RESPONSE_DEADLINE_MS` | rs | unclear: crates/fno-agent/src/client.rs:68 |
| `FNO_AGENT_RETIRE_GRACE_SECS` | rs | Global test/tuning override for `agents.retire_grace_s`, the retirement sweep's grace window; a non-numeric value falls through to the config ladder. |
| `FNO_AGENT_RETIRE_INTERVAL_SECS` | rs | Global test/tuning override for the retirement sweep's interval; the result clamps under grace/3 so a row never retires outside its own grace window. |
| `FNO_AGENT_ROW_PENDING` | rs | unclear: crates/fno-agent/src/runtime/register.rs:83 |
| `FNO_AGENT_RUNNER_BIN` | rs | Overrides the binary the detached `mail-hold --run-parked` runner execs (mail_hold.rs runner_bin); empty falls through to the process's own executable. A test suite that parks through the real gate pins a stub here so no detached runner escapes the sandbox. |
| `FNO_AGENT_SANDBOXED` | rs | The sandbox id, set by the host relay on the harness inside a sandbox. A spawn that reads it refuses: a sandboxed worker never spawns a peer (spawn/sandbox_launch.rs `check`). |
| `FNO_AGENT_SELF` | rs | the registry rows and the mux name the session's self handle |
| `FNO_AGENT_SELF_SHORT_ID` | rs | The driven agent's short id, stamped by the PTY worker; the write gate matches it against open drive-authority windows so an operator drive scopes to that one session. |
| `FNO_AGENT_SESSION` | rs | unclear: crates/fno-agent/src/runtime/registry_commands.rs:195 |
| `FNO_AGENT_STARTUP_RECONCILE_DELAY_MS` | rs | unclear: crates/fno-agent/src/runtime/daemon.rs:2082 |
| `FNO_AGENT_SUBSTRATE` | rs | Spawn substrate of the calling agent (`pane`, `thread`, `headless`). The init door's work-start dispatch treats any value other than `pane` (unset included) as unattended. Read in crates/fno-agent/src/gate/target_init.rs `substrate_marks_unattended`. |
| `FNO_AGENT_TIMER_EXE` | rs | Overrides the binary the mail-hold release timer re-enters (mail_hold.rs spawn_release_timer); empty falls through to the process's own executable. A test suite that arms the standard release leg pins a stub here so no timer escapes the sandbox. |
| `FNO_AGENT_WORKER` | rs | Marks the process as a footnote worker. |
| `FNO_AGENT_WORKER_BIN` | rs | Path to the worker binary. The daemon lazy-start passes it on, so a test harness runs its own build. |
| `FNO_APP_BIN` | rs | Overrides the fno-app binary the `fno mux app` doors launch: a runnable file there wins over the front-door sibling and the PATH scan. `fno mux app shot --bin <path>` wins over it. |
| `FNO_ARCHITECT_CALIBRATION_INPUT` | rs | Path to captured PR, plan and diff JSON for the ignored manual architect calibration test. |
| `FNO_ATTEST_DEBUG` | rs | Prints one stderr line naming the pull's slug, row count and primary url. Unset prints nothing; diagnostics only, never the data channel. Read in crates/fno-agent/src/gate/attest.rs `run_pull`. |
| `FNO_ATTEST_ENV_ONLY` | rs | `1` makes the retract arm's retractor identity resolve as an environment-only witness (no process ancestry), skipping the CLAUDE_CODE_SESSION_ID conflict read; the identity-conflict unit test pins it. Read in crates/fno-agent/src/gate/attest.rs `resolve_retractor_identity`. |
| `FNO_AUTO_CONTINUE` | rs | Env override of the merge-triggered auto-continue gate; truthy-set membership on the whole value, mirrored exactly from Python. |
| `FNO_BG` | rs | unclear: crates/fno-agent/src/gate/target_init.rs:591 |
| `FNO_BIN` | rs | Overrides the Python fno porcelain path at the Rust/Python seam. |
| `FNO_BOARD_SCOPE` | rs | unclear: crates/fno/src/ui/backlog_view.rs:333 |
| `FNO_BUILD_WHY` | rs | The declared reason an agent session's cargo build carries (mux shots, an otherwise unshippable bug repro). The compile door reads it, admits only the build, and journals one row under it. check and clippy refuse with or without it; absent or whitespace-only refuses with the compile line. |
| `FNO_BUS_DIR` | rs | The mail bus dir pin, the top rung of the one ladder: the mail readers (crates/fno-agent/src/runtime/mail_paths.rs) and the dir door (`fno agent internal target state path dir bus`, crates/fno-agent/src/runtime/state_path.rs) resolve it before `config.paths.bus_dir` and the layout fold. |
| `FNO_BUS_LOCK_TIMEOUT_SECS` | rs | Overrides the bus-append door's sidecar-lock wait; test escape hatch for the contended-lock refusal. |
| `FNO_BUS_MAX_BYTES` | rs | Size cap the bus-append door rotates the live log at; malformed degrades to 5 MB. |
| `FNO_BUS_RETAIN` | rs | Rotated bus segments the append door keeps; malformed degrades to 5. |
| `FNO_CACHE_HOME` | rs | The cache class home pin for the default state root: it wins over config `paths.cache_dir` and the platform cache folder. The PreToolUse read skips the config key and takes this pin, then the platform folder. |
| `FNO_CALLER_KIND` | rs | The surface that shelled this fno-agent command; `mux` stamps `caller_kind` on its events. |
| `FNO_CARGO_CLASS` | rs | The lane an agent cargo asks for at the cargo admission doors: `repair` for a red PR or a main repair, `prepush` for the compile a push waits on. Unset is the normal lane. Both lanes queue ahead of normal, and a normal try-lock never takes a slot they wait for. |
| `FNO_CARGO_FREE_BYTES` | rs | Overrides the free-space read the `cargo_build_dirs` cap lane defends against; test escape hatch. |
| `FNO_CARGO_MAX_HOLD_SECS` | rs | The longest time in seconds that an agent cargo can hold an admission claim. After this time, the next cargo frees the claim and stops the holder. The default is 3600. A whole-suite run is exempt. |
| `FNO_CARGO_RUN_PROGRAM` | rs | The program cargo is about to start, which the rustc wrapper passes to the run door only. The door refuses an agent session's test binary or doctest with exit 86. The program itself never sees the variable. |
| `FNO_CARGO_TARGETS_BASE` | rs | Overrides the managed fno cargo build base the `cargo_build_dirs` lane sweeps and the tree-removal reclaim deletes under; test escape hatch. |
| `FNO_CC_DAEMON_RV_ROOT` | rs | unclear: crates/fno-agent/src/runtime/footprint_cause.rs:687 |
| `FNO_CHROME` | rs | The Chrome or Chromium binary `fno mux serve --snapshot --format png` runs. |
| `FNO_CLAIMS_ROOT` | rs | The global claims tree root, else `$HOME`. `accounts::credentials::seal` pins it around a moved HOME so a worker's claims stay on the parent's root. `FNO_STATE_DIR` does not move it: a fixture that pins the state dir pins this too, or `claim list` reads the host's claims (`crates/fno-agent/tests/claim_state_dir_pin.rs`). |
| `FNO_CLAUDE_DAEMON_DIR` | rs | unclear: crates/fno/src/ui/agents_view.rs:879 |
| `FNO_CLAUDE_PROJECTS_DIR` | rs | Overrides the claude transcript projects root the announce status scan reads. |
| `FNO_CLAUDE_SESSIONS_DIR` | rs | Replaces the Claude sessions directories the discovered-sessions reader walks; unset falls back to the Claude home layout. |
| `FNO_CLAUDE_SESSION_RECENCY_SECONDS` | rs | Transcript-mtime liveness window in seconds (positive only; default 600). |
| `FNO_CLAUDE_THEME` | rs | The Claude Code theme (`custom:fno:footnote-*`) the mux pins for a worker pane. A `claude --bg` spawn from that pane writes it into the thread's settings file. |
| `FNO_CLI_PATH` | rs | Set by the `fno` front door on its exec into `fno-agent`: the command path (menu words only) the `cli_command` row names. `fno-agent` reads it once and removes it, so a child never inherits it. |
| `FNO_CLI_START_MS` | rs | Set beside `FNO_CLI_PATH`: the front door's start in Unix ms, so the `cli_command` row's `duration_ms` covers the whole command. |
| `FNO_CODEX_ASK_WAIT_MS` | rs | unclear: crates/fno-agent/src/runtime/codex_thread.rs:56 |
| `FNO_CODEX_BIN` | rs | Overrides the codex CLI the readiness and upgrade paths resolve, for private roots and tests; PATH order otherwise. |
| `FNO_CODEX_INTERRUPT_BOUND_MS` | rs | unclear: crates/fno-agent/src/runtime/codex_thread.rs:80 |
| `FNO_CODEX_SESSIONS_DIR` | rs | Overrides the codex sessions root the announce status scan reads. |
| `FNO_CODEX_VERSION` | rs | Pins the codex version the hook-trust gate reads, so tests and private roots skip the `codex --version` probe. |
| `FNO_CONFIG` | rs | Names the one config file the accounts records loader reads, in place of the layered walk: crates/fno-agent/src/spawn/accounts/records.rs:779 |
| `FNO_CONFIG_LOCK_TIMEOUT` | rs | Seconds `fno config set` waits for the config file lock before it refuses; unset waits without bound. The a2a first-use persist sets it. |
| `FNO_CONFIG_SEARCH_ROOT` | rs | Test-only bound on config discovery, read by the Rust readers (`within_search_ceiling`); the test env sets it to the scratch roots. |
| `FNO_CONTEXT_OBSERVER_TIMEOUT_SECONDS` | rs | unclear: crates/fno-agent/src/runtime/context_run.rs |
| `FNO_CONTROL_PLANE_SCHEDULER` | rs | unclear: crates/fno-agent/src/backlog/reconcile_cli.rs |
| `FNO_CURSOR_AGENT_MODEL` | rs | unclear: crates/fno-agent/src/spawn/cursor_agent.rs:304 |
| `FNO_CUSTOMERS_DIR` | rs | Overrides the persona store folder root that `customer:<persona>` scopes read; the per-project subfolder and `<slug>.md` naming stay fixed (crates/fno-agent/src/paths.rs::persona_customers_dir). Tests set it; the store stays machine-private (docs/state-root-inventory.md names no top-level row by the closed-folder-set rule). |
| `FNO_DAEMON_NANO_REEXEC` | rs | Internal. The daemon sets it on its own re-exec with the nano zone off. The second image removes it and never re-execs. |
| `FNO_DAEMON_ROOT_OUTSIDE_REPO_CHILD` | rs | Test seam: presence re-invokes the daemon-root test binary from a temporary cwd outside a repo, so it can assert `FNO_REPO_ROOT` wins over its own cwd. Production code never sets it. |
| `FNO_DATA_HOME` | rs | The data class home pin: the install recorder's binary-homes record and the fno-agent ladders resolve env first, else config `paths.data_dir`, else `~/.local/share/fno`. |
| `FNO_DEMO_EPOCH` | rs | Freezes the render clock to these epoch seconds for a demo shoot, so a seeded board's ages read the same on every shoot; a value that does not parse falls through to the real clock. Set only by the demo scripts. |
| `FNO_DEMO_HOST` | rs | The host name painted text shows instead of the real machine's, so a demo shot never carries the live host; liveness checks keep the real host. Set only by the demo scripts. |
| `FNO_DEMO_ID_SEED` | rs | Makes the backlog node-id mint deterministic for a demo shoot: the mint hashes the seed and the attempt index instead of OS entropy, so a seeded board mints the same ids every shoot. Set only by the demo scripts, one token per idea call. |
| `FNO_DEMO_MARK_AT` | rs | Seconds into the HQ empty-state mark's one play, so a demo shoot paints the mark as it reads at that second; at or past 2.25 it paints the finished mark. A value that does not parse falls through to the real clock. Set only by a person shooting frames for a video. |
| `FNO_DISPATCH_ACCOUNT_ENV` | rs | The proven-credential carrier of a cutover spawn: a flat JSON map `accounts::launch` stages verbatim for `--dispatch-account`. The spawn door claims it, and a spawn without the flag refuses. |
| `FNO_DRIVER_LIB` | rs | unclear: crates/fno-agent/src/gate/finalize.rs:849 |
| `FNO_DRIVER_LIB_DIR` | rs | unclear: crates/fno-agent/src/runtime/loop_target.rs:616 |
| `FNO_E2E` | rs | unclear: crates/fno/src/ui/client.rs:539 |
| `FNO_E2E_CORE_WEDGE` | rs | unclear: crates/fno/src/mux/server.rs:14343 |
| `FNO_E2E_DROP_PTY_EXIT` | rs | unclear: crates/fno/src/mux/pty.rs:1862 |
| `FNO_E2E_DROP_RESIZE_FRAME` | rs | E2E fault seam: with `FNO_E2E` set, drops the first n (default 1) keeper resize frames the server sends, holding panes at their pre-change sizes the way a full keeper frame queue or a pre-ResizeAck keeper build would; the 1s grid reconciliation pass then converges the diff. |
| `FNO_E2E_PTY_OUTPUT_DELAY_MS` | rs | unclear: crates/fno/src/mux/pty.rs:1873 |
| `FNO_EVALS_GRADER` | rs | set on an eval grade command: the cargo run door admits its test binary instead of refusing it as an agent test |
| `FNO_EVALS_SEALED` | rs | a sealed golden worker's spawn: drops the state grants |
| `FNO_EVAL_WORKER` | rs | set to `1` on every eval worker and grader shell, sealed or not; a daemon lazy-started from one drops the eval pins and starts in the agents home |
| `FNO_EVENTS_PATH` | rs | Redirects the agents journal (events.jsonl) to one file; the hermetic guard honors it on both legs. |
| `FNO_FOLD_REPO` | rs | Overrides the repo cwd the refusal fold's daily pass works in: the filed node's `idea` subprocess runs there and the graph read resolves against it; unset, the pass inherits its own cwd. |
| `FNO_FOOTNOTE_BIN` | rs | The `footnote` harness binary `-H footnote` launches, built from bllshttng/fnh; unset, fno-agent looks beside its own executable, then on PATH. |
| `FNO_FRONT_DOOR` | rs | Overrides the fno binary the footprint cause's rv-pane check runs, for tests; PATH order otherwise. |
| `FNO_GH_BUDGET_POINTS_PER_MIN` | rs | Overrides the reference line `gh-budget status` prints beside the window's measured spend (default 450). It caps nothing: only GitHub's own refusals hold a call. |
| `FNO_GH_BUDGET_TEST_ARMED` | rs | Re-arms the in-process budget consult inside a unit-test build, which disarms it by default so the suite's gh-named stubs never stamp the machine-wide ledger; production builds ignore it. |
| `FNO_GH_CALLER` | rs | Pins the spend journal's caller label outright, checked per admission and ahead of the ancestry walk; a test or a wrapper that knows the caller better than the ancestor argv sets it. |
| `FNO_GH_CORE_RESERVE` | rs | The core bucket's reserve before exhaustion: below it, admission refuses only the recurring pollers (daemon arms, watch loops, status waits) so the last requests of the bucket land on merges and pushes, not watch loops. `0` disables the reserve refusals; the default is 500. Exhaustion (remaining 0) refuses every core request regardless. |
| `FNO_GH_FACTS_DIR` | rs | Overrides the directory the `gh-cache` command reads and writes its permanent fact rows from; default `<state_dir>/cache/gh-facts`. |
| `FNO_GH_PROXY_DEPTH` | rs | unclear: crates/fno-agent/src/gate/pr_status/proxy.rs:146 |
| `FNO_GH_PROXY_DIR` | rs | Names a directory an older install's `gh` proxy shim may sit in. fno never puts a shim on PATH now, and nothing sets it. The Rust transport consult still reads it to stand down when a spawned `gh` resolves into it (unknown always means charge). |
| `FNO_GITHUB_APP` | rs | Set to `0` to turn the GitHub App installation token off for one run: the inject decision (crates/fno-agent/src/gate/github_app.rs) reads it before every token install, and any other value keeps the app path on. |
| `FNO_GLOBAL_SETTINGS_PATH` | rs | unclear: crates/fno-agent/src/runtime/claude_roster.rs:516 |
| `FNO_GRAPH_JSON` | rs | Names the stable graph store anchor; the SQLite store is the `.db` sibling. Every footnote launch names it: the headless, thread and both pane lanes set it to the launch resolution (a declared `FNO_STATE_DIR`/`FNO_CONFIG` sandbox anchored at the child's cwd wins, an inherited value survives when no sandbox is declared, and the porcelain answer is the fallback). |
| `FNO_GUARD_PRESET` | rs | Overrides the `guards.preset` config selection for the guard ladder; values normalize through the same door as config. |
| `FNO_GUARD_TRACE` | rs | unclear: crates/fno-agent/src/runtime/hook/lead_guard.rs:25 |
| `FNO_HARNESS` | rs | The arming session's harness, the fallback a new lead manifest names when the holder row carries none. |
| `FNO_HARNESS_NAME` | rs | The caller's harness name in the canonical identity stamp; the hold gate's direct read pairs it with FNO_HARNESS_SESSION_ID to answer whether the caller is the recipient. |
| `FNO_HARNESS_SESSION_ID` | rs | The normalized full harness session id; native context hooks use it when the provider-specific id is absent. |
| `FNO_HEALTH_HISTORY` | rs | crates/fno-agent/src/backlog/triage_health.rs (history_path) |
| `FNO_HOME` | rs | Relocates fno's config-free sidecars (plugin-root pointer, push-stamps, corrections log, decision index) and the Rust defaults when no config sets state_dir. Does not move state_dir or the backlog; a store write under FNO_HOME that targets the default store ($HOME/.fno) is refused. Sandbox with FNO_CONFIG (docs/path-config.md). |
| `FNO_HOOK_ASYNC` | rs | Set to 1 when a hook runs async. The hook front then gives each bounded child 10 s, the budget scripts/lib/hook-budget.sh gave. |
| `FNO_HOOK_BUDGET_SECS` | rs | Pins the hook front's per-child budget in seconds over the load-aware default (3 s, 1 s on a busy machine). 0 skips the optional children. |
| `FNO_HOOK_BUDGET_SKIP_PER_CORE` | rs | Load per core (default 8) at which the hook front skips its optional legs outright, as scripts/lib/hook-budget.sh did. |
| `FNO_HOOK_CONTEXT` | rs | Set to 1 on every hook command; an fno call that carries it never joins its session to fno. Spawned children have it cleared. |
| `FNO_HOOK_HARNESS` | rs | The wire the agy and pi guard host runs a claude PreToolUse hook for. When it names another harness, `hook gate` runs only the block guards, and a refusal never asks. |
| `FNO_HOOK_PLUGIN_ROOT` | rs | The plugin tree that hooks/hook-front.sh exports for the hook front's legs. It is not FNO_REPO_ROOT, which paths.rs reads as the project root. |
| `FNO_IDLE_EXIT_GRACE_MS` | rs | unclear: crates/fno/src/mux/server.rs:14324 |
| `FNO_INIT_PROGRESS_FILE` | rs | Step-marker file `fno do target start` hands its init door; the door appends begin/done markers and the parent prints the last marker in the 540s timeout receipt. Unset (a bare `fno do target init`), the markers are skipped. See target_init.rs `init_progress`. |
| `FNO_INSTALL_BUILD` | rs | unclear: crates/fno/src/install/doctor_update.rs:2308 |
| `FNO_INSTALL_DIR` | rs | The PATH directory the fresh-install door links the fno binaries into when the install has no receipt; unset falls to `$HOME/.local/bin` (release_install.rs `link_binaries` door). |
| `FNO_KEEPER_ORPHAN_MAX_IDLE_MS` | rs | Pane keeper self-end bound: ms of empty subscriber seat (no server) after which the keeper ends itself and its child; default 3600000 (1 h). An unset or bad value means the default. Tests set it low. |
| `FNO_KEEPER_ORPHAN_POLL_MS` | rs | Pane keeper poll interval in ms for the socket-dir-gone check and the idle-bound check; default 30000. Tests set it low. |
| `FNO_KEEP_GOING` | rs | Forces the retro keep-going engine on or off above `keep_going.enabled`; truthy words are 1, true, yes, on. |
| `FNO_KILLCHECK_GIT_BIN` | rs | unclear: crates/fno-agent/src/gate/kill_criteria.rs:58 |
| `FNO_LAUNCH_ACCOUNT` | rs | Launch account the spawn seam stamps after it applies an account overlay: the Rust spawn arm, in process. Cleared on a spawn with no account so a stale value never mislabels the next row. |
| `FNO_LAUNCH_ACCOUNT_SOURCE` | rs | Provenance twin of FNO_LAUNCH_ACCOUNT: `caller` for a typed flag, `config` for an env-carried pick. |
| `FNO_LEAD_WALK_SESSION_KEY` | rs | Per-invocation key a lead walk is spawned with; tags the pass's terminal so the walk's resume guard never sees a prior lead's terminal (falls back to the manifest fno_id). |
| `FNO_LLM_STUB` | rs | unclear: crates/fno-agent/src/backlog/triage_cli.rs (llm_one_shot) |
| `FNO_LOOPCHECK_FNO_BIN` | rs | Overrides the fno path the loopcheck shim calls. |
| `FNO_LOOPCHECK_GH_BIN` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:7891 |
| `FNO_LOOPCHECK_GIT_BIN` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:7892 |
| `FNO_LOOPCHECK_MIN_FIRE_GAP_SECS` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:7447 |
| `FNO_LOOPCHECK_NO_COMMENT` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:3533 |
| `FNO_LOOPCHECK_NO_NOTIFY` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:3514 |
| `FNO_LOOPCHECK_READ_TIMEOUT_MS` | rs | unclear: crates/fno-agent/src/gate/loopcheck.rs:7900 |
| `FNO_LOOPS_MAIL_BIN` | rs | Overrides the mail-hold helper for `loops pause-all`/`resume-all`; status and arm default to `fno` beside the running binary, then PATH, while owner release uses the current `fno-agent` binary. Lets a test point it at a stub. |
| `FNO_MACHINE_BRAKE` | rs | Overrides the machine runaway brake file path (default `$HOME/.fno/machine-brake.json`, written by the machine arm, honored by spawn admission). Lets a test point it at a tempdir. An armed brake refuses agent-origin callers (a non-empty `FNO_AGENT_SELF`) and admits everyone else with one warning that names the fleet/machine core split the arm measured. |
| `FNO_MACHINE_LOAD_ASK` | rs | Overrides the machine arm's pending-ask file path (default `$HOME/.fno/machine-load-ask.json`, written by the machine arm, holding the open outside-load or budget question's qid, the groups an answer would act on, and the pids a pause holds). Lets a test point it at a tempdir. |
| `FNO_MAIL_FENCE` | rs | `1` on the pane-prepare child only (`mux_cli.rs`): the envelope render fences the delivered body (open fence marked `fno-pane`). Hook and mail lanes leave it unset and render unfenced. |
| `FNO_MAIL_HOP` | rs | The relay depth a `mail-remote` forward stamps on the process it starts (`mail_remote.rs`). The front door clears it on every route but the relay's own. An entry at depth 3 refuses with `relay hop limit`, exit 2, so a forwarding loop stops after two hops. |
| `FNO_MAIL_LANDED_SETTLE_S` | rs | Seconds a just-sent durable row waits before the send command re-reads the recipient for the `landed`/`queued, not landed yet`/`NOT LANDED` verdict. Tests read 0. |
| `FNO_MAIL_LOCAL_FORWARD` | rs | `1` on the same-host forward `mail-remote` execs (`mail_remote.rs`). The front door's cross-host intercept skips any argv carrying it, so a forwarded send reaches the local command instead of re-entering the relay. |
| `FNO_MAIL_MIDLOOP_WINDOW_S` | rs | Seconds a recipient transcript must have been written inside for the unclaimed-mail nag to claim mid-loop (`sent.rs`); quieter reads idle or gone with the resume command, unreadable claims neither. Default 1800. Tests read 0. |
| `FNO_MAIL_PREVIOUS_HOST` | rs | Comma list of bus host labels this machine held before a rename (`mail_arm.rs`). The pull reads pending rows under these labels too and records them in `mail-host-names`. Set it once for a rename that predates that file. |
| `FNO_MAIL_SUBJECT` | rs | The peeled `mail send --subject`; the front exports it, the envelope render and the bus-append door stamp it as `meta.subject`. |
| `FNO_MERGE_AUTHORITY` | rs | Selects the `fno do pr merge` authority arm: `durable_grant` swaps the manifest posture for the durable-grant resolution a parked worker rides; unset or any other value rides the manifest fields as written. |
| `FNO_MERGE_FLOW_CEILING_SECS` | rs | Overrides `bounds.merge_flow_ceiling_secs`, the merge flow's total wall ceiling; `fno do pr merge --flow-ceiling-secs N` outranks it for one merge. Unlike the per-read bounds, 0 is a value here, not unset: a zero ceiling walls the flow in at its first stage boundary, the deterministic trip tests and tuning probes read. |
| `FNO_MERGE_GH_READ_SECS` | rs | Overrides `bounds.merge_gh_read_secs`, the merge-gate GH read bound; `fno do pr merge --gh-read-secs N` outranks it for one merge; 0 reads as unset because a zero bound would refuse every read. |
| `FNO_MERGE_STEP_TRACE` | rs | Non-empty: each probe of the authorized-merge decide chain prints a began and a took line on stderr. `fno do pr merge` sets it for its child, so a timeout names the step the child was inside. Unset prints nothing. |
| `FNO_MUSE_BIN` | rs | The `muse` binary `-H muse` launches for `muse serve` and `muse exec`; unset, fno-agent looks on PATH. |
| `FNO_MUX_ADMISSION_NAMESPACE` | rs | unclear: crates/fno/src/sessions/process_admission.rs:733 |
| `FNO_MUX_DIR` | rs | unclear: crates/fno/src/mux/mux_cli.rs:1533 |
| `FNO_MUX_IMAGE_PROTOCOL` | rs | Forces the mux client's image protocol for the file viewer: `kitty`, `iterm2`, `sixel` or `halfblocks`. Unset, the client asks the terminal once at start. |
| `FNO_MUX_MOUSE_TRACE` | rs | unclear: crates/fno/src/ui/client.rs:11590 |
| `FNO_MUX_NATIVE_TEST_ADMISSION` | rs | unclear: crates/fno/src/sessions/process_admission.rs:416 |
| `FNO_MUX_OPENPTY_HANG_MS` | rs | unclear: crates/fno/src/mux/pty.rs:1355 |
| `FNO_MUX_OPENPTY_TIMEOUT_MS` | rs | unclear: crates/fno/src/mux/pty.rs:1341 |
| `FNO_MUX_PANE_GROUP_MAX` | rs | unclear: crates/fno/src/sessions/process_admission.rs:378 |
| `FNO_MUX_PANIC_PROBE` | rs | Test-only subprocess probe output path for the mux panic-log regression test. |
| `FNO_MUX_SCROLLBACK_LINES` | rs | History lines each mux pane keeps (default 10000). The client latches `mux.scrollback_lines` into it at server spawn. |
| `FNO_MUX_SHELL_INTEGRATION` | rs | unclear: crates/fno/src/ui/client.rs:577 |
| `FNO_MUX_STATS_JSON` | rs | The mux server's stats snapshot the front door hands the native scoreboard door (`server_stats::snapshot_for_scoreboard` sets it; `scoreboard/door.rs` reads it): the human_touch emission-failure counter and its measurement window as one JSON object. Unset, the door reports the counter unavailable, never zero. |
| `FNO_MUX_WINDOW_SIZE` | rs | Which window sizes a tab that several windows view: `smallest`, `latest` (default) or `largest`. The client latches `mux.window_size` into it at server spawn; see docs/architecture/mux-window-size.md. |
| `FNO_NODE` | rs | unclear: crates/fno-agent/src/spawn/claude_cloud.rs:343 |
| `FNO_NODE_CLAIM_HOLDER` | rs | unclear: crates/fno-agent/src/backlog/session_cli.rs:370 |
| `FNO_NOTIFY_SIGNALS` | rs | unclear: crates/fno-agent/src/runtime/operator_notice.rs:82 |
| `FNO_NO_CANONICAL_CONFIG` | rs | unclear: crates/fno/src/ui/digest_overlay.rs:992 |
| `FNO_NO_JOIN` | rs | A look-only fno command sets it, so the fno calls it starts never join the session. A mux pane clears it. |
| `FNO_NO_OPEN` | rs | unclear: crates/fno-agent/src/backlog/projections.rs:949 |
| `FNO_NUDGE_DISABLED` | rs | unclear: crates/fno-agent/src/runtime/nudge.rs:32 |
| `FNO_OBSERVER_GH_CAP` | rs | crates/fno-agent/src/runtime/observer/mod.rs `gh_cap` |
| `FNO_OBSERVER_PR_LIST_LIMIT` | rs | crates/fno-agent/src/runtime/observer/mod.rs `pr_list_limit` |
| `FNO_OPENCODE_BIN` | rs | Names the opencode binary an install classifies and asks for its config root; unset or empty falls back to `opencode` on PATH. |
| `FNO_OPENCODE_LIVE_TOKEN` | rs | unclear: crates/fno-agent/src/runtime/opencode_archive_tests.rs:340 |
| `FNO_OPENCODE_LIVE_URL` | rs | unclear: crates/fno-agent/src/runtime/opencode_archive_tests.rs:338 |
| `FNO_OPENCODE_STORAGE_DIR` | rs | Moves opencode's storage root, and with it the sibling `opencode.db` session store: the discover default and the dispatch brief's transcript tail read the store beside it. |
| `FNO_OPERATOR_CAPTURE_DIR` | rs | Moves the operator-capture dir that holds each session's ack ledger and scan cursor; unset, it is `<state dir>/operator-capture`. |
| `FNO_ORPHANS_SKIP_PROBE` | rs | unclear: crates/fno-agent/src/runtime/orphans.rs:706 |
| `FNO_OWNER_BIRTH` | rs | The owner process start token paired with FNO_OWNER_PID; protects sandbox process cleanup from PID reuse. |
| `FNO_OWNER_PID` | rs | The owner process for an owner-bound sandbox server and its descendants; shared fleet launches leave it unset. |
| `FNO_OWNER_SESSION` | rs | The harness session id that owns a sandbox server and descendants; required with FNO_OWNER_PID and FNO_OWNER_BIRTH. Read first as the explicit sandbox marker; unset, the attaching client's own ambient session resolves and CODEX_COMPANION_SESSION_ID is the last fallback (crates/fno/src/ui/client/server_spawn.rs `resolve_owner_session`). |
| `FNO_PANE` | rs | The pane id every inline (`pty.rs`) and keeper-hosted (`pane_keeper.rs`) pane exports. Read by `crates/fno-agent/src/runtime/pane_claim.rs` to bind a foreground SessionStart report's registry row to this pane, proven by an ancestry walk so a process that merely inherited it (a long-lived server born once inside a pane) is refused. |
| `FNO_PANE_EPOCH` | rs | The pane's restart epoch; with `FNO_PANE` and `FNO_SERVER` it names the turn-pin file whose first writer reports the leg's session state (session_state.rs). |
| `FNO_PANE_STATS_EMIT` | rs | unclear: crates/fno/src/mux/server.rs:10563 |
| `FNO_PI_MODEL` | rs | unclear: crates/fno/src/ui/agents_view.rs:266 |
| `FNO_PI_PROVIDER` | rs | unclear: crates/fno/src/ui/agents_view.rs:262 |
| `FNO_PLANS_DIR` | rs | Overrides the plans content dir the native `doctor lint plan-filenames` check scans; the check otherwise resolves through the sibling plan-dir door, then the vault plans dir. |
| `FNO_PLANS_DIRS_CACHE_DIR` | rs | Overrides the plans-dirs cache directory the `state plans-dirs` command reads and writes; default `<state_dir>/cache/plans-dirs-v1.txt`. |
| `FNO_PLAN_DEFAULT_DIFF_BUDGET` | rs | Global test/tuning override for `plan.default_diff_budget`; 0 disables the guard, and a non-numeric value falls through to config. |
| `FNO_PLATFORM` | rs | unclear: crates/fno-agent/src/runtime/hook/lead_guard.rs:400 |
| `FNO_POSTHOG_PROJECT_TOKEN` | rs | The PostHog project token env for the capture-route arms: `telemetry.eval_events.token_env` and `telemetry.usage_events.token_env` name it (default this constant), and the var wins over either `token_file`. |
| `FNO_PROBE_FNO` | rs | Names the fno porcelain the isolated live journey drives; the default is the PATH `fno`, and the override exists so a probe run can exercise a specific checkout. |
| `FNO_PROBE_MODEL` | rs | The model the isolated live journey spawns with (`--model`). A model-borrowing harness such as footnote needs it, and a strict routing config refuses a spawn without it. |
| `FNO_PROBE_PROVIDER` | rs | The provider the isolated live journey spawns with: `--provider` on claude, the `--model` prefix (`<provider>/<model>`) on footnote and opencode. The probe copies only this provider's `model_routing.providers` record into the isolated config. |
| `FNO_PROCESS_ADMISSION` | rs | unclear: crates/fno/src/cli/bootstrap.rs:1721 |
| `FNO_PROCESS_ADMISSION_MAX` | rs | unclear: crates/fno/src/sessions/process_admission.rs:533 |
| `FNO_PR_BASE_LINEAGE_OK` | rs | Set to `stale-acknowledged` by an operator who has judged a stale-base lineage refusal: the base-lineage probe records a gate-escape event and clears instead of refusing. |
| `FNO_PR_BASE_OK` | rs | Set to `stale-acknowledged` to ship past a stale-base refusal on a deliberately old base; the batch-lane ship guard honors it (the preflight guard reaches it through its BYPASS_ENV constant, which the scanner does not see). |
| `FNO_PR_CLOSURE_OK` | rs | Set to `1` to open an ad-hoc PR that closes no node: the git-protection hook skips its closure-line refusal on `gh pr create`. An inline assignment prefix on the command counts too. |
| `FNO_PR_STATUS_CACHE_DIR` | rs | unclear: crates/fno-agent/src/runtime/gc.rs:2231 |
| `FNO_PR_STATUS_SETTLED_TTL` | rs | Overrides the settled-row TTL in seconds (default 600): how long a settled green status row keeps serving a head-pinned wait before the cache re-reads GitHub. |
| `FNO_PR_STATUS_TTL` | rs | unclear: crates/fno-agent/src/gate/pr_status/cache.rs:32 |
| `FNO_PR_WATCH_TICK_TIMEOUT` | rs | Seconds the `pr-watch tick` wall backstop allows before the tick exits 75. |
| `FNO_PUSH_NOW` | rs | Set to `1` to push past the git-protection push debounce. The hook records a `push_debounce_bypass` event. |
| `FNO_REAL_GH` | rs | Overrides the gh the quota broker delegates to, bypassing shim detection when it is a real executable outside the proxy dirs. Read in crates/fno-agent/src/gate/pr_status/quota.rs `resolve_real_gh`. |
| `FNO_RECLAIM_BACKUPS_AUDIT` | rs | Path to a state-recovery audit verdict JSON (`zero_missing` must read true) that authorizes the reclaim sweep's `backups_retention` lane to delete migration stamps past the retention. The audit has no persisted receipt, so the operator redirects one there; stamps newer than the file's mtime were never audited and always survive. Absent, unparsable, or `zero_missing` false keeps the lane report-only. |
| `FNO_RECLAIM_BACKUPS_DAYS` | rs | Overrides `reclaim.backups_retention_days` for the reclaim sweep's `backups_retention` lane: the days a `backups/state-root-migration` stamp dir may sit before the sweep reaps it, newest 5 always kept, and only past a zero-missing audit verdict (`FNO_RECLAIM_BACKUPS_AUDIT`). Zero reads as disabled; unset (or unparsable) falls through to the config knob and, when both are unset, the lane is report-only. Lets a test or an ops session arm the retention without editing global config. |
| `FNO_RECLAIM_STATE_ROOT` | rs | unclear: crates/fno-agent/src/spawn/plugin_install.rs:22 |
| `FNO_RECLAIM_TEMP_ROOT` | rs | unclear: crates/fno-agent/src/runtime/reclaim.rs:80 |
| `FNO_REGEN_GENERATED_COPIES` | rs | Regenerate-on-build escape for every tracked generated copy `build.rs` checks (the plain twins, the capability and reach TOMLs, the events schema and its limits, the spliced and byte copies): unset or any value but `1` keeps the build checking them (drift fails the build); `1` restores writing so a drift can be regenerated and committed. |
| `FNO_REGISTRY_ALLOW_ROW_LOSS` | rs | Set to 1 when a registry write that drops live rows is deliberate. The bulk-loss guard refuses otherwise. |
| `FNO_RELEASE_REPO` | rs | The `owner/repo` whose `bin-cache` pre-release `fno update` downloads the CI-built binaries from; the default is fnodotdev/fno (`crates/fno/src/install/update_prebuilt.rs`, `crates/fno-agent/src/runtime/sync_canonical.rs`, `scripts/install/fno.sh`), pending the GitHub repo rename. The curl installer reads the same name for the nightly. |
| `FNO_RELEASE_STAMP` | rs | Set by scripts/release/sync-version.sh in CI when it stamps the release version into the workspace; a stamped build reads the tree clean in both build.rs files instead of baking -dirty. |
| `FNO_REPO_ROOT` | rs | unclear: the storage-root ladder reads it first (crates/fno-agent/src/backlog/outstanding.rs); the decision matcher reads it to pick the repo whose space holds the project journal (crates/fno-agent/src/backlog/law_match.rs). |
| `FNO_REVIEW_HOLD_GH` | rs | Overrides the gh binary the review-hold door's PR head read shells out to (review_hold.rs `pr_head_ref_and_oid`); unset resolves plain `gh`. A test suite pins a stub here so no real gh call escapes the sandbox. |
| `FNO_REVIEW_INVOCATION_ID` | rs | unclear: crates/fno/src/mux/mux_cli.rs:6090 |
| `FNO_REVIEW_ROUND` | rs | The verified round a --verify-fixes pass declares, carried to the disposition comment when the shell producer emits; the attest flow's function argument outranks it. Set by skills/review/scripts/emit-attestation.sh, read in crates/fno-agent/src/gate/review_findings.rs `resolve_round`. |
| `FNO_RM_ASSUME_YES` | rs | Assume yes for the rm confirm prompt. |
| `FNO_ROLES_ROOT` | rs | The business-role definition root; unset means `<repo root>/.fno/roles`. Role discovery and the business-role tri-state read it in crates/fno-agent/src/runtime/roles/registry.rs `default_role_root`. |
| `FNO_ROUTE_MODEL` | rs | Fallback model a thread row stamps when the caller named no model and the writer session's observed model is absent (comment_create, api.rs). |
| `FNO_ROUTE_PROVIDER` | rs | set by `fno config set --provider` (its help text names the stamp). Read at `crates/fno/src/config/config_cli/leaves.rs` (route resolution) and `crates/fno-agent/src/runtime/lead_checkin.rs` (the blueprint-subagent ceiling). |
| `FNO_ROUTE_SETTINGS_DIR` | rs | unclear: crates/fno-agent/src/runtime/claude_adopt.rs:112 |
| `FNO_RUNTIME_STATE_PATH` | rs | Overrides the provider runtime-state file (quota locks, usage); the default is ~/.fno/runtime-state.json. |
| `FNO_RUN_GROUP` | rs | The context-run group name the hook front's legs set on their children (crates/fno-agent/src/runtime/hook/front/session_start.rs, the synchronous pass and the detached refresh) and hooks/session-start.sh reads. The exact value `codex-session-start` makes the wrapper skip registration and the mail-drain, outstanding and spawn-seed sections, so the cached pass never drains one session's mail into the shared 24h cache; the live groups and a direct harness run leave it unset or on another name and keep every section. |
| `FNO_SCCACHE_WATCH` | rs | Pins the sccache-watch state file (last server pid + restart timestamps, written per machine-watch tick); tests use it to keep off the live machine's file. |
| `FNO_SCHEDULE_FIRE_SEAM` | rs | Test seam for the daemon's scheduled-spawn fire: set, the fire re-entry runs this program with the recorded argv instead of the fno binary, so a probe asserts the exact re-entry shape without launching a worker (crates/fno-agent/src/runtime/schedule_fire.rs `fire_argv`). |
| `FNO_SERVER` | rs | Names the target mux server; the session-state entry also reads it as the namespace of the turn-pin file (session_state.rs). |
| `FNO_SESSION` | rs | Deprecated alias of FNO_SERVER; the Rust pane-send audit row also reads it as the calling session the send came from. |
| `FNO_SESSION_HARNESS` | rs | The launcher-stamped harness half of the session-proof pair; a known name beside a live `FNO_SESSION_PID` answers the harness before the census walk (spawn_context.rs stamp_pair_harness). |
| `FNO_SESSION_ID` | rs | Current session id. `fleet-incident` uses it for caller attribution; `loops pause-all` records a full UUID or `ses_` id as the mail-hold owner, falling back to `fno whoami --json` otherwise. |
| `FNO_SESSION_PID` | rs | The launcher-stamped pid half of the session-proof pair; must be a positive, live pid or the pair is ignored (spawn_context.rs stamp_pid_is_live). |
| `FNO_SESSION_ROLE` | rs | Set to worker in a worker session. The Stop front's operator-capture leg then reports no queue. |
| `FNO_SIDECAR_EVERY_MS` | rs | Test seam: milliseconds the fleet sidecar's rewrite throttle and the mux server's refresh timer both run at (default 30000); a zero or unparseable value reads the default. It shortens the cadence for the e2e that proves an unattended machine keeps publishing. |
| `FNO_SIDECAR_SOCKET` | rs | Overrides the MCP sidecar's socket path (default `$XDG_RUNTIME_DIR/fno/sidecar.sock`, else the state dir's `sidecar.sock`). The client's lazy-start forwards it to the spawned sidecar, so a caller asking for a non-default path never races the default. Set by callers and tests; read at `crates/fno-agent/src/runtime/mcp/sidecar.rs` (`socket_path`). |
| `FNO_SNAPSHOT_GATE` | rs | The spawn-gate answer a `--view org-block` snapshot paints, as inline JSON. Unset, the snapshot runs the live probe. |
| `FNO_SNAPSHOT_LANES` | rs | Path to a saved `fno doctor lanes` reading that a `--view org-block` snapshot paints. Unset, the snapshot runs the live fold. |
| `FNO_SNAPSHOT_METER` | rs | The capacity state a snapshot paints in the meter row, glance and modal, as inline JSON. Unset, the snapshot reads the machine's capacity file. |
| `FNO_SNAPSHOT_QUESTION` | rs | The question `fno mux serve --snapshot --view question-detail` opens: an id, a bare id or a number like `Q3554`. Unset, the first open question opens. |
| `FNO_SOURCE` | rs | unclear: crates/fno/src/install/doctor_update.rs:388 |
| `FNO_SOURCE_REPO_URL` | rs | Names the git remote `fno config plugin install opencode` clones the footnote tree from when none is on disk; unset or empty falls back to the public fnodotdev/fno repository. |
| `FNO_SPACES_DIR` | rs | unclear: crates/fno/src/config/config_doctor/mod.rs:473 |
| `FNO_SPAWN_GATE` | rs | unclear: crates/fno-agent/src/backlog/dispatch_resolve.rs:911 |
| `FNO_SPAWN_ORIGIN` | rs | Explicit dispatch-origin JSON the spawn door validates onto the request; malformed refuses. |
| `FNO_SPAWN_OWNER` | rs | Explicit dispatch-owner JSON the spawn door validates onto the request; must be exported together with FNO_SPAWN_ORIGIN. |
| `FNO_SPAWN_SHOW_ROW` | rs | Set to `1` by the front door's `fno agent spawn --mux`. A headless one-shot lane keeps the run's registry row, so the one-shot shows in the mux while it runs. The row carries the watch mark, and the sideline shows no headless row without it. The claude, opencode, pi, omp, grok and agy lanes stamp the row and take the variable off the child, so the opt-in belongs to that spawn alone and never reaches a grandchild. The codex, gemini and zcode lanes still leave it on the child, and a child that reports its own row reads it as the watch mark. |
| `FNO_SPAWN_TAKE_OVER` | rs | Refusal marker only: nothing sets it, so a read means a forgery or a stale leak, and the compose door refuses the spawn. The take-over reason rides the compose answer, never the environment. |
| `FNO_SPAWN_TRIGGER` | rs | unclear: crates/fno-agent/src/spawn/pane_spawn/mod.rs:1440 |
| `FNO_STATE_DIR` | rs | Pins fno's config state root: `state_dir` and `locks_dir` read it ahead of their config/`$HOME` defaults, and the Rust default graph path and the backlog porcelain reads serve from it ahead of config. `accounts::credentials::seal` sets it around a forwarded HOME so a spawned worker's graph, ledger, and locks stay on the parent's root. |
| `FNO_STATE_HOME` | rs | The state class home pin: the default state root resolves it over config `paths.state_dir_local` and the platform state folder (`$XDG_STATE_HOME/fno` when set, else `~/.local/state/fno`). |
| `FNO_STORE_EXEC_LOG` | rs | Opt-in request log for sizing a shared store: set to a file path and each request appends one JSON line. Unset, the lane pays nothing. |
| `FNO_STORE_KEEPER_DRIFT_CHECK_SECS` | rs | unclear: crates/fno-agent/src/backlog/graph_keeper.rs:654 |
| `FNO_STORE_KEEPER_IDLE_SECS` | rs | unclear: crates/fno-agent/src/backlog/graph_keeper.rs:115 |
| `FNO_STORE_KEEPER_RSS_KB` | rs | Store keeper resident-memory bound in KiB for the watchdog's over-bound reap verdict; overrides the 2 GiB default. |
| `FNO_STYLE_ENFORCE` | rs | Zero disables the mail style gate and the encounter prose check at their readers (send vet_body, send_raw, team, pane-prepare, encounter_cli.rs:115); any other value enforces. |
| `FNO_SUBAGENT_LIVE_SECONDS` | rs | Positive seconds a sidechain transcript counts as active on mtime (default 600); the Rust check-in held-subagents reading reads it directly (subagent_hold.rs), and the `fno agent fleet top --subagents` scan (agents_top.rs) reads it through the same `live_threshold`. |
| `FNO_SUPERVISOR_SOCKET` | rs | Pins the daemon socket a client connects to. Inside a sandbox the relay sets it to the guest's socket (`/tmp/fno/supervisor.sock`), which forwards only status, report and session report. Set, the client never forks a daemon of its own. Unset, the client uses the agents home socket. |
| `FNO_TASK_CONTEXT_FILE` | rs | Absolute path to the executing attempt's bound task-context binding; a declared value gates `fno do target init`, embeds into written handoff receipts, and rides spawn payloads (rendered natively). |
| `FNO_TEST_BOOT_EPOCH_MS` | rs | Test seam: pins the host boot epoch in ms, so fixtures that fabricate pre-boot transcript history keep it quiet under the awake-idle clamp instead of reading fresh from a young boot. |
| `FNO_TEST_BUILD_IDLE_SECS` | rs | Test seam: seconds a build-admit waiter lets the `build:cargo` holder run no compile before it takes the slot (default 30), so admission tests need not wait out the real window. |
| `FNO_TEST_BUILD_SLOTS` | rs | Test seam: pins how many agent cargos may compile at once (0 to 3) in place of the load read, so admission tests do not depend on the load of the machine that runs them. |
| `FNO_TEST_CLAUDE_CONFIG_LOG` | rs | Test seam: records the config root passed to `claude agents --json --all` while testing a pinned account root. |
| `FNO_TEST_DAEMON_AGENT_LAUNCHCTL` | rs | Test seam: scripts the launchctl calls the daemon boot agent's bounce runs (a JSON `[[rc, timed], ...]` consumed in invocation order) so the setup_daemon_agent tests never touch the real tool. Production code never sets it. |
| `FNO_TEST_DAEMON_AGENT_LOADED` | rs | Test seam: pins the launchctl load state the daemon boot agent installer's re-register check reads (`true` loaded, anything else not loaded) so the setup_daemon_agent tests do not depend on the machine's own registration. Production code never sets it. |
| `FNO_TEST_FOOTPRINT_PAYLOAD` | rs | Test seam: when set, the spawn gate's footprint probe returns this payload verbatim, so gate tests pin the CPU axis instead of reading the live machine. |
| `FNO_TEST_FOOTPRINT_PAYLOAD_SEQ` | rs | Test seam: newline-separated footprint probe results consumed once per read; `ERR <message>` simulates probe failure, and the last line sticks so gate tests can verify retries and sample counts. |
| `FNO_TEST_FULL` | rs | The whole-suite lane mark: the guard reads it typed on the command, and the test-run door stamps it into a whole run's cargo env, so its slot asks queue instead of try-locking. |
| `FNO_TEST_HERMETIC` | rs | unclear: crates/fno/src/events/event_hermetic.rs:62 |
| `FNO_TEST_JOURNAL` | rs | Test seam: the global events journal the worktree overlap record and report ops read and write, so the parity goldens never touch the real state root. |
| `FNO_TEST_LAUNCHD_SUFFIX` | rs | Test seam: pins the HOME-derived launchd label suffix the derivation returns (`launchd_labels.rs` and its `setup_services.rs` twin), so the parity goldens and receipts stay machine-independent. Production code never sets it. |
| `FNO_TEST_LEAD_DEADLINE_CHILD` | rs | Test-only child marker for the lead deadline regression. `complete` checks cancellation after a completed read. `stuck` checks timeout termination and unknown output. Production code never reads it. |
| `FNO_TEST_LEG_DETACHED` | rs | Test seam: the kill-window test's worker child reads it to pick the detached (1) or attached (0) close leg; the detach arm must survive the worker's group kill, the withhold arm must not. |
| `FNO_TEST_LEG_MARKERS` | rs | Test seam: directory the kill-window test's leg stub writes its started, release, leg-pid and done markers into. |
| `FNO_TEST_LEG_STUB` | rs | Test seam: path of the stub script the kill-window test's worker child spawns as the close leg through `FNO_BIN`. |
| `FNO_TEST_LEG_WORKER` | rs | Test seam: presence re-invokes the kill-window test binary as the worker child that spawns the leg, then dies to its own group kill one second in. |
| `FNO_TEST_LIVE_CARGO_CWDS` | rs | Test seam: colon-separated cwd paths that stand in for a live `lsof` scan of running cargo processes, so cargo_build_dirs tests can drive the tree-to-shard mapping without a real cargo process. |
| `FNO_TEST_MARKER_HOLD_MS` | rs | unclear: crates/fno/src/mux/proto/startup_guard.rs:97 |
| `FNO_TEST_MODE` | rs | `1` makes `fno config doctor` skip the claim-store write probe and the temp-dir path patterns (crates/fno/src/config/config_doctor/checks.rs). |
| `FNO_TEST_NEVER_WAIT_AFTER_SECS` | rs | Test seam: seconds a cargo admission waiter waits before printing the CI-first push reminder. The default is 0, so a waiting agent hears "push now" from its first line. |
| `FNO_TEST_NOW` | rs | Test seam: an RFC3339 instant the worktree overlap ops use as now, so the parity goldens pin the fold window. |
| `FNO_TEST_ORPHAN_MIN_ELAPSED_SECONDS` | rs | Env override of `config.test.orphan_min_elapsed_seconds` (900). Lets a positive control plant a fresh orphan and still exercise the kill. |
| `FNO_TEST_OWNED_HOLD_MS` | rs | unclear: crates/fno/src/mux/proto/startup_guard.rs:109 |
| `FNO_TEST_OWNER_BIRTH` | rs | unclear: crates/fno-agent/src/gate/test_run.rs:145 |
| `FNO_TEST_OWNER_PID` | rs | unclear: crates/fno-agent/src/gate/test_run.rs:144 |
| `FNO_TEST_PR_WATCH_LAUNCHCTL` | rs | Test seam: scripts the launchctl steps the `pr-watch refresh` bounce runs (a JSON `[[rc, timed], ...]` consumed in invocation order) so the parity goldens never touch the real tool. |
| `FNO_TEST_PR_WATCH_LAUNCH_AGENTS_DIR` | rs | Test seam: the LaunchAgents dir the `pr-watch status` command reads the plist from, standing in for `$HOME/Library/LaunchAgents` so the parity fixtures pin the plist the way the Python leg's `launch_agents_dir` parameter did. |
| `FNO_TEST_PR_WATCH_LOADED` | rs | Test seam: pins the launchctl load state the `pr-watch status` command reports (`1` loaded, anything else not loaded) so the parity goldens do not depend on the capture machine's own registration. |
| `FNO_TEST_PR_WATCH_TICK_PID` | rs | Test seam: pins the tick-in-flight answer the `pr-watch refresh` command defers on (`0` reads as no tick, a positive pid defers the bounce) so the parity goldens never probe the real launchd. |
| `FNO_TEST_TIMEOUT_SECONDS` | rs | Overrides the suite timeout the native test command passes the bounded owner: crates/fno-agent/src/gate/test_command.rs |
| `FNO_TEST_WEB_AGENT_LAUNCHCTL` | rs | Test seam: scripts the launchctl steps the web-bridge agent's bounce runs (a JSON `[[rc, timed], ...]` consumed in invocation order) so the web_agent tests never touch the real tool. Production code never sets it. |
| `FNO_TEST_WEB_AGENT_LOADED` | rs | Test seam: pins the launchctl load state the web-bridge installer's re-register check reads (`true` loaded, anything else not loaded) so the web_agent tests do not depend on the machine's own registration. Production code never sets it. |
| `FNO_THINK_SPAWN` | rs | Forces the born-with-why /think spawner on or off above `think_spawn.enabled`, below the autonomy master switch; `fno agent admit autonomy status` reports it as the `env` rank. The native test command pins it to 0 in every hermetic child: crates/fno-agent/src/gate/test_env.rs. |
| `FNO_THINK_SPAWN_WAVE0` | rs | unclear: crates/fno-agent/src/backlog/decompose.rs:2382 |
| `FNO_THREAD_TURN_REFRESH_MS` | rs | unclear: crates/fno-agent/src/runtime/codex_thread.rs:105 |
| `FNO_TOUCH_EMIT` | rs | unclear: crates/fno/src/mux/server.rs:10464 |
| `FNO_TRACKER_BACKEND` | rs | Which tracker backend answers the backlog reads and writes; this env tier sits above the `tracker.backend` config key and below the `--tracker-backend` flag. |
| `FNO_TRACKER_GITHUB_REPO` | rs | unclear: crates/fno-agent/src/runtime/tracker/github.rs:113 |
| `FNO_TRACKER_LINEAR_API_KEY` | rs | Linear API key for the linear tracker backend, read once at construction. Every backend op refuses without it, naming this var. Auth rides env only, no config key. |
| `FNO_TRACKER_LINEAR_TEAM` | rs | Linear team key (e.g. ENG) scoping the linear tracker backend's list_open and list_closed_since, the way FNO_TRACKER_GITHUB_REPO scopes github. Without it the listings warn and return empty. |
| `FNO_TURN_MARKER_TTY` | rs | Override sink for the OSC 133 turn markers (a file path in tests); unset, the session-state entry writes the markers to the controlling tty. |
| `FNO_UX_SHOTS` | rs | unclear: crates/fno/src/serve/frame_html.rs:356 |
| `FNO_VERBOSE` | rs | Set to 1 to print non-fatal notes that are quiet by default: the registry provenance heal and the loop-runtime global mirror failure. |
| `FNO_VERIFY_GIT_BIN` | rs | unclear: crates/fno-agent/src/gate/verify_evidence.rs:906 |
| `FNO_WHOAMI_SEAM_CHILD` | rs | Set by the front door on the child it runs for `fno whoami`, so the child takes the plain Python forward instead of the receipt seam (crates/fno/src/cli/whoami_seam.rs). |
| `FNO_WORKER_ADD_DIRS` | rs | Set by the spawn seam to the worker's writable-dir grants (the named state-root and agents-home folders, never the root; the plans dir; the guarded vault slice beside it); the argv builders read it into `--add-dir` pairs (`crates/fno-agent/src/spawn/claude_ask.rs state_dirs_from_env`). |
| `FNO_WORKER_NAME` | rs | The spawned worker's name: the task-grain claim metadata reads it back (crates/fno-agent/src/backlog/task.rs). |
| `FNO_WORKTREE_POLICY` | rs | Overrides the resolved worktree policy from env, above every config layer; the dispatcher sets it to never for a spawn into an undeclared repo, and the evals runner for each fenced worker. |
| `GEMINI_SANDBOX` | rs | unclear: crates/fno-agent/src/spawn/gemini_ask.rs:103 |
| `GEMINI_SESSION_ID` | rs | Gemini's provider session id, used by exact-session loop readiness. |
| `GH_HOST` | rs | gh's host for a literal API path. The merge gate's curl transport answers a `gh api` read only when it is unset or `github.com`; any other host keeps the gh spawn. |
| `GH_TOKEN` | rs | A token env in the process: gh_login reads None so nothing keys a shared row on a token that may be some other account entirely. |
| `GITHUB_ACTIONS` | rs | Folds the smoke step headers into ::group:: in CI: crates/fno-agent/src/gate/test_smoke.rs |
| `GITHUB_EVENT_BEFORE` | rs | The hook-tombstones deletion range on a push to main: crates/fno/src/checks/repo_lint.rs. |
| `GITHUB_TOKEN` | rs | Same as GH_TOKEN for gh_login: presence reads as no machine login, so the keyed rows stay off. |
| `GIT_SSH_VARIANT` | rs | git's own name for the kind of ssh program. It tells whether the program takes the options of OpenSSH (crates/fno-agent/src/spawn/codex_sockets.rs). |
| `GLOBAL_EVENTS_PATH` | rs | unclear: crates/fno-agent/src/runtime/hook/stop.rs:462 |
| `GROK_HOME` | rs | grok's base directory, sessions live under its `sessions` child: crates/fno-agent/src/runtime/grok_store.rs:18 |
| `GROK_SESSION_ID` | rs | fallback session id when a grok Stop payload omits sessionId: crates/fno-agent/src/runtime/hook/stop.rs:150 |
| `HANDOFFS_DIR` | rs | unclear: crates/fno-agent/src/gate/finalize.rs:1495 |
| `HELP_ROUTING_BLESS` | rs | Setting it to 1 rewrites the generated routing page from its renderer; the page-compare test blesses with it. |
| `HOME` | rs | The user's home directory. |
| `HOST` | rs | This machine's name for the join profile header: an agent session names itself through it when set; the hostname fallback follows. |
| `LOCALAPPDATA` | rs | Windows per-user app-data root; the cache class default resolves to `%LOCALAPPDATA%\fno\cache` when set (paths_cli.rs). |
| `LOGNAME` | rs | The login name when `USER` is unset (a launchd daemon); the last fallback of the person (crates/fno-agent/src/runtime/identity.rs:218). |
| `NO_COLOR` | rs | unclear: crates/fno/src/mux/pty.rs:1976 |
| `OPENCODE_CONFIG` | rs | Points the plugin-array audit at one extra OpenCode config file; unset, the audit reads only the standard paths. |
| `OPENCODE_CONFIG_DIR` | rs | Moves OpenCode's config dir; the installer and the doctor's surface report read it. |
| `OPENCODE_DB` | rs | Points the intel fold at one opencode store; unset, every `opencode*.db` in the data dir is read. |
| `OPENROUTER_API_KEY` | rs | OpenRouter API key for `fno config accounts benchmarks refresh`; the refresh refuses without it, naming this var. |
| `OUT_DIR` | rs | unclear: crates/fno-agent/build.rs:51 |
| `PATH` | rs | Executable search path. |
| `PI_CODING_AGENT_DIR` | rs | pi's agent dir; fno installs the extension under it and resolves the session store from it. |
| `PI_CODING_AGENT_SESSION_DIR` | rs | pi's flat session store override; fno matches a session by the file header's cwd. |
| `POSTMORTEMS_DIR` | rs | unclear: crates/fno-agent/src/gate/finalize.rs:2981 |
| `POST_MERGE_NONINTERACTIVE` | rs | Read in crates/fno-agent/src/gate/post_merge/ritual.rs:1483: set to 1, the post-merge ritual runs noninteractive. |
| `PR_WATCH_FIRE_CMD` | rs | Test seam: a program the `pr-watch tick` runs in place of the `fno agent spawn` review fire. |
| `PWD` | rs | unclear: crates/fno-agent/src/spawn/accounts/records.rs:799 |
| `PYTEST_CURRENT_TEST` | rs | unclear: crates/fno/src/events/event_hermetic.rs:66 |
| `REDUCED_MOTION` | rs | A reduced-motion request (`1`/`true`/`yes`/`on`); the mux launch splash then prints its last frame only, once, instead of animating, and a Working row's status glyph stays a still `●` instead of spinning. |
| `RUSTC_WRAPPER` | rs | Cargo's own rustc wrapper. `fno update` sets it to the cargo admission wrapper for its compile fallback, since `cargo install` skips the checkout's `.cargo/config.toml`; a value already set is kept. |
| `SCCACHE_DIR` | rs | Where sccache keeps its compile cache; `fill_sccache_env` pins the fleet cache to `<fno build base>/sccache` when unset and sccache is installed, beside the build-dir shards the same lane sweeps. The footnote rustc wrapper sets the same default for an opted-in build. fno never exports it to a shell rc or harness env, so other Rust projects keep their own cache. |
| `SCCACHE_IDLE_TIMEOUT` | rs | `fill_sccache_env` and the rustc wrapper default this to `0` (never stop on idle): a server that exits on idle mid-build fell compiles back to local rustc under fleet load. A shorter operator-set value survives both defaults. No daemon starts a server. The wrapper's client starts the first one, and a server keeps the idle timeout of the process that started it. |
| `SHELL` | rs | The user's login shell. |
| `SMOKE_CHANGED_RECEIPT` | rs | Overrides the changed-mode receipt path: crates/fno-agent/src/gate/test_changed.rs |
| `SMOKE_FAILURE_RECORD` | rs | Overrides the failure-record path: crates/fno-agent/src/gate/test_smoke.rs |
| `SMOKE_REGISTRY_FILE` | rs | Test seam naming a JSON registry ({"steps": [[name, cwd, cmd], ...]}): crates/fno-agent/src/gate/test_smoke.rs |
| `SSH_AUTH_SOCK` | rs | The socket of the ssh agent, set by the system or by you. A bounded codex worker can use that agent (crates/fno-agent/src/spawn/codex_sockets.rs). |
| `SSH_CONNECTION` | rs | Set by sshd to `client_ip client_port server_ip server_port`. `fno mux serve --observe` names the watcher `user from client_ip` from it. |
| `STATE_FILE` | rs | unclear: crates/fno-agent/src/gate/kill_criteria.rs:57 |
| `TARGET_ABORT_REASON` | rs | unclear: crates/fno-agent/src/runtime/ledger_register.rs:617 |
| `TARGET_ADVISORY` | rs | Init sets it to 1 only with `--advisory` and clears inherited values otherwise. The helper stamps advisory when it reads 1 or the plan declares `gates: advisory`. |
| `TARGET_ALLOW_IN_REVIEW` | rs | Set to 1, it lets follow-up scope on a node that has a PR fork a child node. It never re-runs the parent. |
| `TARGET_CLAIM_TTL` | rs | unclear: crates/fno-agent/src/gate/target_start.rs:1052 |
| `TARGET_INPUT` | rs | unclear: crates/fno-agent/src/gate/target_gates.rs:473 |
| `TARGET_NO_MERGE` | rs | The merge-refusal carrier. The Rust spawn lane (`merge_posture::apply_env_from_message`) arms it when the command carries `--no-merge` and clears it otherwise, so every child it spawns inherits the verdict. A native-lane worker is a pool spare that inherits no launcher env, so the verdict also rides its launch record, and `fno do target init` reads it there. |
| `TARGET_PLAN_PATH` | rs | unclear: crates/fno-agent/src/gate/target_gates.rs:474 |
| `TARGET_SESSION_ID` | rs | Run id a driver pre-assigns its workers; init adopts it verbatim as session id and claim owner, and the decide door matches it against a live claim's `target-session:<id>` holder to say whether this caller holds the node. |
| `TARGET_SIZE` | rs | Size profile the init door hands the writer. The blast read also takes it from the caller's env as an operator pin that a low-blast downgrade must not strip. Read in crates/fno-agent/src/gate/target_init.rs `run`. |
| `TARGET_SUMMARY_PATH` | rs | unclear: crates/fno-agent/src/runtime/ledger_register.rs:584 |
| `TARGET_TRANSCRIPT_ID` | rs | The hook's claude session id under its transcript spelling; the owned-identity gate reads it when CLAUDE_CODE_SESSION_ID is absent. |
| `TARGET_UNATTENDED` | rs | unclear: crates/fno-agent/src/gate/target_orient.rs:329 |
| `TASK_DO_TTL_HOURS` | rs | unclear: crates/fno-agent/src/backlog/graph_store.rs:1046 |
| `TASK_LOCK_TTL_HOURS` | rs | unclear: crates/fno-agent/src/backlog/graph_store.rs:1259 |
| `TERM` | rs | Terminal type; a Rust front terminal capability check reads it. |
| `TERM_PROGRAM` | rs | Names the user's terminal app. The macOS desk toast tells that app, so the alert wears its icon. |
| `TMPDIR` | rs | Temp base (events writer); the session-state entry falls back to it for the runtime pin dir when XDG_RUNTIME_DIR is unset (session_state.rs). |
| `USER` | rs | unclear: crates/fno-agent/src/spawn/accounts/store.rs:280 |
| `USERNAME` | rs | unclear: crates/fno-agent/src/spawn/accounts/store.rs:280 |
| `UV_CACHE_DIR` | rs | Authoritative uv cache directory: the cache root a bounded codex worker is granted as a writable root; set but missing grants nothing (no fallback, uv reads exactly this variable). |
| `UV_PROJECT_ENVIRONMENT` | rs | The venv path an `uv sync` would write; the spawn-door venv guard holds a worktree whose value resolves into the canonical checkout, so a worktree install cannot rewrite the canonical cli venv's scripts. |
| `UV_TOOL_BIN_DIR` | rs | The uv tool bin folder. The hook front looks for the fno binary there after PATH, as hooks/lib/fno-bin.sh did. |
| `UV_TOOL_DIR` | rs | Overrides the dir uv installs tools into; the update census reads it to locate a uv-managed install without exec'ing uv. |
| `VISUAL` | rs | The editor the persona overlay's e edit prefers over `EDITOR`, run in a mux pane beside the page. `vi` when both are unset. |
| `WORKTREE_STATUS_REGISTRY` | rs | Path of the worktree status registry file; tests pin it. Read in crates/fno-agent/src/runtime/worktree/status.rs. |
| `XDG_BIN_HOME` | rs | Where Astral's installer put uv; `fno uninstall` removes a fno-installed uv and uvx there, else from ~/.local/bin. |
| `XDG_CACHE_HOME` | rs | Non-macOS cache class base; the cache home default resolves to `/fno` when set, else `~/.cache/fno` (fno_proto::homes class-home resolver; paths_cli delegates). |
| `XDG_CONFIG_HOME` | rs | Relocates OpenCode's config dir ($XDG_CONFIG_HOME/opencode) ahead of the ~/.config/opencode default; unset reads the default. |
| `XDG_DATA_HOME` | rs | Relocates the XDG data dir where the opencode session store is read and where the update census resolves the uv tool dir default; unset reads ~/.local/share. |
| `XDG_RUNTIME_DIR` | rs | Runtime dir base (mcp sidecar); the session-state entry also parents its 0700 turn-pin rendezvous dir here when set (session_state.rs). |
| `XDG_STATE_HOME` | rs | Roots the sidecar log at `<state-home>/fno/sidecar.log` when set (default `~/.local/state`); read by the lazy-start in `crates/fno-agent/src/runtime/mcp/client.rs` (`state_log_path`). |
| `XPC_SERVICE_NAME` | rs | The launchd job name macOS sets for a process. A name starting `sh.fno.` means the process runs inside an fno launchd job, and the claude supervisor birth guard refuses to start a daemon there (launchd_labels.rs). |
| `ZDOTDIR` | rs | unclear: crates/fno/src/mux/pty.rs:1770 |
| `_FNO_MACHINE_MAIL_LOCK_TIMEOUT` | rs | Machine-mail lane's internal lock-timeout pop: internal dispatch shortens the recipient lock to prove the lane stays internal. Popped after read, a normal caller never sees it. |
