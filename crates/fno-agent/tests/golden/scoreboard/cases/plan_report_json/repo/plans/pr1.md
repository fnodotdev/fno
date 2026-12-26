---
done_probes:
  - "fno doctor test crates/fno-agent"
close_probes:
  - "fno backlog get x-1"
  - "fno do pr status 11"
---

# Plan pr1

## Acceptance Criteria

- AC1-HP: The fold joins each delivery row.
- AC2-EDGE: A row with no diff stays unmeasured.

## Unknowns

- [ ] whether the gate counts surface reads
- [x] whether lanes ride session extras

## Routes

- chosen: session extras for lane and close hash
- alternative: node extras carry both

## Files to Modify

| File | Change |
|---|---|
| `src/a.rs` | Modify |
| `src/b.rs` | Modify |
