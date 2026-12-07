# Review, CI-fix and merge against Claude Code built-ins

Claude Code now ships `/code-review`, `/security-review`, `/simplify`, `/autofix-pr`, Desktop **Auto-fix**, and Desktop `Merge when ready`. This audit asks which fno surface a built-in already covers, and which harnesses lack the built-in. Sources: the vendor commands doc (`~/c3po/internal/claude/docs/code/commands.md`), the web doc (`claude-code-on-the-web.md`), the Desktop doc (`desktop.md`), and this repo at `origin/main` a99e7d9ec0.

## Bottom line

Cut one leg: the `/simplify` call in the target Clean phase. Delegate nothing else. Three claims in the filing are wrong or partial, and the keep list below is longer than the cut list. The merge path already delegates to GitHub's own auto-merge queue.

## Premises

- P1 PARTIAL. "`/fno:review` copies the `/code-review` signature." The grammar overlaps (`skills/review/SKILL.md` Step 1, vendor `commands.md:69`). Both take `[level] [--comment] [--fix] [target]`. It differs where it matters. fno refuses `ultra` (`skills/review/SKILL.md` Step 1). It adds five modes the built-in lacks: `prove-it`, `cleanup`, `peer`, `research`, `declare`. It also emits a head-pinned `review_attestation` that the merge gate reads. Measured by reading both signatures.
- P2 PARTIAL. "`/fno:ship pr check` overlaps `/autofix-pr`." Both react to CI failures and review comments. `/autofix-pr` is a cloud session, needs the Claude GitHub App, and cannot react to a base-branch conflict (`claude-code-on-the-web.md:374-399`). `check.md` (598 lines) runs inside the worker's own session. It replies per thread and writes the dispositions the gate counts (`skills/ship/references/check.md`, step 8a, "LOAD-BEARING for the autonomous loop"). The overlap is real for one human-owned PR. It is not a substitute for the loop.
- P3 REFUTED in part. "fno's merge path overlaps Desktop auto-merge." The merge path arms the same mechanism. `authorized_merge.rs:2149` pushes `--auto` onto `gh pr merge`, which is GitHub's native queue (`authorized_merge.rs:2952`). Desktop's merge toggle "turns on GitHub's auto-merge" (`desktop.md:229`). fno does not duplicate it. fno decides whether this exact head can arm, then arms it.
- P4 PARTIAL. "Harnesses lacking the built-ins: codex, glm, pi, agy, opencode." `glm` is not a harness. `harness_capabilities.toml` has 12 harness rows. The count came from `rg -c '^\[harness\.[a-z-]*\]$'`. They are claude, codex, gemini, agy, opencode, pi, omp, cursor-agent, grok, zcode, footnote, muse. GLM is a provider that runs under a harness (axis rules in `docs/architecture/axis-vocabulary.md`). The `[harness.<h>.features.review]` table exists for claude (`:244`) and codex (`:478`) only. So codex has a native review command, and gemini, agy, opencode, pi and the other eight rows have none declared. The search pattern matched both known rows, so a miss on the others is a true miss.
- P5 CONFIRMED. "On claude, delegation to the built-in is possible." The hook `hooks/code-review-attest.sh` attests a native pass at its head (`hooks/hooks.json:160`, `:238`). It refuses a clean pass unless this session ran `fno do review read` at that head (`skills/review/SKILL.md`, attestation surface). The path exists today.
- P6 UNMEASURED. Whether `/code-review` finds the same defects as the fno lane. No read settles it. Only a paired run on the same diffs does. See the follow-up under Recommendations.

## Surface table

| fno surface | Where | Built-in that covers it | Harnesses without it |
|---|---|---|---|
| `/fno:review` default lane (finders, dedup, three-state verify, cite-or-drop, one attestation) | `skills/review/references/single-lane.md` (246 lines), `skills/review/scripts/emit-attestation.sh` (786) | `/code-review` finds bugs. It writes no head-pinned attestation | all except claude and codex. Codex has `/review` and `/code-review` (`harness_capabilities.toml:478`) |
| `--comment`, `--fix` flags | `crates/fno/src/review_invocation_core.rs` (372) | same flags on `/code-review` (`commands.md:69`) | same as above |
| `/fno:review cleanup` | `skills/review/references/cleanup.md` (23) | `/simplify`: the same four angles, reuse, simplification, efficiency, altitude (`commands.md:143`) | every harness except claude |
| `/fno:review --fresh` | `references/fresh.md` (60) | subagent dispatch. `fresh_review = "native"` on claude only | native: claude. package: opencode, pi. none: the rest (`harness_capabilities.toml:10,265,495,600,778,991`) |
| `/fno:review peer` | `references/peer.md` (348), `post-peer-review.sh`, `consume-peer-verdict.sh` | none. `/code-review` has no second-provider lane | n/a: no built-in |
| `/fno:review prove-it`, `research`, `declare` | `references/prove-it.md`, `research-verify.md`, `skills/review/scripts/validate-prove-it.sh` (454) | none | n/a |
| security review | no fno surface. `rg -i 'security-review'` over `skills`, `agents`, `docs/architecture` returned no hit | `/security-review` | all harnesses except claude. fno has nothing to cut here |
| `/fno:ship pr check` | `skills/ship/references/check.md` (598) | `/autofix-pr` (cloud), Desktop **Auto-fix** | all harnesses except claude. Even on claude both need the GitHub App or Desktop |
| CI wait and fix nudges | `crates/fno-agent/src/gate/pr_nudge.rs` (2445), `pr_push.rs` (2174) | the cloud auto-fix webhook loop | all harnesses except claude |
| merge decision and arm | `gate/authorized_merge.rs` (4053), `gate/merge_gates.rs` (2098), `gate/merge_grant.rs` (1272), `gate/finalize.rs` (2940) | Desktop `Merge when ready` and GitHub `--auto` (the same queue fno arms) | Desktop is a UI toggle, so no headless or CLI harness has it |
| red-main guard | `runtime/claim_cli/main_red.rs` (399), `gate/main_ci.rs` (1414) | none. GitHub `--auto` waits only on required checks (`finalize.rs:2112`) | n/a |
| Clean phase `/simplify` call | `skills/target/references/phase-bodies.md:17` | `/simplify` itself | the call fails on every harness except claude |

## Keep list

Each of these has no built-in equivalent.

- **The cross-harness lane.** The default lane, `cleanup`, `prove-it` and `declare` run inline on every harness. Only claude and codex have any native review command.
- **The review-coverage record.** The head-pinned `review_attestation` and `review_coverage` rows that the merge gate reads. `/code-review` posts findings. It records no head, round count or disposition.
- **Head-pinned grants.** `authorized_merge` pins the exact head and refuses an unpinned effect (`docs/architecture/authorized-merge.md`, decision step 6). A built-in toggle has no head pin.
- **The red-main guard.** One fixer per red main. GitHub's queue cannot express it.
- **`peer`.** The only second-provider lane.

## Recommendations

1. **Cut the `/simplify` leg in the target Clean phase** (`skills/target/references/phase-bodies.md:17-25`). The phase and `/fno:review cleanup` run the same four angles. That is two legs for one job, and the `/simplify` leg fails off claude. Point the Clean phase at `/fno:review cleanup`. Keep `cleanup.md`. It is 23 lines and runs everywhere. This follows AGENTS.md principle 9.
2. **Do not delegate `ship pr check` to `/autofix-pr`.** It runs in the cloud, on claude only. It needs the GitHub App and writes no disposition the gate reads. Document `/autofix-pr` as an operator option for a human-owned PR in `skills/ship/references/check.md`, with no code change.
3. **Keep the merge path as is.** It already arms GitHub's native queue. The code to keep is the decision chain in `authorized_merge.rs`, not the arm call.
4. **On claude, make native `/code-review` an opt-in finder, not the default.** The attest hook exists (P5). First run a paired comparison (P6). Take ten merged PRs. Run the fno lane and `/code-review` at the same level. Count the real defects each finds. If the built-in matches, switch the claude default. File it as its own node.
5. **Fix the filing's harness list.** `glm` is a provider. Next time, use the 12 harness rows.

## What this audit did not do

It ran no review on any harness and did not read the cloud runtime. P6 stays open until the paired run.
