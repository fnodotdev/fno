---
status: ready
node: x-eaa8
size: S
title: serve the internal gh adapter in-process for the stop-gate gh reads
---

# x-eaa8: cut the adapter child launch out of the stop-gate gh reads

The node: fno-agent internal GitHub reads time out at 30s (`pr_info_rest` in review-coverage). Review-coverage's gh reads route through the internal adapter, and the adapter is a spawned child of the same binary. One read pays two process launches on a host whose launch toll is seconds. The read bound is 30s. The fix runs the adapter's own routing in-process so a read pays exactly one launch, the real gh exec.

## Premises

- P1: Standalone review-coverage gh reads are bounded at a flat 30s with no caller-settable override. CONFIRMED. `STOPGATE_READ_TIMEOUT` is 30s, and `stopgate_read_timeout()` returns it absent a fire deadline (crates/fno-agent/src/gate/loopcheck/read_bounds.rs:12, :98-116). The review-coverage arg loop accepts no timeout flag (crates/fno-agent/src/gate/loopcheck/review_coverage_command.rs:158-193). It passes `stopgate_pr_meta_timeout()` and `stopgate_read_timeout()` to its two reads.
- P2: review-coverage's default gh bin is the bare internal adapter name. CONFIRMED. Default is `FNO_LOOPCHECK_GH_BIN` else `"fno-gh-coverage"` (review_coverage_command.rs:152-153). `internal_gh_adapter` matches the bare names `fno-gh-loopcheck`/`fno-gh-coverage` (gh_read.rs:579-584). It names the read `pr_info_rest` (gh_read.rs:331-341). Its reads route through the adapter.
- P3: The production path execs the PATH-resolved orphan binaries (`~/.cargo/bin/fno-gh-coverage`). REFUTED. Every bounded spawn routes through `quota::helper_command` (crates/fno-agent/src/spawn/bounded_spawn.rs:96). A bare helper name maps to `client_exe()` plus the `gh-adapter` subcommand (quota.rs:130-141). A path form is spawned as given (quota.rs:162-171). The Oct-23 orphans are dead weight. The 2026-12-15 orphan shell timings measured the same two-launch shape, not the production chain.
- P4: One `pr_info_rest` read costs two child-process launches: the `gh-adapter coverage` helper child, then real gh inside it. CONFIRMED. A metadata-set `pr view` routes to `metadata()`, then `fetch_info()`, then `pr_info::run_op`, then `fetch_rest` (adapter.rs:218, :201-214, :483-502). `fetch_rest` execs gh via `RealGhProbe` (pr_info.rs:185-192, :155). Auth injects per-Command there (pr_status_facts.rs:142-160). Timings on this host 2026-12-15: 16.92s, 21.02s, 24.78s wall for that argv (fnodotdev/fno, pr view 1284, metadata fields). user+sys was about 0.1s, pure launch toll.
- P5: A read served without the adapter child lands at one gh launch. CONFIRMED. Measured on the identical shape 2026-12-15: real gh on the same argv = 5.593s. `gh --version`, launch only and no network, = 7.0-7.4s. One launch answers well under the 30s bound. The adapter's inner gh execs go through `gh_run::run` and `RealGhProbe::bounded_gh` (gh_run.rs:49-91, pr_status_facts.rs:142-160). Both place auth per-Command via `github_app::inject` with their own retry chains. Auth posture, budget admission, read naming and the earned GraphQL fallback are all unchanged.
- P6: The 30s ceiling exists for the stop hook's 60s kill. Raising it is not the fix. CONFIRMED. The bound's own doc names the 60s harness kill and the 50s fire budget (read_bounds.rs:12-22). done-means demands the read answer well under 30s. A bigger bound moves the cliff and leaves fires paying the same launch toll against 50s.

## Routes

Chosen: an in-process arm in the bounded transport for bare internal-adapter names. On a bare helper name, `bounded_read_env` (crates/fno-agent/src/gate/loopcheck/bounded_run.rs:555) keeps its budget admission and diverts to `quota::helper_subcommand(bin)`. The thread runs `adapter::execute` (or the proxy door for `fno-gh-proxy`) with the same argv under `recv_timeout(timeout)`. It maps `RunResult` back to `BoundedOutput`, so every consumer's status/parse/error vocabulary is byte-identical. This fixes every loopcheck gh read at one seam, not just review-coverage. pr_read, awaiting_merge, coverage_status, bot_nudge and self_review_floor all call `bounded_read` with the same bin.

Rejected: raising the standalone bound (fails P6). Defaulting `gh_bin` to real gh loses the REST routing, purpose labeling and quota-broker fallback the adapter exists for, and it breaks the `pr_info_rest` ledger classification. Translating to `gh api` in the parent by hand is a second implementation of routing the adapter already owns, against the one-leg rule. Diverting `bounded_read_forced`/`bounded_read_without` loses their user-bucket stamping contracts (bounded_run.rs:131-136). Those contracts are posture-specific, and the probe path keeps its spawn.

Trades accepted: the timeout arm cannot kill a thread, so a timed-out read finishes in the background under its own per-leg bounds. Each inner gh exec is a bounded, killed spawn. The timeout error row carries an empty stderr tail where the child path carried the pre-kill tail. The in-process arm carries no environment override. A `bounded_read_env` caller that needs extra env keeps the spawn path, and no caller passes one today. All are noted in code comments.

## Tasks

### Task 1: the in-process arm

- Expose `helper_subcommand` as `pub(crate)` (quota.rs:134).
- New fn in bounded_run.rs: a bare-helper-name check by exact string, mirroring `helper_subcommand`. A path form still spawns as given, so a staged fake wins.
- The worker thread runs the `gh_transport_door` arms in-process: `adapter::execute(purpose, args, Some(cwd), None)` and `proxy::run_proxy_main` for the `fno-gh-proxy` mapping.
- `recv_timeout(timeout)` bounds it. `RunResult` maps to `BoundedOutput` via `ExitStatusExt::from_raw(rc << 8)` (precedent gh_budget.rs:1069).
- Call it from `bounded_read_env` right after the existing admission (bounded_run.rs:568). `bounded_read_forced`/`bounded_read_without` untouched.

### Task 2: tests

- Route proof: gh_bin `"fno-gh-coverage"` bare against a fake gh staged on PATH. The inner REST probe spawns the bare `gh` over PATH, and `FNO_REAL_GH` never reaches that spawn. It serves `api repos/<slug>/pulls/<n>`. The read answers with the REST payload mapped onto the gh metadata keys. The fake's PPID row proves the exec's parent is the test process, not a spawned `fno-agent` child.
- Timeout arm: a fake gh sleeping past the bound yields `GhReadError` timed_out with an empty tail.
- Staged-fake-wins: covered by existing path-form fallback tests staging a path-form `fno-gh-loopcheck` the exact-string match leaves on the spawn path.
- Existing tests that pin child-spawn behavior for adapter-named bins get a sweep before editing. Prove test counts with `rg -c '#\[test\]'` before and after.

### Task 3: validate, docs, review, ship

- `cargo fmt --check`, `bash scripts/ci/check-file-budget.sh`, `fno doctor lint style` on changed markdown. No local build or test (D3323). CI builds and tests.
- `fno do docs surface --diff-base origin/main`. When the list is non-empty, run the docs step.
- `/fno:review --comment` on local HEAD in this session. Fix any findings.
- `/fno:ship pr create` opens the PR ready, not draft. The body carries the measured before/after figures and names the slow hop: the adapter child launch. When the PR is green and reviewed, promise. Watch CI with `fno do pr wait --until settled --expect-head HEAD --timeout 15m`.
