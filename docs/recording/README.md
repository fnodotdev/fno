# Recording: twelve agentic asciinema casts

Twelve lessons, each one script that produces an asciinema cast from one command, and one runner that regenerates them:

```bash
docs/recording/run.sh          # all twelve, in lesson order
docs/recording/run.sh L10      # one lesson, by tag
```

Casts land in `casts/` as `.cast` files. They are generated artifacts, not checked in: the runner regenerates them. Requires `asciinema` 3.x (`brew install asciinema`); `python3` and `git` ship with the system. Everything records headless, so the runner works from a terminal, a script, or a CI job.

## The demo world

Every lesson runs against a throwaway world built by `lib/demo-env.sh`, following the pattern `scripts/ops/mux-demo-snapshot.sh` proved for public shots:

- one temp state root, its own `config.toml`, reached through `FNO_CONFIG` and `HOME`
- a demo graph minting `demo-`-prefixed node ids, so nothing shaped like a real node id lands on a cast
- every inherited `FNO_*` variable and harness identity stripped, so no real session, route or telemetry endpoint leaks on screen
- a shimmed harness where a launch would bill a provider: the spawn machinery runs for real, the peer is a fixture

The world dies with the lesson. Teardown kills by tracked pid plus the world's unique path, then names any survivor instead of sweeping again.

## The honesty contract

Every line on a cast is the live output of the command typed above it. Nothing is written from memory: the lesson scripts `eval` real commands against the real world, and a failing command aborts the cast rather than recording past a failure. Where a lesson stops short, the caption says why. The stops, all measured:

- `fno doctor` has no beat: it reads the machine's process table (pane keepers, telemetry), which no demo world can isolate.
- The claim leaves have no beat: a claim stamps the recording machine's host and machine id, which no demo world can rewrite.
- The PR doors stop at their refusal: `done --pr-number` cross-checks GitHub, and `fno do pr status` reads GitHub. In the demo world those reads refuse, and the refusal is the contract shown honestly.
- L13 ends on the spawn refusal: the launch leg boots the harness daemon and probes it over a socket protocol a fixture cannot answer honestly.
- L04 stops at the receipt: `think dispatch` and the review lanes bill a provider.

## The twelve lessons

| Lesson | File | What it shows |
|---|---|---|
| L01 | `lessons/L01-install-and-prove-it.sh` | version, config doctor, whoami |
| L02 | `lessons/L02-your-first-shipped-pr.sh` | the on-ramp: whoami, one sentence, blast-check |
| L03 | `lessons/L03-how-done-is-decided.sh` | the record, the board, the cross-check refusal |
| L04 | `lessons/L04-design-before-code.sh` | the discovery receipt, read locally |
| L06 | `lessons/L06-execute-a-plan.sh` | plan link, validate, parse, strategy draft |
| L07 | `lessons/L07-review-before-you-ship.sh` | the diff and the level route |
| L08 | `lessons/L08-the-pr-lifecycle.sh` | the PR record, the lane, the read door |
| L10 | `lessons/L10-capture-and-shape-work.sh` | idea, get, update, find, done, board |
| L12 | `lessons/L12-worktrees.sh` | ensure, status, archive, cleanup |
| L13 | `lessons/L13-spawn-a-peer-agent.sh` | roster, peek, feed, truth, one refusal |
| L14 | `lessons/L14-make-agents-talk.sh` | send, unread, reply, ack |
| L15 | `lessons/L15-mux.sh` | server, panes, raw typing, teardown |

Lesson numbering follows the tutorial curriculum's lesson map; L05, L09, L11 and L16 are the curriculum's skill-led and cost lessons, which have no CLI-led cast in this set.

## Writing a lesson

A lesson is a bash script that sources `lib/demo-env.sh`, builds its world with `demo_world_init`, then plays beats. `demo_beat` types a command and runs it; `demo_run` captures a command's output into a variable so a later beat can use what an earlier one printed; `demo_note` prints a dim caption line. Every command that enters a lesson is run in a live world first: no beat ships on a hope. Add the lesson file, and the runner picks it up by filename on the next run.
