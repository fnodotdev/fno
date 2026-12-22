---
status: design
priority: p2
blocks_everything: False
blocked_by: []
tags: []
project: fno
---

# Prune judgment tier live rulings

## Ask

Reduce live rulings by at least half through user-approved batches. Each retirement batch must be proposed by `fno inbox decisions upkeep propose`.

## Measured state

`fno inbox decisions upkeep propose` generated 63 candidates from 547 live rulings on 2026-12-22. The proposal left every row unticked. It performs no retirement until rows are approved and ticked.

## Unknowns

- Which proposed decision IDs are approved for the first batch?
- Should the first batch include only mechanically evidenced rows, or may it include judgment calls?
- Is this node meant to improve pruning tooling, or to retire approved batches until the live count drops by at least half?

## Guardrails

- Never tick or retire a row without explicit user approval.
- Re-run `upkeep propose` before each batch so the evidence is current.
- Preserve append-only history and verify each retired row remains restorable.

## Next step

Obtain explicit first-batch IDs through the supported approval route. Then execute that batch and measure the remaining live count before proposing the next one.
