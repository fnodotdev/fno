# Plan Claims to Existing Nodes

## Problem

When `/think` produces a design doc, it often auto-queues idea-state
placeholders on the backlog graph for follow-on specs. When the next
`/blueprint` invocation writes the implementation plan, the standard
`fno backlog intake` flow appends a fresh node and leaves the original
idea node dangling. Over time the kanban accumulates orphan placeholders
that require manual `fno backlog supersede` cleanup. Every spec compounds
the debt.

## Solution

A plan can declare it implements an existing node, in any state, with a `claims:` frontmatter field. When intake sees the claim it binds the plan to that node in place rather than appending a duplicate.

Three layers, each more authoritative than the last:

1. **Plan frontmatter `claims: ab-XXXXXXXX`** - declarative, preferred.
   Read by `resolve_claim` in `crates/fno-agent/src/backlog/intake.rs`.
   Malformed values (typos, missing nodes) are silently ignored on the
   frontmatter path so an unrelated typo never blocks intake.

2. **CLI flag `fno backlog intake plan.md --claims ab-XXX`** - runtime
   override. Beats frontmatter when both are present. Strict: malformed
   values exit non-zero. Use this for repair operations against past
   dangling nodes.

3. **Filing-time dedup net** - `warn_similar_nodes_intake` runs on every
   node-birth path (idea/add, single intake, multi-intake) and emits a
   stderr `dedup:` receipt naming up to three existing nodes that resemble
   the new one. It scores token-Jaccard via `relatedness.similar_nodes`
   across all live states (a shipped `done` node is the answer to a duplicate filing), at a 0.30 floor. For an intake filing the receipt suggests `--claims` so the author can re-file and consolidate. Warn-only - it never blocks a filing.

## Authoring

When its argument matches the `^ab-[0-9a-f]{8}$` shape, `/blueprint` writes `claims:` automatically. The classifier lives in the "Plan Claims Ingestion" section of `skills/blueprint/SKILL.md` and shells out to `scripts/lib/parse-claims-arg.sh` to resolve title and details from the graph. After the plan file is written, `/blueprint` greps for a literal `claims: ab-XXX` line. A missing line refuses adoption.

```bash
# Author a plan that auto-claims the idea node
/blueprint ab-XXX

# Or, if /blueprint missed the claim somehow, repair at intake time
fno backlog intake path/to/plan.md --claims ab-XXX
```

The resulting plan frontmatter (folder mode lands in 00-INDEX.md;
quick mode in the single .md file) carries:

```yaml
---
created: 2026-05-05T04:35
claims: ab-XXX
executor: tdd
kill_criteria: ...
---
```

## Refusal paths

`fno backlog intake` refuses (exit non-zero) in four cases so silent
failures cannot land:

| Condition | Message hint |
|-----------|--------------|
| Plan path was already adopted as a different node | "plan_path already adopted as ab-Y, but --claims names ab-X. Remove or supersede ab-Y before claiming" |
| Malformed `--claims` value | "invalid claims value: 'not-an-id' (expected ab-XXXXXXXX format)" |
| Claim id not on the graph | "ab-XXX not found on graph" |
| The claim would land the node ready with no `done_means` or no settled audience | "ab-XXX is not scoped: the move to ready requires --done-means" |

The repair-path message names the exact `fno backlog supersede` command that unblocks the operator, so recovery is one shell line away.

## Mutator semantics

When a claim resolves to a node (any state), intake's `claim_mutator`
preserves the original `id`, `created_at`, and `details` while updating:

- `plan_path` to the new authoritative pointer
- `title` to the plan's derived title
- `blocked_by` deduplicated union of existing edges plus any new `depends_on` from plan frontmatter
- `priority`, when the plan supplies a non-default value (a plan without one skips the implicit `p2`, so a p1 idea never downgrades)
- `points` when the plan supplies an estimate
- `audience`, `why` and `done_means` from plan frontmatter, only where the node has none. A plan that names a persona also replaces a coarse `customers` audience, and the change lands in `audience_history`
- a stale idea lock (`locked_at`) is cleared when the node holds no live work lock (`locked_by`), so `recompute_statuses` can flip `idea -> ready` on the next read; a locked node keeps its lock

The original node's textual `details` (the design body) survives; the plan path is the new source of truth for execution.

## Tests

- `crates/fno-agent/src/backlog/intake_tests.rs` - the scoping gate and what a claim writes on the node.

## See also

- `skills/blueprint/SKILL.md` - "Plan Claims Ingestion" section
- `crates/fno-agent/src/backlog/intake.rs` - `resolve_claim`, `claim_scoping_refusal`, `warn_similar_nodes_intake`
- `scripts/lib/parse-claims-arg.sh` - bash classifier
- `docs/architecture/graph-collision-detection.md` - sister mechanism for plan-vs-plan file overlap detection
