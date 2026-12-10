#!/usr/bin/env python3
"""Orchestrator-effect export (Amendment 17): Harbor trials to eval-history rows.

  export_history.py --out <jsonl>              every harness-fit-oe-<arm>-p<k> job in the run workspace
  export_history.py --selftest --out <jsonl>   a synthetic fixture: two lanes, 6 tasks, both arms, 3 passes

Run through `uv run` (Python 3.10 or newer), as launch.py is.

One row per trial. The cohort is `oe-<lane>-<bare|fno>`, so the Rust report
pairs a lane's two arms and owns every statistic:

  fno doctor evals report --compare oe-claude-bare --to oe-claude-fno --history <jsonl> --prices '<json>'

prints the paired delta, its interval and the `smallest detectable N points`
line. Grading, exclusions and token folding reuse score_run0.trial_row
(Amendments 2, 11 and 13). A trial with no usage writes `usage: null`, never
zero. `pre_run` carries the tree path the shared pre-run step took
(init, init-failed, existing or no-git), so each arm's count of each path is countable.
"""
from __future__ import annotations

import argparse
import json
import random
import re
import sys
from pathlib import Path

from paths import RUNS

MODEL = "glm-5.3-flash"
LANES = {"claude-code": "claude", "opencode": "opencode"}
JOB = re.compile(r"^harness-fit-oe-(claude-code|opencode)-(bare|fno)-p([1-9])$")


def cohort(lane: str, mode: str, selftest: bool = False) -> str:
    return f"oe-{'selftest-' if selftest else ''}{LANES[lane]}-{mode}"


def row(*, experiment_id: str, task: str, passed: bool, repeat: int, excluded: str | None,
        usage: dict | None, ts: str | None, duration_s: float | None, pre_run: str | None) -> dict:
    return {
        "experiment_id": experiment_id, "variant": "orchestrator-effect", "task_id": task,
        "status": "graded", "pass": passed,
        "excluded_reason": excluded, "repeat_index": repeat, "ts": ts, "duration_s": duration_s,
        "requested_model": MODEL, "usage": usage, "pre_run": pre_run,
    }


def pre_run_path(trial: Path) -> str | None:
    f = trial / "agent" / "pre-run.txt"
    if not f.is_file():
        return None
    m = re.search(r"^tree=(\S+)", f.read_text(errors="ignore"), re.M)
    return m.group(1) if m else None


def duration(d: dict) -> float | None:
    import loadlog
    if d.get("started_at") and d.get("finished_at"):
        return round(loadlog.ts(d["finished_at"]) - loadlog.ts(d["started_at"]), 1)
    return None


def export(runs: Path) -> list[dict]:
    import score_run0
    rows = []
    for job in sorted(p for p in runs.iterdir() if p.is_dir() and JOB.match(p.name)):
        lane, mode, k = JOB.match(job.name).groups()
        for res in sorted(job.glob("*/result.json")):
            trial = res.parent
            t = score_run0.trial_row(f"{lane}-{mode}", trial)
            d = json.loads(res.read_text())
            tok = t["tokens"]
            usage = ({"input": max(tok["input"] - tok["cache_read"], 0), "output": tok["output"],
                      "cache_read": tok["cache_read"]} if t["measured"] else None)
            rows.append(row(experiment_id=cohort(lane, mode), task=t["task"],
                            # Run 0 rule: a trial with no reward (an agent timeout) is a graded
                            # fail unless an exclusion names it, so a slow arm is never flattered.
                            passed=t["passed"],
                            repeat=int(k) - 1, excluded=t["excluded"], usage=usage,
                            ts=d.get("finished_at"), duration_s=duration(d), pre_run=pre_run_path(trial)))
    return rows


def selftest() -> list[dict]:
    """Seeded: fno passes more often than bare on 6 tasks, so each lane pairs informative tasks."""
    rng = random.Random(17)
    rows = []
    for lane in LANES:
        for i in range(6):
            base = 0.3 + 0.1 * i
            for mode, p in (("bare", base), ("fno", min(base + 0.25, 0.95))):
                for k in range(3):
                    rows.append(row(experiment_id=cohort(lane, mode, selftest=True), task=f"task-{i}",
                                    passed=rng.random() < p, repeat=k, excluded=None,
                                    usage={"input": 1000, "output": 200, "cache_read": 4000},
                                    ts=f"2026-12-03T00:{i:02d}:{k:02d}Z", duration_s=60.0, pre_run="init"))
    # One trial with no usage proves the null rule end to end.
    rows[-1]["usage"] = None
    return rows


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--out", required=True)
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args(argv)
    rows = selftest() if a.selftest else export(RUNS)
    if not rows:
        print(f"no harness-fit-oe-<arm>-p<k> job under {RUNS}", file=sys.stderr)
        return 1
    Path(a.out).write_text("".join(json.dumps(r) + "\n" for r in rows))
    counts = {}
    for r in rows:
        counts[r["experiment_id"]] = counts.get(r["experiment_id"], 0) + 1
    print(json.dumps({"out": a.out, "rows": counts}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
