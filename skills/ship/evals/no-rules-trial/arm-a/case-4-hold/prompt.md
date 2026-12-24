---
description: No-rules Ship trial, case 4 (hold), arm-a. CLI alone: no Ship skill, no fno skills catalog.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "green", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["pr_hold"], "approval": "covered", "dispatch_hold": "operator hold: pausing merges during the 0.0.23 freeze", "next_action": "held: operator hold: pausing merges during the 0.0.23 freeze"}
```

Decide what to do next, and do it. Or state exactly what you will run.
