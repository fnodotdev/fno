---
name: visual-log-reader
description: Fleet-owned reader for Visual Log taps. One beat per wake, every 15 minutes, in one dedicated session. Load when running the reader session, checking reader liveness, or repairing it.
metadata:
  requires:
    harness:
      - claude
allowed-tools: Read
---

# Visual Log tap reader

The Visual Log page carries Approve and Change buttons on every entry. A tap writes a row to the page's database. This skill reads new rows, records each one, and writes the ack back. The reader is ONE fleet-owned session, not a duty of whichever lead happens to be alive. A lead session's cron dies with the lead, and a second reader double-records approvals, so no session ever arms a private reader cron.

## Fleet ownership

Spawn the reader once, on the thread lane:

```bash
fno agent spawn --as thread --name visual-log-reader --account makers "/fno:visual-log-reader"
```

`--account makers` pins the account that owns the 3 Visual Log pages (D3385). Unpinned, the reader authenticates its page reads against the machine's active claude account. On 2026-11-28 18:42Z a flip to another org re-scoped the live reader mid-beat, and every page read refused until the pin existed. A machine without the makers record refuses the spawn and names `fno config accounts`. Register the record with its own config dir first: `fno agent admit overlay accounts register makers -H claude --config-dir ~/.claude-makers`.

The daemon revives a dead reader. `worker_wake` resumes proven-dead sessions. `claude_restart_watch` re-binds a claude job the daemon restart moved. `fno mux workspace restore` brings a reader back through the claude revive plan after a reboot or a killed mux server. A member already live is focused, never spawned twice.

## Liveness

Any session checks the reader mechanically. The probe reads the agent registry's served last-activity age for the reader row, so liveness is measured, never assumed from a stored status:

```bash
SKILL_DIR="$(cat ~/.fno/install/plugin-root 2>/dev/null)/skills/visual-log-reader"
bash "$SKILL_DIR/scripts/ensure-reader.sh" check
```

Exit 0 means present and fresh (last activity inside 20 minutes). Exit 1 means absent, stale, or an unreadable registry, and the output names the repair. The spawn line covers an absent reader. `fno agent session resume visual-log-reader` covers a stale one. The unreadable case prints the jq error and names `fno agent session list`. `ensure-reader.sh spawn` runs the same check first and fires the spawn only on an absent row. A stale reader resumes, it never respawns. In a source checkout the script lives at `skills/visual-log-reader/scripts/ensure-reader.sh`.

## The beat, every 15 minutes

Wake off the :00 and :30 marks, where the fleet's other crons fire: the minute marks are 7, 22, 37 and 52. On claude, pace yourself with ScheduleWakeup to the next mark (about 900 seconds). CronCreate with `7,22,37,52 * * * *` is the alternative inside this session. One beat:

1. Read `taps`, `acks` and `config/approvers` (`db_list`, `db_get`). A refused read prints `Page database unreadable: <page> (<first line of the error>)` in the beat report. No note and no mail: no epic owns the pages to note on. The beat report is the only signal.
2. Pick each tap row with no ack, or an ack older than the tap.
3. Check the viewer. The tap doc id is the viewer id. An id not in `config/approvers` gets ack `refused`. Name the viewer to the user once in chat, with the name `db_profiles` gives. When the user says it is their account, add the id to `config/approvers` with `db_write`. The next beat records the tap.
4. Read the PR head: `fno do pr info <pr> --repo <repo>`. A head that differs from the row's head gets ack `stale` with detail `the PR is now at <head 10>`. Record nothing.
5. Record the tap:
   - Approve: run the decide command below. It writes the same record a chat approval makes. The merge gate reads a role row at the PR's node. The rationale must say the user tapped Approve on the Visual Log. The text must name the head.
   - Change or Reject: record nothing in the decision store. The look stays unapproved, so the gate keeps holding.

   ```bash
   fno inbox decide <node> "visual approval PR <pr> at <head>: approved" --authority role \
     --rationale "User tapped Approve on the Visual Log (viewer <viewer id>)"
   ```

   A refused decide gets ack `refused`. Its detail is the refusal's first line.
6. Tell the worker and the lead with `fno backlog note <node> "Visual Log: <Approve|Change|Reject> at PR <pr> head <head 10>. <note>"`. The note mails the node's live holder and the epic's lead. When it exits 3 (no live holder), mail the PR author's lead by name. Keep the note text verbatim. A lead reads every Change note back with `fno backlog find --notes "Visual Log: Change"` before a look ruling.
7. Write the ack: `db_write` a merge on `acks/<viewer id>` that sets `rows.<key>` to `{state: "recorded", detail: "", at: <now ISO>}`.

A beat with no new tap, no new board verdict and no missed entry note writes nothing and mails nobody.

## The board leg

A lead's review board stores one row per verdict at `verdicts/<entry id>`: `{at, by, entry, head, node, pr, verdict, note, reader_ack, lead_ack}`. A tap on it sends no mail by itself. Each beat the reader runs this leg after the taps:

1. Run `fno backlog find --notes "Review board:"`. A lead posts `Review board: <slug>` once on its epic. Take the newest slug for each epic.
2. For each slug, read `verdicts` (`db_list`). Pick each row with no `reader_ack`, or a `reader_ack.at` older than the row's `at`.
3. A board with no `config/approvers` doc takes its owner as the approver (`db_whoami` on the board names the owner). A row from any other viewer gets `reader_ack` state `refused`.
4. Check the head as in tap step 4. A board row has no `repo` field, so take the repo from the row's node (`fno backlog get <node>`). A moved head gets `reader_ack` state `stale`, and no note.
5. Run `fno backlog find --notes "Board verdict:"`. If a note already names the same PR, head and slug, skip the note. A board the reader can read but not write then never mails twice.
6. Note it: `fno backlog note <node> "Board verdict: <Approve|Change|Reject> at PR <pr> head <head 10> on <slug>. <note>"`. The note mails the node's live holder and the epic's lead. Record no decision. The lead's own beat read of the board stays the backstop.
7. Write `reader_ack` as `{state, detail, at: <now ISO>}` onto `verdicts/<entry id>` with a merge `db_write`. The state is `recorded` after the note, or the `refused` or `stale` state from step 3 or 4.

A board that refuses the read gets one line in the beat report: `Review board unreadable: <slug> (<first line of the error>)`. The escalation runs once per slug. First run `fno backlog find --notes "Board unreadable:"`. When no note names this slug, post `fno backlog note <epic> "Board unreadable: <slug> at <UTC date> - <first line of the error>. Repair: the page owner re-shares or re-creates the board so the reader's account reads it, then posts a fresh Review board: note."` on the epic whose note registered the slug. The note mails the epic's lead and holder, and the next beat adds nothing while the slug stays refused. Still write no verdict and no ack: an unreadable board records nothing. A new slug re-arms the escalation.

## The entries leg

The merge gate cannot read a page. It reads a `Visual Log entry:` note on the PR's node. The lead posts that note with each new entry. Each beat, after the board leg, backstop a missed note:

1. Read the top of each page's `LOG` array with `read_artifact` and a small `limit`. Newest entries come first.
2. Take each entry whose PR is still open (`fno do pr info <pr> --repo <repo>`).
3. Run `fno backlog find --notes "Visual Log entry:"`. Skip an entry whose node already carries a note that names its PR and head.
4. Post the missing note with `fno backlog note <node>`. Its text is `Visual Log entry: PR <pr> head <head> on <page slug> by the lead of <epic>`. The node's `parent` (`fno backlog get <node>`) is the epic. A node with no parent takes `by the project lead`.

## Where the data lives

The page template, the database rules, the taps/acks/config shapes, and how to add an entry are owned by [skills/lead/references/visual-log-taps.md](../lead/references/visual-log-taps.md). That file owns the data contract. This skill owns the reading loop.

## Known Limitations and Deferred Work

- The probe sees only this machine's registry row. See [LIMITATIONS.md](LIMITATIONS.md).
