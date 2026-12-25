---
created: 2026-11-08T21:36
updated: 2026-11-08T21:36
audience: user
feature: merge-warnings
---

# Read merge warnings

Learn how to separate merge permission from review and CI evidence. Allow about two minutes to read status, plus any time needed to resolve a real code failure. You need an existing PR and access to its repository.

## Quick start

1. Read `fno do pr status <pr-number>`. Replace `<pr-number>` with the PR number. `verdict` describes CI. `ready` describes the current merge decision.
2. Read `merge_decision.warnings`. Missing looks, an unreadable review record and pending or unreadable CI are evidence. They do not independently veto a merge.
3. Read `ready_blockers`. Resolve real code failures, unfinished reviews and explicit authority holds. If you have merge authority and the decision allows it, use `fno do pr merge <pr-number>`.

## Respect an explicit stop

A user's decline of a named PR head remains a hold at that head. Status reports `visual_declined`. When a new head is pushed, the old decline remains evidence but does not hold that new head. Explicit PR holds, freezes, merge-consent settings and head pins remain enforced.

## Read the architect judgment

When merge or arm needs a judgment for the current head, the final architect pass runs by default. `architect_misses_plan` names an unmet acceptance criterion. `architect_off_vision` names a project conflict. `architect_plan_missing` names a bound plan absent from its recorded path and from the project's plans folder. Each holds the merge. Fix the change, restore the plan, or use a user-authorized grant for that exact head.

Status only reads the stored judgment. `architect_not_run` and `architect_unavailable` are warnings. `architect_plan_missing` holds like the other two judgment codes. To disable the pass, set `merge.architect.enabled` to `false` in your configuration.

## Merge time and another running flow

The merge receipt names the stages and the slow steps inside `decide`. The flow ceiling counts active work. Lock waiting and the architect reader have separate bounds. The reader runs with the repository merge lock released, and the flow checks current gates again before the merge.

If another merge flow already owns this PR, the command answers `held` with exit 2 and names its pid. Wait for that flow to finish before trying again.

## Troubleshooting

### CI is pending but the merge decision is ready

The two fields answer different questions. A pending or unknown CI verdict remains visible and never becomes a false green. The native merge decision can allow the action while that evidence is pending. GitHub can still enforce its own required checks.

### A look is missing

The missing look produces warning evidence. It does not cancel CI or automatically file another approval question. Screenshots and design critiques remain useful for the work and for any explicit user request.

An asked look is different. When an open question page names the PR in its title and carries its screens, the user was asked and has not answered. The merge decision then reads the hold `visual_look_pending`, which names the question. If the user answers, or the page closes as stale, the hold clears. It never cancels CI. The hold applies in every repo, with or without `merge.visual_paint_paths`.

### The review is not finished

`review_coverage_uncovered` means the record does not cover the code that merges. `review_in_flight` means a review of that code still runs. The reason names the one command that clears the hold. A PR that changes only documentation needs no review.

### A warning appears beside a refusal

Read the refusal separately. A warning never clears a user's hold, grants missing merge authority or authorizes a different head.

## Quick reference

| Field | Meaning |
|---|---|
| `verdict` | The CI result, including pending and unknown reads |
| `ready` | Whether the native merge decision currently allows the action |
| `warnings` | Evidence that does not independently veto merging |
| `ready_blockers` | Retained code, authority or integrity reasons |
