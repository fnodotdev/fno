# Scheduled loops

The control plane runs every scheduled loop below. One row names its scheduler, its arming key, its journal receipt, and the command that reads it in detail. This file is generated. Regenerate it with `fno agent loop control table --markdown` after changing `KNOWN_ARMS` in `crates/fno-agent/src/eval/tick_ledger.rs`. When a row reads STALE or FAIL, `fno agent loop control table` exits 1. Its plain form prints the same rows against the live journals.

| loop | scheduler | interval (s) | armed by | ends with receipt | reads with |
|---|---|---|---|---|---|
| `worker_wake` | `daemon` | 60 | always | `control_plane_tick` | `fno agent loop control table` |
| `lead_wake` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `notice_route` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `watchdog` | `launchd:sh.fno.pr-watcher` | 600 | always | `control_plane_tick` | `fno agent loop control table` |
| `pr_watch_merge` | `launchd:sh.fno.pr-watcher` | 600 | always | `control_plane_tick` | `fno do pr watch status` |
| `pr_watch_sweep` | `launchd:sh.fno.pr-watcher` | 600 | always | `control_plane_tick` | `fno do pr watch status` |
| `active_backlog` | `daemon` | 300 | `active_backlog.enabled` | `control_plane_tick` | `fno backlog active` |
| `auto_continue` | `session` | 1800 | always | `control_plane_tick` | `fno agent loop control table` |
| `notify_watch` | `launchd:sh.fno.pr-watcher` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `stop_hook` | `hook:target-stop-hook` | 0 | always | `control_plane_tick` | `fno agent loop control table` |
| `reap` | `daemon` | 60 | always | `control_plane_tick` | `fno agent loop control table` |
| `orphan_reap` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `retire` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `roster` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `machine_watch` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `claude_restart_watch` | `daemon` | 120 | always | `control_plane_tick` | `fno agent loop control table` |
| `codex_restart_watch` | `daemon` | 30 | always | `control_plane_tick` | `fno agent loop control table` |
| `arm_watch` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `lead_settle` | `daemon` | 300 | always | `control_plane_tick` | `fno agent hq --nodes` |
| `provider_cap` | `daemon` | 120 | always | `control_plane_tick` | `fno agent loop control table` |
| `slot_cutover` | `daemon` | 120 | `slot_cutover.enabled` | `control_plane_tick` | `fno agent loop control table` |
| `slot_login_health` | `daemon` | 120 | always | `control_plane_tick` | `fno agent loop control table` |
| `merged_not_live` | `daemon` | 600 | always | `control_plane_tick` | `fno agent loop control table` |
| `merge_close` | `daemon` | 900 | always | `control_plane_tick` | `fno agent loop control table` |
| `board_render` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `remote_control_watch` | `daemon` | 60 | always | `control_plane_tick` | `fno agent loop control table` |
| `team_ledger` | `daemon` | 300 | always | `control_plane_tick` | `fno agent loop control table` |
| `lead_eval` | `daemon` | 600 | always | `control_plane_tick` | `fno agent loop control table` |
| `question_judge` | `daemon` | 3600 | `questions.judge.enabled` | `control_plane_tick` | `fno inbox outstanding judge --report` |
| `attention` | `daemon` | 30 | always | `control_plane_tick` | `fno agent loop control table` |
| `heal` | `launchd:sh.fno.pr-watcher` | 600 | `auto_heal.enabled` | `pr_heal_tick` | `fno do pr watch status` |
| `otlp_export` | `daemon` | 300 | `telemetry.otlp.enabled` | `control_plane_tick` | `fno agent fleet feed --otlp` |
| `eval_events` | `daemon` | 300 | `telemetry.eval_events.enabled` | `control_plane_tick` | `fno agent internal evals evals events` |
| `usage_events` | `daemon` | 300 | `telemetry.usage_events.enabled` | `control_plane_tick` | `fno agent internal evals evals events --usage` |
| `usage_report` | `daemon` | 3600 | `telemetry.usage_report.enabled` | `control_plane_tick` | `fno doctor telemetry status` |
| `evals` | `daemon` | 60 | always | `control_plane_tick` | `fno agent loop control table` |
| `pane_loop` | `daemon` | 30 | always | `control_plane_tick` | `fno agent loop control table` |

The launchd labels the pr-watch installer owns, as the table reports them: `sh.fno.pr-watcher.<home-suffix>`, `sh.fno.groom.<home-suffix>`, `sh.fno.autocontinue`, `sh.fno.sync-backlog`, `sh.fno.board-server`. A label the fold shows as `not loaded` cannot run. A nonzero last exit is one run that failed. `fno doctor` lists it under `launch_agents`.

### worker_wake

Start: daemon fires, every 60s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### lead_wake

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### notice_route

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### watchdog

Start: launchd:sh.fno.pr-watcher fires, every 600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### pr_watch_merge

Start: launchd:sh.fno.pr-watcher fires, every 600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno do pr watch status`. If the row reads red, its `cause=` suffix names the next read.

### pr_watch_sweep

Start: launchd:sh.fno.pr-watcher fires, every 600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno do pr watch status`. If the row reads red, its `cause=` suffix names the next read.

### active_backlog

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno backlog active`. If the row reads `unarmed`, arm it with `fno config set active_backlog.enabled true`.

### auto_continue

Start: session fires, every 1800s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### notify_watch

Start: launchd:sh.fno.pr-watcher fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### stop_hook

Start: hook:target-stop-hook fires, every 0s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### reap

Start: daemon fires, every 60s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### orphan_reap

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### retire

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### roster

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### machine_watch

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### claude_restart_watch

Start: daemon fires, every 120s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### codex_restart_watch

Start: daemon fires, every 30s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### arm_watch

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### lead_settle

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent hq --nodes`. If the row reads red, its `cause=` suffix names the next read.

### provider_cap

Start: daemon fires, every 120s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### slot_cutover

Start: daemon fires, every 120s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads `unarmed`, add `[slot_cutover] enabled = true` to the daemon's `config.toml`.

### slot_login_health

Start: daemon fires, every 120s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### merged_not_live

Start: daemon fires, every 600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### merge_close

Start: daemon fires, every 900s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### board_render

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### remote_control_watch

Start: daemon fires, every 60s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### team_ledger

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### lead_eval

Start: daemon fires, every 600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### question_judge

Start: daemon fires, every 3600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno inbox outstanding judge --report`. If the row reads `unarmed`, arm it with `fno config set questions.judge.enabled true`.

### attention

Start: daemon fires, every 30s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### heal

Start: launchd:sh.fno.pr-watcher fires, every 600s. End: a `pr_heal_tick` receipt lands in the journal. If it looks wrong, run `fno do pr watch status`. If the row reads `unarmed`, arm it with `fno config set auto_heal.enabled true`.

### otlp_export

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent fleet feed --otlp`. If the row reads `unarmed`, arm it with `fno config set telemetry.otlp.enabled true`.

### eval_events

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent internal evals evals events`. If the row reads `unarmed`, arm it with `fno config set telemetry.eval_events.enabled true`.

### usage_events

Start: daemon fires, every 300s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent internal evals evals events --usage`. If the row reads `unarmed`, arm it with `fno config set telemetry.usage_events.enabled true`.

### usage_report

Start: daemon fires, every 3600s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno doctor telemetry status`. If the row reads `unarmed`, arm it with `fno config set telemetry.usage_report.enabled true`.

### evals

Start: daemon fires, every 60s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.

### pane_loop

Start: daemon fires, every 30s. End: a `control_plane_tick` receipt lands in the journal. If it looks wrong, run `fno agent loop control table`. If the row reads red, its `cause=` suffix names the next read.
