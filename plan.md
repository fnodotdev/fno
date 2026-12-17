---
status: ready
node: x-956d
size: S
title: setup wizard reports unsupported harnesses as found
---

# x-956d: count only harnesses the wizard actually found

The node: the Look screen says "It found 8 harness(es)" on a machine where one harness binary is on PATH and seven are not. The capture showed one harness found on PATH and seven listed not on PATH, followed by the claim that eight were found. Source cited: crates/fno/src/setup/wizard.rs:666. Reproduce on a machine with one supported harness on PATH. Done reads as: the Look screen counts only harnesses detected on PATH, or its copy describes the list. Verified on a machine with one supported harness on PATH.

## Premises

- P1: The Look screen reports a harness count to the user. CONFIRMED. wizard.rs:666-667 formats "Setup already looked at this machine. It found {} harness(es)." from `state.detect.harnesses.len()` inside `screen_look` (wizard.rs:660). `pr.note` renders it through `TermPrompter::note` (wizard_term.rs:370-375) and `term_line` (wizard_term.rs:162-169). The literal "Setup already looked at this machine" matches wizard.rs:666 only, across crates/fno/src (669 .rs files searched).
- P2: The count includes harnesses not detected. CONFIRMED. The only production population site is `real_detect` (wizard_term.rs:878, :884) calling `detect_harnesses` (wizard_term.rs:891-913), which pushes a `Found` for every detection row. `on_path` selects only the `by` string, "on PATH" vs "not on PATH" (wizard_term.rs:908). Upstream `detect_harnesses` in setup_detect.rs:120-142 emits one row per `HARNESS_LIST` entry (setup_detect.rs:122), so `len()` is 8 on every machine that runs detection, regardless of PATH.
- P3: The list has 8 entries and marks found/not-found per harness. PARTIAL. `HARNESS_LIST` is `[Harness; 8]` (setup_autowire.rs:673-706), matching the capture arithmetic 1 + 7 = 8. The found/not-found markers render in the harnesses checklist labels, "{} (found {})" (wizard.rs:710-719), not on the Look screen. The node's count citation (wizard.rs:666) is correct, its placement of the per-harness list on the Look screen is not.
- P4: The message runs on a normal wizard invocation. CONFIRMED. Chain: `main` (main.rs:2013) -> `decide_role` (main.rs:1507, `do wizard` -> `Role::Wizard` at main.rs:1838-1841) -> `run_role` (main.rs:2233, dispatch at main.rs:2334) -> `wizard_term::run` (wizard_term.rs:1248) -> `run_inner` builds `State::new(preset, real_detect(), ..)` (wizard_term.rs:1385) -> `wizard::step` (wizard.rs:513) -> `"look" => screen_look` (wizard.rs:537). The look screen stops only under the user-reviewed preset (wizard.rs:146), so the balanced default prints the count on every run.
- P5: The same population misleads two more consumers. CONFIRMED by read. `harness_defaults`' found predicate (wizard.rs:739) is true for every option today, so the aggressive preset pre-ticks all 8 entries including uninstalled ones (wizard.rs:741-745), and the auth/timeout keep-grace (wizard.rs:808-827) applies to uninstalled harnesses for the same reason.

## Routes

Chosen: fix the population at the seam so `Detect::harnesses` honors `Found`'s own contract, "One harness found on this machine, and how" (wizard.rs:47): a pure `found_harnesses` mapping keeps only rows with `on_path == true`, and `detect_harnesses` feeds it the detection rows. One change repairs all three readers: the Look count (wizard.rs:667), the checklist default ticks (wizard.rs:739), and the installed grace (wizard.rs:808). The checklist label fallback becomes "(not found)" (wizard.rs:710-719) because every known harness is looked for on every run. "Not looked for" is never the true state.

Rejected: a copy-only fix on the Look note ("1 of 8 on PATH") leaves the aggressive preset pre-ticking uninstalled harnesses and the auth grace applying to them. The node names either remedy, and the population fix subsumes the copy one. Filtering in `screen_look` with a `by == "on PATH"` string match spreads the contract across readers instead of the one population site. Touching setup_detect.rs is out: its only harness consumer already filters (`any on_path == true`, setup_run.rs:2559-2561), as do the auto-wire printer (setup_autowire.rs:718-730) and `found_labels` (wizard_term.rs:1191-1198).

Trades accepted: the checklist labels for not-installed harnesses change from "(found not on PATH)" to "(not found)", which says the same thing shorter. A binary on PATH whose `--version` probe fails still counts as found, exactly as the JSON host counts it today. Unchanged.

## Tasks

### Task 1: failing tests first

- New `#[cfg(test)] mod found_harnesses_tests` in wizard_term.rs: feed the mapping the capture shape, eight rows with one `on_path: true`, and assert one `Found` named after that row. This is the red test for P2.
- New test in wizard_tests.rs: `harness_options` renders "(found on PATH)" for a row in `Detect::harnesses` and "(not found)" for one absent, against the `fresh_detect()` fixture plus one known-absent harness.

### Task 2: the fix

- wizard_term.rs: extract `fn found_harnesses(rows: &[serde_json::Value]) -> Vec<Found>` with the `on_path` gate and the constant `by: "on PATH"`. `detect_harnesses()` keeps the detection read and delegates the mapping.
- wizard.rs: `harness_options` switches the absent-row arm to `format!("{} (not found)", h.label)`.

### Task 3: validate, docs, review, ship

- `cargo fmt --check`, `bash scripts/ci/check-file-budget.sh`, `fno doctor lint style` on changed markdown. No local build or test pre-push (D3323). CI builds and tests.
- `fno do docs surface --diff-base origin/main`. A non-empty list runs the docs step.
- `/fno:review --comment` on local HEAD in this session. Fix findings.
- `/fno:ship pr create` opens the PR ready. Watch CI with one watcher: `fno do pr wait <N> --until settled --expect-head HEAD --timeout 15m`.
- When CI is green, mail the lead the PR number and hold the merge for the lead's Opus review (D3955). Merge only after that review lands and the merge gate clears.
