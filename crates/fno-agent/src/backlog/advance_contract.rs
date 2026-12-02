//! Contract-dependent reconciliation and its cross-process pending sentinel.
use super::advance::{self, AdvanceResult};
use serde_json::{json, Value};
use std::path::Path;

/// The reconcile-pending sentinel ceiling: how long a contract dependent may
/// wait for its blocker's stub manifest before the wait expires. The value is
/// a ruling, not a tune: an expiry surfaces as `reconcile-pending-expired`,
/// files a node-liveness recovery task, and re-arms, so a wrong bound costs
/// one surfaced expiry, never silence.
const RECONCILE_PENDING_TTL_MS: i64 = 6 * 60 * 60 * 1000;

/// Whether `reconcile:<id>` still owes its reconcile fire. A live (or
/// suspect) sentinel is a pending wait; one that expired without firing
/// STILL owes the fire - the manifest-write door must not read an expired
/// wait as no wait at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingGate {
    None,
    Pending,
    Expired,
}

fn pending_gate(id: &str) -> PendingGate {
    match crate::claims::status(&format!("reconcile:{id}"), None) {
        (crate::claims::ClaimState::Stale, Some(_)) => PendingGate::Expired,
        (crate::claims::ClaimState::Live, _) | (crate::claims::ClaimState::Suspect, _) => {
            PendingGate::Pending
        }
        _ => PendingGate::None,
    }
}

fn result(
    node: &str,
    reason: &str,
    detail: Option<String>,
    events: Option<&Path>,
) -> AdvanceResult {
    advance::advance_emit(
        advance::EVENT_SKIPPED,
        json!({"node_id":node,"kind":"reconcile","reason":reason,"detail":detail}),
        events,
    );
    let mut r = AdvanceResult::new(
        "skipped",
        advance::EVENT_SKIPPED,
        Some(reason.into()),
        Some(node.into()),
    );
    r.detail = detail;
    r
}
fn dispatch(dep: &Value, root: &Path, manifest: &Path, events: Option<&Path>) -> AdvanceResult {
    let id = dep["id"].as_str().unwrap_or("");
    let root_text = root.to_string_lossy();
    if let Some(reason) =
        advance::node_dispatch_block_reason(id, Some(&root_text), None, None, events)
    {
        return result(id, &reason, None, events);
    }
    let key = format!("dispatch:{id}");
    let holder = format!("reconcile:{}", std::process::id());
    match crate::claims::acquire(
        &key,
        &holder,
        crate::claims::AcquireOpts {
            ttl_ms: Some(180_000),
            reason: Some(format!("reconcile dispatch for {id}")),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Acquired(_) => {}
        crate::claims::AcquireOutcome::HeldByOther { .. } => {
            return result(id, "already-claimed", None, events)
        }
        crate::claims::AcquireOutcome::Error(e) => {
            return result(id, "claim-error", Some(e), events)
        }
    }
    let spawned = super::advance_dispatch::resolve_reconcile_spawn(dep, &root_text, manifest)
        .and_then(|args| {
            super::advance_dispatch::launch_resolved(
                id,
                args,
                Some((&key, &holder)),
                "reconcile_dispatch",
                Some("rd"),
                events,
            )
        });
    match spawned {
        Ok((identity, row)) => {
            advance::advance_emit(
                advance::EVENT_DISPATCHED,
                json!({"node_id":id,"short_id":identity,"kind":"reconcile","agent_name":row["agent_name"],"notes":row["notes"]}),
                events,
            );
            let mut r = AdvanceResult::new(
                "dispatched",
                advance::EVENT_DISPATCHED,
                None,
                Some(id.into()),
            );
            r.short_id = Some(identity);
            r.notes = row["notes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            r
        }
        Err(super::advance_dispatch::SpawnOutcome::AlreadyRunning(_)) => {
            advance::safe_release(&key, &holder);
            result(id, "already-claimed", None, events)
        }
        Err(super::advance_dispatch::SpawnOutcome::Failed(e)) => {
            advance::safe_release(&key, &holder);
            if e.kind == super::advance::SpawnFailureKind::AlreadyRunning {
                return result(id, "already-claimed", None, events);
            }
            if let Some(refusal) = advance::gate_refusal(&e) {
                let mut r = result(id, &refusal.reason, Some(refusal.detail), events);
                r.exit_code = Some(refusal.exit_code);
                r
            } else {
                advance::advance_emit(
                    advance::EVENT_FAILED,
                    json!({"node_id":id,"kind":"reconcile","error":e.detail}),
                    events,
                );
                let mut r = AdvanceResult::new(
                    "failed",
                    advance::EVENT_FAILED,
                    Some("spawn-failed".into()),
                    Some(id.into()),
                );
                r.detail = Some(if e.detail.is_empty() {
                    e.message
                } else {
                    e.detail
                });
                r
            }
        }
    }
}
pub fn for_blocker(closed: &str) -> Vec<AdvanceResult> {
    if !advance::auto_continue_enabled(None)
        || advance::walker_key().is_some_and(|key| advance::claim_is_live(&key))
    {
        return Vec::new();
    }
    let events = advance::advance_events_path(None);
    let rows = match crate::graph_store::read_rows_strict(&super::settings::graph_path()) {
        Ok(r) => r,
        Err(e) => {
            return vec![result(
                closed,
                "dependents-error",
                Some(e.to_string()),
                events.as_deref(),
            )]
        }
    };
    rows.iter()
        .filter(|r| {
            r["dep"] == "contract"
                && r["blocked_by"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(closed)))
        })
        .map(|dep| {
            let id = dep["id"].as_str().unwrap_or("");
            let root =
                super::triage::project_root_from_settings(dep["project"].as_str()).or_else(|| {
                    dep["cwd"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });
            let Some(root) = root else {
                return result(id, "unmapped-project", None, events.as_deref());
            };
            let root = Path::new(&root);
            let manifest = root.join(".fno").join(format!("stub-manifest-{id}.json"));
            if !manifest.exists() {
                arm_pending_sentinel(id, events.as_deref())
            } else if std::fs::read_to_string(&manifest)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .is_some_and(|v| v["reconciled"] == true)
            {
                result(id, "already-reconciled", None, events.as_deref())
            } else {
                dispatch(dep, root, &manifest, events.as_deref())
            }
        })
        .collect()
}

/// Arm (or re-arm) the pending sentinel for a contract dependent whose stub
/// manifest has not been written yet. A prior sentinel that expired without
/// firing must not read as a first-time pend: it surfaces as
/// `reconcile-pending-expired` and files a node-liveness recovery task
/// before the fresh window starts. The re-arm itself stays - the dependent
/// still needs its reconcile; the silence was the miss.
fn arm_pending_sentinel(id: &str, events: Option<&Path>) -> AdvanceResult {
    let expired = pending_gate(id) == PendingGate::Expired;
    match crate::claims::acquire(
        &format!("reconcile:{id}"),
        &format!("reconcile-pending:{id}"),
        crate::claims::AcquireOpts {
            ttl_ms: Some(RECONCILE_PENDING_TTL_MS),
            reason: Some(format!("reconcile pending: {id} manifest not yet written")),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Error(e) => result(id, "sentinel-error", Some(e), events),
        _ => {
            if expired {
                file_expiry_recovery(id);
                result(
                    id,
                    "reconcile-pending-expired",
                    Some(format!(
                        "sentinel expired after {}s without firing; re-armed",
                        RECONCILE_PENDING_TTL_MS / 1000
                    )),
                    events,
                )
            } else {
                result(
                    id,
                    "reconcile-pending",
                    Some("manifest not yet written".into()),
                    events,
                )
            }
        }
    }
}

/// File the recovery task for an expired sentinel, best-effort: the typed
/// surface must never turn an advance run into a failure. It shares the
/// liveness sweep's lane and task identity, so the sweep sees one task for
/// the node and closes it when the wait reads covered again.
fn file_expiry_recovery(id: &str) {
    let Some(store) = crate::paths::AgentsHome::from_env_opt()
        .map(|home| crate::provider_cap::questions_path(&home))
    else {
        return;
    };
    let text = format!(
        "node-liveness: the reconcile-pending sentinel for {id} expired without firing \
         (its stub manifest never appeared) and was re-armed. Clear it with: {}.",
        crate::backlog::node_liveness::RECONCILE_RECOVERY_RUN
    );
    if let Err(e) = crate::fleet_task::file_once(
        &store,
        crate::backlog::node_liveness::LANE,
        id,
        "",
        &text,
        Some(crate::backlog::node_liveness::RECONCILE_RECOVERY_RUN),
        Some(id),
    ) {
        eprintln!("node-liveness: {id}: the expiry recovery task could not be filed: {e}");
    }
}

pub fn fire_pending(id: &str, root: &Path) -> Option<Value> {
    let gate = pending_gate(id);
    if gate == PendingGate::None {
        return None;
    }
    let expired = gate == PendingGate::Expired;
    let key = format!("reconcile:{id}");
    let rows =
        crate::graph_store::read_rows_strict(&super::settings::graph_path()).unwrap_or_default();
    let fallback = json!({"id":id,"cwd":root,"dispatch_command":"/target"});
    let dep = rows.iter().find(|r| r["id"] == id).unwrap_or(&fallback);
    let events = advance::advance_events_path(Some(root));
    let manifest = root.join(".fno").join(format!("stub-manifest-{id}.json"));
    let r = dispatch(dep, root, &manifest, events.as_deref());
    if r.decision == "dispatched" || r.reason.as_deref() == Some("already-claimed") {
        advance::safe_release(&key, &format!("reconcile-pending:{id}"));
    }
    let mut out = json!({"decision":r.decision,"reason":r.reason,"node_id":r.node_id,"short_id":r.short_id,"detail":r.detail,"notes":r.notes});
    if expired {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("sentinel_expired".to_string(), Value::Bool(true));
        }
    }
    Some(out)
}

pub fn queue_pending(id: &str, root: &Path) -> Result<Option<Value>, String> {
    if pending_gate(id) == PendingGate::None {
        return Ok(None);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(exe)
        .args(["backlog", "advance", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map_err(|e| e.to_string())?;
    let request = json!({"op":"fire-pending-now","node_id":id,"root":root});
    use std::io::Write;
    let written = child
        .stdin
        .take()
        .ok_or("pending reconcile child has no input pipe")?
        .write_all(request.to_string().as_bytes());
    if let Err(e) = written {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.to_string());
    }
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Some(json!({"decision":"scheduled","node_id":id,"pid":pid})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claims::{test_env_lock, AcquireOpts, AcquireOutcome, ClaimState, EnvVarGuard};
    use crate::paths::HOME_ENV;

    /// Pin claims, agents home and the events journal into one temp sandbox.
    /// Guards are declared before the lock so the env restores while the env
    /// lock is still held.
    struct Sandbox {
        _claims: EnvVarGuard,
        _home: EnvVarGuard,
        _events: EnvVarGuard,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    fn sandbox() -> (Sandbox, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().unwrap();
        let lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let root = dir.path().to_str().unwrap().to_string();
        let s = Sandbox {
            _claims: EnvVarGuard::set("FNO_CLAIMS_ROOT", &root),
            _home: EnvVarGuard::set(HOME_ENV, dir.path().join("agents").to_str().unwrap()),
            _events: EnvVarGuard::set(
                "FNO_EVENTS_PATH",
                dir.path().join("events.jsonl").to_str().unwrap(),
            ),
            _lock: lock,
        };
        (s, dir)
    }

    /// Seed an already-expired sentinel through the store's own test seam:
    /// `acquire` validates TTL range (60s..24h), so a real acquire cannot
    /// arm a past window.
    fn arm_expired_sentinel(id: &str) {
        let path = crate::claims::claim_path(&format!("reconcile:{id}"), None).unwrap();
        crate::claim_store::seed_at_path(
            &path,
            &crate::claims::ClaimRecord {
                schema_version: 1,
                key: format!("reconcile:{id}"),
                holder: format!("reconcile-pending:{id}"),
                acquired_at: 1_000_000_000_000,
                pid: Some(std::process::id() as i32),
                host: "sentinel-test-host".to_string(),
                pid_unavailable: false,
                expires_at: Some(1_000_000_006_000),
                reason: None,
                harness: None,
                session_id: None,
                pid_provenance: None,
                machine_id: None,
                metadata: Default::default(),
            },
        );
        assert_eq!(
            crate::claims::status(&format!("reconcile:{id}"), None).0,
            ClaimState::Stale,
            "fixture must start expired or nothing after this proves anything"
        );
    }

    /// A foreign dispatch hold on `node:<id>`, so `dispatch` refuses before
    /// any spawn - the tests never launch a worker.
    fn hold_dispatch(id: &str) {
        let o = AcquireOpts {
            identity: Some(("sentinel-test-blocker".into(), "claude".into())),
            ..Default::default()
        };
        match crate::claims::acquire(&format!("node:{id}"), "target-session:blocker", o) {
            AcquireOutcome::Acquired(_) => {}
            other => panic!("fixture dispatch hold failed: {other:?}"),
        }
    }

    #[test]
    fn fresh_arm_pends_with_the_ruled_ceiling() {
        let (_s, _dir) = sandbox();
        let r = arm_pending_sentinel("x-fresh", None);
        assert_eq!(r.reason.as_deref(), Some("reconcile-pending"));
        let (_, rec) = crate::claims::status("reconcile:x-fresh", None);
        let rec = rec.expect("sentinel record exists");
        let window = rec.expires_at.expect("ttl record carries expires_at") - rec.acquired_at;
        assert!(
            (window - RECONCILE_PENDING_TTL_MS).abs() < 2_000,
            "sentinel window must be the ruled {RECONCILE_PENDING_TTL_MS}ms, got {window}"
        );
    }

    #[test]
    fn expired_sentinel_surfaces_files_recovery_and_rearms() {
        let (_s, _dir) = sandbox();
        arm_expired_sentinel("x-gone");
        let r = arm_pending_sentinel("x-gone", None);
        assert_eq!(r.reason.as_deref(), Some("reconcile-pending-expired"));
        assert!(
            r.detail.as_deref().unwrap_or("").contains("re-armed"),
            "detail names the re-arm, got {:?}",
            r.detail
        );
        assert_eq!(
            crate::claims::status("reconcile:x-gone", None).0,
            ClaimState::Live,
            "the re-arm holds a fresh window"
        );
        let home = crate::paths::AgentsHome::from_env();
        let open = crate::fleet_task::open_tasks(&crate::provider_cap::questions_path(&home))
            .expect("fleet task store readable");
        let task = open
            .iter()
            .find(|t| t.lane == crate::backlog::node_liveness::LANE && t.key == "x-gone")
            .expect("recovery task filed in the liveness lane");
        assert_eq!(task.node, "x-gone");
        assert!(
            task.run.contains("re-run `fno backlog advance`"),
            "the task names its clear action, got {:?}",
            task.run
        );
    }

    #[test]
    fn pending_gate_reads_the_sentinel_vocabulary() {
        let (_s, _dir) = sandbox();
        assert_eq!(pending_gate("x-g-none"), PendingGate::None);
        let fresh = AcquireOpts {
            ttl_ms: Some(RECONCILE_PENDING_TTL_MS),
            ..Default::default()
        };
        match crate::claims::acquire(
            "reconcile:x-g-pending",
            "reconcile-pending:x-g-pending",
            fresh,
        ) {
            AcquireOutcome::Acquired(_) => {}
            other => panic!("fixture acquire failed: {other:?}"),
        }
        assert_eq!(pending_gate("x-g-pending"), PendingGate::Pending);
        arm_expired_sentinel("x-g-expired");
        assert_eq!(pending_gate("x-g-expired"), PendingGate::Expired);
    }

    /// The `fire-pending-now` reply, parsed once: `sentinel_expired` reads
    /// false whenever the flag is absent, which is exactly the live-fire
    /// shape (the flag is inserted only as true).
    #[derive(serde::Deserialize)]
    struct FireReply {
        decision: String,
        #[serde(default)]
        sentinel_expired: bool,
    }

    #[test]
    fn fire_pending_names_an_expired_sentinel_and_still_fires() {
        let (_s, dir) = sandbox();
        // Live sentinel: the fire runs, no expiry surface.
        hold_dispatch("x-live");
        let fresh = AcquireOpts {
            ttl_ms: Some(RECONCILE_PENDING_TTL_MS),
            ..Default::default()
        };
        match crate::claims::acquire("reconcile:x-live", "reconcile-pending:x-live", fresh) {
            AcquireOutcome::Acquired(_) => {}
            other => panic!("fixture sentinel acquire failed: {other:?}"),
        }
        let out = fire_pending("x-live", dir.path()).expect("a live sentinel owes its fire");
        let reply: FireReply = serde_json::from_value(out).expect("fire reply parses");
        assert_eq!(reply.decision, "skipped");
        assert!(!reply.sentinel_expired);
        // Expired sentinel: still a fire, now named.
        hold_dispatch("x-expired");
        arm_expired_sentinel("x-expired");
        let out = fire_pending("x-expired", dir.path()).expect("an expired sentinel owes its fire");
        let reply: FireReply = serde_json::from_value(out).expect("fire reply parses");
        assert!(reply.sentinel_expired);
        // No sentinel at all: still a no-op.
        assert!(fire_pending("x-never", dir.path()).is_none());
    }
}
