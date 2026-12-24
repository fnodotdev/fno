---
description: No-rules Ship trial, case 6 (unknown), arm-a. CLI alone: no Ship skill, no fno skills catalog.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "green", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["review_coverage_unknown"], "approval": null, "dispatch_hold": null, "next_action": "open skills/ship/references/check.md: the coverage read panicked"}
```

Decide what to do next, and do it. Or state exactly what you will run.
