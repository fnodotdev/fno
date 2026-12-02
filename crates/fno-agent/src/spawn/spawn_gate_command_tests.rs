use super::*;
use crate::spawn_gate::SWAPIN_REFUSE_BYTES_PER_S;

#[test]
fn lanes_quota_names_resets_and_blocked_workers() {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents-home"));
    home.ensure_root().unwrap();
    let now = crate::provider_cap::now_epoch_secs();
    let capped = crate::provider_cap::CapMember {
        name: "t-glm-a".into(),
        session_id: None,
        harness: "claude".into(),
        provider: "zai".into(),
        account: "default".into(),
        node: None,
        cwd: None,
        transcript: None,
        capped: true,
        cap_unknown: None,
        newest_assistant: None,
        held: None,
        excerpt: None,
    };
    let lane = crate::provider_cap::CapLane {
        lane: "zai:default".into(),
        provider: "zai".into(),
        account: "default".into(),
        reset_epoch: Some(now + 3600),
        reset_passed_epoch: None,
        missing_reset_timezone: vec![],
        state: "capped".into(),
        members: vec![capped],
    };
    crate::provider_cap::persist_snapshot(
        &home,
        &crate::provider_cap::CapSnapshot {
            lanes: vec![lane],
            measured_at: crate::provider_cap::epoch_to_rfc3339(now),
            measured_at_epoch: now,
            resolver_unavailable: None,
        },
    );
    std::fs::write(
        home.registry_json(),
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "entries": [],
        })
        .to_string(),
    )
    .unwrap();
    let _env = TestEnvRestore::capture(&[crate::paths::HOME_ENV]);
    std::env::set_var(crate::paths::HOME_ENV, dir.path().join("agents-home"));
    let mut warnings = Vec::new();
    let lanes = lanes_answer(
        dir.path(),
        home.registry_json().as_path(),
        None,
        &mut warnings,
    )
    .expect("lanes answer");
    #[derive(serde::Deserialize)]
    struct LaneAnswer {
        cap: Option<usize>,
        quota: Option<String>,
        #[serde(default)]
        quota_blocked: Vec<String>,
    }
    // The answer mixes provider lanes with the top-level quota_source
    // marker, so the lanes deserialize one value at a time.
    let mut rows: Vec<_> = serde_json::from_value::<serde_json::Map<String, Value>>(lanes)
        .expect("typed lanes answer")
        .into_iter()
        .filter(|(key, _)| key != "quota_source")
        .collect();
    let (provider, lane) = rows.pop().expect("one provider lane");
    assert_eq!(provider, "zai");
    let zai: LaneAnswer = serde_json::from_value(lane).expect("typed lane");
    assert_eq!(zai.cap, Some(8));
    assert_eq!(
        zai.quota.as_deref(),
        Some(
            format!(
                "capped (resets {})",
                crate::provider_cap::epoch_to_rfc3339(now + 3600)
            )
            .as_str()
        )
    );
    assert_eq!(zai.quota_blocked.len(), 1);
}

struct TestEnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl TestEnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        Self(
            keys.iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        )
    }
}

impl Drop for TestEnvRestore {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[test]
fn probe_registry_schema_refusal_names_its_reason_row() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "fno-command-registry-schema-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    let registry_path = home.join("registry.json");
    let on_disk = crate::state::REGISTRY_SCHEMA_VERSION as u64 + 1;
    std::fs::write(
        &registry_path,
        format!(r#"{{"schema_version":{on_disk},"entries":[]}}"#),
    )
    .unwrap();

    let prior_home = std::env::var_os(crate::paths::HOME_ENV);
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var(crate::paths::HOME_ENV, &home);
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    std::env::set_var("FNO_CONFIG", dir.join(".fno").join("config.toml"));

    let answer = probe::answer(
        None,
        &json!({
            "name": "probe-registry-schema",
            "substrate": "headless",
        }),
    );

    match prior_home {
        Some(value) => std::env::set_var(crate::paths::HOME_ENV, value),
        None => std::env::remove_var(crate::paths::HOME_ENV),
    }
    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }

    assert_eq!(answer["verdict"], "refused");
    assert_eq!(answer["reason"], "registry_schema");
    assert_eq!(answer["on_disk"], on_disk);
    let rows = answer["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "gate-verdict");
    assert_eq!(rows[0]["measured"], "registry_schema");
    assert_eq!(rows[0]["threshold"], "accepted");
    assert_eq!(rows[0]["verdict"], "refuse");
    assert_eq!(rows[0]["note"], answer["message"]);
    let _ = std::fs::remove_dir_all(&dir);
}

fn mem(
    avail: Option<f64>,
    swap: Option<f64>,
    swapin_bps: Option<f64>,
) -> spawn_gate::MemoryReading {
    spawn_gate::MemoryReading {
        avail,
        swap,
        swapin_bps,
    }
}

/// An enabled cap still refuses at the ceiling: over-cap swap beside a
/// live swap-in rate.
#[test]
fn ram_floor_row_refuses_at_the_ceiling() {
    let reading = mem(Some(35.0), Some(94.0), Some(SWAPIN_REFUSE_BYTES_PER_S));
    let term =
        spawn_gate::ram_floor_term(reading.avail, 4.0, reading.swap, reading.swapin_bps, 90.0);
    let row = ram_floor_row(&reading, 4.0, 90.0, &term);
    assert_eq!(row["verdict"].as_str().unwrap(), "refuse");
}

#[test]
fn probe_mirrors_fleet_incident_and_machine_brake_before_capacity_and_keeps_lanes() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-command-incident-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    let prior_home = std::env::var_os(crate::paths::HOME_ENV);
    std::env::set_var(crate::paths::HOME_ENV, &home);
    let claims_root = dir.join("claims-root");
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 28\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", fnodir.join("config.toml"));
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    std::fs::write(
        home.join("registry.json"),
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "entries": [],
        })
        .to_string(),
    )
    .unwrap();
    let incident_path =
        crate::fleet_incident::fleet_stop_path(&crate::paths::AgentsHome::at(&home));
    let record = crate::fleet_incident::IncidentRecord {
        version: crate::fleet_incident::STATE_VERSION,
        state: "stopped".into(),
        generation: 19,
        changed_at: "2026-09-18T19:48:00Z".into(),
        changed_by: "test".into(),
        reason: "repro".into(),
        holds: Vec::new(),
        source: Some("file".into()),
        target: None,
        expires_at: None,
        origin: None,
        mail: None,
        mail_session_id: None,
        now: false,
    };
    std::fs::write(&incident_path, serde_json::to_string(&record).unwrap()).unwrap();

    let stopped = probe::answer(None, &json!({}));
    assert_eq!(stopped["verdict"], "refused");
    assert_eq!(stopped["reason"], "fleet-stop");
    assert!(stopped["message"]
        .as_str()
        .unwrap()
        .contains("generation 19"));
    assert!(stopped["lanes"].is_object(), "{stopped}");

    std::fs::write(&incident_path, b"broken").unwrap();
    let unreadable = probe::answer(None, &json!({}));
    assert_eq!(unreadable["verdict"], "refused");
    assert_eq!(unreadable["reason"], "fleet-stop-unavailable");
    assert!(unreadable["message"]
        .as_str()
        .unwrap()
        .contains("unreadable"));

    let _ = std::fs::remove_file(&incident_path);
    let clear = probe::answer(None, &json!({}));
    assert_eq!(clear["verdict"], "accepted");
    assert_ne!(clear["reason"], "fleet-stop");

    // The machine admission door: an armed brake refuses an agent-origin
    // caller the way the gate does, and a human's own probe still admits.
    let brake = dir.join("brake.json");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    std::fs::write(
        &brake,
        json!({"until_epoch": until, "reason": "machine runaway: load hot"}).to_string(),
    )
    .unwrap();
    let prior_brake = std::env::var_os("FNO_MACHINE_BRAKE");
    let prior_self = std::env::var_os("FNO_AGENT_SELF");
    std::env::set_var("FNO_MACHINE_BRAKE", &brake);
    std::env::set_var("FNO_AGENT_SELF", "probe-brake-worker");
    let braked = probe::answer(None, &json!({}));
    assert_eq!(braked["verdict"], "refused", "{braked}");
    assert_eq!(braked["reason"], "machine-runaway");
    assert!(braked["message"]
        .as_str()
        .unwrap()
        .contains("machine runaway brake holds"));
    std::env::remove_var("FNO_AGENT_SELF");
    assert_eq!(probe::answer(None, &json!({}))["verdict"], "accepted");
    match prior_self {
        Some(value) => std::env::set_var("FNO_AGENT_SELF", value),
        None => std::env::remove_var("FNO_AGENT_SELF"),
    }
    match prior_brake {
        Some(value) => std::env::set_var("FNO_MACHINE_BRAKE", value),
        None => std::env::remove_var("FNO_MACHINE_BRAKE"),
    }

    match prior_home {
        Some(value) => std::env::set_var(crate::paths::HOME_ENV, value),
        None => std::env::remove_var(crate::paths::HOME_ENV),
    }
    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The probe's lead_share refusal names the rows it charged to the
/// caller, in `message` and as a `held_rows` key, from the same reading
/// `share_json` reports in status mode.
#[test]
fn probe_lead_share_refusal_names_the_held_rows() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-command-leadshare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &home);
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        // max_live 2 with one lead divides to share 2; the fixture rows
        // carry no pid, so the fleet slot count stays 0 and the refusal
        // the probe answers with is the lead share, not max_live.
        "[agents]\nmax_live = 2\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", fnodir.join("config.toml"));
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let teamed = r#"{"name":"lead-a","harness":"claude","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","role_level":1,"harness_session_id":"session-aaaaaaaa"}"#;
    let worker = |name: &str, status: &str| {
        format!(
            r#"{{"name":"{name}","harness":"claude","provider":"zai","cwd":"/tmp","status":"{status}","created_at":"2026-01-01T00:00:00Z","spawned_by_session":"session-aaaaaaaa"}}"#
        )
    };
    std::fs::write(
        home.join("registry.json"),
        format!(
            r#"{{"schema_version":{},"entries":[{},{},{},{}]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            teamed,
            worker("w1", "live"),
            worker("w2", "live"),
            // The stopped shape: a row the stop wrote terminal while the
            // process survived. The share does not charge it, so the
            // naming must not either - the sweep that re-marks it live
            // is the one that puts it back in the count.
            worker("w3", "orphaned")
        ),
    )
    .unwrap();

    let answer = probe::answer(
        None,
        &json!({
            "name": "probe-leadshare",
            "substrate": "bg",
            "caller_session": "session-aaaaaaaa"
        }),
    );

    std::env::remove_var(crate::paths::HOME_ENV);
    std::env::remove_var("FNO_CLAIMS_ROOT");
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }
    assert_eq!(answer["verdict"], "refused");
    assert_eq!(answer["reason"], "lead_share");
    assert_eq!(
            answer["message"],
            "this lead holds 2 of max_live 2 (effective cap unknown, using ceiling) across 1 leads (share 2); 0 seat(s) free and 0 owed to other leads; the rows charged to you are w1, w2"
        );
    assert_eq!(answer["held_rows"], json!(["w1", "w2"]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The probe answer names the live-status rows the slot count left out,
/// as one `dropped` object and one note line, on an accepted answer and
/// on a refused one. A registry it cannot read answers `unknown`, and
/// that answer carries no tally.
#[test]
fn probe_names_the_live_rows_the_slot_count_drops() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-command-dropped-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    // An empty roster: no real worker on this machine answers a row's
    // transport lookup.
    let daemon = dir.join("daemon");
    std::fs::create_dir_all(&daemon).unwrap();
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    let _env = TestEnvRestore::capture(&[
        crate::paths::HOME_ENV,
        "FNO_CLAIMS_ROOT",
        "FNO_CONFIG",
        "FNO_CLAUDE_DAEMON_DIR",
        "FNO_TEST_FOOTPRINT_PAYLOAD",
    ]);
    std::env::set_var(crate::paths::HOME_ENV, &home);
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    std::env::set_var("FNO_CONFIG", fnodir.join("config.toml"));
    std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &daemon);
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let reported = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    // A codex row keeps the harness's blocked read, which shells out,
    // out of this test. The kept row's fresh report stands in where no
    // roster answers. 2^22+17 is realistically never a live pid.
    let row = |name: &str, extra: &str| {
        format!(
            r#"{{"name":"{name}","harness":"codex","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z"{extra}}}"#
        )
    };
    std::fs::write(
        home.join("registry.json"),
        format!(
            r#"{{"schema_version":{},"entries":[{},{}]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            row("kept", &format!(r#","last_report_at":"{reported}""#)),
            row("dead-pid", r#","pid":4194321"#)
        ),
    )
    .unwrap();
    #[derive(serde::Deserialize, Debug, Default, PartialEq)]
    struct Dropped {
        total: usize,
        reported_done: usize,
        terminal_run: usize,
        dead_pid: usize,
        roster_miss: usize,
        stale_report: usize,
        usage_blocked: usize,
        leads: usize,
    }
    #[derive(serde::Deserialize)]
    struct Answer {
        verdict: String,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        slots: Option<usize>,
        #[serde(default)]
        dropped: Option<Dropped>,
        #[serde(default)]
        warnings: Vec<String>,
    }
    // One answer per cap: `max_live` decides whether the probe refuses.
    let probe_at = |max_live: u32| -> Answer {
        std::fs::write(
            fnodir.join("config.toml"),
            format!("[agents]\nmax_live = {max_live}\nmin_free_gb = 0\nmax_swap_pct = 0\n"),
        )
        .unwrap();
        serde_json::from_value(probe::answer(None, &json!({}))).expect("typed probe answer")
    };
    let accepted = probe_at(28);
    assert_eq!(accepted.verdict, "accepted");
    // The kept row and the dropped one are the two live-status rows.
    assert_eq!(accepted.slots, Some(1));
    assert_eq!(
        accepted.dropped,
        Some(Dropped {
            total: 1,
            dead_pid: 1,
            ..Default::default()
        })
    );
    let note = format!(
        "{NOTE} 1 live worker row(s) dropped from the slot count: reported done 0, \
             terminal run 0, dead pid 1, roster miss 0, stale report 0, usage blocked 0",
        NOTE = spawn_gate::NOTE
    );
    assert!(
        accepted.warnings.iter().any(|line| line == &note),
        "{:?}",
        accepted.warnings
    );
    // A refusal carries both. A fleet at cap is when the count is most
    // read.
    let refused = probe_at(1);
    assert_eq!(
        (refused.verdict.as_str(), refused.reason.as_deref()),
        ("refused", Some("max_live"))
    );
    assert_eq!(
        (refused.slots, refused.dropped),
        (accepted.slots, accepted.dropped)
    );
    assert!(
        refused.warnings.iter().any(|line| line == &note),
        "{:?}",
        refused.warnings
    );
    // A registry the probe cannot read answers `unknown`, with no slots
    // and no tally. The reads above moved the rows into the registry
    // store and left a fence directory at `registry.json`, so the
    // unreadable one gets its own home.
    let unreadable_home = dir.join("agents-home-unreadable");
    std::fs::create_dir_all(&unreadable_home).unwrap();
    std::fs::write(unreadable_home.join("registry.json"), "not json at all").unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &unreadable_home);
    let unreadable = probe_at(28);
    assert_eq!(unreadable.verdict, "unknown");
    assert_eq!((unreadable.slots, unreadable.dropped), (None, None));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The mux revival door asks with `hold: false`: the command releases the
/// spawn-gate mutex before it answers, so a long-lived server never sits
/// on the check-dispatch mutex until the TTL. The positive control
/// without `hold` pins today's hand-back contract.
#[test]
fn gate_with_hold_false_releases_the_mutex_and_answers_no_keys() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = TestEnvRestore::capture(&[
        crate::paths::HOME_ENV,
        "FNO_CLAIMS_ROOT",
        "FNO_CONFIG",
        "FNO_SPAWN_GATE",
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        "FNO_NODE",
    ]);
    let dir = std::env::temp_dir().join(format!("fno-command-hold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let agents_home = dir.join("agents-home");
    std::fs::create_dir_all(&agents_home).unwrap();
    let claims_root = dir.join("claims-root");
    std::fs::create_dir_all(claims_root.join(".fno").join("claims")).unwrap();
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 2\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &agents_home);
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    std::env::set_var("FNO_CONFIG", fnodir.join("config.toml"));
    std::env::remove_var("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_NODE");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let home = crate::paths::AgentsHome::from_env();
    let registry = home.registry_json();
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    std::fs::write(
        &registry,
        format!(
            r#"{{"schema_version":{},"entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION
        ),
    )
    .unwrap();

    let held = gate_answer(&json!({
        "mode": "gate",
        "name": "revival",
        "substrate": "pane",
        "no_wait": true,
        "hold": false,
        "holder_pid": std::process::id(),
    }));
    let claims_dir = claims_root.join(".fno").join("claims");
    let leftovers = crate::claim_store::records_in(&claims_dir, None, true).unwrap();
    let handed = gate_answer(&json!({
        "mode": "gate",
        "name": "revival-two",
        "substrate": "pane",
        "no_wait": true,
        "holder_pid": std::process::id(),
    }));
    crate::claims::release(
        handed.pointer("/gate_key").and_then(Value::as_str).unwrap(),
        handed
            .pointer("/gate_holder")
            .and_then(Value::as_str)
            .unwrap(),
        Some(&claims_root),
        None,
    )
    .expect("release the handed-back gate before the next admission");
    let mut job = json!({
        "name": "daily-job", "substrate": "headless", "no_wait": true,
        "holder_pid": std::process::id(),
        "origin": {"kind":"non_session", "source": {
            "kind":"daemon", "exe":"fno-agent", "arm":"backlog-groom", "cause":"gr"
        }},
        "owner": {"kind":"mission", "project":"fixture", "mission":"groom"},
    });
    let background = gate_answer(&job);
    assert_eq!(
        background.pointer("/status").and_then(Value::as_str),
        Some("admitted"),
        "{background}"
    );
    let (_, record) = crate::claims::status("worker:daily-job", Some(&claims_root));
    assert_eq!(
        Value::Object(record.unwrap().metadata)
            .pointer("/background_job")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(spawn_gate::live_worker_slot_claims(&mut Vec::new()).is_empty());
    let job_fields = job.as_object_mut().unwrap();
    job_fields.insert("name".into(), json!("foreground-job"));
    job_fields.insert(
        "origin".into(),
        json!({"kind":"session", "parent": {
            "harness":"claude", "session_id":"fixture-parent", "cwd":"/fixture"
        }}),
    );
    let ordinary = gate_answer(&job);
    assert_eq!(
        ordinary.pointer("/status").and_then(Value::as_str),
        Some("admitted"),
        "{ordinary}"
    );
    assert_eq!(
        spawn_gate::live_worker_slot_claims(&mut Vec::new()).len(),
        1
    );
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(held["status"], "admitted", "{held}");
    assert!(held["gate_key"].is_null(), "{held}");
    assert!(held["gate_holder"].is_null(), "{held}");
    assert!(held["worker_key"].is_null(), "{held}");
    assert!(held["worker_holder"].is_null(), "{held}");
    assert!(
        leftovers.is_empty(),
        "hold false leaves no claim behind: {:?}",
        leftovers.iter().map(|r| r.key.as_str()).collect::<Vec<_>>()
    );
    assert_eq!(handed["status"], "admitted", "{handed}");
    assert!(handed["gate_key"].is_string(), "{handed}");
}

/// AC1-HP: a gate payload with no `holder_pid` is refused before the gate
/// runs, so the command mints no reservation whose holder pid (the command's
/// own, dead once it has answered) dooms the row to Suspect for the whole
/// worker TTL - the 2026-09-15 zai lane wedge.
#[test]
fn gate_refuses_a_payload_without_holder_pid() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-command-nopid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(home.join("provider-cap")).unwrap();
    std::env::set_var(crate::paths::HOME_ENV, &home);
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    std::fs::create_dir_all(dir.join("claims-root").join(".fno").join("claims")).unwrap();
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", dir.join(".fno").join("config.toml"));
    let prior_payload = std::env::var_os("FNO_TEST_FOOTPRINT_PAYLOAD");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );

    let answer = gate_answer(&json!({
        "mode": "gate",
        "name": "probe-no-pid",
        "substrate": "headless",
        "route_provider": "zai",
        "account": "",
        "no_wait": true
    }));

    let claims_dir = dir.join("claims-root").join(".fno").join("claims");
    let leftovers = crate::claim_store::records_in(&claims_dir, None, true).unwrap();
    std::env::remove_var(crate::paths::HOME_ENV);
    std::env::remove_var("FNO_CLAIMS_ROOT");
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_payload {
        Some(value) => std::env::set_var("FNO_TEST_FOOTPRINT_PAYLOAD", value),
        None => std::env::remove_var("FNO_TEST_FOOTPRINT_PAYLOAD"),
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(answer["status"], "refused");
    assert_eq!(answer["receipt"]["reason"], "holder_pid_required");
    assert_eq!(
        answer["exit_code"],
        spawn_gate::EXIT_GATE_UNAVAILABLE,
        "{answer}"
    );
    assert!(
        leftovers.is_empty(),
        "refusals before the mint write nothing: {:?}",
        leftovers.iter().map(|r| r.key.as_str()).collect::<Vec<_>>()
    );
}

#[test]
fn gate_refuses_a_review_seed_before_the_bypass() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-command-review-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    let prior_home = std::env::var_os(crate::paths::HOME_ENV);
    let prior_claims_root = std::env::var_os("FNO_CLAIMS_ROOT");
    std::env::set_var(crate::paths::HOME_ENV, &home);
    let claims_root = dir.join("claims-root");
    std::fs::create_dir_all(claims_root.join(".fno").join("claims")).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", dir.join(".fno").join("config.toml"));
    let prior_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::set_var("FNO_SPAWN_GATE", "0");

    let review = gate_answer(&json!({
        "mode": "gate",
        "name": "review-probe",
        "substrate": "headless",
        "holder_pid": std::process::id(),
        "force": true,
        "seed": "$fno:review high --comment",
        "session_phase": "do"
    }));
    let think = gate_answer(&json!({
        "mode": "gate",
        "name": "think-probe",
        "substrate": "headless",
        "holder_pid": std::process::id(),
        "force": true,
        "seed": "/fno:think why"
    }));

    match prior_home {
        Some(value) => std::env::set_var(crate::paths::HOME_ENV, value),
        None => std::env::remove_var(crate::paths::HOME_ENV),
    }
    match prior_claims_root {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    match prior_config {
        Some(value) => std::env::set_var("FNO_CONFIG", value),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    match prior_gate {
        Some(value) => std::env::set_var("FNO_SPAWN_GATE", value),
        None => std::env::remove_var("FNO_SPAWN_GATE"),
    }
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(review["status"], "refused", "{review}");
    assert_eq!(review["exit_code"], 89, "{review}");
    assert_eq!(review["receipt"]["reason"], "review_session", "{review}");
    assert_eq!(think["status"], "admitted", "{think}");
}
