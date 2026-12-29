//! The lane-capacity read the slot walk judges lanes with, and the one
//! refresh that un-stales an outdated reading before the walk judges.
//!
//! Port of the Python `route_resolve.runtime_capacity` + `runtime_state.headrooms`
//! (both deleted there, law d-b6cc1a2a): one headroom implementation lives in
//! `fallback_chain::headroom`, one state-file reader here, and one probe path
//! through `accounts::usage::refreshed`, the `usage --refresh --json` report.
//! The refresh is fail-open: a failed probe leaves the readings as they were
//! and the walk judges on the stale evidence, naming it in the chain.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use crate::accounts::state::{parse_health, parse_usage};
use crate::fallback_chain::headroom;

/// The harnesses the Python default named, plus every inventory row's harness.
pub(crate) const DEFAULT_PROVIDERS: [&str; 4] = ["claude", "codex", "gemini", "opencode"];

/// How long the one refresh subprocess may run: the command probes every
/// account record, each network probe bounded at 10s, so the walk pays this
/// at most once per call.
pub(crate) const REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// The provider runtime-state payload at `provider_cap::runtime_state_path`.
/// An unreadable file is an empty payload (unlocked), matching the Python
/// reader's None arm.
pub(crate) fn runtime_state_payload(config_cwd: &Path) -> Value {
    crate::accounts::state::read_raw(&crate::provider_cap::runtime_state_path(config_cwd))
        .unwrap_or(Value::Null)
}

fn default_state_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".fno")
}

/// Root of the managed store the identity stamps live under:
/// `<state_dir>/providers`, matching `managed.store_root`.
fn providers_root(cwd: &Path) -> PathBuf {
    crate::agents_config::state_dir(cwd)
        .unwrap_or_else(default_state_dir)
        .join("providers")
}

/// The ACCOUNT record ids a harness can speak for: inventory-row accounts
/// first, then `[[accounts.records]]` bound to it, de-duplicated in that
/// order. A row's `route` names a vendor, never an account id, and
/// contributes nothing (the Python row.accounts() rule verbatim).
fn harness_accounts(harness: &str, inventory: &Value, records: &[toml::Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |a: &str| {
        let a = a.trim();
        if !a.is_empty() && !out.iter().any(|x| x == a) {
            out.push(a.to_string());
        }
    };
    if let Some(rows) = inventory.get("rows").and_then(Value::as_array) {
        for row in rows {
            if row.get("harness").and_then(Value::as_str) != Some(harness) {
                continue;
            }
            if let Some(a) = row.get("account").and_then(Value::as_str) {
                push(a);
            }
        }
    }
    for rec in records {
        let bound = rec
            .get("harness")
            .or_else(|| rec.get("cli"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if bound != harness {
            continue;
        }
        if let Some(id) = rec.get("id").and_then(|v| v.as_str()) {
            push(id);
        }
    }
    out
}

/// `proven` for the stamped account, `mismatch` for the others; empty when
/// the stamp is unreadable or tainted (`_identity_evidence`): the attribution
/// owner alone answers, never credentials. With no stamp at all, a harness
/// with exactly one record is proven by uniqueness: nothing else the slot
/// could serve. Claude stays stamp-required, because its shared dir can hold
/// an unregistered personal login.
fn identity_evidence(harness: &str, accounts: &[String], root: &Path) -> Map<String, Value> {
    let mut out = Map::new();
    let Ok(active) = crate::accounts::slot::active_slot_id(harness, Some(root), root) else {
        return out;
    };
    if crate::accounts::store::slot_tainted(root, harness) {
        return out;
    }
    let Some(active) = active else {
        if harness != "claude" {
            if let [only] = accounts {
                out.insert(only.clone(), json!("proven"));
            }
        }
        return out;
    };
    for a in accounts {
        out.insert(
            a.clone(),
            json!(if *a == active { "proven" } else { "mismatch" }),
        );
    }
    out
}

/// Probe every account once, in process, and return the `usage --refresh
/// --json` map. Returns None on an unreadable config or past `timeout`:
/// fail-open, the readings stay as they were. A probe still running at the
/// deadline finishes on its thread; its cache write is atomic.
pub(crate) fn refresh_usage_readings(
    cwd: &Path,
    timeout: std::time::Duration,
) -> Option<Map<String, Value>> {
    probe_readings(cwd, timeout, None)
}

/// [`refresh_usage_readings`] over the named record ids only: the walk's lanes
/// read a few accounts, and probing the rest would spend the bound on them.
pub(crate) fn refresh_usage_readings_for(
    cwd: &Path,
    timeout: std::time::Duration,
    ids: &[String],
) -> Option<Map<String, Value>> {
    probe_readings(cwd, timeout, Some(ids.to_vec()))
}

#[cfg(not(test))]
fn probe_readings(
    cwd: &Path,
    timeout: std::time::Duration,
    ids: Option<Vec<String>>,
) -> Option<Map<String, Value>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let cwd = cwd.to_path_buf();
    std::thread::spawn(move || {
        let answer = match ids {
            Some(ids) => crate::accounts::usage::refreshed_for(&cwd, &ids),
            None => crate::accounts::usage::refreshed(&cwd),
        };
        tx.send(answer).ok();
    });
    rx.recv_timeout(timeout).ok().flatten()
}

/// A test never probes the live machine: the installed stub answers.
#[cfg(test)]
fn probe_readings(
    _cwd: &Path,
    _timeout: std::time::Duration,
    _ids: Option<Vec<String>>,
) -> Option<Map<String, Value>> {
    REFRESH_STUB
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|answer| answer())
}

#[cfg(test)]
type RefreshAnswer = Box<dyn Fn() -> Option<Map<String, Value>> + Send>;

#[cfg(test)]
static REFRESH_STUB: std::sync::Mutex<Option<RefreshAnswer>> = std::sync::Mutex::new(None);

/// The refresh answer a test installs; it is removed again on drop.
#[cfg(test)]
pub(crate) struct RefreshStub;

#[cfg(test)]
impl RefreshStub {
    pub(crate) fn install(
        answer: impl Fn() -> Option<Map<String, Value>> + Send + 'static,
    ) -> Self {
        *REFRESH_STUB.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(answer));
        RefreshStub
    }
}

#[cfg(test)]
impl Drop for RefreshStub {
    fn drop(&mut self) {
        *REFRESH_STUB.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Aggregate state: exhausted only when EVERY account is (rank
/// ok=available=3, low=2, unknown=1, exhausted=blocked=0).
fn rank(state: &str) -> i32 {
    match state {
        "ok" | "available" => 3,
        "low" => 2,
        "exhausted" | "blocked" => 0,
        _ => 1,
    }
}

/// The lane vendors without an account record that `has_reading` finds a probe
/// reading for.
fn lane_vendor_extras(accounts: &[String], has_reading: impl Fn(&str) -> bool) -> Vec<String> {
    crate::accounts::usage::LANE_VENDORS
        .iter()
        .filter(|v| !accounts.iter().any(|a| a == **v))
        .filter(|v| has_reading(**v))
        .map(|v| v.to_string())
        .collect()
}

/// The capacity map the walk reads: `{harness: {state, window, accounts,
/// sources, observed_at, evidence, resets}}`, byte-compatible with what the
/// Python resolver produced and `route_slot::row_capacity` already reads.
pub(crate) fn capacity(
    inventory: &Value,
    cwd: &Path,
    now: f64,
    refreshed: Option<&Map<String, Value>>,
) -> Value {
    let mut harnesses: Vec<String> = DEFAULT_PROVIDERS.iter().map(|s| s.to_string()).collect();
    if let Some(rows) = inventory.get("rows").and_then(Value::as_array) {
        for row in rows {
            if let Some(h) = row.get("harness").and_then(Value::as_str) {
                let h = h.trim();
                if !h.is_empty() && !harnesses.iter().any(|x| x == h) {
                    harnesses.push(h.to_string());
                }
            }
        }
    }
    let raw = runtime_state_payload(cwd);
    let health = parse_health(&raw);
    let usage = parse_usage(&raw);
    let roots = providers_root(cwd);
    let records = crate::accounts::records::raw_records(None, cwd);
    let mut out = Map::new();
    for harness in &harnesses {
        let accounts = harness_accounts(harness, inventory, &records);
        let evidence = identity_evidence(harness, &accounts, &roots);
        // A lane vendor (zai) is matched on a route, on any harness, and may have
        // no account record, yet its probe reading lives in the state file or
        // the refresh. It rides its own entry and never joins the aggregate.
        let extras = lane_vendor_extras(&accounts, |v| {
            usage.contains_key(v) || refreshed.is_some_and(|m| m.contains_key(v))
        });
        let mut detail: Map<String, Value> = Map::new();
        let mut sources: Map<String, Value> = Map::new();
        let mut observed_at: Map<String, Value> = Map::new();
        let mut resets: Map<String, Value> = Map::new();
        let mut best: Option<String> = None;
        let mut window = "absent".to_string();
        for account in accounts.iter().chain(&extras) {
            let (state, source, observed, reset): (String, String, Option<f64>, Option<f64>) =
                match refreshed.and_then(|m| m.get(account)) {
                    // The in-memory observation wins over the disk read.
                    Some(row) if row.get("windows").is_some() => {
                        let snap = crate::accounts::state::parse_snapshot(row);
                        let hv = headroom(None, snap.as_ref(), now);
                        (
                            hv.verdict.as_str().to_string(),
                            hv.source.to_string(),
                            hv.observed_at,
                            hv.resets_at,
                        )
                    }
                    // The refresh itself reported unknown for this account:
                    // its reason is the provenance.
                    Some(row) => {
                        let reason = row
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        (
                            "unknown".to_string(),
                            format!("refresh:{reason}"),
                            None,
                            None,
                        )
                    }
                    None => {
                        let hv = headroom(health.get(account), usage.get(account), now);
                        (
                            hv.verdict.as_str().to_string(),
                            hv.source.to_string(),
                            hv.observed_at,
                            hv.resets_at,
                        )
                    }
                };
            detail.insert(account.clone(), json!(state));
            sources.insert(account.clone(), json!(source));
            observed_at.insert(account.clone(), json!(observed));
            resets.insert(account.clone(), json!(reset));
            if !extras.contains(account) && best.as_deref().map_or(true, |b| rank(&state) > rank(b))
            {
                best = Some(state.clone());
                window = source.clone();
            }
        }
        let proven: Option<String> = evidence
            .iter()
            .find(|(_, v)| v.as_str() == Some("proven"))
            .map(|(k, _)| k.clone());
        if let Some(p) = &proven {
            if let Some(state) = detail.get(p).and_then(Value::as_str) {
                best = Some(state.to_string());
                window = format!("identity:{p}");
            }
        } else if !evidence.is_empty() && evidence.values().any(|v| v.as_str() == Some("mismatch"))
        {
            best = Some("unknown".to_string());
            window = "identity-unproven".to_string();
        }
        out.insert(
            harness.clone(),
            json!({
                "state": best.unwrap_or_else(|| "unknown".into()),
                "window": window,
                "accounts": detail,
                "sources": sources,
                "observed_at": observed_at,
                "evidence": evidence,
                "resets": resets,
            }),
        );
    }
    json!(out)
}

/// The `{harness: state}` summary the walk answer carries: the one piece the
/// renderer built, now read straight off the command's answer.
pub(crate) fn capacity_summary(capacity: &Value) -> Value {
    Value::Object(
        capacity
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(h, d)| {
                        (
                            h.clone(),
                            json!(d.get("state").and_then(Value::as_str).unwrap_or("unknown")),
                        )
                    })
                    .collect::<Map<String, Value>>()
            })
            .unwrap_or_default(),
    )
}

#[cfg(test)]
#[path = "route_capacity_tests.rs"]
mod tests;
