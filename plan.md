---
status: ready
node: x-eaa8
size: S
title: serve the internal gh adapter in-process for the stop-gate gh reads
---

# x-eaa8: cut the adapter child launch out of the stop-gate gh reads

The node: fno-agent internal GitHub reads time out at 30s (`pr_info_rest` in review-coverage). Review-coverage's gh reads route through the internal adapter, and the adapter is a spawned child of the same binary. One read pays two process launches on a host whose launch toll is seconds; the read bound is 30s. The fix runs the adapter's own routing in-process so a read pays exactly one launch, the real gh exec.

## Premises

- P1: Standalone review-coverage gh reads are bounded at a flat 30s with no caller-settable override. CONFIRMED. `STOPGATE_READ_TIMEOUT` is 30s and `stopgate_read_timeout()` returns it whenever no fire deadline is stamped (crates/fno-agent/src/gate/loopcheck/read_bounds.rs:12, :98-116); the review-coverage arg loop accepts no timeout flag (crates/fno-agent/src/gate/loopcheck/review_coverage_command.rs:158-193) and passes `stopgate_pr_meta_timeout()`/`stopgate_read_timeout()` to its two reads.
- P2: review-coverage's default gh bin is the bare internal adapter name, so its reads route through the adapter and are named `pr_info_rest`. CONFIRMED. Default is `FNO_LOOPCHECK_GH_BIN` else `"fno-gh-coverage"` (review_coverage_command.rs:152-153); `internal_gh_adapter` matches the bare names `fno-gh-loopcheck`/`fno-gh-coverage` (gh_read.rs:579-584) and names the read `pr_info_rest` (gh_read.rs:331-341).
- P3: The production path execs the PATH-resolved orphan binaries (`~/.cargo/bin/fno-gh-coverage`). REFUTED. Every bounded spawn routes through `quota::helper_command` (crates/fno-agent/src/spawn/bounded_spawn.rs:96), and a bare helper name maps to `client_exe()` plus the `gh-adapter` subcommand while a path is spawned as given (crates/fno-agent/src/gate/pr_status/quota.rs:130-141, :162-171). The Oct-23 orphans are dead weight; the 2026-12-15 orphan shell timings measured the same two-launch shape, not the production chain.
- P4: One `pr_info_rest` read costs two child-process launches: `fno-agent gh-adapter coverage`, then real gh inside it. CONFIRMED. The adapter routes a metadata-set `pr view` to `metadata()` then `fetch_info()` then `pr_info::run_op` then `fetch_rest`, which execs gh via `RealGhProbe` (adapter.rs:218, :201-214, :483-502; pr_info.rs:185-192, :155; pr_status_facts.rs:142-160). Timed on this host 2026-12-15: `fno-agent gh-adapter coverage pr view 1284 --repo fnodotdev/fno --json state,number,headRefName,headRefOid,mergeable,mergeStateStatus,baseRefName,author` = 16.92s / 21.02s / 24.78s wall with user+sys about 0.1s (pure launch toll).
- P5: A read served without the adapter child lands at one gh launch and answers well under the 30s bound. CONFIRMED by measurement of the identical shape: real gh on the same argv = 5.593s; `gh --version` (launch only, no network) = 7.0-7.4s. The in-process arm produces exactly this shape: the adapter's inner gh execs go through `gh_run::run`/`RealGhProbe::bounded_gh`, both of which place auth per-Command via `github_app::inject` with their own retry chains (gh_run.rs:49-91; pr_status_facts.rs:142-160), so auth posture, budget admission, read naming and the earned GraphQL fallback are all unchanged.
- P6: The 30s ceiling exists for the stop hook's 60s kill, and raising it is not the fix. CONFIRMED. The bound's own doc names the 60s harness kill and the 50s fire budget (read_bounds.rs:12-22). done-means demands the read answer well under 30s; a bigger bound moves the cliff and leaves fires paying the same launch toll against 50s.

## Routes

Chosen: an in-process arm in the bounded transport for bare internal-adapter names. `bounded_read_env` (crates/fno-agent/src/gate/loopcheck/bounded_run.rs:555) keeps its budget admission, then diverts to `quota::helper_subcommand(bin)` when the bin is a bare helper name: the thread runs `adapter::execute` (or the proxy door for `fno-gh-proxy`) with the same argv, under `recv_timeout(timeout)`, and maps `RunResult` back to `BoundedOutput` so every consumer's status/parse/error vocabulary is byte-identical. This fixes every loopcheck gh read at one seam (pr_read, awaiting_merge, coverage_status, bot_nudge, self_review_floor all call `bounded_read` with the same bin), not just review-coverage.

Rejected: raising the standalone bound (fails P6); defaulting `gh_bin` to real gh (loses the REST routing, purpose labeling and quota-broker fallback the adapter exists for, and breaks the `pr_info_rest` ledger classification); translating to `gh api` in the parent by hand (a second implementation of routing the adapter already owns, against the one-leg rule); diverting `bounded_read_forced`/`bounded_read_without` (their user-bucket stamping contracts, bounded_run.rs:131-136, are posture-specific and the probe path keeps its spawn).

Trades accepted: the timeout arm cannot kill a thread, so a timed-out in-process read finishes in the background under its own per-leg bounds (each inner gh exec is a bounded, killed spawn); the timeout error row carries an empty stderr tail where the child path carried the pre-kill tail. Both are noted in code comments.

## Tasks

### Task 1: the in-process arm

- Expose `helper_subcommand` as `pub(crate)` (quota.rs:134).
- New fn in bounded_run.rs: bare-helper-name check (exact-string match, mirroring `helper_subcommand`, so a path form still spawns as given and a staged fake still wins), worker thread running the `gh_transport_door` arms in-process (`adapter::execute(purpose, args, Some(cwd), None)`; `proxy::run_proxy_main` for the `fno-gh-proxy` mapping), `recv_timeout(timeout)`, `RunResult` to `BoundedOutput` via `ExitStatusExt::from_raw(rc << 8)` (precedent gh_budget.rs:1069).
- Call it from `bounded_read_env` right after the existing admission (bounded_run.rs:568). `bounded_read_forced`/`bounded_read_without` untouched.

### Task 2: tests

- Route proof: gh_bin `"fno-gh-coverage"` bare against a fake gh on PATH serving `api repos/<slug>/pulls/<n>`; the read answers and the fake's sentinel shows the `api` shape (the metadata route), proving the adapter logic ran in-process.
- Timeout arm: a fake gh sleeping past the bound yields `GhReadError` timed_out.
- Staged-fake-wins: a path-form `.../fno-gh-coverage` is spawned as given (guard the exact-string condition).
- Existing tests that pin child-spawn behavior for adapter-named bins: sweep before editing; prove test counts with `rg -c '#\[test\]'` before and after.

### Task 3: validate, docs, review, ship

- `cargo fmt --check`, `bash scripts/ci/check-file-budget.sh`, `fno doctor lint style` on changed markdown. No local build or test (D3323); CI builds and tests.
- `fno do docs surface --diff-base origin/main`; run the docs step if non-empty.
- `/fno:review --comment` on local HEAD in this session; fix findings.
- `/fno:ship pr create` (ready, not draft); body carries the measured before/after figures and names the slow hop: the adapter child launch. Watch CI with `fno do pr wait --until settled --expect-head HEAD --timeout 15m`; promise when green and reviewed.
