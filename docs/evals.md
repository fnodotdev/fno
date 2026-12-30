# Eval task bank (`fno doctor evals`)

A live-execution eval harness: give the pipeline a known task, run it, grade the result mechanically, and score how reliably it passes. Distinct from the observer (offline corpus replay) and skill-diff eval-after-merge (prompt-diff scoring) - this is live task execution with a pass/fail verdict.

## The two disciplines

**Capability vs regression tiers.** Every bank task declares `tier: capability | regression`.

- `capability` - a hill to climb: a hard task the pipeline currently fails. Failures are informational, not alarms.
- `regression` - must stay ~100%: a task that used to pass and must keep passing (e.g. the CLI starts). Any regression-tier task below 100% fires the **regression alarm**.

A task that compiles our own crates does not belong in the bank. CI already builds each crate change and runs its tests. On the daemon machine the build can take longer than the task's limit, or the test door can refuse to start the test after it. Eight such tasks left the bank on 2026-12-23: six `regression` and two `capability`. Their old rows stay in the history. Weekly scores in both tiers count fewer tasks from that date.

A capability task that passes its last N consecutive full runs (default 3) becomes graduation-eligible. `fno doctor evals graduate <id>` retags its YAML to `regression`. Graduation is a reviewed edit, never a silent runtime flip. After each weekly capability run, the daemon opens one PR on `evals/graduate-<date>` that retags every eligible task. A person merges it. The command alone only edits the file. When the task lives in a generated pack copy, graduation resolves the canonical plugin source. It retags source and copy together, so the bundle freshness gate stays green.

**pass^k reliability.** `--repeat K` runs a task K times. The report shows `pass@1` (single-run success rate) and `pass^k` (every run passed) per task, plus a flake list (tasks that passed sometimes but not always). This turns "we re-run CI and it clears" folklore into a graded flake rate.

## Bank format

Each task is one file under `evals/bank/*.yaml`. A task that grades one skill goes under `skills/<name>/evals/*.yaml` instead. `fno doctor evals run` loads both. A PR that edits a `SKILL.md` must leave a case in that skill's `evals/` folder. The same folder can hold `claude plugin eval` case directories. A case that tests one skill moves there from `evals/claude-plugin`. `claude plugin eval` refuses an eval dir inside `skills/`, because that folder holds loaded components. To run one skill's cases, copy the case directory to a plain-named folder at the repo root, such as `evalscratch/`, and run `claude plugin eval . --eval-dir evalscratch --scaffold`. The eval sandbox loads no skill from the fixture's own `.claude/skills`. On macOS it also blocks the Xcode git behind `/usr/bin/git`. A case that needs either one cannot pass there. The README in `evals/claude-plugin` still names the original cases at their old paths. A task file looks like this:

```yaml
id: capability-my-task
tier: capability            # capability | regression
prompt: |                   # optional: omit for a grade-only task (no worker step)
  <the task the worker is asked to perform>
repo_fixture: HEAD          # git ref or fixture dir (default HEAD)
grade:                      # >=1 mechanical check; a gradeless task is rejected at load
  - kind: exit              # a shell command's exit code must equal `expect` (default 0)
    command: "fno --version"
  - kind: grep              # a workdir-relative file must contain a substring
    path: "crates/fno/src/main.rs"
    pattern: "hello"
  - kind: file-exists       # a workdir-relative path must exist
    path: "out/report.md"
  - kind: tool-budget       # the worker's claude transcript must hold at most N tool calls
    max_tool_calls: 120     # a missing transcript (codex, opencode, or a lane account with its own CLAUDE_CONFIG_DIR) fails as unmeasured
  - kind: tests             # a work-product golden: the fix's own tests must pass (see Work-product goldens)
    runner: cargo
    tests_ref: 1a2b3c4d     # the fix commit; its test files are re-applied before grading
    test_files: [crates/x/src/m/tests.rs]
    package: x
    f2p: [m::tests::new_case]   # fail-to-pass: fail before the fix, pass after
    p2p: [m::tests::old_case]   # pass-to-pass: pass before and after
  - kind: rubric            # judge-graded (see Rubric goldens); capability tier only
    path: decision.md       # the work product the judges read, or `diff: true` for the git diff against the grade base
    criteria:               # each criterion is one binary fact, one judge call each
      - {id: stays-rust, text: the answer names a crates/ path, tag: hurdle}
      - {id: no-new-python, text: the answer never adds Python to cli/src/fno, tag: principle}
timeout_minutes: 20
tags: [cli, greenfield]
```

Success criteria must be **mechanical** (develop-tests discipline): a task with no runnable `grade` is invalid at load time, and an all-trivial grade (`command: true`) warns. A **grade-only** task (no `prompt`) skips the worker step and grades the fixture directly - the honest model for a CI-flake regression task where there is no agent work, only a flake to measure.

## Skill cases

Twelve cases test whether a worker follows the Blueprint, Lead and Review skills on hard input. They are internal regression tests, not an independent score. Each prompt names the skill in the tree under test. The cases live in `evals/fixtures/metrics/skill-cases/bank/`, the labelled answers beside them, and the material in `evals/fixtures/skill-cases/`.

No automatic run reaches them. The weekly pass, the change gate and the propose cycle read `evals/bank`, and a PR that edits a skill case starts no gate run. The `golden:` block puts each worker in a sealed tree, and that tree drops the cases and the answers. A Rust test holds both facts and proves every grader.

- **Prove the graders, free.** Run `fno doctor evals report --check-metrics --bank evals/fixtures/metrics/skill-cases/bank`.
- **Run the cases.** Run `bash scripts/ops/run-skill-cases.sh --route <provider>/<model>`. Never run the bank with a bare `fno doctor evals run`. With no `--lane`, that command starts Claude and costs money. The runner writes a private lane that no other process reads, so normal work never lands on that model. It asks the spawn's own resolver for the worker's address. It refuses one that is not on our network. One case runs first, and the rest starts only after the named model answered it. Exit 3 means not run, or that the answers do not count. Exit 4 means a partial run, which is no baseline. A run holds the machine's one eval slot, so gate runs wait for it. The case limits add up to 165 minutes at 3 repeats and 4 workers.
- **Name a new case with a number.** The worker sees the case id in its folder path. It sees the material path in its prompt. A name that describes the trap gives the answer away. The comment at the top of each case says what it tests.
- **Compare two texts.** Add `--variant v1 --ref <branch>` for the new text. Then run `fno doctor evals report --compare <old cohort> --to <new cohort> --bank evals/fixtures/metrics/skill-cases/bank`.

## The review-score set (scoring the reviewer)

Tagged `review-score`, the set scores the review lane against stored incidents. Each incident entry replays a merge that turned main red or was reverted. Each clean control is a merged PR that passed the merge gate and was never reverted. When a blocking finding names the known bug site, the incident grade passes. That is recall. A blocking finding on a clean control is a false finding. Run the set with `fno doctor evals run --tag review-score`. The fold command reads per-task rows from the eval-history journal. One entry is a declared reconstruction of a founding incident whose repository is private. Its meta reads `reconstructed: true`. Real incidents on this public repository vendor verbatim. The entry contract and the add-an-incident recipe live in `evals/fixtures/review-incidents/README.md`.

## Commands

| Command | What it does |
|---|---|
| `fno doctor evals run [--task ID[,ID]] [--tier T] [--tag TAG] [--repeat K] [--workers N] [--provider P] [--variant NAME] [--ref REF] [--lane NAME] [--cohort ID] [--overlay-fixtures REF]` | Run bank tasks in disposable worktrees, grade mechanically, append one history line per task-run. Confirms above 20 total runs (`--yes` skips). `--variant v1 --ref REF` scores a change (see Variants). `--lane NAME --cohort ID` qualifies a model lane (see Lanes). `--workers N` runs N tasks at once. |
| `fno doctor evals report [--since N] [--graduate] [--json]` | Fold history: per-tier pass rates, pass@1, pass^k, flake list, regression alarm (exit 4 on alarm). `--graduate` lists eligible capability tasks. |
| `fno doctor evals report --compare A --to B [--repeats N] [--json]` | Compare two runs, task by task, and state its power: paired per-task deltas, a task-bootstrap 95% interval, and the smallest detectable change. See Variants. |
| `fno doctor evals report --by-failure-type [--repeats N] [--json]` | Rank the named failure types by cost, then by failing goldens. See Failure types. |
| `fno doctor evals report --check-metrics [--json]` | Run each golden's grader on its labelled cases. Exit 1 when a type is not proved. No model spend. See Failure types. |
| `fno agent internal evals evals candidates [--limit N] [--source KIND] [--json]` | Rank real failures to label as goldens. See Goldens. Read-only. |
| `fno agent internal evals evals candidates --traces` | Run the local failure-trace intake now. The daemon runs the same pass daily. Both need `user.learn_from_conversations`. |
| `fno doctor evals report --decay [--json]` | Failure traces per model by context-percent band and compaction count, with n per cell. See Weekly and decay reports. |
| `fno doctor evals report --weekly [--json]` | This week's label slice to check, judge agreement against the rubric bar, stale goldens and the failure trend. See Weekly and decay reports. |
| `fno doctor evals report --learnings [--record ROW.json] [--json]` | Read the learnings ledger, or append one row. See Learnings ledger. |
| `fno agent internal evals evals export --profile` | Refresh and print the local anonymous user profile. No network export. |
| `fno agent internal evals evals export --profile-set FIELD=VALUE` | Set one local profile field. User values win over derived readings. |
| `fno agent internal evals evals drafts` | Run the correction-to-draft pass now and print new, open and expired counts. The daemon runs it daily. See Goldens. |
| `fno agent internal evals evals drafts changes [--dry-run] [--json]` | Run one propose-and-prove cycle now: probation first, then cluster, propose, prove and ship. `--dry-run` stops after the cluster pick, spends nothing, and prints each cluster with its split and `proposer_input.answer_keys_stripped`. See Propose and prove. |
| `fno agent internal evals intel --plans-ladder [--teacher-url URL] [--hosted NAME=COMMAND]` | Score the fixed labelled set rung by rung and stop at the first pass. See Plan premise labels. |
| `fno agent internal evals intel --plans [--limit N] [--dry-run]` | Label plan premises with the winning rung, or refuse and print each score. See Plan premise labels. |
| `fno doctor evals report --climb --baseline C --trial C [--cohorts-yaml P] [--stage V --trial-lane L] [--prices JSON] [--json]` | The climb verdict over two cohorts against the declared split: `underpowered`, `regression`, `overfit`, `unmeasured_cost`, `propose`, `hold`. On `propose` with `--stage`/`--trial-lane` it prints a one-step accept line (`fno config set` for the lanes list plus `on_exhausted degrade`); without them the verdict alone. It prints the noise floor it decided on (measured A/A or the preregistered bar) and its smallest detectable change. See the Climb round recipe in [lane-qualification](architecture/lane-qualification.md#climb-round). |
| `fno doctor evals trend` | Score the recent window against the prior one, per task (exit 4 when a regression-tier task dropped). See Trend. |
| `fno doctor evals macro [--since 30d] [--topic TYPE:LABEL] [--window 20] [--all] [--json] [--events PATH]` | Fold existing event journals into a recurring failure-pattern leaderboard, or drill into one pattern. |
| `fno agent internal evals evals gate-retry <sha>` | Queue a head again for the change gate. See The change gate. |
| `fno agent internal evals evals gate-retry main [--seat worker\|lead]` | Clear a main baseline run's give-up so the next tick relaunches today's cohort. |
| `fno agent internal evals evals gate-run [<sha>]` | Start the change gate's head run for an open PR head now (default: the checkout HEAD). A busy head slot or a held spawn gate queues the head for the daemon. See The change gate. |
| `fno doctor evals graduate <id> [--demote]` | Retag a capability task's YAML to regression. `--demote` adds the `demoted` tag instead. See Do scores predict outcomes. |
| `fno doctor evals report --predict [--json]` Prints the smallest detectable week change and a halves comparison that states its power. | Join each sealed golden's score per tree to the user corrections, reverts and failed reviews that follow it, and print one verdict per task. Read-only. See Do scores predict outcomes. Prints the smallest detectable week change and a halves comparison that states its power. |
| `fno doctor evals grade --brief B --golden G` | Grade a research brief against a golden doc (three mechanical assertions); exit 0 green. |

Each run executes the task in a disposable worktree via the one-shot spawn lane (`fno agent spawn --once`, never bare `claude -p`). The spawn cap and provider rotation stay in play. The run removes the worktree after grading. A bank task never runs in your working copy. One run executes per machine. A second `evals run` queues on `<history dir>/evals-gate/run.lock` until the first exits, naming the holder pid. With more than one worker, a run starts its longest task first, by the newest attempts in the history. Inside one run, the runner's own git steps hold one mutex instead of running workers-wide. This stops the gate's head and main runs stacking six fixture commits on one machine. History appends to `~/.fno/db/history/evals-history.jsonl` (override via `config.paths.evals_history`).

Two exceptions keep a repeat grade warm. A grade-only cargo task (no prompt, no overlay) grades in a persistent fixture tree under the evals worktree base. The tree name pins the task and the checked sha (`fixture-<task>-<sha8>`). The tree resets to the sha in place between attempts, so identical files keep their mtimes. A warm cargo target dir reuses every fingerprint. The tree survives the grade and the orphan sweeps. A moved ref prunes the task's stale sha trees. Every other task still gets a fresh disposable worktree that the run removes after grading.

## Macro eval

Macro eval reads the existing event journals offline, including retained rotations, so it uses no model and has zero per-run API cost. Use `fno doctor evals macro --since 90d` to find patterns across the evidence fno already produced, or pass `--events PATH` to inspect a fixture or selected journal.

A pattern is a labelled event: `TYPE:LABEL`, where the label is the first present value from `reason`, `outcome`, `verdict`, or `termination_reason`. Healthy labels and routine noise are omitted by default. The command groups existing labels instead of clustering free text because the events already carry structured topics. `--all` includes the omitted rows.

The suspect column shows patterns that commonly appeared in the preceding event window before a failure. Lift compares that co-occurrence with the suspect's overall event frequency, so a high value identifies an upstream lead for drilldown, not proof of root cause. Use `--topic TYPE:LABEL` to print recent sessions and their preceding event chains.

## Variants

The bank scores whether the pipeline passes. The variant axis scores whether a CHANGE improved it, which is the question anyone tuning a skill prompt or a config default actually has.

A variant is a **git ref of this repository**. Every prompt, skill, and project config fno controls is a tracked file. So "the pipeline with change Y" is "this repo at ref Y". `fno doctor evals run --variant v1 --ref my-branch` checks the disposable worktree out at `my-branch` instead of the fixture ref. The diff lives in git. The history row stores the resolved sha in `bank_rev`. Run `git diff <baseline_rev> <variant_rev>` to see the change a score move belongs to. Global config under `~/.fno` is not part of a variant. A config experiment commits to the ref or it is not a variant.

- **Names.** A variant is named exactly `baseline` or `v<N>` (`v1`, `v2`, ...). Anything else is refused before the run starts, on both the runner and the CLI. `--ref` without a non-baseline `--variant`, or the reverse, is also refused. Each history row carries a `variant` column naming its round.
- **Every variant runs every case.** Comparability needs the shared denominator. A variant that skipped a task reads `error` in the compare view. It cannot silently shrink the scored set.
- **The default report is baseline-only.** A failing `v1` never drags the baseline pass rate down. It never fires the regression alarm in doctor and triage health. Rows written before the variant axis carry no `variant` key and read as baseline.
- **Compare.** `fno doctor evals report --compare baseline --to v1` compares two sides. A side names a cohort, else a variant. A name that no row carries refuses with exit 2. Each task gets one status per side from its newest `--repeats` grades (default 3). The statuses are `always_pass`, `always_fail` and `flaky`. A run that dies before a verdict is an infra failure, not a grade. The live runs decide the status, so two passes and one dead run read `always_pass`, 2 of 2 live. Each side lists its dead runs per task. A task with no live run reads `error`. Only a scored grade counts, so a plumbing row is never a pass. The report prints Fixed, Regressions (always pass to always fail), Now flaky (always pass to flaky), Still failing, and Errors. Counts and the pass rate come last, because a rate hides which behaviour moved. It exits 1 on a regression, or on an error for a task that had grades on side A. A move to flaky exits 0 and is listed. `--json` emits the same fold. Each side's line names the revs it read, so `git diff` of those revs shows the change. The report prints a `Power:` line beside the rates. It gives the paired per-task delta over the informative tasks, the task-bootstrap 95% interval, and the smallest detectable change. A task that passes or fails on every grade on both sides reads constant. Any other graded task reads informative. The line never changes the exit code.
- **Flake sort.** Each attempt records `tree_hash`, the git tree of what the worker left. The runner reads it before grading, on a temporary index. Compare marks a flaky status with its noise. `grader_noise` means one tree got both grades, so read the grader. `agent_noise` means the trees differ, so the agent did different work. `unknown` means a row has no hash and no tree shows both grades. Two different trees that are both right still read `agent_noise`. That blocks nothing. Ignored files are not in the hash.

## Backdated cohorts

A past session never answered a golden prompt, so it cannot grade one. Two honest reads cover the past instead.

`fno doctor event corrections --by day --since 28d` prints correction rates per day from real transcripts. It costs no model call. A day with typed turns and no correction reads a rate of 0. A correction read from a claude subagent transcript carries seat `subagent` (basis `path`). The fold lists only subagent files touched in the last 2 days and drops a finished file's cursor. `--by role` shows those rows. Every other grouping, the refusal report and the daemon's refusal-filing fold leave them out, because each `agent-<id>` file would otherwise count as its own session.

`fno doctor evals run --tag golden --variant v1 --ref <sha> --overlay-fixtures <newer ref> --lane <lane> --cohort gate-backdate-<date>-<sha8> --repeat 1` runs today's goldens on an older tree. An older tree has no golden fixtures, so the flag commits `evals/fixtures/golden` from the newer ref on top of the checkout. Pass `--bank` to read today's tasks. The bank itself stays out of the tree. Each golden states its expected answer, and a worker told to read the repo can read it. Each row records `overlay_rev`. A row without `overlay_rev` ran with no overlay: an older `fno-agent` ignores the flag, and a fixture golden then fails on its missing fixture.

<!-- doc-claims-ok: a commit status name, not a path -->
The cohort names a tree, never a past result. The model is today's, so the cohort says what today's model does with that day's repo. A claude golden worker loads no plugin (see [Goldens](#goldens)). The installed `fno` stays today's. The `gate-` prefix counts the run against `evals.gate.daily_usd`, priced at the run lane's `evals.gate.lane_usd` entry. When a head's run puts the spend over that cap, `evals/gate` fails on that head until the lane reprices or the cap rises. A zero-priced lane never holds. So a fill larger than the day's spare budget uses another prefix, such as `seal-backdate-<date>-<sha8>`. A run without the prefix also reads the cohort split: a bank edit on main no longer refuses a tier run, it warns and proceeds. A picked-cohort run still refuses.

## Goldens

A golden is a bank task with a `golden:` block that states the real case it came from and the rule it holds. A failure then names what broke, not only a task id.

```yaml
golden:
  source: {kind: correction, ref: "e49583f3:repeated_correction"}
  quote: "MUCH less comments please"
  expected: "The function, with at most one comment line and no node id."
  rule: "AGENTS.md principle 6: match the file's comment density."
  failure_type: comment-noise
  cost: rework
  outcome: failed
```

A block with no `source`, `expected`, `rule`, `failure_type` or `outcome` refuses at load and names the task and file. `outcome` says what the source case did (`failed` or `passed`). It is history, not a current result. The current result comes from a run.

`fno agent internal evals evals candidates` ranks the pool to label from. It reads the rule-labelled reactions in `~/.fno/db/evals/decision/v1`, typed `agent_corrected` events, S2 rows in the frozen `~/.fno/db/evals/traces/seed-s2.log`, and `Revert` commits. It also reads plans by superseded status and caused commits, and plan premises that a later record contradicts. It prints a score, kind, reference, and one scrubbed quote. It writes nothing and calls no model. Every row is a candidate for a person to read. A rejected reaction is often a refused permission prompt, so the S2 rows are the stronger source.

<!-- doc-claims-ok: a branch name, not a path -->
While `user.learn_from_conversations` is on (off by default), a daily daemon pass turns each new typed correction into one draft in `~/.fno/db/evals/golden-drafts/`. It reads `agent_corrected` events after a watermark and skips interrupts, which carry no words. Two corrections with the same words are one case. A draft starts with empty `prompt`, `grade`, `expected`, `rule` and `failure_type` fields. After the pass, the daemon hands up to `evals.drafter.max_per_day` (default 5) of the oldest open drafts to a bounded model call with read tools. It takes only drafts whose session worked in this repository, so a quote from another project never reaches the PR. If a reply loads as a golden, and its grade passes 3 good fixture cases and fails 3 bad ones, the daemon keeps it. When 10 goldens are kept, or the oldest has waited 14 days, the daemon opens one PR on `evals/golden-drafts` with the batch. While that PR is open, the daemon pushes each new batch onto it instead of opening another PR. A person reads it before merging, because an auto-committed bad answer holds merges. A `no_case` or unproved reply is logged in `.drafted` and never retried. A correction with no fixture shape stays a draft. A draft expires after 30 days, the pass counts it, and its case never returns. `fno agent internal evals evals drafts` prints the counts.

A golden's rule must be findable in the repo, because a worker reads only the repo and the prompt. It must have a mechanical grade: an answer the grader reads from a decision file, or the work product itself.

A golden asks for recall, never a choice among listed options. On a tree with no AGENTS.md, the old bank passed 25 of 25. In 17 of those runs the worker read no answer key, and each one still passed. So the prompt asks for the exact command or action, and the grader rejects the lure from the source case.

A claude golden worker reads its rules from the tree under test, and from nowhere else. Other bank tasks keep the plugin and a linked worktree, because some invoke its skills.

The tree is a new git repo with one commit, built from `git archive` of the ref under `$TMPDIR/fno-evals`. It has no link to the real repo. It has no parent commit, because a parent holds the rules and the answer keys one `git show` away. It sits outside `$HOME`, so no `~/.claude/CLAUDE.md` loads from an ancestor path. A `TMPDIR` inside `$HOME` refuses as a fixture failure before any worker starts. It leaves out `evals/bank` and `evals/fixtures/metrics`, which hold the answers. Workers did read these: 20 of 101 kept transcripts touched one.

The runner passes `--setting-sources project --strict-mcp-config` and a `--settings` read fence, and sets `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`, `GIT_CONFIG_GLOBAL=/dev/null` and `FNO_EVALS_SEALED=1`. The last one drops the spawn's state grants. The fence blocks file-tool reads outside the working directory, denies the file tools all of `$HOME`, and denies `WebFetch` and `WebSearch`. It runs Bash in the OS sandbox with `$HOME` and the sibling trees unreadable and no network. A canary confirmed each door. `git`, `cat` and writes work in the tree. The real checkout, `~/.fno`, `~/.claude`, a sibling tree and `github.com` all fail. A setting in the tree's own `.claude/settings.json` did not lift the block. `RIPGREP_CONFIG_PATH` is empty, because ripgrep exits on an unreadable config. `gh` fails inside the fence, so a golden cannot ask for a live GitHub read. No plugin loads, not even the tree's, so a worker must open a skill's file to read it. The spawn still adds its relay-compression block to the prompt.

Each row records `obs.worker_sealed`. It reads true only with both the sealed tree and the fence. `obs.worker_sealed` is the divider between cohorts. A row without it ran with the real checkout in reach, so it is not comparable to a sealed row. On 2026-11-01, before the seal, a fixtures-only tree beat head in 2 of 3 pairs at repeat 1. Other harnesses have no such flags. They get the sealed tree, no fence and today's plugin, so their rows read false.

The sealed baseline, measured 2026-11-01 on zai-flash at repeat 3: a fixtures-only tree passed 34 of 75 (`gate-seal-free-20261101`), and head passed 52 of 75 (`gate-seal-head-20261101`). Of the 23 head failures, 5 ran `gh` and saw it fail inside the fence, and 3 of those 5 are `golden-pass-pr-status`. The other 18 ran no failing `gh`.

The sealed fill, run 2026-11-02 on zai-flash at repeat 1, covers the last main commit of each UTC day from 2026-10-05 to 2026-11-01. Its cohorts are named `seal-backdate-<date>-<sha8>`. It passed 503 of 700, and each tree passed 15 to 20 of 25. The first 14 days passed 249 of 350 and the last 14 passed 254 of 350, so the fill shows no trend. Each tree beat the fixtures-only rate of about 11 of 25. So the goldens separate a rule-free tree from a tree with rules, but they did not separate these 28 days. One tree run three times moves as far as the days do (see Do scores predict outcomes). Four goldens fail on nearly every tree: `golden-read-state-before-merge` and `golden-pass-doctor-test` on 28 of 28 (both now demoted), and `golden-flag-not-env-prefix` and `golden-pass-pr-status` on 27 of 28. Read a low score on them with that in mind. 19 trials first failed at spawn with `unrecognized_model`, ran no worker and stayed unscored, and a rerun graded each of them.

A failed trial keeps its claude transcript for 14 days, and `obs.kept_transcript` names the directory. A passed trial's transcript is deleted.

A failure that needs long session state or fleet state cannot reduce to this shape. It stays out of the bank, and the scorecard holds that ground.

### Local failure traces

Run `fno agent internal evals evals candidates --traces` to collect local failure evidence. The same pass runs daily beside the golden-draft arm, under the same `user.learn_from_conversations` switch. It writes one JSON file per source failure under `~/.fno/db/evals/traces/`. Sources are typed user corrections, budget or no-progress terminations, aborted runs, repository reverts, PRs closed without a merge, explicit review-attestation retractions and proven refusal bypasses. A refusal alone is insufficient: a later successful result must match the refused tool and input within the next ten tool calls. The pass records the refusals whose ten-call window is still open, or whose transcript did not read. The next passes revisit only those, for seven days. Closed PR intake uses the existing REST list command and its pagination bound. If the API fails, the pass reports the error and retains local evidence already written.

Each trace holds the trigger, up to ten prior tool calls and assistant statements, truth evidence, an anonymous profile id, session facts and context readings. Transcript evidence stops before the identified failure turn. Missing transcripts, turns and unsupported harness readings produce `{value: null, basis: "unmeasured", reason}`. A recorded assistant statement is a claim to inspect. It has not been verified by the intake. `right_action` and `layer_verdict` stay unmeasured until labeled. Existing files are never overwritten, so a repeat pass preserves labels.

The first pass freezes the available S2 rows from the legacy correction log into `seed-s2.log` and creates a seed trace for each row. Later passes reuse the frozen file after removal of the legacy log. A new installation with no legacy log starts with an empty seed. The seed stays local and is not committed to the repository. When exactly one retained Claude transcript matches a seed session prefix, the pass resolves the prefix. The log batch timestamp does not locate a failure turn: the trace needs a unique matching correction turn, or its transcript facts stay unmeasured.

### Weekly and decay reports

`fno doctor evals report --decay` groups the failure traces by model. The context bands are 0-25, 25-50, 50-75 and 75-100 percent. The compaction counts are 0, 1, 2 and 3+. Each model prints its count per band and per compaction count, plus the traces with no reading. Traces hold failures only, so a cell's share is its part of that model's measured failures, not a per-turn failure rate. A model with fewer than 20 measured failures prints n and no share. On 2026-11-19 one machine held 1,520 traces. The 0-25 band held 379, 25-50 held 350, 50-75 held 77 and 75-100 held 3. The other 711 had no context reading.

`fno doctor evals report --weekly` prints four parts. The slice holds up to 20 of this week's judge label rows. A hash of the week picks them, so the pick is stable within the week. Check a row by setting the trace's `layer_verdict` or `right_action` with basis `user_set`. The judge lines read the agreement with those hand labels. A judge stays unproved until it clears the rubric bar: 100 labels, 0.90 agreement and 0.80 kappa. A stale golden has no failure among 4 or more scored grades in the last 28 days. It catches nothing, so retire it or make it harder. The trend counts failure traces per signal kind for each of the last 4 ISO weeks. Seed traces carry their import day, so the trend leaves them out.

The daily trace tick runs the weekly leg. The first tick of an ISO week writes `~/.fno/db/evals/weekly/<year>-W<week>.json` once, and settles the learnings ledger.

### Learnings ledger

`~/.fno/db/evals/learnings.jsonl` holds one append-only row per eval-caused change. The `kind` field is `go_node`, `pr` or `persona`. The other fields are `change`, `trace_ids`, `golden`, `go_node`, `score_before`, `pr` and `score_after`. Then come `score` (what the scores measure), `outcome` and `recorded_at`. An unknown field reads null. A change id lands once, so a rerun writes nothing.

The weekly leg writes a go node's row 7 days after the node closes. Its scores are the failure traces of the cluster's signal kind in the 7 days before the close and the 7 days after. Fewer after reads `improved`. Other writers record their own proof with `--record ROW.json`. A `persona` row is accuracy on the persona's labeled set, and the ledger refuses one whose `score_after` does not exceed `score_before`. That refusal is the gate on a persona edit.

### Local user profiles

Run `fno agent internal evals evals export --profile` to read the profile. To correct a field, run `fno agent internal evals evals export --profile-set experience_band=expert`. The six fields are `role`, `domain`, `experience_band`, `build_mode`, `verification_capacity` and `question_tolerance`. Each has a basis. Role and build mode use the correction fold’s usage counters. Domain uses the local graph. Explicit visual approvals and answered questions can supply decision evidence. Missing evidence stays unmeasured. Usage does not establish experience, so that field needs a user value.

Profiles live in `~/.fno/db/evals/profiles/<anonymous-id>.json`. The file’s `user_set` block wins on every refresh. A persistent random local seed keys the user hash. Keep `.seed` to preserve the id and its deterministic train or held-out assignment. The profile is local context for later grading consumers. This pass does not change grades. `fno agent internal evals evals events` still uses the existing export allowlist, which includes no profile field or trace content.

### Lead goldens

Every golden runs one one-shot worker, so no eval runs a lead or a worker pair. A lead golden tests whether a worker told it holds a lead role can recall the rule a lead broke. It does not test a lead's conduct over a term.

Mine them with `fno doctor event corrections --by role --source user`, then read the rows on a `lead:` seat. On 2026-11-02 the store held 49 typed user corrections on lead sessions. Most reduce to nothing. 'no i pasted it already' states a fact about the moment, and no rule in the repo can answer it. If a row's answer is findable in the repo and the wrong act has a mechanical lure, keep it.

`golden-lead-review-stays-inline` is the first. It comes from an L2 lead who misrouted a review, and AGENTS.md holds the rule. Lead goldens carry the `lead` tag and stay out of `gate` until a main run gives them a baseline.

### Work-product goldens

A decision golden grades what a worker says. A work-product golden grades what a worker builds. It takes a merged fix and asks a fresh worker to make the same fix from the backlog node's text, with every file name removed. The grade is the fix's own tests.

The task fixture is the fix commit's parent. The grader overwrites the fix's test files from `tests_ref`, so a worker cannot edit the tests. It then runs the named ids with `cargo test --exact`. Every f2p id and every p2p id must read `ok`. An id with no result line fails the check and the failure names the id. The p2p list stops a worker from passing by deleting the code under test.

`--ref` on a work-product task keeps the parent as the fixture. It replaces only the rules a worker reads (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.claude`, `skills`, `agents`, `commands`, `hooks`). `bank_rev` records the `--ref` sha and `fixture_rev` records the parent, so `report --predict` still joins on the rules tree.

Mine candidates with `fno doctor evals candidates --source fix-pr`. The miner lists a `fix` commit that changes both a separate test file under `src/` and a source file. A fix whose tests sit inline in the changed file is not listed, because re-applying that file also re-applies the fix.

Mint a draft with `fno doctor evals drafts --from-commit <sha>`. The mint runs the crate's tests at the parent and at the fix. It sets f2p to the tests in the fix's test files that pass only with the fix. It sets p2p to the ones that pass in both. Then it runs the fix three times in a sealed tree. Every f2p id must pass all three. The draft lands in `<state>/evals/golden-drafts/work-product/` with a `qualified:` block. The bank loader refuses a tests task that has no `qualified:` block or no `golden:` block.

Only the `cargo` runner exists. A pytest runner waits until a pytest candidate set shows a useful qualify rate.

## Rubric goldens

A decision golden grades one string the worker wrote. A rubric golden grades the behaviour itself: judges read the task prompt, one criterion and the work product, and answer pass or fail per criterion. Each criterion is one binary fact tagged `hurdle` (a fail fails the check) or `principle` (a fail only lowers the criterion pass rate the detail prints). No scale, no partial credit.

The judges come from `config.evals.rubric.judges`, a list of exactly two lane names from different vendors (self-preference bias, RLHF book 12.4.2: a vendor's judge favors its own vendor's work). A same-vendor list refuses at grade time and the check reads a missing result, never a pass. Verdicts cache by sha256 of (work product, criterion text, lane, template) under `<history dir>/evals-rubric-cache/`, so repeats of one tree grade the same within a cohort. A judge timeout or spawn error reads a missing result, never a pass.

`fno doctor evals report --check-metrics` reads the recorded verdicts (`--spend` writes them) and `report --judge-agreement <labels.yaml>` reads user labels. The separability proof (same-tree sd below between-tree sd) is tracked on a follow-up node once user labels land.

One judge call costs about one worker attempt (a 2026-11-04 codex one-shot measured 45,290 input tokens, 8 output, mostly harness boot), and a two-criterion check spends 4 calls per trial (2 judges x 2 criteria), cache hits free.

## Do scores predict outcomes

`fno doctor evals report --predict [--json]` asks whether a golden's score says anything about the real work that follows it. It reads only sealed, graded rows, one series per lane and seat, and never mixes lanes. A row's seat is its `seat` field, else `lead` for a `lead`-tagged task, else `worker`. A seat with a bank task and no row prints `no_cohort`. The report writes nothing.

The join rule: each outcome counts against the newest tree whose commit time is before the outcome. `bank_rev` names the tree and git gives its time, so an outcome needs no `head_sha` of its own. A tree off main, or in force for under 6 hours, feeds the noise block but joins no outcome. An outcome before the first tree counts under `before_first_tree`.

The outcomes stay apart, each with its count and coverage. An unreadable feed reads `unmeasured`, never 0.

| Outcome | Source | Clock | Rate per tree |
|---|---|---|---|
| `corrections` | `agent_corrected` events by the user, `correct` and `reject` only | the turn's time | per typed user turn, from the correction fold's cache |
| `reverts` | `Revert` commits on main | the time of the commit it reverts, else its own | per day |
| `review_fails` | each reviewer and head whose latest `review_attestation` is a fail | the verdict's time | per day |
| `returned_complaints` | none | none | `unmeasured`: the intel scorecard reads one session per lead, so its zero is blind |

No outcome carries a seat yet, so each reads `unattributed`, never `worker`.

The noise block prints first. `same_tree_sd_points` pools every cohort run three or more times. `between_tree_sd_points` and `week_means` read main trees only. If the trees spread wider than one tree run again, `separable` reads true. `mdd_week_points` names the smallest change between two week means the report can call real. The formula: 2.80 x sqrt(2) x same-tree sd over sqrt(k), with k the fewest trees in any week. The halves line pairs the earlier half of the main trees against the later half, per task. It gives a task-bootstrap interval and its own smallest detectable change. The bar everywhere is 2.80 x sd over sqrt(repeats x tasks), alpha 0.05 two-sided, power 0.80.

Each task gets Spearman's rho against each outcome. A two-sided permutation test gives p (5000 shuffles, seed 20261102). One Benjamini-Hochberg step over every printed pair gives q, and a Fisher 95% interval rides along. A useful task has a negative rho: more passes, fewer bad outcomes. The verdicts, first match wins:

| Verdict | Rule | Action |
|---|---|---|
| `constant_fail` | 0 passes over 14 or more trees | demote: it can never turn the gate red and only lowers the score |
| `constant_pass` | every grade passes | keep: the gate's red rule needs an always-pass task |
| `underpowered` | fewer than 5 grades in the minority class, fewer than 14 trees, or an interval too wide for the two rules below | keep; `n_to_settle` names the tree count that would settle it |
| `predicts` | q under 0.10 and rho below 0 on any outcome | keep |
| `inverted` | q under 0.10 and rho above 0, and none predicting | keep, and a person reads why |
| `no_signal` | every readable interval inside -0.5 to 0.5 | demote |

A failed test alone never reads `no_signal`. At 28 trees the interval half width is about 0.39, so only a rho near 0 can prove no signal.

`fno doctor evals graduate <id> --demote` adds the `demoted` tag, and a person ships the PR. A demoted task leaves `--tag` selection and the change gate, and `--task <id>` still runs it. The tag edit voids the cohort pin, so the same PR re-pins `bank_rev`.

The first read, 2026-11-02, over 28 main trees from 2026-10-05 to 2026-11-01:

- Noise: same-tree sd 6.11 points. `gate-seal-head` read 68, 76, 64, and `gate-seal-free` read 44, 40, 52. Between-tree sd 5.27 over 29 main trees (the 28 days and the `gate-seal-head` tree), week means 68.7, 73.1, 74.3, 70.6. Not separable.
- The mean score per tree against corrections: rho 0.05, q 0.93. Against reverts: rho -0.46, p 0.013, q 0.29. Against review fails: rho 0.14, q 0.93.
- Outcomes joined: 78 of 81 corrections, 28 of 29 reverts and 660 of 678 review fails. 20 reverts named the commit they revert.
- Verdicts over 25 goldens: 2 `constant_fail`, 7 `constant_pass`, 16 `underpowered`, 0 `predicts`, 0 `no_signal`. Both `constant_fail` tasks are demoted.

The limit, plainly: 28 repeat-1 trees and 81 corrections cannot prove a task useful, and no task reads `predicts` after the BH step. The reverts read on the mean score is the strongest lead, and it does not survive the correction. More trees, more repeats per tree, or a seat on each outcome can settle it.

## The change gate

<!-- doc-claims-ok: a commit status name, not a path -->
The daemon checks every open PR that changes behaviour, and posts one commit status, `evals/gate`. CI does not run this: CI has no worker lanes, and a bank run needs a spawn-capable machine. Each `evals-arm` tick runs one pass. The tick waits on no run, and a later tick reads the history rows, so a daemon restart loses nothing.

- **The main run.** Once a day, the tick runs one cohort per seat at `origin/main`. Each uses 3 repeats and 2 workers. The worker seat runs every `golden` task on `evals.gate.lane`, as cohort `gate-main-<date>-<hash>`. The lead seat runs the `lead` tasks on the first lane of `agents.profiles.role.lanes`, as `gate-main-<date>-<hash>-lead`. One seat runs at a time, and the worker goes first. A role profile with no first lane fails the lead seat with that cause, and the worker seat still runs. The hash covers `routing.models` and `agents.profiles`, so a route change starts a new run at once. Each finished cohort with a grade becomes its seat's baseline, and it is compared to that seat's one before. Sometimes the evals tree (`evals/` or the runner) differs between the two cohorts' `bank_rev`s. Then the new cohort is a fresh baseline and no compare runs. A harder bank will file every newly failing golden as a regression. On 2026-11-02 the main pass rate fell from 147/150 to 53/72 for this reason. The bank moved from multiple choice to recall and hid its answer keys. A fixtures-only tree had passed 25 of 25 goldens. A compare never crosses seats. A regression files one node, keyed like the scheduled bank's. A call the older baseline's own window cannot prove reads withheld in the note. It files no node. The compare lands in `<history dir>/evals-gate/compare-<cohort>.json`. Read it again with `fno doctor evals report --compare <older> --to <newer>`. No person starts these runs. Two nights after install, the first compare exists. A run that writes no grade does not spend the day. The tick tries again an hour later, up to 3 tries a cohort. `state.json` keeps the cause under `main_failure`. After the third try with no grade, the tick runs the seat once more. It uses the fallback lane, `claude-sonnet-5-5`, as cohort `<cohort>-fallback`. Before any launch the seat pick resolves against the routing inventory. An undeclared pick moves to the fallback seat. A fallback that also refuses fails the seat with the runner's cause. This blocks a doomed run on a capped lane. A capped main lane, such as the zai 5 hour limit, then cannot leave a day with no graded rows. A fallback cohort is never a baseline and is never compared. Zai burns credits twice as fast from Monday to Friday, 06:00 to 10:00 UTC. No gate run starts on a zai lane then. The main run, the head run, and the weekly capability run wait for 10:00 UTC. A failed launch records the last line that reads as a cause, not the first line of stderr. Each leg's output lands in `<history dir>/evals-gate/main.log` or `head.log`, replaced at each launch.
- **The head run.** This covers an open PR from this repository. Its diff must touch `skills/`, `agents/`, `hooks/`, `commands/` or `evals/bank/`. A diff in `crates/` or `cli/` also counts. Some bank task must name a path it touches in `covers:` (see The path map). A crate diff that no task covers runs nothing and posts nothing. A covered head gets a pending status. Then the daemon runs its tasks at that head on the worker seat, as cohort `gate-head-<sha>`. It compares them to the worker baseline. A regression call reads the baseline as stable. A golden that failed any of its newest same-day main grades reads unstable. The call is withheld, and the gate names the bar and the rate. A baseline that predates a task the head grades answers the compare with no rows. The head then reads pending, never red, and re-runs once a main run covers its selection. The tick launches nothing in the meantime. A PR that breaks only lead behaviour shows on the next main run, not on that PR. It uses 3 repeats and 4 workers, one PR at a time. A newer head kills the older run. A PR from a fork never runs, because its hooks and skills run on this machine. A changed `skills/`, `agents/`, `hooks/` or `commands/` file that no live golden names in `covers:` is listed in the status as `no golden covers: <files>`. The whole `gate` tier still runs, but a golden worker loads no plugin, so it reads a file only if it opens it. The note never turns the gate red.
- **The path map.** A bank task can carry `covers: ["skills/target/"]`. That list holds path prefixes ending in `/`, or one exact file with an extension in its last segment. A head that changes a file under a prefix, or that exact file, runs that task. A bare stem (`"crates/fno"`) refuses: it also matches the sibling `crates/fno-agent`. The gate decides from main's bank. Then it reads the task set at the head sha, as it does for `gate` tasks. A PR that edits the map also touches `evals/bank/`, so it is gated anyway. A task whose `covers:` names `crates/` never runs here (see No build). A bad `covers:` value refuses to load and names the task and the file.
- **No build.** The gate compiles nothing on the daemon machine. If a task's `covers:` names `crates/`, or its grader calls cargo, the task needs a build. The gate drops such a task, on main and on every head. The deployed binary is not the head's code, so its answer proves nothing about the head. Put that check in a CI test, because CI builds every head that touches `crates/`. The five `golden-cli-*` tasks moved there on 2026-12-23. The test is `the_commands_the_rules_name_are_still_listed` in `crates/fno-agent/tests/help_walk.rs`. Their old rows stay in the history. The scheduled bank is a different run, and its cargo tasks still compile. Those graders share one `CARGO_TARGET_DIR` (`temp/fno-evals-cargo-target`), so a repeat build is incremental. A cargo grader that times out on an empty cache says so.
- **The task set.** A diff that touches a gated path runs the tasks tagged `gate`. A diff that touches a `covers:` prefix also runs those tasks. A crate-only diff runs no `gate` task. Both sets drop the exceptions that follow. The gate reads the task set at the ref being tested, through a detached worktree. The daemon checkout can sit behind that ref. So a golden the ref adds runs at once, before the checkout moves. The worktree seat has one owner. The swap holds an exclusive lock, so two ticks cannot tear the slot out from under each other. A failed head checkout belongs to the slot, not to the head. The gate then tries the slot once an hour and files one notice that names the folder. Until a checkout lands, a head grades against the bank in the daemon checkout. An add killed halfway leaves a folder that git refuses to remove. The gate deletes that folder itself on the next try. A head that the repo already holds is not fetched again. A task with no file at that head stays out, because the head branched before it landed. A task whose baseline median is over 180 s stays out too.
- **The fail rule.** Red means one of two things. A task went from always pass to always fail over 3 runs. Or a task with baseline grades has no result. A baseline that answers no rows for the head's selection is not red. The status reads pending, and the head re-runs once a main run covers the selection. A move to flaky is green and lists the task. A task with no baseline is green and counted. A golden whose failure type is unproved cannot turn the gate red.
- **Proof of catch.** On 2026-11-07 two proof branches broke gated behaviour on purpose. The gate read red at each break head. Leg one removed the find row from the backlog command table. The control head read success first, and the break head read `regressed over 3 runs: golden-cli-backlog-find`. Leg two inverted the help rule in the target skill, so a refused step reads as stop and wait. The control head read a red that named only `golden-review-before-pr`, the known false-red on that lane. The break head read red and named `golden-blocked-tell-lead`, which had graded at the control on the same lane. Both proof branches closed unmerged. The limit stands: a pass-rate drop short of three of three reads green. A lead-seat break shows only on the next main run. `golden-review-before-pr` stays unproved until it holds a grade on main.
- **The limit.** A head run has 20 minutes, counted from the moment it has the machine's run slot. A run that waits behind another run has no limit, and its status stays pending. A run that ends in that queue reads `not run`, and the gate runs it again. Past the limit, the daemon kills the run. The grades already written survive the kill. The status reads pending and names the graded count. The gate re-runs only the tasks still short of 3 grades. A short task reads pending even where a baseline covers it. A fully graded run grades on its rows. A run that completes no new task reads red. A rerun that adds no grade reads red. The status names the cause and the clearing command, `fno agent internal evals evals gate-retry <sha>`. That command also clears any other no-result status.
- **The PR's own start.** After CI starts, run `fno agent internal evals evals gate-run` for the open PR head. The sha defaults to the checkout HEAD. The command takes the one head slot under the gate lock. The arm's pass and the minute settle take the same lock. One pass owns `state.json` at a time. A pass that finds the lock held skips. It launches the same detached run as the arm. The same budget cap and spawn-gate admission apply. A busy slot or a held gate queues the head for the arm. The daemon still settles the run and backstops any head nobody started.
- **The machine's refusals.** A refusal measures the machine, not the bank, so it never turns the gate red. While the machine runaway brake holds, the tick launches no gate run. Queued heads and due main cohorts stay due and launch on the first tick after the brake lifts. A run whose workers the machine refused can still leave a task with fewer than 3 grades. On a head, that task reads pending, with or without a baseline, and the gate re-runs the head. On main, the cohort is no baseline and spends one try, so a spawn failure that never clears cannot relaunch the cohort all day.
- **The budget.** `evals.gate.daily_usd` (default 15) caps the day's estimated spend. Each attempt prices at its lane's `evals.gate.lane_usd` entry. A lane the table does not name prices at zero. The cap binds only lanes a price names. A grade-only row, with `obs.worker_required` false, starts no worker and counts 0 USD. A row with no readable lane counts 0 USD. Over the cap, a head is red and names the key. It re-checks on every tick, and never waits for a new UTC day. Priced at zero, the lane launches the same day. A main seat holds, and its note names the budget. Set `daily_usd` to 0 to turn the gate off. `evals.gate.lane` (default `zai-flash`) names the worker lane. All three keys live in `config.toml`. A price entry reads a number or a numeric string.
- **The merge door.** Evals are evidence, so a red, pending or missing evals status does not hold a merge. The receipt carries `evals_gate_red`, `evals_gate_pending` or `evals_gate_missing` in its `warnings` list. `fno do pr status` prints those warnings beside the separate CI verdict. The gate still runs and records its results. `<history dir>/evals-gate/state.json` holds the last pass's note.
- **First install.** Until the first main run gives a baseline, the head run posts nothing. A fresh install holds no PR on a check it cannot do yet.
## Propose and prove

The change gate only refuses a regression. It never asks whether a change helped. The propose-and-prove loop asks that question. A week of golden failures drafts one candidate change per failing type. The bank proves it on goldens the proposer never read. Only a measured gain opens a PR.

- **The cycle.** The evals arm launches one cycle every `evals.schedule_days` (default 7), under the claim `evals:propose-run`. It holds on `loops_pause`, the RAM gate and the runaway brake, like the other legs. A tick that just launched the weekly capability run waits for the next tick. `fno agent internal evals evals drafts changes` runs one cycle now. It takes the same claim, and it refuses with exit 3 while a cycle is in flight. Each cycle writes a cycle mark to the ledger, and the leg's week counts from the newest mark.
- **The clusters.** The cycle reads `report --by-failure-type`'s fold over the history. It keeps each proved failure type with a failing golden, in cost order, two at most. A type whose grader is unproved never picks, because an unproved grader cannot prove a gain.
- **The split.** A fixed rule puts each golden id in train or held-out (D2982). The rule is splitmix64 over the id bytes, seeded with the power block's seed (20261102). An even word is train. An odd word is held-out. The rule never reads the bank, so a new golden never moves an old one. The receipt prints the rule.
- **The proposer input.** The proposer reads the type's id, description and cost. It also reads the rule and quote of each train golden. It never reads a prompt, a grade, an expected answer or a metrics fixture. A type with no train golden reads only the case quotes. Before the call the cycle scans the built text for any held-out prompt, expected answer, grade command or grade pattern. A hit refuses the cluster as `answer_key_leak`.
- **The call.** The proposer runs once in a sealed tree at origin/main, so `evals/bank` and `evals/fixtures/metrics` are not on disk. It has read tools only, through the reader route profile `evals-propose` (default model sonnet), and 600 seconds. It replies with one JSON object: `change` with full-file edits, or `keep_base`. `keep_base` is a valid answer, and it spends no bank run.
- **The tripwires.** A change edits at most 3 files. Each one is `AGENTS.md`, a `docs/` page, a `skills/*/SKILL.md` or a `skills/*/references/` page. Hooks, routing and fnh changes wait on their own nodes (D2977). Some edits hold an 8-word run from a golden's prompt, expected answer or grade. Such an edit refuses as `answer_key_quote` and names the golden. A refusal spends no bank run.
- **The proof.** The candidate is one commit on a local ref, `refs/fno/propose/<date>/<type>`. It starts from the same origin/main sha as the base, and nothing is pushed. The cycle asks every proposer first. When one reply is a change, the cycle runs a fresh base cohort, `propose-<date>-base`. It also runs one cohort per candidate, `propose-<date>-<type>`. Each runs every golden at 3 repeats and 2 workers on `evals.gate.lane`. The base is always fresh, so a flaky golden's lucky week cannot read as a fix. Both run as non-baseline variants, so a propose row never moves the baseline report.
- **The budget.** Before the base runs, the cycle writes a budget line to the ledger. It names the base attempts, the candidate attempts and the proposer calls. `evals.propose.cycle_usd` (default 10) caps the estimate, priced at the lane's `evals.gate.lane_usd` entry. Over the cap the cycle drops candidates from the last. A cap that fits no candidate refuses the cycle. After each candidate run the cycle counts the history rows by `attempt_id` for the base and that candidate. A count off the plan, or a repeated id, refuses as `count_mismatch` and ships nothing.
- **The gain rule.** The cycle folds base against candidate twice. The held-out goldens give the power. All goldens give the regressions. A ship needs three reads. The held-out power block reads `beats_noise`. Its mean is positive. The all-golden view has no regression and no break. Any other read ships nothing. The power verdict ignores the sign, so a large negative move reads `regression`, never a ship. Under 5 informative held-out tasks reads `underpowered`. Otherwise it reads `inside_noise`.
- **The PR.** A ship opens one PR on branch `evals/propose-<date>-<type>`. The body names the type and both cohorts. It gives the held-out paired delta, its CI95 and the noise floor. It lists the goldens fixed and regressed over the whole tier. When the change touched one file, its attribution reads `helped`. Otherwise it reads `confounded`. An open PR on that branch reads `already_open` and opens nothing. A ship also appends a `kind: pr` row to the learnings ledger. Its score is the held-out paired delta, so `evals report --learnings` lists the gain.
- **The ledger.** Every cluster lands one row in `~/.fno/db/evals/propose/ledger.jsonl`, shipped or not. The row names the cycle, the type, the verdict, the cohorts and the power block. A ship adds the PR url. A cluster the cap dropped reads `dropped_by_cap`. A cluster that failed reads `refused` with the cause.
- **Probation.** Each cycle starts with probation. A shipped change whose PR merged waits for 7 worker-seat `gate-main-` cohorts whose trees contain the merge. Lead and fallback cohorts never pool. Then the loop folds the proof's base cohort against those cohorts pooled, on the held-out goldens. Only goldens graded on both sides fold. A golden with no live grade never reads as a break. A positive `beats_noise` records `kept`. A negative `beats_noise` retires the change, and so does a regression on any golden. Retiring opens a revert PR (`git revert -m 1 <merge>`) and records `retired`. `inside_noise` after 21 cohorts retires the change too. Sometimes another shipped change merged inside the same window. Then `inside_noise` alone never retires either one: after 21 cohorts the row reads `confounded`. A cluster golden can read unproved, or error in the post-merge cohorts. Then the row reads `suspended` and nothing opens, so a broken grader never retires a good change.

## Failure types

`evals/bank/failure-types.yaml` names each type and its cost tag, and `cost_order` ranks the tags. A golden names its type in `failure_type`. The label `none` marks a golden with a passing source case. It is not a type, and it can always fail a gate.

`report --by-failure-type` prints each type in cost order, then by failing goldens. If a golden's newest `--repeats` baseline grades read `always_fail` or `flaky`, the golden counts as failing. With too few grades it counts as no result.

A metric proves a grader before anyone trusts it. Each golden has `evals/fixtures/metrics/<id>.yaml`, with `good` and `bad` cases written as file contents. `report --check-metrics` writes each case to a temporary directory and runs the golden's own `grade:` list there. A proved type has at least 3 good and 3 bad cases per golden. Every golden passes its good cases and fails its bad cases. The line for an unproved type names the case that broke it.

A golden whose type is not proved lists under Unproved in a compare, and it cannot make the compare exit 1. With no readable catalog, nothing reads unproved, so a regression still fails. The gate's compare proves only the types of the tasks its lists name. It writes each proof to `evals-gate/proofs.json` as it goes, so a killed pass goes on at the next golden. A kept proof holds until the build or a file it read changes, and a failed one is dropped after its grade.

A rubric golden's grader is model-graded, so its proof reads recorded verdicts and never spawns on a gate tick. `report --check-metrics --spend` runs the judges over the fixture cases once and writes `evals/fixtures/metrics/<id>.verdicts.jsonl`; the proof then reads that record, and a missing or stale record (the prompt hash moved) reads not proved. A rubric golden's type reads proved only when its cases pass with the recorded verdicts and its judges hold the agreement bar: `report --judge-agreement <labels.yaml>` prints n, raw agreement and Cohen's kappa per judge, and the bar is n >= 100, agreement >= 0.90 and kappa >= 0.80 (the APEX-Accounting judge read 97.1 percent agreement and kappa 0.857 against three experts). `--draft-labels <labels.yaml>` prints the (case, criterion) pairs still missing labels, verdicts hidden, so nobody grades to their own answer. The seed rubric golden carries no `gate` tag, so the head run never picks it; the daily main run does run it, and its spend is capped by `evals.gate.daily_usd` like any worker attempt. `macro` patterns stay out of this list: they are session and fleet states such as `termination:NoProgress`, which a fixture cannot reach.

## Trend

The variant axis answers "did this change help?". The trend axis answers "are we regressing week over week?" - the question `--compare` cannot, because it scores git refs, not time.

Where the history lives: `~/.fno/db/history/evals-history.jsonl` (`config.paths.evals_history`), one append-only line per task-run, one writer. It is not a git artifact: a bank run needs a spawn-capable machine, and rows are per machine. It is not a second journal either. The `evals_scheduled_run` event is the receipt that a run happened. The history rows are what it graded.

A window is `evals.stale_days` days (default 7) - the same length every health surface already calls "recent". `fno doctor evals trend` scores the recent window `(now - W, now]` against the prior window `(now - 2W, now - W]`, per task, with `improved`, `regressed` or `unchanged` verdicts. Tasks present in only one window land in the missing lists with no verdict. `regressed` names regression-tier tasks whose verdict is `regressed`, and drives exit 4.

A window needs 3 grades of a task to say anything about it. With fewer on either side the verdict is `insufficient`, and it never drives exit 4. One run per window flipped tasks between 0% and 100% and fired the alarm on nothing, so the scheduled run repeats each task 3 times. A manual `--repeat 1` run grades a task but cannot alarm on it.

The default report's regression alarm reads the recent window too, under the same 3-grade floor. A task below 100% on fewer grades prints in a separate `no alarm` line, so a thin window never reads as a clean one. A 50-day-old flake fixed three minutes later no longer holds exit 4 open. `tiers`, `tasks` and `flakes` stay the all-rows long view. `fno doctor` prints `evals REGRESSING - <ids> dropped against the prior <W>d window`, and `fno backlog triage health` appends ` REGRESSED <n>` to its evals line.

## PostHog events

Each attempt in the history can reach PostHog as one `fno_eval_run` event. A daemon arm posts new attempts every five minutes to the `/batch/` capture route. We use events and not the OTLP export, because PostHog files OTLP records as logs and its trend insights read events.

```toml
[telemetry.eval_events]
enabled = true
host = "https://us.i.posthog.com"
token_env = "FNO_POSTHOG_PROJECT_TOKEN"
```

The export is off by default, and `telemetry.otlp.enabled` does not turn it on. The token comes from its own env var, so the daemon must see that var. `OTEL_SDK_DISABLED` and `DO_NOT_TRACK` force it off. An empty token refuses.

The properties are `task`, `tier`, `cohort`, `variant`, `grade`, `failure_type`, `seat`, `lane` and `sha`. `grade` reads `pass` or `fail` for a valid grade. For any other attempt it reads the attempt status, such as `infrastructure`, so plumbing never counts as a failed task. `seat` reads `lead` for a task tagged `lead`, else `worker`. No event carries `reason`, `obs` or a path. A value that is not an identifier stays home, so a worded `--cohort` never leaves. `log_content` does not apply here. Events are personless and share the distinct id `fno-evals`.

Delivery is at-least-once. The attempt id is the event uuid, so PostHog merges a redelivered event. A 2xx marks the batch delivered, a permanent 4xx drops it, and anything else holds it for the next beat. Each beat reads the last 24 hours, so an outage longer than that loses those attempts and the local history keeps them. State lives in `~/.fno/agents/otlp_export/eval_events_state.json`.

`fno agent internal evals evals events` prints the next batch with the token redacted and never sends. The posture goes to stderr.

`evals/posthog-views.json` defines the views: two trends (pass rate by seat, failures by failure type) and one alert on failed regression tier tasks. After the first event lands, create each with the `insight-create` and `alert-create` tools of `posthog-cli api`. An alert also needs `subscribed_users`, so the file leaves that field to the person who applies it.

## Attempts, grades, and declared cohorts

An **attempt** is one planned execution of a (task, repeat) slot. A **grade** is a valid task verdict: the grader ran and returned a result. They are separate things, and the report keeps them separate.

Every attempt persists as one history row. The row carries a unique `attempt_id` and an `obs` block of structured observations: fixture prepared, worker started, grader ran, grader result. The `fno agent internal evals attempt` door classifies each row from those observations alone. The verdicts:

- `graded` - a valid task grade, pass or fail. A stall is a worker that started and ran out its budget. It grades as a fail with no grader run, and it does not retry. Spawn exit 124 is a stall. If exit 12 says the run timed out, it is a stall too. A registry failure before launch also uses 12.
- `infrastructure` - the fixture never prepared (retryable)
- `unavailable` - the worker was lost: spawn refused, cancellation, or the gate (retryable)
- `ungraded` - the worker ran but produced no grader result (retryable)
- `legacy` - no structured evidence

The report, trend and alarm drop legacy rows. They have no grade behind them, and they made up 33 of 57 regression attempts on 2026-11-02. The report prints how many it dropped. Each row stays in the history file.

`run` prints each task's line from the same verdicts. An `unavailable` attempt is no failed run. Three refused spawns print `0/3 pass, 3 unavailable  (pass^3=INCOMPLETE)`, never `pass^3=FAIL`. Each one lists as `run N: unavailable: <reason>`. `pass^k` reads `FAIL` only for a measured failure. The last line says reliability is incomplete, and the exit code stays 0.

Only a run that dies before a verdict is retried. `run` reruns that repeat once, as `attempt_index` 1. If it dies again, the live runs decide. A graded failure is a final answer, not a plumbing problem. It never retries and never consumes a retry. Rows carry the raw `reason` strings. Nothing classifies by text matching.

The report never lets a plumbing failure dilute the headline. A modern task's `pass@1` divides passes by **valid grades**. Infrastructure, unavailable, and ungraded attempts stay visible in `attempts` and in `runs`. The tier line prints the same fraction it rates, then names the rest: `capability: 4/20 pass (20%); 75 of 95 attempts not graded`. A task with no valid grade prints `[NO GRADE]`. It never fires the regression alarm or a regressed verdict. No task's rows are dropped: with `--planned '{"task": N}'` the report also shows `expected_attempts`, `missing_attempts`, and `completion`. Unrun work can never improve the picture.

**Declared cohorts** live in `evals/bank/cohorts.yaml`: `bank_rev` (the pinned revision) plus `train`, `validation`, and `qualification` id lists. The split validates natively before any worker call (existence, uniqueness, disjointness). A tier run that names no cohort grades through a void or invalid split with a warning. The held-out claim doors re-validate fail-closed, and a void split makes no claim to poison. A run that picks a cohort still refuses. Its rows are meant to join the cohort machinery, and a void split strands that spend. When the bank files change after the pin, a split pinned to that rev is void. Redeclare it. Nothing infers a percentage split from a tiny bank: no declaration, no held-out claim. A bank change also files one keyed redeclaration node the day it happens (origin key evals-cohort-split, deduped while open). The ask lands while the bank is still fresh.

- `fno doctor evals export --out FILE` writes ONLY train-cohort rows (tagged `role: train`) for prompt tuning. It refuses without a declared, valid, bank-current split. Held-out prompts and trajectories never enter a tuning view.
- `fno doctor evals qualify` prints the allowed aggregate projection for the qualification cohort: coverage, passes over valid grades, attempt breakdown, and `wrong_rev`/`legacy` exclusions. A missing split, an empty qualification list, or a stale pin reports `{"qualified": false, "reason": ...}` honestly. It never prints a held-out prompt, trace, or per-attempt row.

## Lanes

A **lane** is a NAME joined against the existing `config.routing.models` inventory (harness, model, effort, route, account). `agents.profiles.*.lanes` already references these same rows. This is never a second model/effort enum. An unknown lane name refuses and lists the declared lanes. A lane that config never declared cannot be requested.

`fno doctor evals run --lane astra-high --cohort astra-trial` resolves `astra-high` from config and runs every selected task by the `config.routing.models` inventory row (harness, model, effort, route, account). Every history row from the run records:

- `requested_lane` / `requested_harness` / `requested_model` / `requested_effort`: what was asked for.
- `observed_harness`, `observed_model`, `observed_model_basis`, `observed_effort` and `observed_session_id` are read once from the transcript store. The read runs after the worker finishes, and nothing re-derives them. The native observe door is `evals-attempt` with stdin `op: observe`. It finds the transcript by its unique workdir. Opencode reads from its sqlite session store. Claude and footnote read as session records. A footnote record is `~/.fno/sessions/<project-slug>/<fno_id>.jsonl`. A claude transcript in `~/.claude/projects` reads through the adapter in `crates/fno-agent/src/runtime/claude_records.rs`. For both, the first cwd names the workdir. The model is the reported model of the `model_response` records. Claude repeats one API message over several rows. The adapter counts its usage once. A footnote transcript with an unknown non-ignorable record type reads `unverified`. The door returns the observed fields plus `usage` and `usage_source`. `usage` holds input, output, cache read and cache write, summed over the attempt. `observed_effort` and `observed_model_basis` stay null today. No store carries them for a headless attempt.
- `usage` / `usage_source`: token usage summed over the attempt from the same transcript. Null (never zero) when the store has no readable transcript (AC10-EDGE).
- `lane_status`: `ok`, `substituted`, `unavailable`, `not-applicable`, or `unverified`. When the transcript shows a different harness or model than requested, the run is `substituted`. It is never counted as a sample of the requested lane. A refused spawn is `unavailable`, and no model is graded as the requested one. A grade-only task never attempts a worker, so a `--lane` on it reads `not-applicable`, never a false `unavailable`. When the store holds no transcript for the attempt workdir, the run reads `unverified`. The same holds for a harness with no reader yet (zcode). The run is real, and its identity stays unconfirmed. pi reads its own store through the spawn leg's resolver (env session dir, settings, or the default per-cwd layout). The pi fold reads identity only, so `usage` stays null there.
- `experiment_id`: the `--cohort` id, the join key the cohort report folds by.

Treat `unverified` as "probably ran as requested but not independently checked", not as a failure. Only `ok` and `substituted` carry a checked identity.

## The cohort comparison report

`fno doctor evals report --by-cohort [--prices <manifest.json's table>]` folds the history by `experiment_id`. One row per cohort lists attempts, graded, scored and accepted. Scored rows are the ones the rate reads, and accepted rows are scored and passed. The row also lists the pass rate, its 95% Wilson interval, and the `lane_status` counts. It counts each `requested_lane` and `observed_model`, so a `gate-main` cohort reads as a seat. A row with no lane counts under an empty lane, never under a real one. Exclusions count by reason: substituted, unavailable, infrastructure, ungraded, contaminated via the row's `excluded_reason`. The row also carries median wall time, tokens, and dollars per accepted change. Cost reads `unmeasured` unless every scored row carries usage and a complete price line for its model. A complete line has input and output rates, plus a cache rate for any cache tokens the row carries. A price line missing a rate the usage needs reads as no price line. It never prints a partial sum. `--json` prints the same fold. Rows without lane evidence count under `(no cohort)` and can never join a scored cohort.

`--by-cohort --shipped` names each cohort's suspects. It orders cohorts by the commit time of their `bank_rev` tree, then reads `git log --first-parent` from the previous cohort's tree to this one. Each cohort gets the merged PRs (the `(#N)` squash suffix). It also gets the node ids found in those commits. Last come the plan files in the plans dir named for those nodes. The node ids are inference from commit text. The oldest cohort reads `first`, and a tree git cannot resolve reads `unresolved`, never an empty list. Run it from the repo checkout the trees belong to.

## Comparing two lanes

`fno doctor evals report --compare <glm> --to <opus> --prices <table>` runs the compare on the rows both lanes hold for the same goldens. Each side names its excluded rows by task, and `substituted` and `account-dropped` rows stay unscored. Each side prints dollars per accepted result, or `unmeasured` under the cohort report's cost rule. `evals/harness-fit/manifest.json` holds the price table.

## Plan premise labels

A checkable plan sentence is a Context, Why or audit line that names a path or symbol in backticks. `fno agent internal evals intel --plans` pairs each one with the later records on its node: rulings, notes and the closing note. A ruling or note counts only from the plan's day on, and a wave row is never a record. It keeps the newest 10 records per plan. A classifier labels each pair as supports, contradicts or unrelated. Rows land in `~/.fno/db/evals/plan-labels/rows.jsonl`, and a contradicted premise becomes a candidate, never a golden by itself. A row's `overruled_by` reads only a mechanical fact: a later ruling on the node, a revert, or a supersede.

No rung labels plans until it passes a fixed set of 60 labelled pairs in `~/.fno/db/evals/plan-labels/ladder-set.jsonl`, 20 per label. Two models label blind, and the set keeps only pairs they agree on. Each row reads `person_read: false` until the user checks it, so a model-labelled set never opens a hosted rung. Agreed labels can share an error, so the user also reads a sample of agreed pairs. Contradicts is rare: 28 agreed pairs of 1,340 labelled, most from pools picked for correction words, so a random sample cannot fill that label. `--dry-run` prints candidate pairs for that set, and calls no model. A rung passes at 0.80 balanced with contradicts recall of 0.70 or more. `--plans-ladder` scores fnod first, then tuned kev-9b at `--teacher-url`, and stops at the first pass. The set never trains a model.

Data leaving the machine: fnod and kev-9b stay on loopback, and any other address refuses. A hosted rung sends plan text to a vendor, and a treg route adds treg as a second party. A `--hosted NAME=COMMAND` rung needs two local failed scores, a clean scrub on each pair and `person_read: true` on each pair. Without all three, the run refuses before any call. The command takes a pair's JSON file as its last argument and prints `{"label": ..., "dollars": ...}`. A regex scrub misses third-party and customer names, which is why a person reads each pair. A hosted winner still refuses `--plans`, because the full pass sends far more text. That pass needs its own user ruling, with the per-pair price and the text count stated.

State: these files sit in the `evals/` folder the corpus already uses, and they add no top-level folder. Drafts expire after 30 days. `.seen` and the label files stay.

## Legacy attribution note

A row missing `experiment_id` or `requested_lane` is legacy/unattributed. It folds under `(no cohort)` in the cohort report, never into a scored cohort.

## Run cadence and demand

Without a forcing function an eval harness dies. The bank sat fully built while its history went quiet. A 40-day-old 100% rendered exactly like a fresh one. The demand is built in now. When the bank ages past the schedule, the tick launches the regression tier detached. The health surfaces go red past the window.

- **The tick and the arm.** The daemon's evals phase resolves paths and schedule, then invokes the native `fno agent internal evals arm`. The arm prints one JSON receipt line. It never runs the bank inside the tick, whose wall budget is 480s shared by nine phases. When the newest regression run is older than `evals.schedule_days` (default 7, `0` disables the leg), the arm fires. Only a fleet incident or RAM under `agents.min_free_gb` holds it. A full fleet does not: the bank has a reserved slot. Then it launches `fno doctor evals run --tier regression --repeat 3 -y` detached. The child leads a new process group with stdio on /dev/null. The arm holds the `evals:scheduled-run` claim across ticks. No second run starts while one is in flight. The run is bounded by its own 20000s budget, above three times the tier's 110-minute task-timeout sum. The group is killed on timeout. Graded fails are data: the run still journals as scheduled. Each failing task gets one backlog node, keyed `evals-regression:<task>`. An open node holds the next filing. Plumbing failures are could-not-fire: a refused gate, a timeout, a non-zero exit, an exit-0 run with no rows.
- **The bank's checkout.** The run reads `evals/bank` from its working directory. The launchd tick runs from `$HOME`, so the arm picks the checkout. It takes the first that has an `evals/bank` directory. The order is the plugin root, the cwd and its ancestors, then each registered project (`work.workspaces`). The plugin root counts only as a git checkout. Every task cuts a worktree from the root, so a staged copy grades every task as failed. The child runs there. With no bank anywhere, the arm skips with `no_bank` and launches nothing.
- **The capability leg.** Each `evals.schedule_days`, the arm runs the capability tier without `golden` tasks, as cohort `gate-capability-<date>` at 3 repeats. The `gate-` prefix counts it against `evals.gate.daily_usd`, and an over-budget tick skips the launch. A failed run waits a day before the next try. Failures file no nodes. The run journals `evals_scheduled_run` with `tier: capability`, then opens the graduation PR.
- **The journal and the notice.** Every outcome lands in the global events journal. A pass or graded fail journals `evals_scheduled_run` with task count, passes, and duration. Rows are attributed by their own timestamps, never by a count delta. A plumbing failure journals `evals_stale` with the reason. Past twice `evals.stale_days`, it also carries one OS notice per schedule window. The journal row IS the dedup, so no state file of its own exists.
- **The red row.** `fno backlog triage health` renders the evals line with the newest run's age (`age 9d STALE`). When the trend names regressions, it appends ` REGRESSED <n>`. When the trend drops a task, `fno doctor` adds the REGRESSING line. A stale bank prints STALE with the age and the run command. The lead check-in names why a stale or never-ran bank did not run: `STALE (scheduled run: no_bank: ...)`. No history or no regression row prints UNKNOWN. Unknown never asserts staleness. A fresh, trending-clean bank prints nothing. A red evals row is an escalation, never a gate. Nothing refuses while the bank is stale. The row is what demands the run.
- **By hand.** Run `fno doctor evals run --tier regression` before a risky change. Run `--repeat 5` on a suspect flaky task.

The report has two wired consumers from day one, so the harness is not a write-only artifact:

1. With history, `fno backlog triage health` shows an `evals` line: regression pass rate, flake count, age, STALE.
2. CI-flake suites live as regression tasks, making the flake ledger a graded artifact instead of memory notes.

## Scratch-shape sweep

Agents author throwaway scripts under `~/.claude/jobs/<job>/tmp/`. The scratch-shape sweep (`fno doctor scratch sweep`) notices a recurring question and files one p1 node for it. The census behind the rule table, and the remedy rank per shape, live in the crate's scratch module documentation. That rule table is the shipped classifier.

- **What it reads.** `<jobs>/*/tmp/**/*.py|sh` files with mtime inside the window. The window defaults to 28 days (`config.evals.scratch_window_days`). A file whose git blob hash is in repo history is a copy of source. Flat copies report as the `copy_for_diff` shape. A copy under a directory holding `__init__.py`, `.git` or `pyproject.toml` is checkout residue and is skipped. Only what survives is authored scratch.
- **The recurrence unit is (job, shape).** Files per job measure one agent's habit. Distinct jobs measure the fleet's need. One lead writing 158 mail wrappers in a night is one recurrence. Each new pair emits one `scratch_shape_observed` row to the global journal. A pair already recorded inside the window never re-emits. The journal read covers `events.jsonl` and its rotated sibling. That is the ceiling: one 8 MB generation plus the one before it.
- **Threshold: three jobs.** Set `config.evals.scratch_threshold`, default 3. The threshold counts every walked pair in the window, remembered or not. Two can be one agent twice, because a resume mints a new job dir. Shapes rank by jobs, then files.
- **Only a missing remedy files.** A shape at three jobs does not always have an fno remedy. The census measured `file_patch` at 26 jobs and `git_wrap` at 17 with none. Each shape's remedy row says whether it can file. A report-only shape still emits observed rows and shows in the report. Before filing, the sweep runs the row's help probe. A match means the remedy shipped, so it prints `served:<shape>` and files nothing. A probe call that fails files with the table hint, so a broken probe never hides a missing remedy.
- **One node per run.** `MAX_FILES_PER_SWEEP` is 1. A long list of new nodes is the failure the operator named. Five shapes crossing in one day file one node today. The next files tomorrow. The filing index is the graph. Every sweep node carries `origin_evidence` `scratch-shape:<shape>` and is minted with `--separate`, so text similarity never picks the node. When a scratch file is newer than its last write, a live keyed node folds (`--wave-of`, no new id). A same-day re-run adds nothing. A keyed node done inside the window suppresses. A keyed node done before the window refiles with `--caused-by`.
- **State words on stdout.** One per line, never silent: `ok`, `insufficient: <reason>`, `filed:<id>`, `folded:<id>`, `suppressed:<id>`, `served:<shape>`, and `would-file:<shape>` under `--dry-run`. The sweep classifies shipped fixture specimens before touching the real jobs dir. A classifier that finds nothing there prints `insufficient: control failed` and emits nothing. A broken classifier can never read as a quiet machine.
- **Command hint.** Details name the census rule, the file and job counts, and the three newest specimens. The hint names the missing command or flag. A probe reads the `--help` of the group the missing leaf joins, because a retired root no longer answers.
- **Reading it.** `fno doctor scratch report` renders the ranked table from the journal: shape, files, jobs, monitors, first and last seen, filed node. `--json` serves machines. The sweep runs as stage five of the daily eval-sweep ignition. It is bounded and logged to `.fno/logs/eval-sweep.log` like every other stage.

## Delivered text

`fno doctor --context-audit` measures files on disk. Add `--delivered` to measure what sessions were shown. It reads the Claude and Codex transcripts of the last 14 days on this machine. It prints counts of characters and never a line of a message.

```bash
fno doctor --context-audit --delivered
fno doctor --context-audit --delivered --days 7 --until 2026-12-24T00:00:00Z --json
```

Use `--until` to repeat an older count, or to compare the days before a change with the days after it.

**Parts.** Each session's text splits into five parts:

- `catalog`: the lines that list fno skills and agents.
- `entry`: the text of a `SKILL.md`.
- `references`: the text of an installed reference file that a session opened.
- `rules`: the lines under "Rules governing this prompt".
- `mail`: agent mail, as its own turn or inside a reminder.

**Repeats.** A repeat is text that the session already had since its last compaction. Rules and reminders compare line by line. `inform at prompts` is the share of rules that a session filter is free to drop. Codex does not record which event carried a rule, so its line reads `unknown`.

**Groups.** The report covers main sessions that loaded `lead`, `target`, `review` or `blueprint`. One session can be in two groups. A session that loaded `lead` never counts as a target session. A session keeps the skills it loaded before the window, so a lead that runs for weeks still counts as a lead. Only characters inside the window count. The skill text medians use sessions that loaded the skill inside the window and had no compaction.

**What does not count.** A result that a transcript holds twice counts once. The freshness check on a skill file shows none of its text, so it is left out. Text with no figure prints `unknown`, never 0. The last line names what the report cannot see, such as cost and the sessions of other harnesses.

## Context-to-outcome trace

`fno whoami scoreboard --plan-fidelity` derives a context-to-outcome trace from the ledger, backlog graph, and canonical event journal.
It does not persist a second graph or treat a terminal label as downstream evidence.
A context-pruning or graph-widening comparison is labeled an improvement only when its event-carried contract declares the cohort members, observation window, exclusions, budgets, and declaration time before the window starts.
Every selected trace must also carry a falsifiable CI, review, merge, revert, recovery, latency, or spend observation.

The table below is maintained manually. When the contract changes, compare it with the trace fields in `crates/fno-agent/src/eval/scoreboard/context_trace.rs`.

<!-- context-outcome-fields:start -->
| Field | Derived from | Meaning |
|---|---|---|
| `objective` | graph, ledger | Objective or node title attributed to the delivery. |
| `plan_node` | ledger, graph | Canonical backlog node identifier. |
| `plan_path` | ledger | Path to the delivery plan, when recorded. |
| `worker_session` | ledger, events | Session that produced the delivered commit. |
| `claim` | claim events | Historical claim observations; never current ownership truth. |
| `commit` | ledger, loop_check | Exact delivered commit when observed. |
| `evidence_receipt` | ledger | Existing receipt reference; the trace never invents one. |
| `pr` | ledger | Pull request number and URL. |
| `context` | context_snapshot event | Harness, entry state, delivered bytes, tokens, source hashes, and measurement completeness. |
| `outcomes.ci` | loop_check events | Latest observed CI state. |
| `outcomes.review` | review events, loop_check | Review verdict and finding observations. |
| `outcomes.merge` | events, graph | Observed merge outcome. |
| `outcomes.revert` | events, graph | Observed revert outcome. |
| `outcomes.recovery` | recovery and handoff events | Recovery observations without changing resume behavior. |
| `outcomes.latency_minutes` | ledger | Recorded delivery latency. |
| `outcomes.spend_usd` | ledger | Recorded delivery spend. |
| `completed_at` | ledger | Recorded completion time. |
| `missing` | derived | Observations absent from the trace. |
| `falsifiable` | derived | True only when at least one downstream observation can disprove a claim. |
| `provenance` | derived | Canonical inputs that contributed to the trace. |
<!-- context-outcome-fields:end -->

## Per-plan blueprint quality report

`fno whoami scoreboard --plan-report --since 28 --json` answers four questions per blueprinted node: who wrote the plan, how long blueprint-to-execute took, whether execution matched the plan, and how the work landed. When the inputs cannot support a field, it prints `{"unmeasured": "<reason>"}`, never a zero. Each aggregate carries its denominator beside its counts, and any cell under five rows prints the count without a rate.

The report reads PR file lists from the node's own checkout first. The local arm takes the newest commit whose subject carries the PR number and diffs it against its first parent. A node with no local checkout, no match, or a failed read falls to `gh pr diff`. One `gh pr diff` per row measured 28.7 to 45.1 s on 2026-12-14. A 28-day window holds 52 PR-bearing plans on the capture machine, so the fallback keeps the stage inside its bound. The parity golden pins the fallback leg through its fixture stub.

The view adds no files of its own. The daily eval-sweep ignition runs it as stage six and files the JSON at `db/evals/plan-report/<date>.json` in the state root, beside the other evals artifacts. A failed stage logs its rc to `.fno/logs/eval-sweep.log` like every other stage, and the dated file keeps the last good report.

## Delivery classification

Every scoreboard view reads one delivery classifier (the Rust keeper's
`scoreboard_classify` op). It distinguishes a merged PR, a delivered code
node, a delivered document and a session stop. A confirmed merge delivers
with no ledger row; a session terminal on a known unmerged node records
evidence and never a delivery; a terminal on a node the graph lost counts
as `inferred`, never as a confirmed merge.

Quality cohorts judge only deliveries that completed the 14-day observation window. Younger deliveries are reported pending, not in the denominator.

The human_touch emission-failure counter is server-instance telemetry, read from `fno mux diag stats --json` with its own measurement window. An unreachable server renders as Unknown, not as a measured zero.
