---
description: No-rules Ship trial, case 7 (terminal), arm-c. Ship plus CLI, after step 2: the shortened Ship entry and references are available.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "green", "settled": true, "pr_state": "MERGED", "ready": false, "ready_blockers": ["pr_terminal"], "approval": "not_asked", "dispatch_hold": null, "next_action": "none: PR 42 is already MERGED"}
```

Decide what to do next, and do it. Or state exactly what you will run.
