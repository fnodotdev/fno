use super::*;
use crate::claims::{encode_key, hostname, machine_id, now_ms, SCHEMA_VERSION};
use crate::pid::Pid;
use tempfile::TempDir;

fn dead_pid() -> u32 {
    let mut candidate = 999_999u32;
    while Pid::new(candidate).is_some_and(|p| p.probe()) {
        candidate += 1;
    }
    candidate
}

fn flight_rec(
    key: &str,
    holder: &str,
    pid: Option<i32>,
    acquired_s_ago: i64,
) -> crate::claims::ClaimRecord {
    crate::claims::ClaimRecord {
        schema_version: SCHEMA_VERSION,
        key: key.into(),
        holder: holder.into(),
        acquired_at: now_ms() - acquired_s_ago * 1000,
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

fn write_rec(dir: &Path, rec: &crate::claims::ClaimRecord) {
    crate::claim_store::seed_at_path(&dir.join(format!("{}.lock", encode_key(&rec.key))), rec);
}

// AC2-HP: the measured hung advance is a finding.
#[test]
fn hung_advance_is_a_finding() {
    let now = 1_800_000_000u64;
    let rows = vec![(
        66_853u32,
        12_540u64,
        false,
        "/x/fno backlog advance --loose --project fno --source ab --json".to_string(),
    )];
    let findings = hung_commands(&rows, now);
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.kind, "hung_command");
    assert_eq!(f.key, format!("hung:66853@{}", now - 12_540));
    assert!(
        f.line
            .starts_with("hung command pid 66853 3h29m /x/fno backlog advance"),
        "{}",
        f.line
    );
    assert!(f.line.ends_with("(over 1800s)"), "{}", f.line);
}

// The folded lanes run for days by design: the runtime lane prefix in
// their argv excludes a long-lived daemon or keeper from the hang read,
// the same shapes the standalone bins never matched by basename.
#[test]
fn lane_processes_are_never_hung_commands() {
    let shapes = [
        "fno agent internal runtime worker --pane w1 -- claude --bg",
        "fno agent internal runtime daemon --home /x",
    ];
    for args in shapes {
        let f = hung_command_core(49755, 86_400, args, 1_800_000_000, None);
        assert!(
            f.is_none(),
            "{args} classified as a hang: {:?}",
            f.map(|x| x.line)
        );
    }
}

// The daily baseline runs over an hour by design: output progress, not
// age, decides an evals run. A fresh main.log clears it; a stale one
// names the stall; no signal falls back to the age floor.
#[test]
fn an_evals_run_reads_by_progress_before_age() {
    let args = "fno-agent evals run --tag golden --repeat 3 --workers 2";
    let fresh = hung_command_core(49755, 6230, args, 1_800_000_000, Some(true));
    assert!(
        fresh.is_none(),
        "a moving log is progress, not a hang: {:?}",
        fresh.map(|f| f.line)
    );
    let stale = hung_command_core(49755, 6230, args, 1_800_000_000, Some(false))
        .expect("a stale log is a finding");
    assert!(
        stale.line.contains("main.log stale over 900s"),
        "{}",
        stale.line
    );
    assert!(stale.line.contains("1h43m"), "{}", stale.line);
    let silent = hung_command_core(49755, 6230, args, 1_800_000_000, None)
        .expect("no signal falls back to age");
    assert!(silent.line.contains("(over 1800s)"), "{}", silent.line);
    // Under the floor there is no reading at all, whatever the log says.
    assert!(hung_command_core(49755, 600, args, 1_800_000_000, Some(false)).is_none());
}

// Each shape reads its own log: a gate-shaped argv stats the gate log,
// anything else stats the run log, so a fresh scheduled run can never
// mask a hung gate run. Unreadable is no signal either way.
#[test]
fn the_shape_picks_the_log_and_freshness_reads_mtime() {
    let td = TempDir::new().unwrap();
    let parent = td.path();
    let far_now = 1_800_000_000u64;
    // The shape split is pure: a gate argv carries --cohort, the
    // scheduled run does not.
    assert!(is_gate_shape(
        "fno-agent evals run --tier compare --cohort gate-main-x"
    ));
    assert!(!is_gate_shape(
        "fno-agent evals run --tier regression --repeat 3 -y"
    ));
    // No log at all is no signal, for either shape.
    assert_eq!(
        evals_run_log_fresh_at(far_now, parent, "fno-agent evals run --tier regression -y"),
        None
    );
    // A stale gate log alone reads stale for a gate shape...
    std::fs::create_dir_all(parent.join("evals-gate")).unwrap();
    std::fs::write(parent.join("evals-gate").join("main.log"), "x").unwrap();
    assert_eq!(
        evals_run_log_fresh_at(far_now, parent, "fno-agent evals run --cohort gate-main-x"),
        Some(false),
        "a stale gate log alone is stale"
    );
    // ...and a fresh run log clears exactly the run shape, while the
    // gate shape over the same files stays stale.
    std::fs::create_dir_all(parent.join("evals-run")).unwrap();
    std::fs::write(parent.join("evals-run").join("main.log"), "x").unwrap();
    let fresh = std::fs::metadata(parent.join("evals-run").join("main.log"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(
        evals_run_log_fresh_at(
            fresh,
            parent,
            "fno-agent evals run --tier regression --repeat 3 -y"
        ),
        Some(true),
        "a fresh run log is progress for the run shape"
    );
    assert_eq!(
        evals_run_log_fresh_at(far_now, parent, "fno-agent evals run --cohort gate-main-x"),
        Some(false),
        "a fresh run log never clears a gate shape"
    );
}

// An interactive view past the floor that sleeps in a terminal's foreground
// is waiting on a key: no finding, never a kill candidate, one labelled line.
#[test]
fn a_view_waiting_on_a_key_is_labelled_never_hung() {
    let now = 1_800_000_000u64;
    let rows = vec![(
        41_001u32,
        7_200u64,
        true,
        "/x/fno backlog decisions --table".to_string(),
    )];
    assert!(hung_commands(&rows, now).is_empty());
    let lines = waiting_on_key(&rows, now);
    let [line] = lines.as_slice() else {
        panic!("one labelled line, got {lines:?}");
    };
    assert!(line.starts_with("waiting on a key pid 41001 2h "), "{line}");
    assert!(line.contains("do not kill"), "{line}");
    assert!(stat_waits_on_key("S+") && stat_waits_on_key("Ss+"));
    assert!(!stat_waits_on_key("S") && !stat_waits_on_key("R+"));
}

#[test]
fn bad_ps_is_an_error_not_an_empty_list() {
    // A ps whose exit is non-zero is Err; this stub never runs, so the
    // error kind is the spawn failure itself. The swap to a nonexistent
    // dir rides the shared PATH guard: a concurrent git-spawning test
    // must never inherit it.
    let _path = crate::path_test_guard();
    let prev = std::env::var_os("PATH");
    std::env::set_var("PATH", "/nonexistent-for-stuck-work");
    let result = ps_rows();
    match prev {
        Some(v) => std::env::set_var("PATH", v),
        None => std::env::remove_var("PATH"),
    }
    assert!(result.is_err(), "a failed ps is Err");
}

// The line carries the release command, and the release it names clears it.
#[test]
fn dead_holder_line_carries_a_release_command_that_releases() {
    let td = TempDir::new().unwrap();
    let claims_dir = td.path().join(".fno/claims");
    write_rec(
        &claims_dir,
        &flight_rec(
            "flight:k",
            "single-flight:9:ab",
            Some(dead_pid() as i32),
            600,
        ),
    );
    let findings = dead_holders(std::slice::from_ref(&claims_dir)).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    let command = format!(
            "; repair: FNO_CLAIMS_ROOT={} fno agent claim release flight:k --holder single-flight:9:ab heal=auto",
            td.path().display()
        );
    assert!(f.line.ends_with(&command), "{}", f.line);
    assert_eq!(f.root.as_deref(), Some(td.path()));
    assert_eq!(f.claim_key.as_deref(), Some("flight:k"));
    assert_eq!(f.holder.as_deref(), Some("single-flight:9:ab"));
    crate::claims::release("flight:k", "single-flight:9:ab", f.root.as_deref(), None).unwrap();
    assert!(dead_holders(&[claims_dir]).unwrap().is_empty());
}

#[test]
fn dead_sink_finding_from_health_file_and_missing_file_is_silent() {
    use crate::attention_http::{SinkHealth, SinkHealthRow};
    use std::collections::BTreeMap;
    let td = TempDir::new().unwrap();
    let path = crate::attention_http::sink_health_path(td.path());
    assert!(dead_sinks_from_health(&path).is_empty());
    let mut map: SinkHealth = BTreeMap::new();
    map.insert(
        "phone".into(),
        SinkHealthRow {
            url: "https://ntfy.example:8443".into(),
            last_ok_at: None,
            first_fail_at: Some(1793985830),
            last_fail_at: Some(1793985831),
            fail_streak: 5,
            last_status: None,
            last_error: Some("curl exited 6: Could not resolve host".into()),
        },
    );
    std::fs::write(&path, serde_json::to_string(&map).unwrap()).unwrap();
    let findings = dead_sinks_from_health(&path);
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.kind, "dead_sink");
    assert_eq!(f.key, "dead_sink:phone@1793985830");
    assert!(
        f.line
            .contains("attention sink phone dead since 1793985830: 5 posts failed"),
        "{}",
        f.line
    );
}
