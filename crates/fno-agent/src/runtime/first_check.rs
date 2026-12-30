//! Spawn receipts arm one durable first check and one retry, across daemon restarts.

use crate::claims::{self, AcquireOpts, ClaimRecord};
use crate::paths::AgentsHome;
use crate::state::{self, RegistryEntry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
struct Check {
    name: String,
    parent: String,
    created_at: String,
    fno_id: Option<String>,
    born_at: i64,
    deadline: i64,
    interval: i64,
    head: Option<String>,
    tool_calls: u64,
    transcript_offset: u64,
    notices: u8,
    finished: bool,
}

fn interval(cwd: &str) -> i64 {
    crate::agents_config::config_lookup(Path::new(cwd), &["agents", "first_check_minutes"])
        .and_then(|v| v.as_integer())
        .filter(|v| (1..=60).contains(v))
        .unwrap_or(10)
        * 60_000
}

fn head(cwd: &str) -> Option<String> {
    let root = Path::new(cwd)
        .ancestors()
        .find(|p| p.join(".git").exists())?;
    let git = root.join(".git");
    let git = if git.is_dir() {
        git
    } else {
        root.join(
            std::fs::read_to_string(&git)
                .ok()?
                .trim()
                .strip_prefix("gitdir: ")?,
        )
    };
    let raw = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let raw = raw.trim();
    let oid = if let Some(reference) = raw.strip_prefix("ref: ") {
        let common = std::fs::read_to_string(git.join("commondir"))
            .ok()
            .map_or_else(|| git.clone(), |p| git.join(p.trim()));
        std::fs::read_to_string(git.join(reference))
            .or_else(|_| std::fs::read_to_string(common.join(reference)))
            .ok()
            .or_else(|| {
                std::fs::read_to_string(common.join("packed-refs"))
                    .ok()?
                    .lines()
                    .find_map(|line| {
                        let (oid, name) = line.split_once(' ')?;
                        (name == reference).then(|| oid.to_string())
                    })
            })?
    } else {
        raw.to_string()
    };
    let oid = oid.trim();
    (oid.len() >= 40 && oid.bytes().all(|b| b.is_ascii_hexdigit())).then(|| oid.to_string())
}

pub(crate) fn record_birth(
    journal: &Path,
    event_id: &str,
    data: &Value,
    born_at: i64,
) -> Result<(), String> {
    let Some(root) = journal.parent() else {
        return Ok(());
    };
    let direct = AgentsHome::at(root);
    let home = if direct.registry_json().exists() {
        direct
    } else {
        AgentsHome::at(root.join("agents"))
    };
    if !home.registry_json().exists() {
        return Ok(());
    }
    let Some(name) = data.get("name").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(parent) = data
        .get("spawned_by_session")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    // Only a persisted birth row can move a claim. Event replay cannot mint a worker.
    let registry = state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    let Some(row) = registry
        .entries
        .iter()
        .find(|r| r.name == name && r.spawned_by_session.as_deref() == Some(parent))
    else {
        return Ok(());
    };
    if let Some(sid) = data.get("harness_session_id").and_then(Value::as_str) {
        if row.harness_session_id.as_deref() != Some(sid) {
            return Ok(());
        }
    }
    let dir = home.root().join("first-checks");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(event_id.as_bytes()));
    let path = dir.join(format!("{key}.json"));
    if !path.exists() {
        let interval = interval(&row.cwd);
        let check = Check {
            name: name.into(),
            parent: parent.into(),
            created_at: row.created_at.clone(),
            fno_id: row.fno_id.clone(),
            born_at,
            deadline: born_at.saturating_add(interval),
            interval,
            head: head(&row.cwd),
            tool_calls: row.tool_calls.unwrap_or(0),
            transcript_offset: transcript(row)
                .and_then(|p| std::fs::metadata(p).ok())
                .map_or(0, |m| m.len()),
            notices: 0,
            finished: false,
        };
        state::write_json_atomic(&path, &check).map_err(|e| e.to_string())?;
    }
    transfer_birth_claim(row, born_at)?;
    Ok(())
}

pub(crate) fn record_envelope(
    journal: &Path,
    event_id: &str,
    envelope: &str,
) -> Result<(), String> {
    let value: Value = serde_json::from_str(envelope).map_err(|e| e.to_string())?;
    let stamp = value
        .get("ts")
        .and_then(Value::as_str)
        .ok_or("birth has no timestamp")?;
    let born_at = chrono::DateTime::parse_from_rfc3339(stamp)
        .map_err(|e| e.to_string())?
        .timestamp_millis();
    record_birth(journal, event_id, &value["data"], born_at)
}

pub fn run_record(args: &[String]) -> i32 {
    let result = (|| -> Result<(), String> {
        if !args.is_empty() {
            return Err("first-check takes its request on stdin".into());
        }
        let request: Value =
            serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
        let journal = request
            .get("journal")
            .and_then(Value::as_str)
            .ok_or("missing journal")?;
        let event_id = request
            .get("event_id")
            .and_then(Value::as_str)
            .ok_or("missing event_id")?;
        let envelope = request
            .get("envelope")
            .and_then(Value::as_str)
            .ok_or("missing envelope")?;
        record_envelope(Path::new(journal), event_id, envelope)
    })();
    match result {
        Ok(()) => {
            println!("{{\"status\":\"processed\"}}");
            0
        }
        Err(error) => {
            eprintln!("first-check: {error}");
            1
        }
    }
}

fn transfer_birth_claim(row: &RegistryEntry, born_at: i64) -> Result<(), String> {
    // A row whose node came only from its parent launch never takes the
    // parent's claim at birth: a side session of a worker is not the worker.
    // A launch that names the node itself (--node or the seed) keeps the
    // transfer, and take_parent_claim is untouched: there the child asks for
    // the node itself.
    // A child that only mentions the node is not its worker either.
    if row.node_basis.as_deref() == Some("parent") || crate::node_bind::only_mentions_node(row) {
        return Ok(());
    }
    let (Some(node), Some(parent)) = (&row.node, &row.spawned_by_session) else {
        return Ok(());
    };
    let key = format!("node:{node}");
    let path = claims::claim_path(&key, None)?;
    if crate::claim_store::read_at_path(&path)?.is_none() {
        return Ok(());
    }
    let sid = row.harness_session_id.clone();
    let holder = sid.as_ref().map_or_else(
        || format!("spawn-handover:{}", row.name),
        |sid| format!("target-session:{sid}"),
    );
    let opts = AcquireOpts {
        metadata: Some(serde_json::Map::from_iter([(
            "worktree".into(),
            row.cwd.clone().into(),
        )])),
        pid: row.pid,
        pid_unavailable: sid.is_none()
            || row.pid.is_none()
            || !claims::pid_dies_with_session(row.harness.as_deref()),
        ttl_ms: Some(2 * 60 * 60_000),
        identity: sid.map(|sid| (sid, row.harness_name().to_string())),
        reason: Some("spawn claim transfer".into()),
        ..Default::default()
    };
    transfer(&path, parent, &holder, &opts, Some(born_at), true).map(|_| ())
}

fn transfer(
    path: &Path,
    parent: &str,
    holder: &str,
    opts: &AcquireOpts,
    born_at: Option<i64>,
    allow_holder_proof: bool,
) -> Result<Option<ClaimRecord>, String> {
    {
        let Some(observed) = crate::claim_store::read_at_path(path)? else {
            return Ok(None);
        };
        let mut claim = observed.clone();
        // Two successorship proofs. The session match covers the normal mint,
        // whose identity stamp is the spawning lead's. The launch-window
        // holder prefix covers the collision case (measured live on a
        // back-to-back same-slug spawn pair): the second spawn's window claim
        // can stamp a SIBLING worker's session on this node, and the prefix
        // is then the only proof this is the birth this row owns. The adopt
        // paths keep the session proof; their parent IS the claim's session
        // by construction.
        let session_proven = claim.session_id.as_deref() == Some(parent);
        let holder_proven = allow_holder_proof
            && claim
                .holder
                .starts_with(crate::claim_commands::HANDOVER_HOLDER_PREFIX);
        if (!session_proven && !holder_proven) || claim.holder == holder {
            return Ok(None);
        }
        let now = claims::now_ms();
        claim
            .metadata
            .insert("dispatched_by_session".into(), parent.into());
        if let Some(metadata) = &opts.metadata {
            claim.metadata.extend(metadata.clone());
        }
        claim.holder = holder.into();
        claim.acquired_at = born_at.unwrap_or(now);
        claim.expires_at = Some(now.saturating_add(opts.ttl_ms.unwrap_or(2 * 60 * 60_000)));
        claim.pid = if opts.pid_unavailable {
            None
        } else {
            Some(opts.pid.unwrap_or_else(std::process::id) as i32)
        };
        claim.pid_unavailable = opts.pid_unavailable;
        claim.pid_provenance = Some("ambient".into());
        claim.schema_version = if claim.pid_unavailable {
            claims::PID_UNAVAILABLE_SCHEMA_VERSION
        } else {
            claims::SCHEMA_VERSION
        };
        claim.session_id = opts.identity.as_ref().map(|(sid, _)| sid.clone());
        claim.harness = opts.identity.as_ref().map(|(_, harness)| harness.clone());
        claim.reason = opts.reason.clone();
        crate::claim_store::replace_observed_at(path, &observed, &claim)
    }
}

pub(crate) fn take_parent_claim(
    key: &str,
    holder: &str,
    opts: &AcquireOpts,
    existing: &ClaimRecord,
) -> Result<Option<ClaimRecord>, String> {
    let Some(node) = key.strip_prefix("node:") else {
        return Ok(None);
    };
    let (sid, harness) = opts
        .identity
        .clone()
        .map(|(s, h)| (Some(s), Some(h)))
        .unwrap_or_else(claims::resolve_identity);
    let (Some(sid), Some(harness), Some(parent)) = (sid, harness, existing.session_id.as_ref())
    else {
        return Ok(None);
    };
    if holder
        .strip_prefix("spawn-handover:")
        .is_some_and(|name| !name.is_empty())
        && lead_can_delegate(existing, Some(&sid), Some(&harness))
    {
        let mut parent_opts = opts.clone();
        parent_opts.identity = Some((sid, harness));
        return transfer(
            &claims::claim_path(key, opts.root.as_deref())?,
            parent,
            holder,
            &parent_opts,
            None,
            false,
        );
    }
    if holder != format!("target-session:{sid}") {
        return Ok(None);
    }
    let Some(home) = AgentsHome::from_env_opt() else {
        return Ok(None);
    };
    let registry = state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    let Some(row) = registry.find_by_session(&harness, &sid) else {
        return Ok(None);
    };
    if row.node.as_deref() != Some(node)
        || row.spawned_by_session.as_ref() != Some(parent)
        || (!row.status.is_drive_eligible() && row.status != crate::AgentStatus::Spawning)
    {
        return Ok(None);
    }
    let mut child_opts = opts.clone();
    child_opts.identity = Some((sid, harness));
    transfer(
        &claims::claim_path(key, opts.root.as_deref())?,
        parent,
        holder,
        &child_opts,
        None,
        false,
    )
}

pub(crate) fn lead_can_delegate(
    record: &ClaimRecord,
    session: Option<&str>,
    harness: Option<&str>,
) -> bool {
    let (Some(session), Some(harness)) = (session, harness) else {
        return false;
    };
    if !record.key.starts_with("node:")
        || record.session_id.as_deref() != Some(session)
        || record.holder.starts_with("spawn-handover:")
    {
        return false;
    }
    let Some(home) = AgentsHome::from_env_opt() else {
        return false;
    };
    let Ok(registry) = state::load_registry(&home.registry_json()) else {
        return false;
    };
    registry
        .find_by_session(harness, session)
        .is_some_and(|row| row.role_level.is_some() && row.status.is_drive_eligible())
}

pub(crate) fn run_pass(
    home: &AgentsHome,
    now: i64,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<(), String> {
    let dir = home.root().join("first-checks");
    if !dir.exists() {
        return Ok(());
    }
    let registry = state::load_registry(&home.registry_json()).map_err(|e| e.to_string())?;
    let mut first_error = None;
    for item in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let path = item.map_err(|e| e.to_string())?.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        let result = (|| -> Result<(), String> {
            let mut check: Check =
                serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if check.finished {
                if now.saturating_sub(check.born_at) > 86_400_000 {
                    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
                return Ok(());
            }
            if now < check.deadline {
                return Ok(());
            }
            let row = registry.entries.iter().find(|r| {
                (r.name == check.name || (check.fno_id.is_some() && r.fno_id == check.fno_id))
                    && r.created_at == check.created_at
                    && r.spawned_by_session.as_deref() == Some(check.parent.as_str())
            });
            let mut evidence = String::new();
            let progress = if let Some(row) = row {
                check.name = row.name.clone();
                // A spare-pool process behind the row says the session's
                // runtime went back to the pool: claude keeps the bg argv
                // for good, and a claim socket still on disk says nothing
                // is being served. The worker is pool infrastructure, not
                // stalled, so the check settles instead of mailing a notice.
                if row
                    .pid
                    .is_some_and(crate::footprint_cause::idle_spare_process)
                {
                    check.finished = true;
                    state::write_json_atomic(&path, &check).map_err(|e| e.to_string())?;
                    return Ok(());
                }
                let owned = row.node.as_ref().is_some_and(|node| {
                    let (status, claim) = claims::status(&format!("node:{node}"), None);
                    status == claims::ClaimState::Live
                        && claim.is_some_and(|c| {
                            c.session_id == row.harness_session_id
                                && c.acquired_at > check.born_at
                                && c.reason.as_deref() != Some("spawn claim transfer")
                        })
                });
                let tools = row.tool_calls.unwrap_or(0) > check.tool_calls;
                let mut fold = crate::tool_activity::ToolFold::default();
                fold.offset = check.transcript_offset;
                let mut activity = false;
                if let Some(path) = transcript(row) {
                    fold.absorb(&path, row.harness_name());
                    activity = transcript_activity(&path, check.transcript_offset);
                }
                let commit = check
                    .head
                    .as_ref()
                    .is_some_and(|old| head(&row.cwd).is_some_and(|new| new != *old));
                evidence = format!("state={:?}, worker-claim={owned}, new-tools={}, transcript-activity={activity}, commit-change={commit}", row.status, row.tool_calls.unwrap_or(0).saturating_sub(check.tool_calls).max(fold.calls));
                owned || tools || fold.calls > 0 || activity || commit
            } else {
                true
            };
            if progress {
                check.finished = true;
            } else {
                let text = format!("worker {}: no progress {}m after spawn. Evidence: {evidence}. First-check notice {} of 2. Inspect fno agent session peek {}.", check.name, (now - check.born_at) / 60_000, check.notices + 1, check.name);
                send_notice(&mut *runner, "fno-first-check", &check.parent, &text)?;
                notice_event(home, row, check.notices + 1);
                if let Some((to, line)) = row.and_then(consult_worker_line) {
                    let _ = send_mail(&mut *runner, "fno-first-check", &to, &line);
                }
                check.notices += 1;
                check.finished = check.notices >= 2;
                check.deadline = now.saturating_add(check.interval);
            }
            state::write_json_atomic(&path, &check).map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(error) = result {
            first_error.get_or_insert_with(|| format!("{}: {error}", path.display()));
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// The notice, recorded beside the parent mail so the consult report and any
/// later reader fold the store instead of a mailbox.
fn notice_event(home: &AgentsHome, row: Option<&RegistryEntry>, notice: u8) {
    use crate::events::EventEmitter;
    let Some(row) = row else {
        return;
    };
    let mut fields = serde_json::Map::new();
    fields.insert("name".into(), serde_json::json!(row.name));
    fields.insert("notice".into(), serde_json::json!(notice));
    if let Some(sid) = row.harness_session_id.clone() {
        fields.insert("session_id".into(), serde_json::json!(sid));
    }
    if let Some(node) = row.node.clone() {
        fields.insert("node".into(), serde_json::json!(node));
    }
    if let Err(e) = EventEmitter::new(home.events_jsonl(), "fno-first-check")
        .emit_fields("first_check_notice", fields)
    {
        eprintln!("fno-first-check: event write failed: {e}");
    }
}

/// The worker's own consult line, when its lane is one the lead allows:
/// `(to, text)` for a second mail beside the parent's.
fn consult_worker_line(row: &RegistryEntry) -> Option<(String, String)> {
    let root = std::path::Path::new(&row.project_root);
    let lanes: Vec<String> =
        crate::agents_config::config_lookup(root, &["agents", "consult", "lanes"])
            .and_then(|v| v.as_array().cloned())
            .map(|rows| {
                rows.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
    if lanes.is_empty() {
        return None;
    }
    let model = row.model.as_deref().unwrap_or_default();
    let declared = crate::route_gather::declared_rows(root);
    let lane = declared.as_object()?.iter().find_map(|(name, decl)| {
        (decl.get("harness").and_then(serde_json::Value::as_str) == Some(row.harness_name())
            && decl.get("model").and_then(serde_json::Value::as_str) == Some(model))
        .then(|| name.clone())
    })?;
    if !lanes.iter().any(|a| a == &lane) {
        return None;
    }
    let cap = crate::agents_config::config_lookup(root, &["agents", "consult", "max_calls"])
        .and_then(|v| v.as_integer())
        .filter(|v| *v >= 0)
        .unwrap_or(2);
    let to = row
        .harness_session_id
        .clone()
        .unwrap_or_else(|| row.name.clone());
    Some((
        to,
        format!(
            "No progress noticed. If you are stuck on a judgment call, run fno agent loop consult --question \"<one question>\" (cap {cap})."
        ),
    ))
}

pub(crate) fn transcript(row: &RegistryEntry) -> Option<std::path::PathBuf> {
    row.transcript_path
        .as_ref()
        .map(std::path::PathBuf::from)
        .or_else(|| {
            row.harness_session_id.as_ref().and_then(|sid| {
                crate::context_run::SessionTranscripts::default().find(sid, row.harness_name())
            })
        })
        .or_else(|| row.log_path.as_ref().map(std::path::PathBuf::from))
}

fn transcript_activity(path: &Path, offset: u64) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let mut tail = String::new();
    if file
        .take(16 * 1024 * 1024)
        .read_to_string(&mut tail)
        .is_err()
    {
        return false;
    }
    tail.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|row| is_assistant(&row))
}

/// One transcript row the agent wrote: a claude assistant row or a codex
/// assistant payload.
pub(crate) fn is_assistant(row: &Value) -> bool {
    row["type"] == "assistant"
        || row
            .pointer("/message/role")
            .is_some_and(|v| v == "assistant")
        || row
            .pointer("/payload/role")
            .is_some_and(|v| v == "assistant")
        || row
            .pointer("/payload/type")
            .is_some_and(|v| v == "agent_message")
}

/// Why one scheduler mail did not land. `Refused` is a body the send door
/// refuses on every retry: the caller marks the notice done and never
/// re-sends it. `Transient` may land on the next pass.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SendFailure {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Transient(String),
}

impl From<SendFailure> for String {
    fn from(failure: SendFailure) -> Self {
        failure.to_string()
    }
}

/// One scheduler mail to a session, read with the pull arm's verdict
/// ([`crate::mail_arm::send_verdict`]). Exit 0 lands whatever the receipt
/// says: the door wrote the durable copy, so a re-send is a duplicate.
pub(crate) fn send_mail(
    runner: crate::burn_watch::Runner<'_>,
    from: &str,
    to: &str,
    text: &str,
) -> Result<(), SendFailure> {
    let argv: Vec<String> = [
        "fno",
        "mail",
        "send",
        "--from-name",
        from,
        "--origin",
        "scheduler",
        to,
        text,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (code, _out, err) = runner(&argv, "");
    let detail = || format!("{from} delivery failed: {}", err.trim());
    // The row-age window governs bus rows only. A local unknown handle may
    // be a registry race, so it stays transient here.
    match crate::mail_arm::send_verdict(Some(code), 0, || {
        crate::mail_arm::body_refused_for_good(text)
    }) {
        crate::mail_arm::SendVerdict::Delivered => Ok(()),
        crate::mail_arm::SendVerdict::Refused => Err(SendFailure::Refused(detail())),
        crate::mail_arm::SendVerdict::Pending => Err(SendFailure::Transient(detail())),
    }
}

/// [`send_mail`] for a notice the caller marks done once it is sent. A
/// refused body logs one line and reads as sent, so the next pass never
/// re-sends it. A transient failure stays an error and retries.
pub(crate) fn send_notice(
    runner: crate::burn_watch::Runner<'_>,
    from: &str,
    to: &str,
    text: &str,
) -> Result<(), String> {
    match send_mail(runner, from, to, text) {
        Err(SendFailure::Refused(e)) => {
            eprintln!("{from}: notice to {to} refused for good, dropped: {e}");
            Ok(())
        }
        other => other.map_err(String::from),
    }
}

pub(crate) type PassResult = Result<(), String>;
pub(crate) type Pass = fn(&AgentsHome, i64, crate::burn_watch::Runner<'_>) -> PassResult;

/// A daemon arm with one pass in flight, every 60s unless [`Arm::every`] says
/// otherwise. The first check and the first-turn watch (`spawn_watch`) both
/// tick on it.
pub(crate) struct Arm {
    last: Instant,
    interval: Duration,
    in_flight: Arc<AtomicBool>,
    label: &'static str,
    pass: Pass,
}
impl Default for Arm {
    fn default() -> Self {
        Self::new("first-check", run_pass)
    }
}
impl Arm {
    pub(crate) fn new(label: &'static str, pass: Pass) -> Self {
        let now = Instant::now();
        Self {
            last: now.checked_sub(Duration::from_secs(60)).unwrap_or(now),
            interval: Duration::from_secs(60),
            in_flight: Arc::new(AtomicBool::new(false)),
            label,
            pass,
        }
    }

    pub(crate) fn every(self, interval: Duration) -> Self {
        Self { interval, ..self }
    }

    pub(crate) fn tick(&mut self, home: AgentsHome) {
        if self.last.elapsed() < self.interval || self.in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        self.last = Instant::now();
        let (flag, label, pass) = (self.in_flight.clone(), self.label, self.pass);
        let interval = self.interval;
        tokio::task::spawn_blocking(move || {
            let _gate = crate::runtime::arm_pass::Gate::new(
                flag,
                match label {
                    "spawn-watch" => "spawn_watch",
                    "prompt-wait" => "prompt_wait",
                    "headless-exit" => "headless_exit",
                    "codex-trust" => "codex_trust",
                    _ => "first_check",
                },
                interval,
            );
            if let Err(e) = pass(&home, claims::now_ms(), &mut crate::burn_watch::run_command) {
                eprintln!("{label}: {e}");
            }
        });
    }
}

#[cfg(test)]
#[path = "first_check_tests.rs"]
mod tests;
