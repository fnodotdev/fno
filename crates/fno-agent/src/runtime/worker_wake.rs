//! Wake an ended Codex turn on an open node, once per quiet episode.

use crate::harness::Harness;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::paths::AgentsHome;
use crate::state::RegistryEntry;

const INTERVAL: Duration = Duration::from_secs(60);
const TAIL_BYTES: u64 = 256 * 1024;
const EVENT: &str = "worker_wake";

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

#[derive(Default)]
struct Tail {
    last: Option<i64>,
    ended: bool,
    parked: Option<String>,
}

fn epoch(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|t| t.timestamp_millis())
}

fn intentional_stop(text: &str) -> Option<String> {
    crate::loopcheck::declared_recovery_hold(text)
}

fn tail(path: &Path) -> Result<Tail, String> {
    let (_, cap, unknown) = crate::provider_cap::codex_capped_tail(path);
    if cap.is_some() {
        return Ok(Tail {
            parked: Some("provider_cap".into()),
            ..Default::default()
        });
    }
    if let Some(reason) = unknown.filter(|reason| reason != "no-assistant-entry-in-transcript") {
        return Err(reason);
    }
    let raw = crate::tail_text_strict(path, TAIL_BYTES).ok_or("invalid rollout encoding")?;
    let mut out = Tail::default();
    for line in raw.lines() {
        let row: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if let Some(raw) = row.get("timestamp").and_then(Value::as_str) {
            out.last = epoch(raw);
        }
        let payload = &row["payload"];
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("event_msg"), Some("task_started" | "user_message"))
            | (Some("response_item"), Some("function_call" | "custom_tool_call")) => {
                out.ended = false;
                out.parked = None;
            }
            (Some("event_msg"), Some("task_complete")) => {
                out.ended = true;
                if let Some(text) = payload["last_agent_message"].as_str() {
                    out.parked = intentional_stop(text);
                }
            }
            (Some("event_msg"), Some("turn_aborted")) => out.ended = false,
            (Some("response_item"), Some("message")) => {
                if payload["role"] == "user" {
                    out.ended = false;
                    out.parked = None;
                } else if payload["role"] == "assistant" && payload["phase"] == "final_answer" {
                    out.ended = true;
                    let text = payload["content"]
                        .as_array()
                        .map(|blocks| {
                            blocks
                                .iter()
                                .filter_map(|b| b["text"].as_str())
                                .collect::<String>()
                        })
                        .unwrap_or_default();
                    out.parked = intentional_stop(&text);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

struct Pass<'a> {
    rows: &'a [RegistryEntry],
    nodes: &'a [Value],
    now: i64,
    dry_run: bool,
    liveness: &'a dyn Fn(&RegistryEntry) -> Life,
}

#[derive(Clone, Copy)]
enum Life {
    Resting,
    Dead,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Drive {
    TurnStart,
    Resume,
}

impl Drive {
    fn lane(self) -> &'static str {
        match self {
            Self::TurnStart => "codex_turn_start",
            Self::Resume => "resume",
        }
    }
}

#[derive(Clone, Copy)]
enum Claim {
    Own,
    Free,
    Held,
    Unreadable,
}

/// The Drive::Resume argv: named `fno/worker-wake`, matching the mail
/// rung's sender below.
fn resume_argv(sid: &str, text: &str) -> Vec<String> {
    [
        "fno",
        "agent",
        "session",
        "resume",
        sid,
        "--message",
        text,
        "--from-name",
        "fno/worker-wake",
    ]
    .map(str::to_string)
    .to_vec()
}

fn latest_worker(node: &Value) -> Option<&str> {
    node["sessions"]
        .as_array()?
        .iter()
        .rev()
        .find(|s| crate::graph_store::is_open_do_row(s))?["session_id"]
        .as_str()
}

fn report_skip(dry_run: bool, row: &RegistryEntry, reason: &str) {
    if dry_run {
        println!("worker-wake {}: skip {reason}", row.name);
    }
}

fn run_pass_with(
    home: &AgentsHome,
    pass: Pass<'_>,
    transcript: &dyn Fn(&RegistryEntry) -> Option<std::path::PathBuf>,
    claim_for: &dyn Fn(&str, &str) -> Claim,
    pr_for: &dyn Fn(&str, u64) -> Value,
    deliver: &dyn Fn(&str, Drive, &str) -> Result<(), String>,
    notify: &dyn Fn(&str, &str) -> bool,
) -> Result<u64, String> {
    let Pass {
        rows,
        nodes,
        now,
        dry_run,
        liveness,
    } = pass;
    let evidence = crate::watch_expiry::read_evidence(home, now)?;
    let journal = crate::event_store::journal_text_checked(
        &home.events_jsonl(),
        &crate::event_store::EventQuery::of_types(&[EVENT, "termination"]),
    )?;
    let rulings = crate::decision_index::default_store_live()
        .map(|index| index.rows)
        .unwrap_or_default();
    let mut acted = 0;
    let mut seen = HashSet::new();
    for row in rows {
        if row.harness_kind() != Harness::Codex
            || row.origin.as_deref() != Some("spawn")
            || row.role_level.is_some()
        {
            continue;
        }
        if row.is_stopped_on_purpose() {
            report_skip(dry_run, row, "stopped");
            continue;
        }
        let recovery =
            crate::agents_config::config_lookup(Path::new(&row.cwd), &["recovery", "enabled"]);
        let mut disabled: Vec<String> = Vec::new();
        if recovery.and_then(|v| v.as_bool()) == Some(false) {
            disabled.push("recovery.enabled".to_string());
        }
        if !crate::agents_config::autonomy_enabled(Path::new(&row.cwd)) {
            disabled.push("autonomy.enabled".to_string());
        }
        if !crate::autonomy_policy::restart_allowed(Path::new(&row.cwd)) {
            disabled.push("autonomy.mode".to_string());
        }
        if !disabled.is_empty() && !dry_run {
            continue;
        }
        let Some(sid) = row.harness_session_id.as_deref() else {
            report_skip(dry_run, row, "identity_missing");
            continue;
        };
        let watches = crate::codex_watch::settle_watches(&evidence);
        if let Some(w) = watches.iter().find(|w| {
            (w.watch.session_id == sid || w.codex_thread_id.as_deref() == Some(sid))
                && w.watch.expires_at_ms > now
                && crate::watch_expiry::is_current_watch(&w.watch, &evidence)
        }) {
            report_skip(
                dry_run,
                row,
                &format!("{}_watch node={}", w.watch.blocker, w.watch.node),
            );
            continue;
        }
        let candidates: Vec<&Value> = nodes
            .iter()
            .filter(|n| {
                matches!(
                    crate::graph_get::entry_status(n),
                    "in_progress" | "in_review" | "ready" | "next"
                ) && row
                    .node
                    .as_deref()
                    .map_or_else(|| latest_worker(n) == Some(sid), |node| n["id"] == node)
            })
            .collect();
        let [node_row] = candidates.as_slice() else {
            report_skip(dry_run, row, "node_missing_terminal_or_ambiguous");
            continue;
        };
        let Some(node) = node_row["id"].as_str() else {
            continue;
        };
        if let Some(reason) = crate::gc::paused_reason(
            node,
            crate::graph_get::entry_status(node_row),
            node_row["project"].as_str(),
            &rulings,
        ) {
            report_skip(dry_run, row, &format!("paused: {reason}"));
            continue;
        }
        // The notice lead comes from the recorded spawn edges only; the node
        // filer (source_session_id) is not a lead. Measured 2026-10-30: the
        // old filer fallback routed four amber-vale recovery notices to the
        // ended filer session of the node. A row with no edge still recovers -
        // the delivery below runs - and only the notice is skipped.
        let lead = row
            .current_owner_session()
            .or_else(|| node_row["spawned_by_session"].as_str());
        match claim_for(node, sid) {
            Claim::Own => {}
            Claim::Free if latest_worker(node_row) == Some(sid) => {}
            _ => {
                report_skip(dry_run, row, "claim_held_unreadable_or_worker_superseded");
                continue;
            }
        }
        let Some(path) = transcript(row) else {
            report_skip(dry_run, row, "transcript_missing");
            continue;
        };
        let tail = match tail(&path) {
            Ok(tail) => tail,
            Err(error) => {
                eprintln!("worker-wake: {}: rollout unreadable: {error}", row.name);
                report_skip(dry_run, row, "transcript_unreadable");
                continue;
            }
        };
        if let (Some(fno_id), Some(last)) = (row.fno_id.as_deref(), tail.last) {
            if team_budget_terminal_after(&journal, fno_id, last) {
                report_skip(dry_run, row, "team_cost_budget_terminal");
                continue;
            }
        }
        if let Some(reason) = tail.parked.as_deref() {
            report_skip(dry_run, row, reason);
            continue;
        }
        let Some(last) = tail.last else {
            report_skip(dry_run, row, "timestamp_unmeasured");
            continue;
        };
        let threshold = crate::agents_config::config_lookup(
            Path::new(&row.cwd),
            &["recovery", "idle_threshold_seconds"],
        )
        .and_then(|v| v.as_integer())
        .filter(|v| *v > 0)
        .unwrap_or(900);
        if tail.parked.is_some() || now.saturating_sub(last) < threshold.saturating_mul(1000) {
            report_skip(
                dry_run,
                row,
                tail.parked.as_deref().unwrap_or("not_overdue"),
            );
            continue;
        }
        if crate::graph_get::entry_status(node_row) == "in_review" {
            if let Some(pr) = node_row["pr_number"].as_u64().filter(|pr| *pr > 0) {
                let status = pr_for(&row.cwd, pr);
                let reason = match (
                    status["pr_state"].as_str(),
                    status["verdict"].as_str(),
                    status["settled"].as_bool(),
                ) {
                    (Some("OPEN"), Some("red"), Some(true)) => None,
                    (Some("MERGED" | "CLOSED"), _, _) => Some("pr_terminal"),
                    (Some("OPEN"), Some("green"), _) => Some("green_pr_or_grant_hold"),
                    (Some("OPEN"), _, Some(false)) | (Some("OPEN"), Some("pending"), _) => {
                        Some("ci_pending")
                    }
                    _ => Some("pr_status_unmeasured"),
                };
                if let Some(reason) = reason {
                    report_skip(dry_run, row, &format!("{reason} pr={pr}"));
                    continue;
                }
            }
        }
        let drive = match liveness(row) {
            Life::Dead => Drive::Resume,
            Life::Resting
                if tail.ended
                    && matches!(
                        row.status,
                        crate::AgentStatus::Ready
                            | crate::AgentStatus::Idle
                            | crate::AgentStatus::Live
                    ) =>
            {
                Drive::TurnStart
            }
            Life::Resting => {
                report_skip(dry_run, row, "turn_active");
                continue;
            }
            Life::Unknown => {
                report_skip(dry_run, row, "session_liveness_unmeasured");
                continue;
            }
        };
        let process_epoch = if drive == Drive::Resume {
            row.pid
                .map(|pid| format!("{pid}:{}", row.pid_start_time.unwrap_or(0)))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !seen.insert((sid.to_string(), last, drive, process_epoch.clone())) {
            report_skip(dry_run, row, "duplicate_episode");
            continue;
        }
        if journal
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .any(|r| {
                r["data"]["session_id"] == sid
                    && r["data"]["last_activity_ms"] == last
                    && r["data"]["via"] == drive.lane()
                    && r["data"]["process_epoch"].as_str().unwrap_or_default() == process_epoch
            })
        {
            report_skip(dry_run, row, "already_woken");
            continue;
        }
        // Skipped before delivery, so no episode is journaled and the first
        // pass after the window wakes it.
        if crate::spawn::peak::entry_held(Path::new(&row.cwd), row, now / 1000).is_some() {
            report_skip(dry_run, row, "provider_peak_hours");
            continue;
        }
        if dry_run {
            println!(
                "worker-wake {}: recover node={node} quiet={}s via={} execution={} (dry-run){}",
                row.name,
                (now - last) / 1000,
                drive.lane(),
                if disabled.is_empty() {
                    "ready".to_string()
                } else {
                    format!("held:{}=false", disabled.join(","))
                },
                if lead.is_none() {
                    " notice=lead_unresolved"
                } else {
                    ""
                }
            );
            acted += 1;
            continue;
        }
        let text = format!("Automatic worker recovery: unfinished node {node} has been quiet for {}s. Continue the target from current evidence.", (now - last) / 1000);
        if let Err(error) = deliver(sid, drive, &text) {
            eprintln!("worker-wake: {}: {error}", row.name);
            continue;
        }
        crate::events::EventEmitter::new(home.events_jsonl(), "daemon")
            .emit(
                EVENT,
                &json!({
            "session_id": sid, "node": node, "last_activity_ms": last, "via": drive.lane(), "process_epoch": process_epoch
                }),
            )
            .map_err(|e| e.to_string())?;
        acted += 1;
        match lead {
            Some(lead) => {
                let notice = format!(
                    "Worker recovery: {} sent to {} on {node} after {}s idle.",
                    drive.lane(),
                    row.name,
                    (now - last) / 1000
                );
                if !notify(lead, &notice) {
                    eprintln!("worker-wake: lead notice failed for {lead}");
                }
            }
            None => {}
        }
    }
    Ok(acted)
}

fn team_budget_terminal_after(journal: &str, fno_id: &str, latest_turn_ms: i64) -> bool {
    journal.lines().any(|line| {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let data = &row["data"];
        data["session_id"].as_str() == Some(fno_id)
            && data["reason"].as_str() == Some("Budget")
            && data["axis"].as_str() == Some("team_cost")
            && row["ts"]
                .as_str()
                .and_then(epoch)
                .is_some_and(|ts| ts >= latest_turn_ms)
    })
}

fn run_pass(home: &AgentsHome, dry_run: bool) -> Result<u64, String> {
    let rows = crate::state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    let nodes = crate::graph_store::read_rows_where_strict(
        &crate::gc_sweep::graph_path(home),
        &crate::backlog::RowQuery {
            // The pass only wakes rows on live nodes; the SQL filter keeps
            // the per-row parts load (sessions per node) off the done and
            // deferred bulk of the board.
            filter: crate::backlog::api::NodeFilter {
                status_in: Some(
                    ["in_progress", "in_review", "ready", "next"]
                        .iter()
                        .map(|status| status.to_string())
                        .collect(),
                ),
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "status",
                    "sessions",
                    "pr_number",
                    "project",
                    "spawned_by_session",
                ]
                .map(str::to_string)
                .to_vec(),
            ),
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let transcripts = crate::context_run::SessionTranscripts::default();
    let now = chrono::Utc::now().timestamp_millis();
    let loaded = std::cell::OnceCell::new();
    run_pass_with(
        home,
        Pass {
            rows: &rows.entries,
            nodes: &nodes,
            now,
            dry_run,
            liveness: &|row| {
                let Some(sid) = row.harness_session_id.as_deref() else {
                    return Life::Unknown;
                };
                let probe = crate::truth_probe::family1_truth_probe_with_timeout(
                    sid,
                    Duration::from_secs(10),
                );
                if let Some(probe) = probe {
                    if probe.reachability.as_deref() == Some("unreachable")
                        && matches!(probe.basis.as_deref(), Some("process-gone" | "pane-gone"))
                    {
                        return Life::Dead;
                    }
                    if probe.reachability.as_deref() == Some("reachable") {
                        return Life::Resting;
                    }
                }
                if loaded
                    .get_or_init(crate::codex_inject::loaded_thread_ids)
                    .as_ref()
                    .is_ok_and(|ids| ids.contains(sid))
                {
                    Life::Resting
                } else {
                    Life::Unknown
                }
            },
        },
        &|row| {
            row.transcript_path
                .as_deref()
                .map(std::path::PathBuf::from)
                .or_else(|| transcripts.find(row.harness_session_id.as_deref()?, "codex"))
        },
        &|node, sid| {
            let (state, record) = crate::claims::status(&format!("node:{node}"), None);
            match state {
                crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect => {
                    if record.is_some_and(|r| {
                        r.session_id.as_deref() == Some(sid)
                            || r.holder == format!("target-session:{sid}")
                    }) {
                        Claim::Own
                    } else {
                        Claim::Held
                    }
                }
                crate::claims::ClaimState::Free | crate::claims::ClaimState::Stale => Claim::Free,
                crate::claims::ClaimState::Corrupted => Claim::Unreadable,
            }
        },
        &|cwd, pr| {
            // The session node's PR repo pins the wake read, the same pin the
            // wait applies: a cutover worktree must not read the ambient
            // origin's same-number PR.
            let node_repo = crate::gate::loopcheck::pr_read::session_node_pr_repo(
                std::path::Path::new(cwd),
                pr,
            );
            crate::pr_status::cache::cached_status_in(
                cwd,
                pr,
                false,
                None,
                true,
                node_repo.as_deref(),
            )
            .1
        },
        &|sid, drive, text| match drive {
            Drive::TurnStart => match crate::codex_inject::deliver_via_codex_daemon_sync(
                sid,
                "fno/worker-wake",
                text,
            ) {
                Ok(_)
                | Err(crate::codex_inject::ReviewStartError::Reason("turn-start-unacked")) => {
                    Ok(())
                }
                Err(error) => Err(format!("{error:?}")),
            },
            Drive::Resume => {
                let argv = resume_argv(sid, text);
                let (code, out, err) = crate::burn_watch::run_command(&argv, "");
                if code == 0 {
                    Ok(())
                } else {
                    Err(format!("resume refused ({code}): {out} {err}"))
                }
            }
        },
        &|sid, text| {
            let argv = [
                "fno",
                "mail",
                "send",
                "--from-name",
                "fno/worker-wake",
                "--origin",
                "scheduler",
                sid,
                text,
            ]
            .map(str::to_string);
            let (code, stdout, _) = crate::burn_watch::run_command(&argv, "");
            lead_notice_sent(code, &stdout)
        },
    )
}

/// A lead notice counts as sent when it reached the lead or a durable copy
/// is queued for drain. A queued send exits nonzero and its receipt is not
/// the last stdout line, so the verdict reads the whole stdout.
fn lead_notice_sent(code: i32, stdout: &str) -> bool {
    crate::mail_inject::mail_send_accepted(code, stdout)
        || crate::mail_inject::mail_send_receipt(stdout).contains("durable")
        || crate::mail_inject::mail_send_queued_for_drain(stdout)
}

pub fn run_dry_run(args: &[String], home: &AgentsHome) -> i32 {
    if args != ["--dry-run"] {
        eprintln!("usage: fno-agent worker-wake --dry-run");
        return 2;
    }
    match run_pass(home, true) {
        Ok(eligible) => {
            println!("worker-wake: eligible={eligible} dry-run=true");
            0
        }
        Err(error) => {
            eprintln!("worker-wake: {error}");
            1
        }
    }
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|tick| tick.elapsed() < INTERVAL)
        || arm.in_flight.swap(true, Ordering::SeqCst)
    {
        return;
    }
    *last = Some(Instant::now());
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "worker_wake", INTERVAL);
        let journal = crate::loop_runtime::Journal::new_raw(
            home.events_jsonl(),
            crate::daemon::global_events_path(&home),
        );
        let (acted, error) = match run_pass(&home, false) {
            Ok(acted) => (acted, None),
            Err(error) => (0, Some(error)),
        };
        crate::tick_ledger::emit_tick(
            &journal,
            "worker_wake",
            crate::tick_ledger::SCHED_DAEMON,
            acted,
            error.as_ref().map(|_| "unreadable"),
            error.as_deref(),
            60,
        );
    });
}

#[cfg(test)]
#[path = "worker_wake_tests.rs"]
mod tests;
