---
name: review-seat
description: Standing Opus seat that reviews cheaper-lane PRs on settle mail. Load to run, check, or repair the seat.
metadata:
  requires:
    harness:
      - claude
allowed-tools: Read
---

# Frontier review seat

D3906 says work built on a low or medium lane gets a frontier review. The seat is the one standing session that gives it. The daemon's settle mail wakes it, it reviews each PR through one fresh subagent, and the findings post to the PR. No lead reviews these PRs inline, and no session spawns a private seat: two seats review the same PR twice.

## Fleet ownership

Spawn the seat once, on the thread lane. Use the routing row name, never `anthropic/opus`, which the claude lane parses wrongly:

```bash
fno agent spawn --as thread --name review-seat --route claude-opus-5-5 "/fno:review-seat"
```

A headless spawn is one-shot and cannot wake on mail, so the seat is a thread. Opus runs natively here. An opus subagent inside a zai worker is served glm, so the review stamps a cheaper model.

## Liveness

```bash
SKILL_DIR="$(cat ~/.fno/install/plugin-root 2>/dev/null)/skills/review-seat"
bash "$SKILL_DIR/scripts/ensure-seat.sh" check
```

Exit 0 means present with activity inside 30 minutes. Exit 1 means absent, stale, or an unreadable registry, and the output names the repair. `ensure-seat.sh spawn` runs the check first and spawns only on an absent row. A stale seat resumes with `fno agent session resume review-seat`, it never respawns. The merge gate reads the same registry row: a down seat lapses the frontier hold to a warning.

## On each mail

The mail reads `frontier review owed: PR <n> on <node> in <cwd> settled green at <head12> (<lane>)`. The daemon covers several repos, so work from the directory the mail names. For each one:

1. Run `fno do pr status <n>` from that directory. If a frontier attestation already sits at its head or inside the carry interdiff, skip the PR.
2. Dispatch ONE fresh subagent that starts in that directory and whose whole prompt runs `Skill fno:review` with args `<n> --comment`. A clean context per PR keeps reviews apart. The findings post to the PR where the worker reads them.
3. The subagent's emit stamps the seat's transcript model, so the attestation reads as frontier.
4. Past the round cap the review still posts with `--comment` and emits nothing.

A mail for a PR the seat already reviewed at the same head is a no-op.

## The backstop beat, every 20 minutes

Mail only reaches a PR the daemon's org payload covers. Pace yourself with ScheduleWakeup (about 1200 seconds). Each beat run `gh pr list --state open` in each covered repo, and review any PR whose lane is cheaper and whose head has no frontier attestation, as above. A beat with nothing owed writes nothing and mails nobody.

## Where the gate lives

The predicate, the modes and the lapse bound are in [docs/architecture/review-lanes.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/review-lanes.md) under Frontier review.

## Known Limitations and Deferred Work

- The probe sees only this machine's registry row. See [LIMITATIONS.md](LIMITATIONS.md).
