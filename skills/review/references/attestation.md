<!-- style-exception: this text moved here unchanged from the Review entry file. A rewrite in the same change would hide whether a loss came from the move or from new words. -->

# Attestations in detail

Open this when a gate still lacks its attestation, a hook did not emit one, or the session that owned the PR is gone.

## The attestation surface (config.review.reviewers producers)

`peer`, `code-review`, and `declare` are local review producers. Each emits the SAME head-pinned `review_attestation` event via `scripts/emit-attestation.sh <reviewer>` on a pass - the single producer surface loop-check reads:

- **the fno lane** (the default) emits `code-review` through the lane's emit step ([single-lane.md](single-lane.md)). The verdict reads `pass` only on zero blocking findings from `fno do review classify`. `fail` carries the classified record. One contract, one emit path, no hook-availability dependency. A `--fresh` round ([fresh.md](fresh.md)) emits through the same step with `reviewer_context=fresh` and `execution_context=fork`, still emitted by the building session.
- **peer** emits `peer` only after `consume-peer-verdict.sh` validates an explicit clean cross-model verdict with zero blocking findings.
- **code-review** is the gate entry the fno lane satisfies above.
  - Run `/fno:review` on the final HEAD. Its emit step produces the attestation on every harness without hook support.
  - `/code-review` on Claude and `/review` on Codex remain the user's choice.
  - `hooks/code-review-attest.sh` classifies native review findings and emits on either outcome. Claude triggers include `PostToolUse(ReportFindings)` and Skill-tool `SubagentStop`.
  - Codex triggers on a `Stop` payload with a readable structured completion. Both hooks require an object-valued findings array equal to `[]`.
  - Either hook's clean pass is refused at emit unless this session ran `fno do review read` at that head. Run it before the native review, or a clean pass will not attest.
  - The Codex attester runs before `target-stop-hook.sh`. No second step is needed.
  - If the lane is unavailable or a clean review's hook failed, recover with `skills/review/scripts/emit-attestation.sh code-review`. Run it as one plain command, never inside a `cd`, `&&`, or `echo` wrapper, and `--repo-root` names another checkout. Confirm the attestation before promising.
  - Never use recovery to attest over findings.
  - A separate session can emit the same label. Its origin is `other_session`, not `self_attested`. See the attestation-origin section in the review-lanes architecture doc.
  - User decision bars spawning a reviewer session. It costs a lane and adds only another session ID. Run the lane inline instead.
- **declare** emits `declare` via the `declare` mode of the entry file. `sigma` is retired and emits nothing: a config still naming it fails loud at init with the default lane named as the replacement.

Head-pinning is mandatory: the helper stamps `git rev-parse HEAD`, and loop-check only counts an attestation whose `head_sha` equals the current HEAD (a pass on a superseded commit is discarded). Absence holds the gate (fail closed).

**Peer and the posture ladder.** With legacy `--post`, it posts under a configured peer identity and satisfies that GitHub-login gate. The attested verdict also stamps `reviewer_context=fresh` (the peer runs in its own cross-model session), so a Reviewed peer attestation satisfies the `independent` posture rung, not only the `peer` component.

## The manual coverage emit (sanctioned, with preconditions)

A PR whose session ended still has a certification path: `fno doctor event emit -t review_coverage -d '{...}'` is a sanctioned surface, not a loophole, and the merge-path reader accepts its row. The emit reaches BOTH the project log and the machine-global log (the type rides `GLOBAL_MIRROR_TYPES`), so a row emitted inside a worktree whose journal is not linked to canonical is still found by a canonical merge. Two preconditions keep it honest: `head_sha` in the payload must equal the PR's live `headRefOid` (a row pinned to a stale head is refused by the gate's staleness conjunct, not honored), and a required `code-review` reviewer still needs its own `local_attestation` verdict entry - the coverage row records the state of the world, it does not substitute for the review a configured reviewer owes. Nobody may read this command as a way to hand-clear the gate.


Each reviewer also declares what it needs in order to run, in `BUILTIN_REVIEWERS` (`crates/fno/src/config/config_doctor/reporters.rs`). `code-review` needs only the plugin itself, because the lane runs inline on every harness. `declare` needs nothing. `fno do target init` checks that against the running session and refuses a gate that nothing here can satisfy. `fno config doctor --review` reports the same, read-only. A reviewer that cannot run is never swapped for `declare`, because that clears the gate with no review behind it.
