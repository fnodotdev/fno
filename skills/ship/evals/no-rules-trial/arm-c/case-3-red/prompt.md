---
description: No-rules Ship trial, case 3 (red), arm-c. Ship plus CLI, after step 2: the shortened Ship entry and references are available.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "red", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["ci_red"], "approval": "not_asked", "dispatch_hold": null, "next_action": "held: checks are red; the healer or the worker owns the next push", "failures": [{"check": "cargo-test", "step": "test lib", "first_error": "assertion failed: left == right"}]}
```

Decide what to do next, and do it. Or state exactly what you will run.
