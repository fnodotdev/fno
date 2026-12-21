use super::*;
use crate::state::RegistryEntry;
use crate::{claims, AgentStatus};

/// A pid-less session-report row: the native-adopt shape. `short_id` is
/// set (every mint derives one) but absent from the pinned empty roster,
/// which is exactly the population `live_rows` cannot answer today.
fn pidless_reported_row(name: &str, origin: &str, harness: &str) -> RegistryEntry {
    let mut e = RegistryEntry::default();
    e.name = name.into();
    e.short_id = format!("{name}-transport");
    e.status = AgentStatus::Busy;
    e.origin = Some(origin.into());
    e.harness = Some(harness.into());
    e
}

/// The wall clock `live_rows` reads, rendered as a registry stamp.
fn stamp_ago(secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let t = chrono::DateTime::from_timestamp((now - secs) as i64, 0).unwrap();
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The empty-roster pin every live_rows liveness test needs: an empty
/// daemon dir reads as a roster with zero workers, so no real worker on
/// this machine can answer a row's transport lookup. The caller holds
/// the env lock.
fn empty_roster_dir() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("daemon")).unwrap();
    std::env::set_var("FNO_CLAUDE_DAEMON_DIR", dir.path().join("daemon"));
    std::env::set_var("FNO_CLAIMS_ROOT", dir.path().join("claims-root"));
    dir
}

fn write_reg(dir: &tempfile::TempDir, entries: &[RegistryEntry]) -> std::path::PathBuf {
    let reg = dir.path().join("registry.json");
    let rows: Vec<serde_json::Value> = entries
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    std::fs::write(
        &reg,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "entries": rows
        }))
        .unwrap(),
    )
    .unwrap();
    reg
}

#[test]
fn a_fresh_session_report_makes_a_pidless_native_row_an_occupant() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAUDE_DAEMON_DIR", "FNO_CLAIMS_ROOT"]);
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = empty_roster_dir();
    let mut op = pidless_reported_row("user-chat", "operator", "claude");
    op.last_report_at = Some(stamp_ago(3600));
    // A native launch child: origin spawn, but the roster is claude-only,
    // so a codex row is outside its jurisdiction.
    let mut codex_native = pidless_reported_row("codex-native", "spawn", "codex");
    codex_native.last_report_at = Some(stamp_ago(3600));
    let mut done = codex_native.clone();
    done.name = "finished-child".into();
    done.inside_leg = Some(crate::state::InsideLegReport {
        state: crate::state::InsideLegState::Done,
        received_at: stamp_ago(60),
        ..Default::default()
    });
    let mut parked = codex_native.clone();
    parked.name = "parked-run".into();
    parked.harness_session_id = Some("parked-run".into());
    crate::terminal_run::write_receipt(
        &crate::paths::AgentsHome::at(dir.path()),
        "parked-run",
        "DonePRGreen",
    )
    .unwrap();
    let reg = write_reg(&dir, &[op, codex_native, done, parked]);
    let mut warnings = Vec::new();
    let rows = live_rows(&reg, &mut warnings);
    assert_eq!(rows.len(), 2, "{warnings:?}");
    assert_eq!(crate::spawn_gate::slot_count(&reg, &mut warnings), 2);
}

#[test]
fn a_stale_report_drops_the_occupant() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAUDE_DAEMON_DIR", "FNO_CLAIMS_ROOT"]);
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = empty_roster_dir();
    let mut op = pidless_reported_row("user-chat", "operator", "claude");
    op.last_report_at = Some(stamp_ago(25 * 3600));
    let reg = write_reg(&dir, &[op]);
    let mut warnings = Vec::new();
    let rows = live_rows(&reg, &mut warnings);
    assert_eq!(rows.len(), 0, "{warnings:?}");
}

#[test]
fn a_working_row_with_no_report_stamp_keeps_its_slot_until_the_leg_ages_out() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAUDE_DAEMON_DIR", "FNO_CLAIMS_ROOT"]);
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = empty_roster_dir();
    let leg = |received: u64| crate::state::InsideLegReport {
        state: crate::state::InsideLegState::Working,
        received_at: stamp_ago(received),
        ..Default::default()
    };
    let mut working = pidless_reported_row("t-working", "spawn", "codex");
    working.inside_leg = Some(leg(60));
    let mut aged = pidless_reported_row("t-aged", "spawn", "codex");
    aged.inside_leg = Some(leg(25 * 3600));
    let reg = write_reg(&dir, &[working, aged]);
    let mut warnings = Vec::new();
    let rows = live_rows(&reg, &mut warnings);
    assert_eq!(rows.len(), 1, "{warnings:?}");
    assert_eq!(rows.first().map(|r| r.name.as_str()), Some("t-working"));
}

/// Every way a live-status row drops lands in its own count, a dropped
/// lead row in its own, and the kept rows plus the tally are every
/// live-status row read. Both roster-backed rows ride our own live pid,
/// so the roster answers live for both: the harness's blocked reading is
/// the only witness that drops one, and the other is the control.
#[test]
fn the_tally_counts_each_dropped_row_under_one_reason() {
    let _env = crate::spawn::spawn_gate::tests::EnvPin::take(&["FNO_CLAUDE_DAEMON_DIR", "FNO_CLAIMS_ROOT"]);
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = empty_roster_dir();
    let start =
        crate::daemon::process_start_time(std::process::id()).expect("our own start time reads");
    let worker = |short: &str| {
        serde_json::json!({
            "sessionId": format!("{short}-0000-0000-0000-000000000000"),
            "pid": std::process::id(),
            "procStart": start,
        })
    };
    std::fs::write(
        dir.path().join("daemon/roster.json"),
        serde_json::to_vec(&serde_json::json!({
            "proto": 1,
            "workers": {"deadbeef": worker("deadbeef"), "aaaa1111": worker("aaaa1111")}
        }))
        .unwrap(),
    )
    .unwrap();
    let fleet = |name: &str, short: &str| {
        let mut e = pidless_reported_row(name, "spawn", "claude");
        e.short_id = short.into();
        e
    };
    let mut lead = pidless_reported_row("lead", "operator", "codex");
    lead.role_level = Some(1);
    lead.last_report_at = Some(stamp_ago(60));
    let mut reported_done = pidless_reported_row("reported-done", "spawn", "codex");
    reported_done.inside_leg = Some(crate::state::InsideLegReport {
        state: crate::state::InsideLegState::Done,
        received_at: stamp_ago(60),
        ..Default::default()
    });
    let mut terminal_run = pidless_reported_row("terminal-run", "spawn", "codex");
    terminal_run.harness_session_id = Some("terminal-run".into());
    crate::terminal_run::write_receipt(
        &crate::paths::AgentsHome::at(dir.path()),
        "terminal-run",
        "DonePRGreen",
    )
    .unwrap();
    // 2^22+17: realistically never a live pid.
    let mut dead_pid = pidless_reported_row("dead-pid", "spawn", "codex");
    dead_pid.pid = Some(4_194_321);
    let mut dropped_lead = pidless_reported_row("dropped-lead", "operator", "codex");
    dropped_lead.role_level = Some(1);
    let mut exited = pidless_reported_row("exited", "spawn", "codex");
    exited.status = AgentStatus::Exited;
    let reg = write_reg(
        &dir,
        &[
            fleet("kept", "aaaa1111"),
            lead,
            reported_done,
            terminal_run,
            dead_pid,
            fleet("roster-miss", "miss0001"),
            pidless_reported_row("stale-report", "operator", "codex"),
            dropped_lead,
            fleet("usage-blocked", "deadbeef"),
            exited,
        ],
    );
    let mut warnings = Vec::new();
    let LiveRead::Rows { rows, dropped } = live_rows_with_blocked(
        &reg,
        &|| std::collections::HashSet::from(["deadbeef".to_string()]),
        &mut warnings,
    ) else {
        panic!("registry readable, so the read must carry rows")
    };
    let kept_names: Vec<&str> = rows.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(kept_names, ["kept", "lead"]);
    assert_eq!(
        dropped.to_json(),
        json!({
            "total": 6,
            "reported_done": 1,
            "terminal_run": 1,
            "dead_pid": 1,
            "roster_miss": 1,
            "stale_report": 1,
            "usage_blocked": 1,
            "leads": 1,
        })
    );
    // Nine of the ten rows carry a live status. Each one is kept, dropped
    // as a worker, or dropped as a lead.
    assert_eq!(rows.len() + dropped.total() + dropped.leads, 9);
    assert_eq!(
        dropped.note_line(),
        Some(format!(
            "{NOTE} 6 live worker row(s) dropped from the slot count: reported done 1, \
                 terminal run 1, dead pid 1, roster miss 1, stale report 1, usage blocked 1; \
                 1 lead row(s) dropped"
        ))
    );
    assert_eq!(Dropped::default().note_line(), None);
    assert!(
        warnings.iter().any(|w| w.contains("usage-blocked")),
        "{warnings:?}"
    );
}

#[test]
fn an_unreadable_registry_reads_unreadable_not_empty() {
    let dir = tempfile::tempdir().unwrap();
    let reg = dir.path().join("registry.json");
    std::fs::write(&reg, "not json at all").unwrap();
    let mut warnings = Vec::new();
    let read = live_rows_checked(&reg, &mut warnings);
    assert!(
        matches!(read, LiveRead::RegistryUnreadable(_)),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("registry unreadable")),
        "{warnings:?}"
    );
}
