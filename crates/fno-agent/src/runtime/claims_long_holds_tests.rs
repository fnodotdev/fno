use super::*;
use crate::claims::{hostname, machine_id, SCHEMA_VERSION};
use crate::pid::Pid;
use tempfile::TempDir;

fn dead_pid() -> u32 {
    let mut candidate = 999_999u32;
    while Pid::new(candidate).is_some_and(|p| p.probe()) {
        candidate += 1;
    }
    candidate
}

fn flight_rec(key: &str, holder: &str, pid: Option<i32>, acquired_min_ago: i64) -> ClaimRecord {
    ClaimRecord {
        schema_version: SCHEMA_VERSION,
        key: key.into(),
        holder: holder.into(),
        acquired_at: now_ms() - acquired_min_ago * 60_000,
        pid,
        host: hostname(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: Some(machine_id()),
        metadata: Default::default(),
    }
}

fn write_rec(dir: &Path, rec: &ClaimRecord) {
    crate::claim_store::seed_at_path(&dir.join(format!("{}.lock", encode_key(&rec.key))), rec);
}

#[test]
fn long_holds_row_shape_threshold_and_order() {
    let td = TempDir::new().unwrap();
    let claims_dir = td.path().join("claims");
    // 13m old, pid gone: the long-hold row.
    write_rec(
        &claims_dir,
        &flight_rec("flight:abc", "single-flight:x", Some(dead_pid() as i32), 13),
    );
    // 5m old: inside the budget, never a row.
    write_rec(
        &claims_dir,
        &flight_rec(
            "flight:fresh",
            "single-flight:y",
            Some(dead_pid() as i32),
            5,
        ),
    );
    // A non-flight claim: not this op's scan.
    write_rec(
        &claims_dir,
        &flight_rec("node:z", "target-session:w", Some(dead_pid() as i32), 90),
    );
    let auxiliary = crate::claims_root::auxiliary_dir(&claims_dir);
    std::fs::create_dir_all(&auxiliary).unwrap();
    std::fs::write(
        auxiliary.join(format!("{}.held-requests", encode_key("flight:abc"))),
        "1 1\n2 2\n3 3\n\n",
    )
    .unwrap();

    let payload = long_holds(&[claims_dir.clone()], DEFAULT_MIN_HOLD_S).unwrap();
    let rows = payload["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "only the 13m flight hold is a row");
    let row = &rows[0];
    assert_eq!(row["key"], "flight:abc");
    assert_eq!(row["holder"], "single-flight:x");
    assert_eq!(row["pid_observed"], "absent");
    assert_eq!(
        row["state"], "stale",
        "ambient pid, dead: the pid IS the verdict here"
    );
    assert_eq!(row["basis"], "pid-absent");
    assert_eq!(row["expired"], false);
    assert!(row["held_s"].as_i64().unwrap() >= 780);
    assert_eq!(row["requests"], 3, "blank trailing line is not a request");
    let lines = payload["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "caption plus one row line");
    assert_eq!(lines[0], "single-flight holds over 12m:");
    let rendered = lines[1].as_str().unwrap();
    assert!(rendered.contains("flight:abc"), "{rendered}");
    assert!(rendered.contains("stale (pid-absent)"), "{rendered}");
    assert!(rendered.contains("requests 3"), "{rendered}");
    assert!(
        rendered.contains("gate reclaims on next acquire"),
        "the gate consequence prints on every absent pid: {rendered}"
    );

    // Longest first when two qualify.
    write_rec(
        &claims_dir,
        &flight_rec(
            "flight:older",
            "single-flight:z",
            Some(dead_pid() as i32),
            20,
        ),
    );
    let rows = long_holds(&[claims_dir], DEFAULT_MIN_HOLD_S).unwrap()["rows"]
        .as_array()
        .unwrap()
        .clone();
    let keys: Vec<&str> = rows.iter().map(|r| r["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["flight:older", "flight:abc"]);
}

#[test]
fn op_prints_json_and_refuses_missing_dir_flag() {
    let td = TempDir::new().unwrap();
    let claims_dir = td.path().join("claims");
    write_rec(
        &claims_dir,
        &flight_rec("flight:op", "single-flight:o", Some(dead_pid() as i32), 13),
    );
    let code = run_claim_long_holds(&[
        "--min-hold-s".into(),
        "720".into(),
        "--claims-dir".into(),
        claims_dir.to_string_lossy().into_owned(),
    ]);
    assert_eq!(code, 0);
    let code = run_claim_long_holds(&["--min-hold-s".into(), "720".into()]);
    assert_eq!(code, 2, "no --claims-dir is a usage error");
    // -J rides the same path: accepted (0), never an unknown flag (2).
    let code = run_claim_long_holds(&[
        "--min-hold-s".into(),
        "720".into(),
        "--claims-dir".into(),
        claims_dir.to_string_lossy().into_owned(),
        "-J".into(),
    ]);
    assert_eq!(code, 0);
}
