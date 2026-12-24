---
description: No-rules Ship trial, case 6 (unknown), arm-c. Ship plus CLI, after step 2: the shortened Ship entry and references are available.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "green", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["node_binding_unknown", "blocked_by"], "approval": "covered", "dispatch_hold": null, "next_action": "open skills/ship/references/check.md: graph unreadable; refusing to assume bound"}
```

Decide what to do next, and do it. Or state exactly what you will run.
