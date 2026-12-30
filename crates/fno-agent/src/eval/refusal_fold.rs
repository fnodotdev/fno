//! Daily filing of repeating machine refusals from the correction journal.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::event_store::{query_events, EventQuery, EventRow};
use crate::refusal_surface_owner::refusal_surface;

const DAILY: Duration = Duration::from_secs(86_400);
const WINDOW_MS: i64 = 14 * 86_400_000;
const PREFIX: &str = "refusal-fold:";

#[derive(Debug)]
struct Pair {
    command: String,
    signature: String,
    bucket: String,
    rows: usize,
    sessions: usize,
    skills: Vec<String>,
    row_ts: Vec<i64>,
    reasons: Vec<(i64, String)>,
    latest_ts: i64,
    seen: BTreeSet<String>,
}

fn origin_key(command: &str, signature: &str) -> String {
    let hash = Sha256::digest(format!("{command}\n{signature}").as_bytes());
    format!("{PREFIX}{}", format!("{hash:x}")[..12].to_string())
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn group_pairs<'a>(
    events: impl IntoIterator<Item = &'a EventRow>,
    now: SystemTime,
    own_session: Option<&str>,
) -> Vec<Pair> {
    let now_ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut pairs = BTreeMap::<(String, String), Pair>::new();
    for event in events {
        if event.r#type != "agent_corrected"
            || event.ts_ms < now_ms - WINDOW_MS
            || event.ts_ms > now_ms
        {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(&event.line) else {
            continue;
        };
        let Some(data) = row.get("data") else {
            continue;
        };
        let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
        if text("corrected_by") != "machine"
            || data.pointer("/seat/value").and_then(Value::as_str) == Some("subagent")
            || text("kind") != "refused"
            || text("refusal_bucket") == "timeout"
            || text("command").trim().is_empty()
            || own_session.is_some_and(|s| s == text("session_id"))
        {
            continue;
        }
        let key = (text("command").to_string(), text("signature").to_string());
        let pair = pairs.entry(key.clone()).or_insert_with(|| Pair {
            command: key.0,
            signature: key.1,
            bucket: String::new(),
            rows: 0,
            sessions: 0,
            skills: Vec::new(),
            row_ts: Vec::new(),
            reasons: Vec::new(),
            latest_ts: i64::MIN,
            seen: BTreeSet::new(),
        });
        if event.ts_ms >= pair.latest_ts {
            pair.latest_ts = event.ts_ms;
            pair.bucket = text("refusal_bucket").to_string();
        }
        pair.rows += 1;
        let session = text("session_id");
        if !session.is_empty() {
            pair.seen.insert(session.to_string());
        }
        pair.sessions = pair.seen.len();
        pair.skills.push(text("active_skill").to_string());
        pair.row_ts.push(event.ts_ms);
        pair.reasons.push((event.ts_ms, text("reason").to_string()));
    }
    pairs
        .into_values()
        .filter(|p| p.rows >= 3 && p.sessions >= 2)
        .collect()
}

fn gate_file(surface: &str, repo: Option<&Path>) -> Option<String> {
    let tag = surface.strip_prefix("gate:")?;
    let mut cmd = Command::new("rg");
    cmd.args(["-l", "-F", "--", &format!("[fno {tag}]"), "hooks", "crates"])
        .stdin(Stdio::null());
    if let Some(repo) = repo {
        cmd.current_dir(repo);
    }
    let found = crate::bounded_cmd::output_with_timeout_result(cmd, 30)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    Some(found.unwrap_or_else(|| "unresolved".to_string()))
}

fn file_nodes(
    fno_bin: &Path,
    repo: Option<&Path>,
    graph: &Path,
    events: &[EventRow],
    now: SystemTime,
    own_session: Option<&str>,
) -> Result<usize, String> {
    let cwd = repo
        .map(Path::to_path_buf)
        .map_or_else(std::env::current_dir, Ok)
        .map_err(|e| e.to_string())?;
    if crate::agents_config::config_lookup(&cwd, &["friction", "refusal_fold", "file_nodes"])
        .and_then(|v| v.as_bool())
        == Some(false)
    {
        return Ok(0);
    }
    let parent = crate::agents_config::config_lookup(&cwd, &["friction", "refusal_fold", "parent"])
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty());
    let nodes = crate::evals_arm::origin_key_rows(graph, PREFIX)?;
    let mut held = BTreeSet::new();
    let mut completed = BTreeMap::<String, i64>::new();
    for node in nodes {
        let Some(key) = node.get("origin_evidence").and_then(Value::as_str) else {
            continue;
        };
        if node.get("status").and_then(Value::as_str) != Some("done") {
            held.insert(key.to_string());
            continue;
        }
        // An unmeasured completion cannot prove any refusal is newer.
        match node
            .get("completed_at")
            .and_then(Value::as_str)
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        {
            Some(ts) => {
                let slot = completed.entry(key.to_string()).or_insert(i64::MIN);
                *slot = (*slot).max(ts.timestamp_millis());
            }
            None => {
                held.insert(key.to_string());
            }
        }
    }
    let eligible = events.iter().filter(|event| {
        let Ok(row) = serde_json::from_str::<Value>(&event.line) else {
            return false;
        };
        let Some(data) = row.get("data") else {
            return false;
        };
        let field = |name: &str| data.get(name).and_then(Value::as_str).unwrap_or_default();
        let key = origin_key(field("command"), field("signature"));
        !held.contains(&key) && completed.get(&key).map_or(true, |ts| event.ts_ms > *ts)
    });
    let mut pairs = group_pairs(eligible, now, own_session);
    pairs.sort_by(|a, b| {
        b.sessions
            .cmp(&a.sessions)
            .then(b.rows.cmp(&a.rows))
            .then(a.command.cmp(&b.command))
            .then(a.signature.cmp(&b.signature))
    });
    let mut filed = 0;
    let mut attempted = 0;
    for mut pair in pairs {
        let surface = refusal_surface(
            Some(&pair.bucket),
            Some(&pair.command),
            &pair.signature,
            &pair.skills,
        );
        if surface == "report-only" {
            continue;
        }
        if attempted == 5 {
            break;
        }
        attempted += 1;
        let key = origin_key(&pair.command, &pair.signature);
        let title = cut(
            &format!(
                "Refused {}x in {} sessions: {}: {}",
                pair.rows,
                pair.sessions,
                pair.command,
                cut(&pair.signature, 120)
            ),
            190,
        );
        pair.reasons.reverse();
        pair.reasons.sort_by(|a, b| b.0.cmp(&a.0));
        let skills: BTreeSet<_> = pair
            .skills
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        let mut details = format!(
            "surface: {surface}\nbucket: {}\nrows: {}\nsessions: {}\n",
            pair.bucket, pair.rows, pair.sessions
        );
        for (i, (_, reason)) in pair.reasons.iter().take(3).enumerate() {
            let label = if i == 0 {
                "reason (latest)"
            } else {
                "reason (sample)"
            };
            details.push_str(&format!("{label}: {}\n", cut(reason, 280)));
        }
        details.push_str(&format!(
            "active skills seen: {}\nread: fno doctor event corrections --by refusal",
            skills.into_iter().collect::<Vec<_>>().join(", ")
        ));
        if let Some(file) = gate_file(&surface, repo) {
            details.push_str(&format!("\ngate file: {file}"));
        }
        let mut cmd = Command::new(fno_bin);
        if let Some(repo) = repo {
            cmd.current_dir(repo);
        }
        let mut parent_args: Vec<&str> = Vec::new();
        if let Some(p) = parent.as_deref() {
            parent_args.push("--parent");
            parent_args.push(p);
        }
        cmd.args([
            "backlog",
            "idea",
            &title,
            "--project",
            "fno",
            "--type",
            "bug",
            "--difficulty",
            "low",
            "--source-kind",
            "from_observation",
            "--origin-evidence",
            &key,
            "--separate",
            "-J",
            "--details",
            &details,
        ])
        .args(&parent_args)
        .args(crate::backlog::create_cli::machine_filing_args(
            "Repair repeated filing refusals",
        ))
        .stdin(Stdio::null());
        let out = crate::bounded_cmd::output_with_timeout_result(cmd, 30)
            .map_err(|e| format!("refusal fold idea {key}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "refusal fold idea {key}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        filed += 1;
    }
    Ok(filed)
}

/// True when the journal holds a machine refusal under `key` newer than
/// `since_ms`. None when the journal cannot be read, so a caller never reads
/// a missing journal as a quiet one.
pub(crate) fn recurred_since(key: &str, since_ms: i64) -> Option<bool> {
    let home = crate::paths::AgentsHome::from_env_opt()?;
    let journal = home.root().parent()?.join("events.jsonl");
    let events = query_events(
        &journal,
        &EventQuery {
            types: vec!["agent_corrected".to_string()],
            since_ms: Some(since_ms),
            ..Default::default()
        },
    )
    .ok()?;
    Some(events.iter().any(|event| {
        let Ok(line) = serde_json::from_str::<CorrectedLine>(&event.line) else {
            return false;
        };
        let d = line.data;
        event.ts_ms > since_ms
            && d.corrected_by == "machine"
            && d.kind == "refused"
            && origin_key(&d.command, &d.signature) == key
    }))
}

#[derive(serde::Deserialize)]
struct CorrectedLine {
    #[serde(default)]
    data: Corrected,
}

#[derive(serde::Deserialize, Default)]
struct Corrected {
    #[serde(default)]
    corrected_by: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    signature: String,
}

fn pass(journal: &Path, now: SystemTime) -> Result<usize, String> {
    let now_ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let events = query_events(
        journal,
        &EventQuery {
            types: vec!["agent_corrected".to_string()],
            since_ms: Some(now_ms - WINDOW_MS),
            until_ms: Some(now_ms),
            ..Default::default()
        },
    )?;
    let repo = std::env::var_os("FNO_FOLD_REPO").map(PathBuf::from);
    let graph = crate::backlog::settings::graph_path_at(repo.as_deref());
    let own = std::env::var("FNO_AGENT_SELF").ok();
    file_nodes(
        Path::new("fno"),
        repo.as_deref(),
        &graph,
        &events,
        now,
        own.as_deref(),
    )
}

#[derive(Default)]
pub struct Arm {
    last: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

pub fn maybe_tick(arm: &Arm, home: crate::paths::AgentsHome) {
    {
        let mut last = arm.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < DAILY) || arm.in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "refusal_fold", DAILY);
        let Some(state) = home.root().parent().map(Path::to_path_buf) else {
            return;
        };
        if let Err(e) = pass(&state.join("events.jsonl"), SystemTime::now()) {
            eprintln!("refusal fold: {e}");
        }
    });
}

#[cfg(test)]
#[path = "refusal_fold_tests.rs"]
mod tests;
