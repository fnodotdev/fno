use super::*;
use crate::claims::{hostname, machine_id, ClaimRecord, SCHEMA_VERSION};
use crate::pid::Pid;
use tempfile::TempDir;

// A pid the OS does not report as alive (copy of the claims.rs test helper).
fn dead_pid() -> u32 {
    let mut candidate = 999_999u32;
    while Pid::new(candidate).is_some_and(|p| p.probe()) {
        candidate += 1;
    }
    candidate
}

fn read_events_from(dir: &Path) -> Vec<Value> {
    // Committed rows, not journal bytes: the store cutover commits
    // release events in the store beside the journal.
    let journal = dir.join(".fno/events.jsonl");
    crate::event_store::import_all(&journal).ok();
    crate::event_store::query_events(&journal, &crate::event_store::EventQuery::default())
        .unwrap_or_default()
        .iter()
        .filter_map(|r| serde_json::from_str(&r.line).ok())
        .collect()
}

fn stopped_rec(
    key: &str,
    holder: &str,
    pid: Option<i32>,
    session: Option<&str>,
    provenance: &str,
) -> ClaimRecord {
    ClaimRecord {
        schema_version: SCHEMA_VERSION,
        key: key.into(),
        holder: holder.into(),
        acquired_at: now_ms(),
        pid,
        host: hostname(),
        pid_unavailable: false,
        expires_at: Some(now_ms() + 3_600_000),
        reason: None,
        harness: None,
        session_id: session.map(Into::into),
        pid_provenance: Some(provenance.into()),
        machine_id: Some(machine_id()),
        metadata: Default::default(),
    }
}

fn write_rec(dir: &Path, rec: &ClaimRecord) {
    crate::claim_store::seed_at_path(&dir.join(format!("{}.lock", encode_key(&rec.key))), rec);
}

#[test]
fn release_for_stopped_session_releases_owned_dead_and_keeps_live() {
    let td = TempDir::new().unwrap();
    let claims_dir = td.path().join("claims");
    let session = "sess-9c91";
    // x-a: the stopped session's own node claim, pid gone -> released.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-a",
            "target-session:w1",
            Some(dead_pid() as i32),
            Some(session),
            "session-prover",
        ),
    );
    // x-b: the handover claim the stopped worker itself spawned -> released.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-b",
            "spawn-handover:w1",
            Some(dead_pid() as i32),
            None,
            "ambient",
        ),
    );
    // x-c: same session, but the pid is THIS live test process -> kept.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-c",
            "target-session:w1",
            Some(std::process::id() as i32),
            Some(session),
            "session-prover",
        ),
    );
    // x-d: a different session's claim -> untouched.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-d",
            "target-session:other",
            Some(dead_pid() as i32),
            Some("sess-other"),
            "session-prover",
        ),
    );
    // x-e: a DIFFERENT worker's handover carrying the spawner's session id
    // (the ambient-pid shape) -> untouched, or a stop of w1 would hand
    // w2's freshly spawned node to the next spawn.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-e",
            "spawn-handover:w2",
            Some(dead_pid() as i32),
            Some(session),
            "ambient",
        ),
    );

    // The spawner's reservations. x-a: node freed, spawner gone -> released.
    // x-b: node freed, spawner still running -> kept. x-d: node not freed ->
    // untouched.
    for (key, pid) in [
        ("dispatch:x-a", dead_pid()),
        ("dispatch:x-b", std::process::id()),
        ("dispatch:x-d", dead_pid()),
    ] {
        write_rec(
            &claims_dir,
            &stopped_rec(key, "spawn-cli:1", Some(pid as i32), None, "ambient"),
        );
    }

    // x-f: node freed, but the reservation's pid was never proven -> kept.
    write_rec(
        &claims_dir,
        &stopped_rec(
            "node:x-f",
            "spawn-handover:w1",
            Some(dead_pid() as i32),
            None,
            "ambient",
        ),
    );
    let mut unmeasured = stopped_rec("dispatch:x-f", "spawn-cli:1", None, None, "ambient");
    unmeasured.pid_unavailable = true;
    unmeasured.schema_version = 2;
    write_rec(&claims_dir, &unmeasured);

    let target = StoppedHolder {
        name: "w1".into(),
        harness_session_id: Some(session.into()),
    };
    let receipt =
        release_for_stopped_session(&target, &[claims_dir.clone()], Some(td.path())).unwrap();

    assert_eq!(receipt.scanned, 10);
    let mut released: Vec<String> = receipt.released.iter().map(|r| r.key.clone()).collect();
    released.sort();
    assert_eq!(
        released,
        vec!["dispatch:x-a", "node:x-a", "node:x-b", "node:x-f"]
    );
    assert!(!lockfile_of(&claims_dir, "node:x-a").exists());
    assert!(!lockfile_of(&claims_dir, "node:x-b").exists());
    let kept: Vec<&str> = receipt.kept.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(kept.len(), 3, "{kept:?}");
    assert!(kept.contains(&"dispatch:x-f"), "{kept:?}");
    for row in receipt.kept.iter().filter(|r| r.key != "dispatch:x-f") {
        assert!(
            row.observed.contains("present"),
            "kept reading names the live pid: {}",
            row.observed
        );
    }
    for untouched in ["node:x-d", "node:x-e", "dispatch:x-d"] {
        assert!(
            read_claim_file(&lockfile_of(&claims_dir, untouched)).is_ok(),
            "{untouched} must stay on disk"
        );
        assert!(!receipt.released.iter().any(|r| r.key == untouched));
        assert!(!receipt.kept.iter().any(|r| r.key == untouched));
    }
    let events = read_events_from(td.path());
    let released_events = events
        .iter()
        .filter(|e| e["type"] == "claim_released")
        .count();
    assert_eq!(released_events, 4, "each release emits claim_released");
}

fn lockfile_of(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{}.lock", encode_key(key)))
}
