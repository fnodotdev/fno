---
name: review
description: Review recent code changes, check if they are ready to ship, or assess a research brief.
argument-hint: "[level] [--comment] [--fix] [--fresh] [<pr#>|<branch>|<path>] | prove-it [<target>] | cleanup [<target>] | peer [adversarial] [--attest|--post] [PR#|branch] [codex|gemini] | research [brief.md] | declare   e.g. (bare = the fno lane, level sized from the diff), `high --comment`, `high --fresh`, `657`, `prove-it`, `cleanup`, `peer 657 codex --attest`, `research out/topic.md`, `declare`"
# bare Read: fresh installs gate reads under the plugin cache, and path-scoped Read rules get no ${CLAUDE_PLUGIN_ROOT} substitution in tool rules.
allowed-tools: Read
metadata:
  requires:
    binaries:
      - "fno >= 0.1"
      - "gh >= 2.0"
      - "git >= 2.0"
---

<!-- style-exception: the Review-cap gate, the cite check, the Termination paragraph and the Multi-CLI section are established dense text, kept word for word from the earlier entry file. -->

# Review

**One command on a diff.** This file picks the mode and holds the rules that every mode shares. Each mode's steps are in its reference. Load that reference and follow it in this same context. Never call another skill for it.

## Start

1. Run `fno doctor plugin-file "$SKILL_DIR/SKILL.md"`. On `PLUGIN_FILE_STALE`, `PLUGIN_FILE_UNKNOWN` or a failed command, print one warning and continue. When it exits 0 with no `PLUGIN_FILE_` marker, stop and say so.
2. Run `fno do review read --resolve <the arguments you were given>`. It prints the mode, the level, the target, its checkout, the range, the rounds left and the `next:` step. When the command is missing or refuses `--resolve`, open [start-by-hand.md](references/start-by-hand.md) and do those steps.
3. Always announce the mode: print the first line of the answer.
4. Enter the `checkout:` folder before you read a file. Another checkout holds a different tree.
5. Do the `next:` step.

The exit code decides what an answer without a `next:` line means:

- **Exit 2** is a refusal. Print it and stop. Run nothing and emit nothing. An unknown mode never falls through to a default.
- **Exit 3** is a fact the command failed to read. It is never an empty diff, so never report a clean review from it. If the target is a docs PR of another repo, enter that repo's worktree first. Then follow "Cross-repo" in single-lane.md.

A level is never inherited from a previous invocation. A typed level counts for this run only, and a bare call is sized from the diff.

| Mode | The line it announces | Open |
|------|------|------|
| default: bare, or a level `low` `medium` `high` `xhigh` `max` | `running fno review lane (default, level from diff)` | [single-lane.md](references/single-lane.md) |
| default with `--fresh` | the same line, ending in `, fresh)` | [fresh.md](references/fresh.md) |
| `prove-it` | `running prove-it (runtime evidence)` | [prove-it.md](references/prove-it.md) |
| `cleanup` | `running cleanup (apply-or-skip)` | [cleanup.md](references/cleanup.md) |
| `peer` | `running peer review (cross-model)` | [peer.md](references/peer.md) |
| `research` | `running research-verify (advisory)` | [research-verify.md](references/research-verify.md) |
| `declare` | `emitting self-cert attestation (declare)` | the `declare` section below |

`sigma` and `ultra` are refused. The answer to `sigma` names its replacement, the default lane.

## Review-cap gate

The round budget is `review.max_rounds` (default 2), counted across the whole life of the PR. One reviewed head is one round, pass or fail. Read it with `fno do pr status <n>`. When it reads `rounds_exhausted: true`, the review phase is complete. Request no review and emit no attestation. Decline what you do not fix with a recorded reason, and merge on green CI. Open findings stay in the PR conversation. When it reads null, the gate has no row at this head yet: run `fno agent loop review-coverage --cwd . --pr <n>` and read again.

A moved head does not by itself owe a round. A rebase whose code delta is unchanged carries the attestation. A fix commit, or a rebase that resolved conflicts, can leave coverage uncovered. Then the stop gate or `fno do pr status` names the owed round, inside the budget. Never copy an earlier verdict onto a new head. An attestation certifies a review that ran, and each new head it lands on spends a round.

One path checks the budget for you. On Claude, the Skill-tool hook (`hooks/review-hold.sh`) denies a review whose rounds are spent. `fno do target request-self-review` sends its request whatever the budget reads. A review that arrives with no Skill-tool call meets no hook. So read the budget before you request or run a review. Two shapes pass the hook at the cap, both the attestation decision's own. `--verify-fixes` in the invocation flags declares a scoped fix-verification of named findings, which is not a round. The emitter stamps the verified round onto the pass as `review_round`, so the counter reads that round. A rebase delta at or over `review.carry_interdiff_lines` (default 100) takes one optional review.

## The cite check (customers-scope nodes)

When the node behind the PR carries a customers or customer:<persona> scope, run `fno agent internal pr cite-check --node <node-id> --body-file <body-path>` before the first review post. Each internal-scope D number the body cites is one finding: a product ruling never cites a private house rule as its reason. CI cannot read the private store, so this check runs here, in the lane that can.

## What each mode is for

- **The default lane** reviews the diff in this session, as ordinary tool calls. Its finders run as one `/fno:panel` workflow on a granted claude session (`finders: workflow`), and inline everywhere else (`finders: inline`). It fires no native review command. It emits one attestation. It checks changed prose and PR-body figures against the Claims section of `fno:verify-footnotes`.
- **`--fresh`** runs that same lane once in one empty-context subagent, never a fork and never a panel. This session still emits the attestation, fixes the findings and runs any `--verify-fixes`. The flag works with the default lane only.
- **`prove-it`** drives the changed code at its real surface, after a code review. `bash "${SKILL_DIR}/scripts/validate-prove-it.sh" <report-file>` checks the report. It refuses a PASS with no marked probe, or with a claim that names no command. This mode emits no attestation.
- **`cleanup`** applies or skips four cleanup angles once, after the findings are handled. It runs inline on every harness, emits no attestation and clears no gate.
- **`peer`** asks another model. It is advisory by default. `--attest` turns an explicit clean verdict into the `peer` attestation at the current HEAD. `--post` posts under a configured peer identity, for the older login gate. An `adversarial` token anywhere in its arguments asks for a design challenge and not a defect hunt.
- **`research`** has four reviewers annotate a research brief. The verdict on a brief belongs to `fno doctor evals grade`, and this mode never changes it.

### `declare`: the escape hatch

`declare` is self-certification by the user, for a harness with no other reviewer. It must be an explicit action, never inferred and never emitted by a pipeline. State what you certify: the current HEAD and the diff under review. Then run:

```bash
bash skills/review/scripts/emit-attestation.sh declare
```

It clears only a `reviewers: [declare]` gate, and never a failed review with confirmed findings.

## Attest and finish

A gate counts an attestation only at the current HEAD, and a missing one holds the gate closed. The Review-cap gate above says when a moved head owes a new round. The lane's emit step writes the `code-review` attestation, and it reads `pass` only with zero blocking findings.

If a clean review did not attest, run `skills/review/scripts/emit-attestation.sh code-review` as one plain command, never inside a `cd`, `&&` or `echo` wrapper. Never use it to attest over findings. A clean pass also needs `fno do review read` at that head, by this session. Never spawn a reviewer session for it.

**Termination (the round budget).** A blocking finding clears two ways, both counted by the round law. Fix it, and the next round covers the fix delta. If the fix landed before the head the raising round attested, the fix delta is empty. Run the next pass with `--verify-fixes`, whose fixed disposition is terminal at the head it reviewed. Or decline it with a cited reason. The citation quotes the proving line at the current head as a double-quoted span and names the failure scenario that does not hold. It is recorded in the attestation's dispositions as `declined`. A decline is not a silent wave-off. The citation is enforced at emit, the row reads as disposed-by-decline, and a round that declines its own findings stays a fail. Under the two-round decision it counts against the cap the same as a fix. A non-blocking finding needs no action. Answer it in thread or skip it with a note. At the cap the review phase is complete, hard findings included. The PR merges on green CI, and open findings stay in the conversation. The live decision is in `fno inbox decisions review-coverage`. If a gate still refuses at the cap, record the gate defect with `fno backlog encounter` and merge once it clears.

## Rare paths

| When | Open |
|------|------|
| `fno do review read --resolve` is missing or refuses the flag | [start-by-hand.md](references/start-by-hand.md) |
| A gate still lacks its attestation, a hook did not emit one, or the PR's session is gone | [attestation.md](references/attestation.md) |
| A project wants its own reviewer or check as a ship gate | [own-reviewer.md](references/own-reviewer.md) |

## Known Limitations and Deferred Work

- Green CI does not prove reviewer coverage. See [LIMITATIONS.md](LIMITATIONS.md).

## Multi-CLI

Claude-Code primary. All modes need `fno` and `gh`/`git`. Peer mode additionally needs the `fno agent` daemon for the `codex`/`gemini` one-shot lane. Research mode needs the Workflow tool (with a grant) or the Task/Agent tool to dispatch its roster. `--fresh` needs one subagent dispatch ([fresh.md](references/fresh.md) records the not-reviewed fallback). If a dependency is missing, the mode fails loud and reports it - it never fakes a review.
