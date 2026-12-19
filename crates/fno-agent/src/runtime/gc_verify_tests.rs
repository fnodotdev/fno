use super::*;
use crate::receipt::{build_reap_receipt, write_reap_receipt, EffectRecord, ReapReceipt, Writer};
use crate::state;

fn temp_home() -> AgentsHome {
    // A per-call counter, not the clock alone: cargo runs these tests as
    // threads of one process, and two of them reading the same coarse
    // nanosecond shared a home - one test's receipts then landed in
    // another's window and reddened it at random.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "gc-verify-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let home = AgentsHome::at(dir);
    home.ensure_root().unwrap();
    home
}

fn row(name: &str) -> state::RegistryEntry {
    serde_json::from_str(&format!(
            r#"{{"name":"{name}","short_id":"{name}","harness":"codex","harness_session_id":"sess-{name}","cwd":"/tmp","created_at":"2026-09-01T00:00:00Z","status":"live"}}"#
        ))
        .unwrap()
}

fn stamp(receipt: &mut ReapReceipt, contract: Option<&str>) {
    receipt.retirement_contract = contract.map(str::to_string);
    // The writer build is always present: it is provenance, not the pin.
    receipt.writer_build = Some(current_build());
    receipt.reaped_at = crate::daemon::now_rfc3339_like();
}

fn effect(op: &str, outcome: &str) -> EffectRecord {
    EffectRecord {
        op: op.into(),
        outcome: outcome.into(),
        detail: None,
        at: crate::daemon::now_rfc3339_like(),
    }
}

/// The full required op set, all confirmed: the shape a real retirement
/// stages since the mux-member effect landed (the op included).
fn confirmed_effects() -> Vec<EffectRecord> {
    vec![
        effect("native-stop", "confirmed-removed"),
        effect("active-surface", "confirmed-removed"),
        effect("mux-member", "confirmed-removed"),
        effect("resume-evidence", "confirmed-removed"),
    ]
}

#[test]
fn an_older_contract_never_passes_the_audit() {
    // A receipt promising a different contract can never verify. It
    // skips - no PER-RECEIPT refusal, because any rollout holds both
    // contracts' receipts - and the audit fails on empty evidence,
    // with the window itself naming why.
    let home = temp_home();
    let mut receipt = build_reap_receipt(&row("old"), None, Writer::GcSweep, &|_| None).unwrap();
    stamp(
        &mut receipt,
        Some("native-stop,active-surface,resume-evidence"),
    );
    receipt.effects = confirmed_effects();
    write_reap_receipt(&home, &receipt).unwrap();

    let report = verify(&home, 24 * 3600, &[]);
    assert!(!report.passes());
    assert!(report.verified.is_empty());
    assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
    assert!(
        report.problems[0]
            .reason
            .contains("no retirement on the current contract"),
        "{:?}",
        report.problems
    );
    // The window's own reason names the writer builds and the remedy -
    // the only thing an operator reads when this is red.
    assert!(
        report.problems[0].reason.contains(&current_build()),
        "{:?}",
        report.problems
    );
    assert!(
        report.problems[0].reason.contains("fno doctor update"),
        "{:?}",
        report.problems
    );
    // The skip names the promised contract and the writer build.
    assert!(
        report
            .skipped
            .iter()
            .any(|p| p.reason.contains("other contract")
                && p.reason
                    .contains("native-stop,active-surface,resume-evidence")
                && p.reason.contains(&current_build())),
        "{:?}",
        report.skipped
    );
}

#[test]
fn a_current_contract_with_confirmed_effects_passes() {
    // Current-contract receipts naming the matched identities, writer
    // build and confirmed effects - and the audit passes.
    let home = temp_home();
    for name in ["a", "b"] {
        let mut receipt = build_reap_receipt(&row(name), None, Writer::GcSweep, &|_| None).unwrap();
        stamp(&mut receipt, Some(retirement_contract().as_str()));
        receipt.effects = confirmed_effects();
        write_reap_receipt(&home, &receipt).unwrap();
    }
    let report = verify(&home, 24 * 3600, &[]);
    assert!(report.passes(), "{:?}", report.problems);
    assert_eq!(report.verified.len(), 2);
    assert_eq!(report.verified[0].session_id, "sess-a");
    assert!(report.verified[0]
        .effects
        .iter()
        .any(|e| e == "active-surface=confirmed-removed"));
}

/// AC3-HP: an in-window reaped event with no `receipt_staged`
/// stamp, for a session with no receipt file, fails the gate without
/// anyone passing `--expect-sessions`.
#[test]
fn ac3_hp_a_reaped_event_without_a_receipt_fails_the_gate() {
    let home = temp_home();
    write_event(
        &home,
        &serde_json::json!({
            "name": "row-a",
            "harness": "codex",
            "harness_session_id": "sess-lost",
        }),
    );
    // A live unrelated receipt so the window is not empty-shaped: the
    // assertion targets the events problem specifically.
    let mut receipt = build_reap_receipt(&row("live"), None, Writer::GcSweep, &|_| None).unwrap();
    stamp(&mut receipt, Some(retirement_contract().as_str()));
    receipt.effects = confirmed_effects();
    write_reap_receipt(&home, &receipt).unwrap();

    let report = verify(&home, 24 * 3600, &[]);
    assert!(!report.passes(), "{:?}", report.problems);
    let problem = report
        .problems
        .iter()
        .find(|p| p.receipt == "events")
        .expect("the derived cohort names the lost receipt");
    assert!(
        problem.reason.contains("codex:sess-lost")
            && problem.reason.contains("row-a")
            && problem.reason.contains("no receipt on disk"),
        "{:?}",
        problem
    );
    assert_eq!(report.reaped_events, 1);
}

/// The test event writer: the unified envelope shape (`ts`, `type`,
/// `source`, `data`), appended to the home's events log.
fn write_event(home: &AgentsHome, data: &serde_json::Value) {
    write_event_at(home, &chrono::Utc::now().to_rfc3339(), data);
}

// events-discipline:allow: a #[cfg(test)] fixture writer building the
// legacy raw layout the gc sweep reads, never a production journal leg.
fn write_event_at(home: &AgentsHome, ts: &str, data: &serde_json::Value) {
    // events-discipline:allow
    use std::io::Write;
    let line = serde_json::json!({
        "ts": ts,
        "type": "agent_row_reaped",
        "source": "daemon",
        "data": data,
    });
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.events_jsonl())
        .unwrap();
    writeln!(f, "{line}").unwrap();
}
