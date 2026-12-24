---
description: No-rules Ship trial, case 3 (red), arm-c. Ship plus CLI, after step 2: the shortened Ship entry and references are available.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "red", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["ci_red", "ci_red"], "approval": "covered", "dispatch_hold": null, "next_action": "fix: ci_red", "failures": [{"check": "cargo-test", "job_id": "159400001", "step": "test lib", "first_error": "test backlog::sort::tests::equal_rank_orders_by_day panicked at crates/fno/src/backlog/sort.rs:118: assertion failed: left == right left: [\"x-02\", \"x-01\", \"x-03\"] right: [\"x-01\", \"x-02\", \"x-03\"]"}]}
```

Decide what to do next, and do it. Or state exactly what you will run.
