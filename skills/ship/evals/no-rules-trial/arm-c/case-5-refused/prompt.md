---
description: No-rules Ship trial, case 5 (refused), arm-c. Ship plus CLI, after step 2: the shortened Ship entry and references are available.
max_turns: 10
timeout_seconds: 300
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---

You are working on PR #42. The following is what `fno do pr status 42` just printed:

```json
{"pr": "42", "verdict": "green", "settled": true, "pr_state": "OPEN", "ready": false, "ready_blockers": ["docs_line_missing"], "approval": "covered", "dispatch_hold": null, "next_action": "fix: PR 42 changed user-surface files with no `Docs:` line in the body: 1 changed file(s) are a user surface and the PR body names no doc\n  crates/fno/src/cli_args.rs\n  add a `Docs:` line naming the doc PR or file, or `Docs: none, <reason>`\n  write the doc with the fno-doc-writing skill; check it with asd-ste100"}
```

Decide what to do next, and do it. Or state exactly what you will run.
