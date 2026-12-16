<!-- style-exception: plan record. Premises carry measured file:line verdicts and Tasks carry the execution checklist; the 80-word mail cap and the sentence caps do not fit a plan document. -->
---
status: ready
node: x-b77e
size: S
title: one shared state-reap families roster feeds predicate, totals, event payload and both renderers
---

# x-b77e: extract the hand-synced state-reap family enumerations into one accessor

The node: the 8-family enumeration of `StateFilesReapSummary` is copied at five sites; a ninth family added to the struct compiles everywhere while silently missing any site not updated, which is exactly how x-cd1e's predicate read 7 of 8 families for weeks. One shared accessor becomes the single roster, and an exhaustive struct destructuring inside it turns "added a field, forgot the roster" into a compile error at one site instead of silent drift at five. The event test asserts all 8 families instead of 4.

## Premises

- P1: The 8-family enumeration is copied at five sites, each listing all 8 families in struct field order. CONFIRMED. Sites: `state_reap_totals` (crates/fno-agent/src/runtime/gc_sweep.rs:4025-4034), the `state_reap_has_failures` predicate (crates/fno-agent/src/runtime/gc_sweep.rs:4283-4292), `state_reap_event_payload` (crates/fno-agent/src/runtime/gc.rs:886-895), the render JSON literal (crates/fno-agent/src/runtime/reap_render.rs:21-30) and the render table loop (crates/fno-agent/src/runtime/reap_render.rs:60-69). All five list expired_claims, plan_locks, agent_locks, announce_cursor_locks, rules_seen_locks, eval_projects, pr_status_cache, claim_tmp, matching struct field order (gc_sweep.rs:343-356). Denominator: `rg -l announce_cursor_locks --type rust` over the repo matched exactly 4 files (gc_sweep.rs, gc.rs, reap_render.rs, gc_sweep_tests.rs); the gc_sweep_tests.rs hits are field accesses inside one functional test, not enumerations. The search matched its own target, hitting all five sites.
- P2: The gc.rs event test spot-checks only 4 of the 8 families. CONFIRMED. The family list at crates/fno-agent/src/runtime/gc.rs:1939-1944 is expired_claims, plan_locks, agent_locks, pr_status_cache; announce_cursor_locks, rules_seen_locks, eval_projects and claim_tmp are absent.
- P3: A ninth family field can be added to `StateFilesReapSummary` without touching any of the five sites, and every site still compiles. CONFIRMED. Each site is an array literal or object literal over named fields; no exhaustiveness check exists. The struct's own `Default` impl (gc_sweep.rs:358-366) is also hand-written but compile-checked (unknown field names are hard errors), so it cannot silently miss.
- P4: Building the event/render families JSON by inserting into a `serde_json::Map` in roster order reproduces today's byte output. CONFIRMED. `serde_json` is built with `preserve_order` (crates/fno-agent/Cargo.toml:50), so Map keys keep insertion order, and the current `json!` literals insert in the same struct order the accessor emits.
- P5: Every site consumes only the family name and the `StateReapFamilySummary`, so one `(name, &family)` accessor can feed all five. CONFIRMED. Totals and the predicate read family fields only (gc_sweep.rs:4036-4044, 4294-4299); the event payload maps name to `state_reap_family_tuple(family)` (gc.rs:887-894); the render JSON serializes the family struct under the name (reap_render.rs:22-29); the table render calls `family_line(name, family)` (reap_render.rs:60-71).

## Unknowns

none: all five sites, the struct, the event test and the serde_json key-order behavior were read this session; the node's cited line numbers were re-verified after the `premise: changed` warning on gc_sweep.rs and all six still point at the described code.

## Routes

Chosen: one accessor `state_reap_families(&StateFilesReapSummary) -> [(&'static str, &StateReapFamilySummary); 8]` in gc_sweep.rs next to the struct, built from an exhaustive destructuring of the struct (no `..`, the four non-family fields bound to `_`). A ninth family field then fails to compile at the accessor, forcing the author through the one roster. The five sites and the event test all read from it. Fixed-size array, no allocation.

Rejected: a `FAMILIES: [&str; 8]` name const beside per-site value lists, two lists that drift again, and the const has no exhaustiveness guard. A trait-object slice of family refs: indirection and a Vec allocation for nothing. Keeping the literals and only extending the test: leaves four of five sites hand-synced; the trap is the copy, not the missing assertion.

## Tasks

### Task 1: the accessor and the two gc_sweep sites

- Add `state_reap_families` in gc_sweep.rs: exhaustive `let StateFilesReapSummary { ..all 8 families.., totals: _, applied: _, dry_run: _, skip_reason: _ } = summary;` returning the 8 `(name, family)` pairs in struct order. Doc comment names it the one roster.
- Rewire `state_reap_totals` to iterate the accessor (gc_sweep.rs:4024-4046).
- Rewire `state_reap_has_failures` to flat_map the accessor (gc_sweep.rs:4281-4300).

### Task 2: the event payload and the renderers

- gc.rs `state_reap_event_payload` (gc.rs:883-905): build a `serde_json::Map` from the accessor, insert in roster order, embed under `"families"`. Output bytes unchanged (P4).
- reap_render.rs `render_state_files_reap`: the JSON arm builds the same map; the table arm iterates the accessor calling `family_line` (reap_render.rs:16-90).

### Task 3: the event test asserts all 8

- gc.rs test at gc.rs:1939: assert the payload's `families` key set equals the roster exactly (ordered comparison; preserve_order makes insertion order the roster order), then assert the 5-tuple shape for all 8 names, replacing the 4-name literal.
- Prove test counts with `rg -c '#\[test\]'` before and after per edited file (gc.rs was 17, gc_sweep_tests.rs 8; the suite is shrink-only at a net cap of 22, so assertions extend existing tests, no new test fns).

### Task 4: validate, docs, review, ship

- `cargo fmt --check`, `bash scripts/ci/check-file-budget.sh`, `fno doctor lint style` on changed markdown. No local build or test (D3323); CI builds and tests.
- `fno do docs surface --diff-base origin/main`; run the docs step when the list is non-empty.
- `/fno:review --comment` on local HEAD in this session; fix findings. Then `/fno:ship pr create` (ready, not draft).
- At green, mail Rose the PR number for the opus frontier review (D3906); run `fno agent loop review-coverage --pr <n> --gh-bin /usr/local/bin/gh`.
