# Run 0 results: Terminal-Bench 2 through Harbor

This is the iMac run, the one that decides (Amendments 6, 7 and 10). The tables count the record Amendment 13 defines. A 1302 exclusion needs z.ai's rate-limit error in the trial's agent log. Two earlier sets of tables used a substring test that misread ordinary timeouts as rate limits. They sit in their own sections below, labelled. The arm64 pilot sits in its own section and fires no rule.

The numbers come from `run/report_run0.py`. Its `final` mode prints the tables here. With `HARNESS_FIT_LEGACY_1302=1`, its `first` and `retried` modes reproduce both earlier sets exactly.

## Setup

- Machine: Intel iMac, 8 physical cores, 128 GiB, native x86_64. Task images are `linux/amd64`, so nothing was emulated.
- Harbor 0.23.0. One job at a time, 4 trials at once (Amendment 6). Each task keeps its own agent timeout at multiplier 1.0 (Amendment 1).
- Model: `glm-5.3-flash` through z.ai at effort high. The claude-code arm asks for `glm-5.3-flash[1m]` (Amendment 10).
- Harness versions inside the task containers: Claude Code 2.1.286, opencode 1.18.34, pi 1.0.0. Two opencode trials and two pi trials recorded no version.
- Arm order ran: pi, opencode, terminus-2, then claude-code. The seeded order put claude-code second. Its first smoke read as a false negative and the arm ran last (Amendment 10).
- Amendment 12 retries ran on 2026-10-04 from 04:58Z to 12:31Z. Amendment 13 retries ran on 2026-10-05 from 16:33Z to 17:51Z.
- zcode is `unavailable`: the iMac has no ZCode.app, and the zcode adapter stays out of this repo (Amendment 6).

## Per arm

Rate is passed over graded. The interval is a 95% Wilson interval. A trial that timed out with z.ai's rate-limit error in its agent log is an infrastructure exclusion (Amendments 2 and 13). The last rate column scores those trials as failures, as a check on that rule.

| Arm | Trials | Graded | Passed | Rate | 95% interval | Excluded (1302) | Rate, 1302 scored | Other errors among graded | Compute hours | Median trial minutes |
|---|---|---|---|---|---|---|---|---|---|---|
| pi | 89 | 89 | 45 | 50.6% | 40.4% to 60.7% | 0 | 50.6% | AgentTimeoutError 10, NonZeroAgentExitCodeError 3 | 16.8 | 7.5 |
| opencode | 89 | 88 | 56 | 63.6% | 53.2% to 72.9% | 1 | 62.9% | AgentTimeoutError 16, ApiRateLimitError 1, NonZeroAgentExitCodeError 2 | 21.6 | 10.2 |
| terminus-2 | 89 | 89 | 48 | 53.9% | 43.6% to 63.9% | 0 | 53.9% | AgentTimeoutError 33 | 26.3 | 15.5 |
| claude-code | 89 | 89 | 51 | 57.3% | 46.9% to 67.1% | 0 | 57.3% | AgentTimeoutError 27, NonZeroAgentExitCodeError 2 | 25.1 | 13.7 |
| zcode | 0 | 0 | 0 | unavailable | | | | no ZCode.app | | |

## What Amendment 13 changed

The scorer read any `1302` in an agent log as a rate limit. Claude Code's thinking-token counter passes 1302 in most long sessions. uuids, line numbers, file sizes and timestamps carry the same characters.

| Arm | Flagged by the substring test (first results) | Really rate-limited | Flagged but ordinary timeouts | Rate-limited but missed |
|---|---|---|---|---|
| pi | 7 | 3 | 4 | 0 |
| opencode | 7 | 5 | 2 | 7 |
| terminus-2 | 13 | 0 | 13 | 0 |
| claude-code | 27 | 2 | 25 | 0 |

- A really rate-limited trial carries `Rate limit reached for requests`, the message z.ai sends with code 1302.
- opencode prints that message with no code, so the substring test missed 7 of its rate-limited timeouts.
- An original attempt stands unless it really hit the limit (Amendment 4). So the 44 mis-flagged trials count as the graded timeouts they were.

## Retries of rate-limited trials

Each really rate-limited trial ran once more in its own job, with the same settings and 4 trials at once. A retry that hit the limit again stays excluded.

| Arm | Retried | Graded on retry | Rate limit again |
|---|---|---|---|
| pi | 3 | 3 | 0 |
| opencode | 12 | 11 | 1 |
| terminus-2 | 0 | 0 | 0 |
| claude-code | 2 | 2 | 0 |

- 10 retries ran under Amendment 12. The 7 opencode trials the substring test missed ran under Amendment 13.
- Amendment 12 also retried the 44 mis-flagged trials. Those 44 retries are discarded, because their originals stand.
- The set-aside attempts are in `aside-amendment-12/` in the run workspace, with each one's task, times and spend in `logs/amendment12-setaside.jsonl`.
- The first Amendment 12 claude-code launch was stopped during environment setup and run again detached. No agent had started in its 4 trials. Their empty folders are in `aside-amendment-12/claude-code-aborted-relaunch/`.

## Tokens and dollars

Prices are the manifest's list prices per 1M tokens: 0.15 input, 0.03 cache read, 0.50 output. A trial with no usage reads `unmeasured`, never zero (Amendment 2). These tables count the attempts in the record.

| Arm | Input | Cache read | Output | Dollars | Dollars per pass | Unmeasured trials |
|---|---|---|---|---|---|---|
| pi | 30,110,668 | 27,855,808 | 1,552,095 | 1.95 | 0.043 | 4 |
| opencode | 45,320,188 | 41,900,096 | 1,618,410 | 2.58 | 0.046 | 2 |
| terminus-2 | 31,062,108 | 28,792,896 | 2,644,808 | 2.53 | 0.053 | 0 |
| claude-code | 70,335,568 | 65,344,128 | 2,085,842 | 3.75 | 0.074 | 2 |
| total | | | | 10.81 | | |

The study spent 13.66 USD on Run 0 trials in all. 10.81 is in the record. 2.85 went on attempts outside it: rate-limited originals, and the discarded retries of mis-flagged trials.

## Paired by task

Each row compares two arms on the tasks both graded. The difference is the first arm's pass rate minus the second's, in points. The interval is a 95% bootstrap over tasks (4,000 resamples, seed 272).

| Arm vs arm | Tasks both graded | First only passed | Second only passed | Difference | 95% interval |
|---|---|---|---|---|---|
| claude-code vs terminus-2 | 89 | 14 | 11 | +3.4 | -7.9 to +14.6 |
| opencode vs terminus-2 | 88 | 15 | 7 | +9.1 | -1.1 to +19.3 |
| pi vs terminus-2 | 89 | 11 | 14 | -3.4 | -14.6 to +7.9 |
| opencode vs claude-code | 88 | 12 | 7 | +5.7 | -3.4 to +15.9 |
| pi vs claude-code | 89 | 7 | 13 | -6.7 | -16.9 to +2.2 |

## What the table can and cannot say

- Every arm is now graded on 88 or 89 of the same 89 tasks.
- claude-code's earlier lead came from the substring test. It excluded 25 claude-code timeouts as rate limits, and timeouts are failures. Graded, claude-code sits beside the other arms.
- No pair differs beyond noise. Every interval holds zero.
- claude-code timed out on 27 tasks, against 10 to 33 in the other arms. Its median trial ran 13.7 minutes.

## Exclusions and load

- Amendment 11 load rule: 8 opencode trials ran while the 5-minute load passed 16, from 18:00Z to 19:07Z on 2026-10-02. They were set aside and run again in the same job at 12:00Z to 12:44Z on 2026-10-03. The table counts the re-runs. The set-aside trials are in `aside-amendment-11/` in the run workspace.
- No trial in the record ran with the 5-minute load above 16. The highest 1-minute load during any graded trial was pi 14.7, opencode 22.7, terminus-2 19.8, claude-code 24.9.
- 18:29Z on 2026-10-02: unused task images were removed to free disk. Later arms pulled them again during environment setup, before the agent timer (Amendment 11).
- The appendix lists every timeout in the record with the highest 1-minute load during it (Amendment 5).

## Footnote arm, 2026-12-14 (thinking off, not board-comparable)

This arm ran after the other four, on the same iMac, through the same Harbor job settings. It fires no rule. The other arms ran glm-5.3-flash at effort high with thinking on. This arm ran with thinking off, so it is not comparable with them.

Thinking is off because of a footnote defect. z.ai ignores `budget_tokens`. With thinking on, the model spent the whole output cap on one thinking block, at both 8,192 and 32,000 tokens. Headless footnote then ends the run at the cut reply, with no tool call. The smoke trials before this run showed it three times. The adapter now sends `FOOTNOTE_THINKING=off` by default. `FOOTNOTE_THINKING_ARM` sets another value.

- Binary: fno-sh/footnote at `aba6b8cfb8ce20dd9d898b8eae3fb5adb129519d`, built for `x86_64-unknown-linux-musl`. The run's `agent_info.version` reads `a307cc92`, because the manifest pin moved after the run. The binary was `aba6b8c`.
- Adapter changes in `run/footnote_agent.py`: the launch spec names the session's own directory, the host CA bundle goes into the container as `SSL_CERT_FILE`, and the zai output cap is 32,000 tokens.
- Run: 2026-12-14, 3 h 43 min, 4 trials at once. Compute time was 14.0 hours.

| Arm | Trials | Graded | Passed | Rate | 95% interval | Excluded (1302) | Other errors among graded | Compute hours | Median trial minutes |
|---|---|---|---|---|---|---|---|---|---|
| footnote (thinking off) | 89 | 89 | 47 | 52.8% | 42.5% to 62.8% | 0 | AgentTimeoutError 15 | 14.0 | 4.1 |

The median agent time was 2.6 minutes. No agent log carries z.ai's rate-limit message.

| Arm | Input | Cache read | Output | Dollars | Dollars per pass | Unmeasured trials |
|---|---|---|---|---|---|---|
| footnote (thinking off) | 31,966,298 | 27,192,896 | 699,219 | 1.88 | 0.040 | 15 |

The 15 unmeasured trials are the 15 timeouts. A timed-out trial records no usage, so the dollars are a floor. Per trial, the floor is 0.021 USD.

### Paired with the Run 0 arms

Same method as [Paired by task](#paired-by-task): footnote's pass rate minus the other arm's, in points, over the tasks both graded. The other arms ran with thinking on.

| Arm vs arm | Tasks both graded | First only passed | Second only passed | Difference | 95% interval |
|---|---|---|---|---|---|
| footnote vs opencode | 88 | 7 | 16 | -10.2 | -20.5 to 0.0 |
| footnote vs claude-code | 89 | 8 | 12 | -4.5 | -14.6 to +5.6 |
| footnote vs terminus-2 | 89 | 10 | 11 | -1.1 | -11.2 to +9.0 |
| footnote vs pi | 89 | 13 | 11 | +2.2 | -9.0 to +12.4 |

Every interval holds zero. The opencode interval touches it.

### The 15 timeouts

Each task keeps its own agent timeout (Amendment 1). The last column counts the Run 0 arms that passed the same task, out of four.

| Task | Agent timeout (s) | Run 0 arms that passed |
|---|---|---|
| caffe-cifar-10 | 1200 | 0 |
| extract-moves-from-video | 1800 | 0 |
| feal-linear-cryptanalysis | 1800 | 1 |
| gcode-to-text | 900 | 1 |
| gpt2-codegolf | 900 | 0 |
| make-doom-for-mips | 900 | 0 |
| make-mips-interpreter | 1800 | 0 |
| model-extraction-relu-logits | 900 | 1 |
| path-tracing | 1800 | 2 |
| path-tracing-reverse | 1800 | 0 |
| qemu-alpine-ssh | 900 | 0 |
| rstan-to-pystan | 1800 | 4 |
| train-fasttext | 3600 | 0 |
| tune-mjcf | 900 | 0 |
| write-compressor | 900 | 0 |

Timeouts are 15 of 89 tasks, 17%. Five of them were passed by at least one Run 0 arm. All four Run 0 arms passed rstan-to-pystan.

## Footnote arm, thinking on, 2026-12-24 (fires no rule)

This is Amendment 19's `footnote-think` arm: the same 89 tasks, with thinking on. It sits beside the thinking-off section and replaces nothing. The numbers come from `run/report_run0.py thinking`.

- Binary: fno-sh/footnote at `0ef7ca7bbd1e097289d553538f70645c32e239da`, with PR 442.
- Setting: `glm-5.3-flash` on the z.ai Anthropic endpoint, `thinking: adaptive`, no effort field, output cap 32,000.
- Run: 2026-12-24, 12:13Z to 18:44Z, 6 h 31 min, 4 trials at once. No setting changed during the run.
- Smokes before it: opencode 1.19.6 reached the endpoint and was graded. The footnote smoke showed thinking, 4 tool calls and a graded result.
- Build: the footnote source at that sha, in an amd64 `rust:1-bookworm` container with `musl-tools`. The command was `cargo install --locked --path <source> --target x86_64-unknown-linux-musl`.
- Workspace: the binary sits at `$WS/bin/linux-amd64-0ef7ca7/footnote`. Copy `run/footnote_agent.py` into `$WS`. `setup-imac.sh` does neither step.
- Order: `launch.py smoke footnote-think`, then `loadguard.sh harness-fit-run0-footnote-think`, then `launch.py full footnote-think`.

| Arm | Trials | Graded | Passed | Rate | 95% interval | Excluded (1302) | Median trial minutes |
|---|---|---|---|---|---|---|---|
| footnote (thinking on) | 89 | 89 | 44 | 49.4% | 39.3% to 59.6% | 0 | 15.5 |

No agent log carries z.ai's rate-limit message, so no trial ran twice.

### Timeouts apart from wrong answers

A timed-out trial that the grader still passed counts as passed. An agent error is a run that stopped on its own error.

| Arm | Passed | Passed after a timeout | Wrong answer | Timed out | Agent error | Excluded |
|---|---|---|---|---|---|---|
| footnote (thinking on) | 44 | 6 | 14 | 30 | 1 | 0 |
| footnote (thinking off) | 47 | 0 | 27 | 15 | 0 | 0 |
| opencode | 56 | 4 | 17 | 12 | 3 | 1 |
| claude-code | 51 | 2 | 11 | 25 | 2 | 0 |
| terminus-2 | 48 | 4 | 12 | 29 | 0 | 0 |
| pi | 45 | 0 | 31 | 10 | 3 | 0 |

The one agent error is `build-pov-ray`. footnote's tool-loop guard ended it after the same result three times.

### Replies that hit the 32,000 cap

| Arm | Capped replies | Trials with one | Trials whose log cannot say |
|---|---|---|---|
| footnote (thinking on) | 40 | 23 | 0 |
| footnote (thinking off) | 2 | 2 | 0 |
| opencode | 7 | 7 | 2 |
| claude-code | 11 | 7 | 2 |

- 17 of the 30 failed timeouts had at least one capped reply.
- Two runs used all 3 go-on asks and ended on a cut reply: `path-tracing-reverse` and `regex-chess`. Both had made tool calls.
- pi and terminus-2 logs carry no stop reason that this report reads.

### Paired with the recorded arms

Footnote with thinking on minus the other arm, in points, over the tasks both graded. Same bootstrap as [Paired by task](#paired-by-task).

| Against | Tasks both graded | First only passed | Second only passed | Difference | 95% interval |
|---|---|---|---|---|---|
| opencode | 88 | 5 | 17 | -13.6 | -23.9 to -3.4 |
| claude-code | 89 | 6 | 13 | -7.9 | -18.0 to +1.1 |
| pi | 89 | 8 | 9 | -1.1 | -10.1 to +7.9 |
| terminus-2 | 89 | 10 | 14 | -4.5 | -15.7 to +5.6 |
| footnote (thinking off) | 89 | 9 | 12 | -3.4 | -13.5 to +6.7 |

- The opencode interval does not hold zero. The other four do.
- The thinking-on arm passed 44 and the thinking-off arm 47, inside noise. The binary and the date changed too, so thinking is not the only cause.
- Wrong answers fell from 27 to 14, and failed timeouts rose from 15 to 30.

### Tokens, dollars and time

| Arm | Input | Cache read | Output | Dollars | Dollars per pass | Unmeasured trials |
|---|---|---|---|---|---|---|
| footnote (thinking on) | 60,906,993 | 54,019,008 | 4,353,127 | 4.83 | 0.110 | 0 |

- Tokens and dollars are a floor. A reply still in flight at a timeout records no usage.
- Recorded dollars per pass: footnote off 0.040 (a floor), pi 0.043, opencode 0.046, terminus-2 0.053, claude-code 0.074.
- Median agent time was 15.0 minutes. Median trial minutes of the recorded arms: footnote off 4.1, pi 7.5, opencode 10.2, claude-code 13.7, terminus-2 15.5.
- The run stayed under its 10 USD ceiling. The smokes and the effort probe added cents.

### What is not equal

- Date: the four recorded arms ran from 2026-10-02 to 2026-10-05. This run is 12 weeks later, and z.ai's served model can differ.
- Load: the 5-minute load had a median of 19.1 and a peak of 49.1. It passed 16 in 244 of 389 samples. The recorded arms ran at or under 16.
- Load guard: 7 samples passed 40, at most 5 in a row. No trial was held.
- Client versions: footnote moved from `aba6b8c` to `0ef7ca7`. The recorded opencode was 1.18.34, and today's smoke installed 1.19.6.
- Thinking: this arm sent no effort, as opencode did. Claude Code sent `high`. Thinking off sent none.

### Every timeout, with its load

| Task | Passed anyway | Highest 1-minute load |
|---|---|---|
| adaptive-rejection-sampler | no | 40.1 |
| build-cython-ext | yes | 60.3 |
| caffe-cifar-10 | no | 29.6 |
| cancel-async-tasks | no | 19.8 |
| circuit-fibsqrt | no | 33.8 |
| cobol-modernization | no | 41.7 |
| dna-assembly | no | 29.6 |
| extract-elf | yes | 52.2 |
| extract-moves-from-video | no | 48.7 |
| filter-js-from-html | no | 59.5 |
| gcode-to-text | no | 48.7 |
| gpt2-codegolf | no | 40.1 |
| headless-terminal | no | 52.2 |
| large-scale-text-editing | no | 39.5 |
| largest-eigenval | no | 37.6 |
| llm-inference-batching-scheduler | no | 19.5 |
| mailman | yes | 37.7 |
| make-doom-for-mips | no | 45.5 |
| make-mips-interpreter | no | 17.6 |
| model-extraction-relu-logits | no | 39.9 |
| overfull-hbox | yes | 14.1 |
| path-tracing | no | 33.8 |
| polyglot-rust-c | no | 19.8 |
| protein-assembly | no | 33.8 |
| qemu-alpine-ssh | no | 48.7 |
| query-optimize | no | 59.5 |
| raman-fitting | no | 42.0 |
| regex-log | yes | 90.7 |
| rstan-to-pystan | yes | 60.3 |
| schemelike-metacircular-eval | no | 60.5 |
| torch-pipeline-parallelism | no | 34.7 |
| torch-tensor-parallelism | no | 60.5 |
| train-fasttext | no | 60.5 |
| tune-mjcf | no | 90.7 |
| winning-avg-corewars | no | 60.3 |
| write-compressor | no | 37.7 |

## Second results, after Amendment 12 (substring test)

These tables were published at commit 2a139fc2b8. They read any `1302` as a rate limit. `HARNESS_FIT_LEGACY_1302=1 run/report_run0.py retried` reproduces them.

| Arm | Trials | Graded | Passed | Rate | 95% interval | Excluded (1302) | Rate, 1302 scored | Dollars | Dollars per pass |
|---|---|---|---|---|---|---|---|---|---|
| pi | 89 | 85 | 46 | 54.1% | 43.6% to 64.3% | 4 | 51.7% | 1.98 | 0.043 |
| opencode | 89 | 85 | 56 | 65.9% | 55.3% to 75.1% | 4 | 62.9% | 2.53 | 0.045 |
| terminus-2 | 89 | 85 | 49 | 57.6% | 47.0% to 67.6% | 4 | 55.1% | 2.47 | 0.050 |
| claude-code | 89 | 64 | 51 | 79.7% | 68.3% to 87.7% | 25 | 59.6% | 3.80 | 0.075 |

| Arm vs arm | Tasks both graded | First only passed | Second only passed | Difference | 95% interval |
|---|---|---|---|---|---|
| claude-code vs terminus-2 | 63 | 12 | 4 | +12.7 | +1.6 to +23.8 |
| opencode vs terminus-2 | 83 | 14 | 7 | +8.4 | -2.4 to +19.3 |
| pi vs terminus-2 | 83 | 10 | 13 | -3.6 | -14.5 to +7.2 |
| opencode vs claude-code | 63 | 3 | 4 | -1.6 | -9.5 to +6.3 |
| pi vs claude-code | 64 | 2 | 11 | -14.1 | -25.0 to -3.1 |

## First results, before Amendment 12 (substring test)

These are the tables as first written (commit 71151e0a50). They read any `1302` as a rate limit. `HARNESS_FIT_LEGACY_1302=1 run/report_run0.py first` reproduces them.

| Arm | Trials | Graded | Passed | Rate | 95% interval | Excluded (1302) | Rate, 1302 scored | Dollars | Dollars per pass |
|---|---|---|---|---|---|---|---|---|---|
| pi | 89 | 82 | 45 | 54.9% | 44.1% to 65.2% | 7 | 51.7% | 1.96 | 0.044 |
| opencode | 89 | 82 | 53 | 64.6% | 53.8% to 74.1% | 7 | 60.7% | 2.58 | 0.049 |
| terminus-2 | 89 | 76 | 46 | 60.5% | 49.3% to 70.8% | 13 | 53.9% | 2.53 | 0.055 |
| claude-code | 89 | 62 | 49 | 79.0% | 67.4% to 87.3% | 27 | 57.3% | 3.77 | 0.077 |

| Arm vs arm | Tasks both graded | First only passed | Second only passed | Difference | 95% interval |
|---|---|---|---|---|---|
| claude-code vs terminus-2 | 59 | 10 | 4 | +10.2 | -1.7 to +22.0 |
| opencode vs terminus-2 | 72 | 11 | 6 | +6.9 | -4.2 to +18.1 |
| pi vs terminus-2 | 71 | 7 | 10 | -4.2 | -15.5 to +7.0 |
| opencode vs claude-code | 59 | 3 | 4 | -1.7 | -10.2 to +6.8 |
| pi vs claude-code | 60 | 2 | 10 | -13.3 | -25.0 to -3.3 |

## Pilot: the arm64 Mac (not comparable, fires no rule)

The first machine emulated every task image. Its claude-code rows ran on the 200,000-token window (Amendment 10). These rows are reported apart. Their exclusions used the substring test and were not recounted.

| Arm | Graded | Passed | Rate | Excluded (1302) |
|---|---|---|---|---|
| pi | 80 | 28 | 35.0% | 9 |
| claude-code | 16 | 12 | 75.0% | 13 |

The pilot's opencode and terminus-2 arms ran no trial.

## Appendix: every timeout, with its load

`1302` marks a timeout with z.ai's rate-limit error in the agent log. Those are excluded. The rest are graded failures. This is the record Amendment 13 defines.

| Arm | Task | 1302 | Highest 1-minute load |
|---|---|---|---|
| pi | caffe-cifar-10 | no | 12.3 |
| pi | cobol-modernization | no | 4.7 |
| pi | extract-moves-from-video | no | 13.5 |
| pi | gcode-to-text | no | 5.8 |
| pi | llm-inference-batching-scheduler | no | 9.9 |
| pi | make-doom-for-mips | no | 8.9 |
| pi | make-mips-interpreter | no | 7.9 |
| pi | mteb-leaderboard | no | 13.5 |
| pi | train-fasttext | no | 5.7 |
| pi | tune-mjcf | no | 13.5 |
| opencode | caffe-cifar-10 | no | 18.6 |
| opencode | crack-7z-hash | no | 9.6 |
| opencode | dna-assembly | no | 14.3 |
| opencode | extract-moves-from-video | yes | 18.6 |
| opencode | feal-linear-cryptanalysis | no | 19.8 |
| opencode | gpt2-codegolf | no | 11.7 |
| opencode | largest-eigenval | no | 7.5 |
| opencode | mailman | no | 18.6 |
| opencode | make-doom-for-mips | no | 11.5 |
| opencode | make-mips-interpreter | no | 11.5 |
| opencode | model-extraction-relu-logits | no | 6.4 |
| opencode | path-tracing | no | 14.3 |
| opencode | rstan-to-pystan | no | 18.6 |
| opencode | schemelike-metacircular-eval | no | 11.7 |
| opencode | torch-pipeline-parallelism | no | 6.0 |
| opencode | train-fasttext | no | 14.7 |
| opencode | tune-mjcf | no | 14.3 |
| terminus-2 | adaptive-rejection-sampler | no | 9.5 |
| terminus-2 | build-cython-ext | no | 5.1 |
| terminus-2 | build-pmars | no | 19.3 |
| terminus-2 | caffe-cifar-10 | no | 5.1 |
| terminus-2 | chess-best-move | no | 7.1 |
| terminus-2 | cobol-modernization | no | 6.0 |
| terminus-2 | dna-assembly | no | 6.6 |
| terminus-2 | extract-elf | no | 9.6 |
| terminus-2 | extract-moves-from-video | no | 15.1 |
| terminus-2 | feal-differential-cryptanalysis | no | 10.8 |
| terminus-2 | feal-linear-cryptanalysis | no | 12.2 |
| terminus-2 | filter-js-from-html | no | 6.8 |
| terminus-2 | gcode-to-text | no | 8.1 |
| terminus-2 | gpt2-codegolf | no | 11.2 |
| terminus-2 | largest-eigenval | no | 6.0 |
| terminus-2 | make-doom-for-mips | no | 7.7 |
| terminus-2 | make-mips-interpreter | no | 6.3 |
| terminus-2 | model-extraction-relu-logits | no | 6.1 |
| terminus-2 | overfull-hbox | no | 5.0 |
| terminus-2 | password-recovery | no | 11.1 |
| terminus-2 | path-tracing | no | 6.6 |
| terminus-2 | path-tracing-reverse | no | 9.0 |
| terminus-2 | protein-assembly | no | 6.6 |
| terminus-2 | query-optimize | no | 7.8 |
| terminus-2 | raman-fitting | no | 6.1 |
| terminus-2 | regex-chess | no | 7.3 |
| terminus-2 | reshard-c4-data | no | 10.3 |
| terminus-2 | sanitize-git-repo | no | 19.3 |
| terminus-2 | schemelike-metacircular-eval | no | 10.1 |
| terminus-2 | torch-pipeline-parallelism | no | 6.8 |
| terminus-2 | tune-mjcf | no | 19.3 |
| terminus-2 | winning-avg-corewars | no | 7.3 |
| terminus-2 | write-compressor | no | 7.2 |
| claude-code | adaptive-rejection-sampler | no | 8.5 |
| claude-code | caffe-cifar-10 | no | 10.9 |
| claude-code | cancel-async-tasks | no | 11.9 |
| claude-code | cobol-modernization | no | 23.9 |
| claude-code | compile-compcert | no | 14.1 |
| claude-code | dna-assembly | no | 14.1 |
| claude-code | extract-moves-from-video | no | 24.9 |
| claude-code | filter-js-from-html | no | 15.1 |
| claude-code | gcode-to-text | no | 13.3 |
| claude-code | gpt2-codegolf | no | 9.9 |
| claude-code | headless-terminal | no | 15.7 |
| claude-code | largest-eigenval | no | 11.8 |
| claude-code | make-doom-for-mips | no | 12.5 |
| claude-code | make-mips-interpreter | no | 15.3 |
| claude-code | model-extraction-relu-logits | no | 15.1 |
| claude-code | overfull-hbox | no | 12.1 |
| claude-code | path-tracing-reverse | no | 8.5 |
| claude-code | query-optimize | no | 13.2 |
| claude-code | raman-fitting | no | 13.5 |
| claude-code | regex-chess | no | 13.3 |
| claude-code | rstan-to-pystan | no | 15.7 |
| claude-code | schemelike-metacircular-eval | no | 23.9 |
| claude-code | torch-pipeline-parallelism | no | 23.9 |
| claude-code | train-fasttext | no | 23.9 |
| claude-code | tune-mjcf | no | 24.9 |
| claude-code | winning-avg-corewars | no | 15.7 |
| claude-code | write-compressor | no | 12.7 |
