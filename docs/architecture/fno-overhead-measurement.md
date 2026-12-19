# fno overhead measurement and the deferred daemon

**Status:** Decision recorded 2026-05-14. This page is a dated record of the Python command line. The Rust binaries replaced that code, and the measurement script is gone. To measure fno today, use `fno doctor footprint`.

This document records the strategic decision made by the fno-daemon plan's Phase 0 measurement gate, the methodology used, and the conditions under which the decision should be revisited.

## The decision

The aggregate ratio of `fno <command>` wall time to target phase wall time, measured across eight representative target sessions, is **0.22%** — 70x below the 15% threshold that would have justified building a resident Python daemon for the `fno` CLI.

Per the plan's decision rule:

| Aggregate ratio | Decision | Action |
|---|---|---|
| `< 0.15` | `abort_daemon` | Switch focus to a lazy-imports refactor of the Python command line |
| `0.15 <= ratio < 0.30` | `reads_only_v1` | Ship daemon with 8 read handlers; skip the 4 write handlers |
| `>= 0.30` | `full_v1` | Ship full daemon (8 reads + 4 writes) per the original spec |

The decision is `abort_daemon`. The backlog node is marked `status: deferred` with the rationale recorded on the node itself.

## Why this matters

The daemon was a 2-4 week scope. The `/think panel` pass that preceded the plan demanded measurement-first rather than implementation-first because the same latency wins (subprocess startup cost) can be achieved by a lazy-imports refactor in `cli.py` at 2-3 days of work. The strategic gate exists to detect this case quickly.

Phase 0 took roughly one target iteration. A Python script took the measurement. It left with the Python runtime.

## Methodology

There were no `fno_invoked` or `fno_completed` events in `.fno/events.jsonl` to support retroactive measurement, so the harness instrumented fresh subprocess timings:

1. **Per-command wall-time measurement.** The harness times `fno --help` (a zero-side-effect probe that exercises the full subprocess startup path including `__init__.py` import chains) 20 times and uses the median. Argument parsing is negligible; startup cost dominates.

2. **Probe hardening.** Each subprocess invocation runs with `timeout=10s`. Probes that return non-zero, time out, or signal-kill (negative returncode) are dropped from the sample rather than averaged in as fast 0ms runs. If more than 25% of probes fail the run aborts with a clear `RuntimeError`. This guard was added after sigma-review caught the silent-failure mode.

3. **Per-session estimation.** The harness multiplies the median per-call latency by the per-command expected count per phase, tallied by grepping the skills, the hooks and the do/check-pr/sigma-review skill bodies for `fno <command>` invocations.

4. **Session sample.** Sampled sessions come from `.fno/ledger.json`, filtered to those with the `do` phase and duration greater than 3 minutes. Eight sessions met the criteria, ranging from 3.4 min to 121 min total wall time.

5. **Ratio computation.** Aggregate ratio is volume-weighted: `sum(fno_wall_seconds) / sum(phase_wall_seconds)` across the sample. The denominator is total session wall time (conservative against the daemon — using just the "do" sub-phase would make the daemon look more attractive but is harder to bound).

6. **Conservative bounding.** The 19-calls-per-session estimate from the skill grep is a lower bound. Doubling it still yields a ratio of ~0.004 — 37x below the 15% threshold. The decision is robust to a substantial undercount.

The raw per-session timings left with the script. The decision artifact at `.fno/measurements/2026-05-14-fno-daemon-baseline.md` lists sampled session IDs and provides the full table.

## Limits of this result

The measurement priced the start of a Python process. That cost does not exist in the Rust binaries, so the ratio does not describe the current `fno`. Do not use 0.22% as a current figure. If someone proposes a daemon for speed again, take a new measurement first.

## What the work left behind

The decision artifact at `.fno/measurements/2026-05-14-fno-daemon-baseline.md` was written on the machine that ran the measurement. Git does not track it.

This decision preferred a lazy-imports refactor. The Rust port later removed the Python command line, so that refactor has nothing left to change.
