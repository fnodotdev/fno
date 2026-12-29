//! Release-on-stop (change 5): stopping a worker releases its claims.
//! One implementation serves the daemon (direct call) and the Python leg (through the release-stopped op), so no parity guard is needed.

use crate::claims::{
    common_event_data, emit_audit_event, is_same_machine, list_in_result, now_ms, probe_pid,
    ClaimRecord, PidProbe,
};
#[cfg(test)]
use crate::claims::{encode_key, read_claim_file};
use serde_json::Value;

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Release-on-stop (change 5): stopping a worker releases its claims
// ---------------------------------------------------------------------------

/// The stopped worker whose claims a stop/rm releases: the worker NAME and,
/// when the registry row carried one, its harness session id.
pub struct StoppedHolder {
    pub name: String,
    pub harness_session_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StopReleasedClaim {
    pub key: String,
    pub holder: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StopKeptClaim {
    pub key: String,
    pub holder: String,
    /// The observed reading that kept this claim: `pid 123 present`,
    /// `pid 123 access-denied`, or `off-host <host>`. A measurement, never
    /// an inference from an absence.
    pub observed: String,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct StopReleaseReceipt {
    pub released: Vec<StopReleasedClaim>,
    pub kept: Vec<StopKeptClaim>,
    pub scanned: usize,
    pub dirs: Vec<PathBuf>,
    /// The directories the scan actually read, a subset of `dirs`: a zero
    /// `scanned` over an empty `read_dirs` means the scan never reached a
    /// file, not that the claims were gone.
    pub read_dirs: Vec<PathBuf>,
}

/// Holder prefixes whose suffix IS a harness session id, plus
/// `mux-placement:<pid>:<uuid>` whose TRAILING segment is one.
const SESSION_HOLDER_PREFIXES: [&str; 3] = ["target-session:", "review-session:", "session:"];

/// Does this record belong to the stopped holder?
///
/// A handover claim records the SPAWNER's session through an ambient pid
/// (measured 2026-09-11: `node:x-aaaa` held by `spawn-handover:target-x-aaaa-…`
/// with the blueprint session's id and a dead pid). A session-id match alone
/// would hand a freshly spawned worker's node to the next spawn when the
/// spawner is stopped, so `spawn-handover:<other>` never releases unless
/// `<other>` IS the stopped name.
fn record_belongs_to_stopped(rec: &ClaimRecord, target: &StoppedHolder) -> bool {
    if let Some(worker) = rec.holder.strip_prefix("spawn-handover:") {
        return worker == target.name;
    }
    let Some(session) = target
        .harness_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if rec.session_id.as_deref() == Some(session) {
        return true;
    }
    for prefix in SESSION_HOLDER_PREFIXES {
        if let Some(rest) = rec.holder.strip_prefix(prefix) {
            if rest == session {
                return true;
            }
        }
    }
    if let Some(rest) = rec.holder.strip_prefix("mux-placement:") {
        if let Some(uuid) = rest.rsplit(':').next() {
            if uuid == session {
                return true;
            }
        }
    }
    false
}

/// Holder-bound release at ONE verbatim claims directory (the per-dir twin of
/// [`release`], which resolves `<root>/.fno/claims` and so cannot reach a
/// spaces-era `<space>/claims` layout): re-read, require the scanned record
/// generation to match, remove, emit `claim_released` under the recovery lock.
fn release_stopped_at(
    dir: &Path,
    rec: &ClaimRecord,
    events_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    if !crate::claim_store::delete_observed(dir, rec)? {
        return Err("claim changed since the scan".into());
    }
    let mut data = common_event_data(rec);
    data.insert(
        "duration_held_ms".into(),
        Value::Number((now_ms() - rec.acquired_at).max(0).into()),
    );
    emit_audit_event(events_dir, "claim_released", data);
    crate::claim_store::database_path_from_directory(dir)
}

/// The stopped worker's harness session id, read from the registry row a
/// stop leaves behind. `None` when no row names the worker or the row
/// carries no session; the release then matches holder shapes only.
pub fn session_for_name(registry_path: &Path, name: &str) -> Option<String> {
    let rows = crate::client_commands::read_registry_entries(registry_path).ok()?;
    rows.iter()
        .filter(|row| row.get("name").and_then(Value::as_str) == Some(name))
        .find_map(|row| {
            row.get("harness_session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

/// Release every claim the stopped holder keeps, across VERBATIM claims
/// directories (the global dir and the worker's own space dir). One
/// implementation serves both the daemon (direct call) and the Python leg
/// (through the `release-stopped` op), so no parity guard is needed.
///
/// Selection, the pid guard, and the receipt: a record releases only when it
/// belongs to the stopped holder (or is the dead reservation of a node this
/// stop freed) AND its pid is provably gone (or absent).
/// A live pid, an unreadable pid, and another machine all keep the claim
/// with the reading that kept it.
pub fn release_for_stopped_session(
    target: &StoppedHolder,
    dirs: &[PathBuf],
    events_dir: Option<&Path>,
) -> Result<StopReleaseReceipt, String> {
    let (records, read_dirs) = list_in_result(dirs, None, true)?;
    let mut receipt = StopReleaseReceipt {
        scanned: records.len(),
        dirs: dirs.to_vec(),
        read_dirs,
        ..Default::default()
    };
    for rec in &records {
        if !record_belongs_to_stopped(rec, target) {
            continue;
        }
        // A launch-window claim records the SPAWNER's ambient pid, never the
        // named beneficiary's. The beneficiary IS the stopped target here, so
        // the stop itself is the release proof; probing the spawner's pid
        // kept a finished blueprint's window live a day past its TTL
        // (measured live 2026-10-28).
        let handover_beneficiary_stopped = rec
            .holder
            .strip_prefix("spawn-handover:")
            .is_some_and(|worker| worker == target.name);
        let kept_observed = match rec.pid {
            // No pid to probe: the holder identity itself is the release proof.
            None => None,
            Some(_pid) if handover_beneficiary_stopped => None,
            Some(_pid) if !is_same_machine(&rec.host, rec.machine_id.as_deref()) => {
                Some(format!("off-host {}", rec.host))
            }
            Some(_) if !crate::claims::pid_dies_with_session(rec.harness.as_deref()) => None,
            Some(pid) => match probe_pid(pid) {
                PidProbe::Absent => None,
                PidProbe::Refused => Some(format!("pid {pid} access-denied")),
                PidProbe::Created(_) => Some(format!("pid {pid} present")),
            },
        };
        if let Some(observed) = kept_observed {
            receipt.kept.push(StopKeptClaim {
                key: rec.key.clone(),
                holder: rec.holder.clone(),
                observed,
            });
            continue;
        }
        release_into_receipt(&mut receipt, dirs, rec, events_dir);
    }
    release_dead_reservations(&mut receipt, &records, target, dirs, events_dir);
    Ok(receipt)
}

fn release_into_receipt(
    receipt: &mut StopReleaseReceipt,
    dirs: &[PathBuf],
    rec: &ClaimRecord,
    events_dir: Option<&Path>,
) {
    let released = dirs
        .iter()
        .find_map(|dir| release_stopped_at(dir, rec, events_dir).ok());
    if let Some(path) = released {
        receipt.released.push(StopReleasedClaim {
            key: rec.key.clone(),
            holder: rec.holder.clone(),
            path,
        });
    }
    // No dir still held it: the claim vanished between the scan and the
    // release (a concurrent holder release), so it appears in neither
    // list - the same accounting as release()'s GoneAway success.
}

/// The `dispatch:<id>` reservation of a node this stop just freed. Its holder
/// is the spawning process (`spawn-cli:<pid>`), never the worker, so the
/// holder match above cannot see it and it blocks the next start until its
/// TTL. Only a proven-absent pid on this machine releases it: no pid, another
/// machine or a refused probe is unmeasured and keeps it.
fn release_dead_reservations(
    receipt: &mut StopReleaseReceipt,
    records: &[ClaimRecord],
    target: &StoppedHolder,
    dirs: &[PathBuf],
    events_dir: Option<&Path>,
) {
    let freed: Vec<String> = receipt
        .released
        .iter()
        .filter_map(|r| r.key.strip_prefix("node:"))
        .map(|id| format!("dispatch:{id}"))
        .collect();
    for rec in records {
        if !freed.contains(&rec.key) || record_belongs_to_stopped(rec, target) {
            continue;
        }
        let observed = match rec.pid {
            None => "no pid to probe".to_string(),
            Some(_) if rec.pid_unavailable => "pid unavailable".to_string(),
            Some(_) if !is_same_machine(&rec.host, rec.machine_id.as_deref()) => {
                format!("off-host {}", rec.host)
            }
            Some(pid) => match probe_pid(pid) {
                PidProbe::Absent => {
                    release_into_receipt(receipt, dirs, rec, events_dir);
                    continue;
                }
                PidProbe::Refused => format!("pid {pid} access-denied"),
                PidProbe::Created(_) => format!("pid {pid} present"),
            },
        };
        receipt.kept.push(StopKeptClaim {
            key: rec.key.clone(),
            holder: rec.holder.clone(),
            observed,
        });
    }
}

#[cfg(test)]
#[path = "claims_release_stopped_tests.rs"]
mod tests;
