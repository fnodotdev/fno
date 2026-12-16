//! The blind CPU read's admission contract, tested against `run_gate` itself.
//! Split from spawn_gate.rs to keep the over-budget file shrinking.

use super::*;

/// The fixtures below exercise the agent-fan-out arms of the gate, so they
/// carry the worker identity those arms key on. Removed on drop, before the
/// env lock releases.
struct AgentSelfFixture;
impl AgentSelfFixture {
    fn set() -> Self {
        std::env::set_var("FNO_AGENT_SELF", "gate-fixture-worker");
        AgentSelfFixture
    }
}
impl Drop for AgentSelfFixture {
    fn drop(&mut self) {
        std::env::remove_var("FNO_AGENT_SELF");
    }
}

/// The shared admission fixture's payload for one verdict, as the probe
/// would print it: the one fixture both readers pin, so these tests
/// cannot grow their own reading.
fn fixture_payload(verdict: &str) -> String {
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/spawn_gate/spawn_gate_admission.json");
    let doc: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&fixture_path)
            .expect("the shared fixture must exist beside the Python suite"),
    )
    .expect("fixture is JSON");
    let case = doc["cases"]
        .as_array()
        .expect("fixture carries cases")
        .iter()
        .find(|c| c["payload"]["admission"]["verdict"] == verdict)
        .unwrap_or_else(|| panic!("fixture carries a {verdict} case"));
    serde_json::to_string(&case["payload"]).unwrap()
}

/// AC1-HP: an undecidable band admits at once with a warning - the gate
/// never refuses on it and never re-reads: one probe pass, one warning,
/// one admission.
#[test]
fn an_undecidable_band_admits_with_a_warning() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = AgentSelfFixture::set();
    let dir = std::env::temp_dir().join(format!("fno-gate-blind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD");
    let prior_payload_seq = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    let seq = dir.join("payload-seq.txt");
    let blind = format!("{}\n", fixture_payload("undecidable"));
    std::fs::write(&seq, format!("{blind}{blind}{blind}")).unwrap();
    std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", &seq);
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    // An empty registry: the only thing this run must survive past the CPU
    // axis is the slot census, and zero rows against 999 passes it.
    let reg = dir.join("registry.json");
    std::fs::write(
        &reg,
        format!(
            r#"{{"schema_version":{},"entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION
        ),
    )
    .unwrap();

    let got = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "w1".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: false,
                ..Default::default()
            },
            ..Default::default()
        },
    );

    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    match prior_payload_seq {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }

    let guard = got.expect("an undecidable band admits with a warning");
    let _ = guard;
    let left = std::fs::read_to_string(&seq).unwrap();
    assert_eq!(
        left.matches("\"verdict\":\"undecidable\"").count(),
        2,
        "one pass consumed the first reading only: {left}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC1-EDGE: a blind read admits at once with its warning; the readable
/// answer behind it is never read.
#[test]
fn a_blind_read_then_an_admit_admits() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = AgentSelfFixture::set();
    let dir = std::env::temp_dir().join(format!("fno-gate-admit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD");
    let prior_payload_seq = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    let seq = dir.join("payload-seq.txt");
    let admit = r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#;
    std::fs::write(
        &seq,
        format!("ERR footprint unavailable: worker root liveness unavailable\n{admit}\n"),
    )
    .unwrap();
    std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", &seq);
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    // An empty registry: the only thing this run must survive past the CPU
    // axis is the slot census, and zero rows against 999 passes it.
    let reg = dir.join("registry.json");
    std::fs::write(
        &reg,
        format!(
            r#"{{"schema_version":{},"entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION
        ),
    )
    .unwrap();

    let got = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "w1".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: false,
                ..Default::default()
            },
            ..Default::default()
        },
    );

    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    match prior_payload_seq {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }

    assert!(
        got.is_ok(),
        "a readable admit after a blind read admits: {got:?}"
    );
    // Positive control: the blind line was consumed, the readable answer
    // behind it was never read.
    let left = std::fs::read_to_string(&seq).unwrap();
    assert!(left.contains("\"verdict\":\"admit\""), "{left}");
    assert!(!left.contains("ERR "), "{left}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC1-ERR: an instrument that stays unreadable through the whole budget
/// admits: probe failure is not overload (guard diet, law d-9d4e95e5).
#[test]
fn an_unreadable_instrument_admits() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = AgentSelfFixture::set();
    let dir = std::env::temp_dir().join(format!("fno-gate-dead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD");
    let prior_payload_seq = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    let seq = dir.join("payload-seq.txt");
    let err_line = "ERR footprint unavailable: worker root liveness unavailable\n".repeat(3);
    std::fs::write(&seq, err_line).unwrap();
    std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", &seq);
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    // An empty registry: the only thing this run must survive past the CPU
    // axis is the slot census, and zero rows against 999 passes it.
    let reg = dir.join("registry.json");
    std::fs::write(
        &reg,
        format!(
            r#"{{"schema_version":{},"entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION
        ),
    )
    .unwrap();

    let got = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "w1".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: false,
                ..Default::default()
            },
            ..Default::default()
        },
    );

    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ");
    match prior_payload_seq {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD_SEQ"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }

    let guard = got.expect("an unreadable probe admits");
    let _ = guard;
    let left = std::fs::read_to_string(&seq).unwrap();
    assert_eq!(
        left.matches("ERR footprint unavailable").count(),
        2,
        "one pass consumed the first ERR line only: {left}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A refusal through `run_gate` leaves one `spawn_gate_refused` row. The
/// fleet-incident stop is the cheapest deterministic refusal: a stopped
/// record in the temp agents home holds the `spawns` scope for an
/// agent-origin caller, `decide_gate` refuses on its first arm, and the
/// seam emits before the verdict line prints. Guard:
/// scripts/ci/check-gate-refusals-emit.sh.
#[test]
fn a_fleet_stop_refusal_emits_spawn_gate_refused() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = AgentSelfFixture::set();
    let dir = std::env::temp_dir().join(format!("fno-gate-emit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    std::fs::write(
        crate::paths::AgentsHome::from_env().fleet_stop_json(),
        r#"{"version":1,"state":"stopped","generation":1,"changed_at":"2026-11-12T00:00:00Z","changed_by":"gate-emit-test","reason":"gate-emit-test","holds":["spawns"]}"#,
    )
    .unwrap();

    let got = run_gate(
        &dir,
        &dir.join("registry.json"),
        GateInput {
            name: "t-gate-emit".into(),
            substrate: "bg".into(),
            ..Default::default()
        },
    );

    match prior_home {
        Some(value) => std::env::set_var("FNO_AGENT_HOME", value),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }

    let refusal = got.expect_err("a fleet stop refuses the spawn");
    assert_eq!(refusal.exit_code, crate::spawn_gate::EXIT_FLEET_STOP);
    // The store commit is the acknowledgement boundary: rows live in the
    // SQLite store beside the journal anchor, never a plain file, so the
    // read goes through query_events.
    let rows = crate::event_store::query_events(
        &dir.join("events.jsonl"),
        &crate::event_store::EventQuery {
            types: vec!["spawn_gate_refused".into()],
            ..Default::default()
        },
    )
    .expect("read the event store");
    assert_eq!(
        rows.len(),
        1,
        "exactly one spawn_gate_refused row: {:?}",
        rows.iter().map(|r| &r.line).collect::<Vec<_>>()
    );
    let line = rows
        .first()
        .map(|r| r.line.as_str())
        .expect("query_events returned the refused row");
    assert!(
        line.contains("\"gate\":\"rust\"") && line.contains("\"reason\":\"fleet-stop\""),
        "the row must name the leg and cause: {line}"
    );
    assert!(
        line.contains("\"name\":\"t-gate-emit\""),
        "the row must carry the worker name: {line}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pane birth and the cross-host relay share one launch-gate helper:
/// under a stopped fleet record it refuses before launch and journals the
/// same row the gated lanes emit, so the lead stop gate reads every lane.
/// Without worker identity markers it is the human's typed command and
/// admits. Guard: scripts/ci/check-gate-refusals-emit.sh.
#[test]
fn incident_launch_gate_refuses_a_stopped_record_and_journals() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-gate-launch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    std::fs::write(
        crate::paths::AgentsHome::from_env().fleet_stop_json(),
        r#"{"version":1,"state":"stopped","generation":1,"changed_at":"2026-12-11T00:00:00Z","changed_by":"launch-gate-test","reason":"launch-gate-test","holds":["spawns"]}"#,
    )
    .unwrap();

    let got = {
        let _id = AgentSelfFixture::set();
        incident_launch_gate("t-launch-gate", "pane", None)
    };

    assert_eq!(
        got,
        Err(EXIT_FLEET_STOP),
        "a stopped record refuses the launch before any worker starts"
    );
    // The store commit is the acknowledgement boundary: rows live in the
    // SQLite store beside the journal anchor, never a plain file.
    let rows = crate::event_store::query_events(
        &dir.join("events.jsonl"),
        &crate::event_store::EventQuery {
            types: vec!["spawn_gate_refused".into()],
            ..Default::default()
        },
    )
    .expect("read the event store");
    assert_eq!(
        rows.len(),
        1,
        "exactly one spawn_gate_refused row: {:?}",
        rows.iter().map(|r| &r.line).collect::<Vec<_>>()
    );
    let line = rows
        .first()
        .map(|r| r.line.as_str())
        .expect("query_events returned the refused row");
    assert!(
        line.contains("\"substrate\":\"pane\"") && line.contains("\"gate\":\"rust\""),
        "the row must name the lane and the leg: {line}"
    );

    // Admit arm: no worker identity marker is the human's typed command.
    // All three markers come down: this suite can run under a session that
    // carries the unattended-claude pair.
    let admit = {
        let prior_self = std::env::var_os("FNO_AGENT_SELF");
        std::env::remove_var("FNO_AGENT_SELF");
        let prior_claudecode = std::env::var_os("CLAUDECODE");
        std::env::remove_var("CLAUDECODE");
        let prior_attended = std::env::var_os("CLAUDE_CODE_SESSION_ATTENDED");
        std::env::remove_var("CLAUDE_CODE_SESSION_ATTENDED");
        let got = incident_launch_gate("t-launch-gate", "pane", None);
        match prior_self {
            Some(value) => std::env::set_var("FNO_AGENT_SELF", value),
            None => std::env::remove_var("FNO_AGENT_SELF"),
        }
        match prior_claudecode {
            Some(value) => std::env::set_var("CLAUDECODE", value),
            None => std::env::remove_var("CLAUDECODE"),
        }
        match prior_attended {
            Some(value) => std::env::set_var("CLAUDE_CODE_SESSION_ATTENDED", value),
            None => std::env::remove_var("CLAUDE_CODE_SESSION_ATTENDED"),
        }
        got
    };
    assert_eq!(
        admit,
        Ok(()),
        "no identity markers: the human recovery path admits"
    );

    match prior_home {
        Some(value) => std::env::set_var("FNO_AGENT_HOME", value),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pane birth door crosses the shared launch-gate helper before any
/// pane work: a held fleet stop answers the fleet-stop code ahead of the
/// door's own provider validation. An unknown provider keeps the
/// pre-gate run deterministic and side-effect free: the provider check
/// answers where the launch gate should have, and no pane can start.
/// The admit arm lives on the helper's own test: an admitted pane here
/// would spawn a real pane process.
#[test]
fn run_pane_spawn_refuses_a_held_stop() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-gate-pane-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    std::fs::write(
        crate::paths::AgentsHome::from_env().fleet_stop_json(),
        r#"{"version":1,"state":"stopped","generation":1,"changed_at":"2026-12-11T00:00:00Z","changed_by":"pane-gate-test","reason":"pane-gate-test","holds":["spawns"]}"#,
    )
    .unwrap();

    let got = {
        let _id = AgentSelfFixture::set();
        crate::spawn::pane_spawn::run_pane_spawn(
            &crate::paths::AgentsHome::from_env(),
            &serde_json::json!({"provider": "not-a-real-provider", "node": "x-fix-node"}),
            "t-pane-gate",
            &[],
            None,
        )
    };

    assert_eq!(
        got, EXIT_FLEET_STOP,
        "a held fleet stop refuses the pane birth before any pane starts"
    );

    // The params' node rides the refusal row, so the stop gate's
    // per-node fold can cite the row as evidence for that node.
    let rows = crate::event_store::query_events(
        &dir.join("events.jsonl"),
        &crate::event_store::EventQuery {
            types: vec!["spawn_gate_refused".into()],
            ..Default::default()
        },
    )
    .expect("read the event store");
    let line = rows
        .first()
        .map(|r| r.line.as_str())
        .expect("query_events returned the refused row");
    assert!(
        line.contains("\"node\":\"x-fix-node\""),
        "the pane row must name the params' node: {line}"
    );

    match prior_home {
        Some(value) => std::env::set_var("FNO_AGENT_HOME", value),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The binary-direct relay door crosses the shared launch-gate helper
/// before its own placement guard: under a held fleet stop a tail whose
/// placement would refuse answers the fleet-stop code and journals the
/// row the lead stop gate folds, instead of exiting 2 in silence. The
/// admit arm drops the worker identity markers (the human's typed
/// command): the gate admits and the placement guard still answers 2,
/// so the hoist never swallowed the guard. `farhost.invalid` keeps both
/// arms side-effect free: placement refuses before any launch.
#[test]
fn run_direct_refuses_a_held_stop_before_placement() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-gate-direct-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prior_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_CONFIG");
    std::fs::write(
        crate::paths::AgentsHome::from_env().fleet_stop_json(),
        r#"{"version":1,"state":"stopped","generation":1,"changed_at":"2026-12-11T00:00:00Z","changed_by":"direct-gate-test","reason":"direct-gate-test","holds":["spawns"]}"#,
    )
    .unwrap();
    let args: Vec<String> = [
        "--name",
        "t-place@farhost.invalid",
        "--tab",
        "2",
        "fix",
        "it",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let got = {
        let _id = AgentSelfFixture::set();
        crate::spawn::spawn_remote::run_direct(&args)
    };

    assert_eq!(
        got, EXIT_FLEET_STOP,
        "a held fleet stop answers the fleet-stop code ahead of the placement refusal"
    );
    let rows = crate::event_store::query_events(
        &dir.join("events.jsonl"),
        &crate::event_store::EventQuery {
            types: vec!["spawn_gate_refused".into()],
            ..Default::default()
        },
    )
    .expect("read the event store");
    assert_eq!(
        rows.len(),
        1,
        "exactly one spawn_gate_refused row: {:?}",
        rows.iter().map(|r| &r.line).collect::<Vec<_>>()
    );
    let line = rows
        .first()
        .map(|r| r.line.as_str())
        .expect("query_events returned the refused row");
    assert!(
        line.contains("\"name\":\"t-place\"")
            && line.contains("\"substrate\":\"bg\"")
            && line.contains("\"gate\":\"rust\""),
        "the row must name the worker, the lane and the leg: {line}"
    );

    // Admit arm: no worker identity markers is the human's typed command.
    // The gate admits and the placement guard still answers 2, so no
    // second row lands.
    let admit = {
        let prior_self = std::env::var_os("FNO_AGENT_SELF");
        std::env::remove_var("FNO_AGENT_SELF");
        let prior_claudecode = std::env::var_os("CLAUDECODE");
        std::env::remove_var("CLAUDECODE");
        let prior_attended = std::env::var_os("CLAUDE_CODE_SESSION_ATTENDED");
        std::env::remove_var("CLAUDE_CODE_SESSION_ATTENDED");
        let got = crate::spawn::spawn_remote::run_direct(&args);
        match prior_self {
            Some(value) => std::env::set_var("FNO_AGENT_SELF", value),
            None => std::env::remove_var("FNO_AGENT_SELF"),
        }
        match prior_claudecode {
            Some(value) => std::env::set_var("CLAUDECODE", value),
            None => std::env::remove_var("CLAUDECODE"),
        }
        match prior_attended {
            Some(value) => std::env::set_var("CLAUDE_CODE_SESSION_ATTENDED", value),
            None => std::env::remove_var("CLAUDE_CODE_SESSION_ATTENDED"),
        }
        got
    };
    assert_eq!(
        admit, 2,
        "the human's typed command admits past the gate; placement still refuses with 2"
    );
    let rows = crate::event_store::query_events(
        &dir.join("events.jsonl"),
        &crate::event_store::EventQuery {
            types: vec!["spawn_gate_refused".into()],
            ..Default::default()
        },
    )
    .expect("read the event store");
    assert_eq!(
        rows.len(),
        1,
        "the admit arm journals nothing new: {:?}",
        rows.iter().map(|r| &r.line).collect::<Vec<_>>()
    );

    match prior_home {
        Some(value) => std::env::set_var("FNO_AGENT_HOME", value),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match prior_spawn_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
