use super::*;
use crate::claims::{encode_key, hostname, machine_id, now_ms, SCHEMA_VERSION};
use crate::tick_ledger::SCHED_LAUNCHD;

fn row(arm: &str, sched: &str) -> ArmStatus {
    ArmStatus {
        arm: arm.to_string(),
        scheduler: Some(sched.to_string()),
        last_ts: Some("2026-09-04T12:00:00Z".to_string()),
        age_s: Some(30),
        acted: Some(0),
        skip_reason: None,
        detail: None,
        interval_s: 600,
        producer_evidence: ProducerEvidence::Observed,
        stale: false,
        failing: false,
        failing_for_s: None,
        cause: None,
        line: String::new(),
        repair: None,
        heal: None,
        upstream: None,
        arm_key: None,
        arm_value: None,
        reader: None,
        starved: false,
        retries: Vec::new(),
    }
}

fn facts(dead: bool) -> RepairFacts {
    RepairFacts {
        install_off_main: false,
        dead_holds: Vec::new(),
        pid_dead: if dead { |_| true } else { |_| false },
    }
}

#[test]
fn unarmed_rows_carry_the_config_command_and_never_heal_auto() {
    let mut r = row("heal", SCHED_LAUNCHD);
    r.arm_key = Some("auto_heal.enabled".to_string());
    r.arm_value = Some("false".to_string());
    classify(&mut r, &facts(false));
    assert_eq!(r.cause.as_deref(), Some("unarmed"));
    assert!(
        r.line
            .ends_with("repair: fno config set auto_heal.enabled true"),
        "{}",
        r.line
    );
    assert!(!r.line.contains("heal=auto"), "{}", r.line);
    assert!(r.heal.is_none(), "{}", r.line);
}

#[test]
fn merge_close_failures_classify_as_sweep_failures() {
    let mut r = row("merge_close", SCHED_LAUNCHD);
    r.failing = true;
    r.skip_reason = Some("failures".to_string());
    r.detail = Some(
            "closed=0 promise_unmet=0 failures=0 evidence_failures=8; evidence: x-2 PR #4548 [not_found]: gh: Not Found (HTTP 404)".to_string(),
        );
    classify(&mut r, &facts(false));
    assert_eq!(r.cause.as_deref(), Some("sweep_failures"));
    assert!(
        r.line.contains("repair: fno backlog reconcile --json"),
        "{}",
        r.line
    );
    assert_eq!(r.heal.as_deref(), Some(OPERATOR));
}

#[test]
fn merge_close_cap_rows_classify_as_evidence_files_cap() {
    let mut r = row("merge_close", SCHED_LAUNCHD);
    r.failing = true;
    r.skip_reason = Some("failures".to_string());
    r.detail = Some(
            "closed=0 promise_unmet=0 failures=1; first: succ-1 PR #281: gh api pull files reached GitHub's 3,000-file cap without a short page".to_string(),
        );
    classify(&mut r, &facts(false));
    assert_eq!(r.cause.as_deref(), Some("evidence_files_cap"));
    assert!(
        r.line.contains("repair: fno backlog reconcile --json"),
        "{}",
        r.line
    );
    assert_eq!(r.heal.as_deref(), Some(OPERATOR));
}

fn write_claim(root: &Path, key: &str, holder: &str, pid: i32) {
    let rec = crate::claims::ClaimRecord {
        schema_version: SCHEMA_VERSION,
        key: key.into(),
        holder: holder.into(),
        acquired_at: now_ms() - 600_000,
        pid: Some(pid),
        host: hostname(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: Some(machine_id()),
        metadata: Default::default(),
    };
    let path = root
        .join(".fno/claims")
        .join(format!("{}.lock", encode_key(key)));
    crate::claim_store::seed_at_path(&path, &rec);
}

fn holder_finding(root: &Path, key: &str, holder: &str) -> Finding {
    Finding {
        kind: "dead_holder",
        key: format!("holder:{key}@1"),
        line: format!("dead holder {key} holder {holder}"),
        root: Some(root.to_path_buf()),
        holder: Some(holder.to_string()),
        claim_key: Some(key.to_string()),
    }
}

// AC12: a claim re-acquired by a live holder between the read and the release stays.
#[test]
fn heal_never_drops_a_live_replacement() {
    let td = tempfile::TempDir::new().unwrap();
    let store = td.path().join("signals.json");
    write_claim(
        td.path(),
        "flight:probe",
        "single-flight:2:live",
        std::process::id() as i32,
    );
    let findings = vec![holder_finding(
        td.path(),
        "flight:probe",
        "single-flight:1:a",
    )];
    let token = heal(&[], &findings, true, &store, 0, 1800, &mut |_| {
        panic!("no run")
    });
    assert_eq!(token, "heal=skipped:1");
    let (_, rec) = crate::claims::status("flight:probe", Some(td.path()));
    assert_eq!(rec.unwrap().holder, "single-flight:2:live");
}

#[test]
fn heal_installs_at_most_once_per_six_hours() {
    let td = tempfile::TempDir::new().unwrap();
    let store = td.path().join("signals.json");
    let mut kw = row("lead_wake", SCHED_LAUNCHD);
    kw.failing = true;
    kw.cause = Some("stale_build".into());
    let rows = vec![kw];
    let mut runs = 0;
    let now = 1_788_523_200;
    for tick in 0..3 {
        heal(&rows, &[], true, &store, now + tick * 300, 1800, &mut |a| {
            assert_eq!(a, "install");
            runs += 1;
            true
        });
    }
    assert_eq!(runs, 1);
    heal(&rows, &[], true, &store, now + 21_600, 1800, &mut |_| {
        runs += 1;
        true
    });
    assert_eq!(runs, 2);
}

// AC6-HP: self-heal runs nothing under a breaker and says why.
