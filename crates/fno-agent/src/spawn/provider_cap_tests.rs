use super::*;
use crate::agents_config::provider_cap_config;

const FOUR29_LINE: &str = r#"{"parentUuid":"p1","isSidechain":false,"type":"assistant","timestamp":"2026-09-11T06:22:32.000Z","isApiErrorMessage":true,"message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"API Error: Request rejected (429) · [1308][Usage limit reached for 5 hour. Your limit will reset at 2026-09-11 14:37:39][20260911143739fc56663065714c5e]"}]}}"#;
/// The 2026-11-21 incident shape: the vendor names an undated reset
/// clock with its own offset and no date.
const NEW429_LINE: &str = r#"{"parentUuid":"p2","isSidechain":false,"type":"assistant","timestamp":"2026-11-21T06:05:00.000Z","isApiErrorMessage":true,"message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"API Error: Request rejected (429) · Usage limit reached for 5 hour, resets 14:55 +08"}]}}"#;
const OK_LINE: &str = r#"{"type":"assistant","timestamp":"2026-09-13T10:00:00.000Z","message":{"role":"assistant","model":"glm-5.3-flash","content":[{"type":"text","text":"Running the tests now."}]}}"#;

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn four29_row(model: &str, session: &str, account: Option<&str>) -> String {
    let mut row = format!(
        r#"{{"name":"w-{session}","session_id":"{session}","harness":"claude","observed_model":{{"kind":"observed","model":"{model}"}},"state":"working""#
    );
    if let Some(a) = account {
        row.push_str(&format!(r#","account_record_id":"{a}""#));
    }
    row.push('}');
    row
}

fn cfg(quorum: u32) -> ProviderCapConfig {
    ProviderCapConfig {
        quorum,
        ..ProviderCapConfig::default()
    }
}

fn two_glm_rows_on_new429(root: &Path) -> CapScan {
    let home_dir = root.join("home");
    let projects = root.join("projects").join("-repo");
    let state_path = root.join("runtime-state.json");
    let registry = format!(
        "[{}]",
        [
            four29_row(
                "glm-5.3-flash[1m]",
                "11111111-1111-1111-1111-111111111111",
                None
            ),
            four29_row(
                "glm-5.3-flash[1m]",
                "22222222-2222-2222-2222-222222222222",
                None
            ),
        ]
        .join(",")
    );
    write(
        &home_dir.join("registry.json"),
        format!(r#"{{"schema_version":25,"agents":{registry}}}"#).as_str(),
    );
    for sid in [
        "11111111-1111-1111-1111-111111111111",
        "22222222-2222-2222-2222-222222222222",
    ] {
        write(
            &projects.join(format!("{sid}.jsonl")),
            &format!("{OK_LINE}\n{NEW429_LINE}\n"),
        );
    }
    write(&state_path, "{}");
    scan(
        home_dir.join("registry.json"),
        projects.parent().unwrap().to_path_buf(),
        state_path,
        home_dir,
    )
}

/// The 2026-11-21 incident, pre-reset: an undated reset clock parses,
/// and a lone pair of capped rows reads capped with a future reset.
#[test]
fn undated_clock_reads_capped_with_a_future_reset_before_the_window_ends() {
    let root = std::env::temp_dir().join(format!("pc-undated-a-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let snap = snapshot_with(
        &two_glm_rows_on_new429(&root),
        1_795_241_400, // 2026-11-21T06:10Z, before the 06:55Z reset
        &cfg(2),
    )
    .unwrap();
    let lane = snap.lanes.iter().find(|l| l.provider == "zai").unwrap();
    assert_eq!(lane.state, "capped");
    assert_eq!(lane.reset_epoch, Some(1_795_244_100)); // 06:55Z
    let _ = std::fs::remove_dir_all(&root);
}

/// The 08:52Z half of the incident: the same strand scanned after its
/// reset must read returning (the return ladder's trigger), never a
/// rolled-forward lock. The undated stamp resolves against the 429's own
/// moment, not the scan clock.
#[test]
fn undated_clock_reads_returning_after_the_window_ends() {
    let root = std::env::temp_dir().join(format!("pc-undated-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let snap = snapshot_with(
        &two_glm_rows_on_new429(&root),
        1_795_255_200, // 2026-11-21T10:00Z, past the 06:55Z reset
        &cfg(2),
    )
    .unwrap();
    let lane = snap.lanes.iter().find(|l| l.provider == "zai").unwrap();
    assert_eq!(lane.state, "returning");
    assert_eq!(lane.reset_passed_epoch, Some(1_795_244_100));
    let _ = std::fs::remove_dir_all(&root);
}

fn scan(registry: PathBuf, projects: PathBuf, state: PathBuf, home: PathBuf) -> CapScan {
    // The default fixture bridge answers a planted `<projects>/*/<id>.jsonl`
    // by exact name: the ANSWER SHAPE the snapshot consumes, not the
    // resolver's logic - prefix, ambiguity and artifact rules live in the
    // resolver's own tests and the bridge journey test.
    let projects_root = projects.clone();
    CapScan {
        registry,
        projects_dir: projects,
        runtime_state: state,
        settings_candidates: vec![],
        compaction_home: home.clone(),
        claude_home: home,
        claude_paths: Box::new(move |ids: &[String]| {
            let mut out = BTreeMap::new();
            for id in ids {
                let direct = projects_root.join(format!("{id}.jsonl"));
                if direct.is_file() {
                    out.insert(id.clone(), direct.to_string_lossy().to_string());
                    continue;
                }
                if let Ok(rd) = std::fs::read_dir(&projects_root) {
                    for e in rd.flatten() {
                        let p = e.path().join(format!("{id}.jsonl"));
                        if p.is_file() {
                            out.insert(id.clone(), p.to_string_lossy().to_string());
                            break;
                        }
                    }
                }
            }
            Ok(out)
        }),
        record_zones: BTreeMap::new(),
        codex_sessions_dir: None,
    }
}

#[test]
fn ac2_hp_three_capped_rows_open_one_lane_with_the_runtime_reset() {
    let root = std::env::temp_dir().join(format!("pc-hp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home_dir = root.join("home");
    let projects = root.join("projects").join("-repo");
    let state_path = root.join("runtime-state.json");
    // Three rows on the GLM lane; one is provably NOT alive (trap 1) and
    // still must be swept.
    let registry = format!(
        "[{}]",
        [
            four29_row(
                "glm-5.3-flash[1m]",
                "44444444-4444-4444-4444-444444444444",
                Some("zai-main")
            ),
            four29_row(
                "glm-5.3-flash[1m]",
                "22222222-2222-2222-2222-222222222222",
                Some("zai-main")
            ),
            four29_row(
                "glm-5.3-flash[1m]",
                "33333333-3333-3333-3333-333333333333",
                Some("zai-main")
            ),
        ]
        .join(",")
    );
    write(
        &home_dir.join("registry.json"),
        format!(r#"{{"schema_version":25,"agents":{registry}}}"#).as_str(),
    );
    for sid in [
        "44444444-4444-4444-4444-444444444444",
        "22222222-2222-2222-2222-222222222222",
        "33333333-3333-3333-3333-333333333333",
    ] {
        write(
            &projects.join(format!("{sid}.jsonl")),
            &format!(
                "{OK_LINE}
{FOUR29_LINE}\n"
            ),
        );
    }
    write(
        &state_path,
        r#"{"provider_health":{"zai-main":{"rate_limited_until":9999999999.0}}}"#,
    );

    let snap = snapshot_with(
        &scan(
            home_dir.join("registry.json"),
            projects.parent().unwrap().to_path_buf(),
            state_path,
            home_dir,
        ),
        1_000_000_000,
        &cfg(2),
    )
    .unwrap();
    let glm: Vec<_> = snap.lanes.iter().filter(|l| l.provider == "zai").collect();
    assert_eq!(glm.len(), 1, "one lane, not one per row");
    assert_eq!(glm[0].members.len(), 3);
    assert_eq!(glm[0].state, "capped");
    assert_eq!(glm[0].reset_epoch, Some(9_999_999_999));
}

/// The live registry keeps a spawned worker's full id in
/// `harness_session_id`, with `session_id` absent or the short id. The
/// bridge must be asked for the same id the member looks itself up by, or
/// every row reads transcript-not-found and a 1308 never opens the lane.
#[test]
fn a_row_keyed_only_by_harness_session_id_reads_its_capped_tail() {
    let root = std::env::temp_dir().join(format!("pc-hsid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home_dir = root.join("home");
    let projects = root.join("projects").join("-wt");
    let full_a = "55555555-5555-5555-5555-555555555555";
    let full_b = "66666666-6666-6666-6666-666666666666";
    let model = r#"{"kind":"observed","model":"glm-5.3-flash[1m]"}"#;
    let registry = format!(
        r#"[{{"name":"w-a","harness_session_id":"{full_a}","harness":"claude","observed_model":{model}}},{{"name":"w-b","session_id":"66666666","short_id":"66666666","harness_session_id":"{full_b}","harness":"claude","observed_model":{model}}}]"#
    );
    write(
        &home_dir.join("registry.json"),
        format!(r#"{{"schema_version":25,"agents":{registry}}}"#).as_str(),
    );
    for sid in [full_a, full_b] {
        write(
            &projects.join(format!("{sid}.jsonl")),
            &format!("{OK_LINE}\n{FOUR29_LINE}\n"),
        );
    }
    let snap = snapshot_with(
        &scan(
            home_dir.join("registry.json"),
            projects.parent().unwrap().to_path_buf(),
            root.join("runtime-state.json"),
            home_dir,
        ),
        1_000_000_000,
        &cfg(2),
    )
    .unwrap();
    let glm: Vec<_> = snap.lanes.iter().filter(|l| l.provider == "zai").collect();
    assert_eq!(glm.len(), 1);
    let lane = glm.first().expect("one zai lane");
    for m in &lane.members {
        assert_eq!(
            m.cap_unknown, None,
            "{} must resolve its transcript",
            m.name
        );
        assert!(m.capped, "{} must read its 429 tail", m.name);
    }
    assert_eq!(lane.state, "capped");
}

/// A 1308 names its reset in z.ai's own clock. The lane parks until that
/// time with no account record, read from the line logged 2026-11-20.
#[test]
fn a_zai_1308_reset_resolves_in_the_built_in_zone() {
    let text = "API Error: Request rejected (429) · [1308][Usage limit reached for 5 hour. Your limit will reset at 2026-11-20 17:46:14][20261120155601b92077bbfa834c3e]";
    assert_eq!(
        reset_epoch_from_excerpt(text, built_in_reset_zone("zai"), 1_795_161_361),
        Some(1_795_167_974),
        "17:46:14 at UTC+8 is 09:46:14Z"
    );
    assert_eq!(built_in_reset_zone("anthropic"), None);
}

/// A bridge that fails (the resolver errors) reads a NAMED unknown on
/// every unmeasured row, never a false "fine".
#[test]
fn ac_err_a_failing_bridge_reads_a_named_unknown() {
    let root = std::env::temp_dir().join(format!("pc-ac2b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let claude_home = root.join("home");
    let projects = root.join("projects").join("-repo");
    write(
        &claude_home.join("registry.json"),
        r#"{"schema_version":25,"agents":[{"name":"w-d899","short_id":"d8996f9b","harness":"claude","provider":"zai","launch_account":"default","state":"working"}]}"#,
    );
    let scan = CapScan {
        claude_paths: Box::new(|_| Err("transcript resolver failed".to_string())),
        ..scan(
            claude_home.join("registry.json"),
            projects.parent().unwrap().to_path_buf(),
            root.join("runtime-state.json"),
            claude_home.clone(),
        )
    };
    let snap = snapshot_with(&scan, 1_000_000_000, &cfg(2)).unwrap();
    let lane = snap
        .lanes
        .iter()
        .find(|l| l.lane == "zai:default")
        .expect("zai:default lane");
    assert!(!lane.members[0].capped);
    assert!(
        lane.members[0]
            .cap_unknown
            .as_deref()
            .is_some_and(|u| u.starts_with("transcript-resolver-unavailable")),
        "{:?}",
        lane.members[0]
    );
    assert_eq!(lane.state, "unmeasured");
    assert_eq!(
        snap.resolver_unavailable.as_deref(),
        Some("transcript resolver failed"),
        "the sweep names its broken resolver, never a silent hold"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn provider_quota_states_folds_account_lanes_and_rejects_stale_snapshots() {
    let root = std::env::temp_dir().join(format!("pc-quota-states-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = AgentsHome::at(root.join("agents"));
    let lane = |account: &str, state: &str| CapLane {
        lane: format!("openai:{account}"),
        provider: "openai".into(),
        account: account.into(),
        reset_epoch: None,
        reset_passed_epoch: None,
        missing_reset_timezone: vec![],
        state: state.into(),
        members: vec![],
    };
    persist_snapshot(
        &home,
        &CapSnapshot {
            lanes: vec![lane("main", "clear"), lane("backup", "unmeasured")],
            measured_at: epoch_to_rfc3339(100),
            measured_at_epoch: 100,
            resolver_unavailable: None,
        },
    );

    let states = provider_quota_states(&home, 200, 1_800).expect("fresh snapshot");
    assert_eq!(states.get("openai").map(String::as_str), Some("unmeasured"));
    assert!(provider_quota_states(&home, 2_000, 1_800).is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn health_rows() {
    let root = std::env::temp_dir().join(format!("pc-ac1-edge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let claude_home = root.join("home");
    let projects = root.join("projects").join("-repo");
    let state_path = root.join("runtime-state.json");
    write(
        &claude_home.join("registry.json"),
        r#"{"schema_version":25,"agents":[{"name":"w-unread","harness":"claude","provider":"openai","launch_account":"default","state":"working"}]}"#,
    );
    write(
        &state_path,
        r#"{"provider_health":{"default":{"rate_limited_until":2000000000.0}}}"#,
    );

    let snap = snapshot_with(
        &scan(
            claude_home.join("registry.json"),
            projects.parent().unwrap().to_path_buf(),
            state_path,
            claude_home,
        ),
        1_000_000_000,
        &cfg(2),
    )
    .unwrap();
    let lane = snap
        .lanes
        .iter()
        .find(|l| l.lane == "openai:default")
        .expect("openai:default lane");
    assert_eq!(lane.state, "clear");
    let _ = std::fs::remove_dir_all(&root);

    let now = 1_789_400_000i64;
    // Specimen: "2026-09-15 18:41:02" is Singapore time -> 10:41:02Z.
    let excerpt = "API Error: Request rejected (429) · [1308][Usage limit reached for 5 hour. Your limit will reset at 2026-09-15 18:41:02][20260911143739fc56663065714c5e]";
    assert_eq!(
        reset_epoch_from_excerpt(excerpt, Some("Asia/Singapore"), now),
        Some(1_789_468_862)
    );
    assert_eq!(
        reset_epoch_from_excerpt("reset at 2026-09-15T10:41:02Z", None, now),
        Some(1_789_468_862)
    );
    assert_eq!(
        reset_epoch_from_excerpt("reset at 2026-09-15 18:41:02]", None, now),
        None,
        "no zone: refuse to guess"
    );
    assert_eq!(
        reset_epoch_from_excerpt("reset at 2026-02-15 18:41:02]", Some("Not/AZone"), now),
        None,
        "unknown zone: refuse to guess"
    );
    assert_eq!(
        reset_epoch_from_excerpt("no stamp here", Some("Asia/Singapore"), now),
        None
    );
    assert_eq!(
        reset_epoch_from_excerpt(
            "reset at 2026-09-15 18:41:02]",
            Some("Asia/Singapore"),
            now - 30 * 24 * 3600
        ),
        None,
        "beyond the 14-day horizon: a misread, not a deadline"
    );
}

/// AC3-HP/ERR: the specimen naive stamp parses in the record's zone, is
/// refused with none or an unknown zone, and an offset stamp needs no zone.

#[test]
fn zone_rows() {
    let root = std::env::temp_dir().join(format!("pc-record-zones-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let global = root.join("global.toml");
    let project = root.join("project.toml");
    write(
            &global,
            "[[accounts.records]]\nid = \"zai\"\nroute = \"zai/glm-5.3\"\nreset_timezone = \"Asia/Singapore\"\n",
        );
    write(
            &project,
            "[[accounts.records]]\nid = \"makers\"\nroute = \"anthropic/claude\"\nreset_timezone = \"America/Los_Angeles\"\n",
        );

    let zones = record_reset_timezones_from_candidates(&[project.clone(), global.clone()]);
    assert_eq!(zones.get("zai").map(String::as_str), Some("Asia/Singapore"));
    assert_eq!(
        zones.get("makers").map(String::as_str),
        Some("America/Los_Angeles")
    );

    write(
        &project,
        "[[accounts.records]]\nid = \"zai\"\nroute = \"zai/glm-5.3\"\nreset_timezone = \"UTC\"\n",
    );
    let zones = record_reset_timezones_from_candidates(&[project, global]);
    assert_eq!(zones.get("zai").map(String::as_str), Some("UTC"));
    let _ = std::fs::remove_dir_all(&root);

    let root = std::env::temp_dir().join(format!("pc-ac4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let claude_home = root.join("home");
    let projects = root.join("projects").join("-repo");
    let uuid = "d8996f9b-8854-4f22-8c28-c7819c6d0316";
    write(
            &claude_home.join("registry.json"),
            format!(
                r#"{{"schema_version":25,"agents":[{{"name":"w-zai","session_id":"{uuid}","harness":"claude","provider":"zai","launch_account":"default","state":"working"}}]}}"#
            )
            .as_str(),
        );
    // The transcript's 429 carries the vendor's naive stamp; the row has
    // no observed_model, so the provider comes from the row itself.
    write(
        &projects.join(format!("{uuid}.jsonl")),
        &format!(
            "{OK_LINE}\n{}\n",
            FOUR29_LINE.replace("2026-09-11 14:37:39", "2026-09-15 18:41:02")
        ),
    );
    let mut zones = BTreeMap::new();
    zones.insert("zai".to_string(), "Asia/Singapore".to_string());
    let scan = CapScan {
        claude_home: claude_home.clone(),
        record_zones: zones,
        ..scan(
            claude_home.join("registry.json"),
            projects.parent().unwrap().to_path_buf(),
            root.join("runtime-state.json"),
            claude_home.clone(),
        )
    };
    // `now` sits before the stamp and inside the 14-day parse horizon.
    let snap = snapshot_with(&scan, 1_789_400_000, &cfg(2)).unwrap();
    let lane = snap
        .lanes
        .iter()
        .find(|l| l.lane == "zai:default")
        .expect("zai:default lane");
    assert_eq!(lane.state, "capped");
    assert_eq!(lane.reset_epoch, Some(1_789_468_862));
    assert!(
        lane.missing_reset_timezone.is_empty(),
        "the record's zone names the lane resolved"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A thread row whose sessions-dir record is missing still reads held
/// while compacting: the bridge-resolved transcript's stem names the full
/// uuid, so the compaction stamp is probed by the right key.
#[test]
fn ac2_arm_config_defaults_to_park_and_reads_overrides() {
    // FNO_CONFIG, when set, is the ONLY config candidate; hold the env
    // lock so a sibling fixture (probe tests set it) cannot own the
    // window while this test reads config discovery.
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("pc-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".fno")).unwrap();
    let defaults = provider_cap_config(&root);
    assert!(defaults.enabled);
    assert_eq!(defaults.mode, "park");
    assert!(defaults.destinations.is_empty(), "no paid lane by default");
    assert_eq!(defaults.quorum, 2);
    std::fs::write(
        root.join(".fno/config.toml"),
        "[provider_cap]\nenabled = false\nmode = \"auto\"\nmin_wait_minutes = 45\nquorum = 1\n",
    )
    .unwrap();
    crate::agents_config::read_as_machine_file(&root.join(".fno/config.toml"));
    let armed = provider_cap_config(&provider_cap_config_test_cwd(&root));
    assert!(!armed.enabled);
    assert_eq!(armed.mode, "auto");
    assert_eq!(armed.min_wait_minutes, 45);
    assert_eq!(armed.quorum, 1);
}

fn provider_cap_config_test_cwd(root: &std::path::Path) -> std::path::PathBuf {
    root.to_path_buf()
}

// -----------------------------------------------------------------------
// Wave 3: the leave ladder (fake deps, real journal + question files).
// -----------------------------------------------------------------------

fn rec_deps(calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>, confirm_yes: bool) -> LeaveDeps {
    LeaveDeps {
        refresh_usage: Box::new({
            let calls = calls.clone();
            move || {
                calls.borrow_mut().push("refresh".into());
                true
            }
        }),
        spawn: Box::new({
            let calls = calls.clone();
            move |m: &CapMember, _flags: &[String], doc: &Path| {
                calls.borrow_mut().push(format!("spawn:{}", m.name));
                let body = std::fs::read_to_string(doc).unwrap_or_default();
                calls.borrow_mut().push(format!(
                    "doc:{name}",
                    name = body.contains("old transcript")
                ));
                Ok(format!("new-{}", m.name))
            }
        }),
        confirm: Box::new({
            let calls = calls.clone();
            move |sid: &str| {
                calls.borrow_mut().push(format!("confirm:{sid}"));
                true && confirm_yes
            }
        }),
        stop: Box::new({
            let calls = calls.clone();
            move |m: &CapMember| {
                calls.borrow_mut().push(format!("stop:{}", m.name));
                Ok(())
            }
        }),
        resume: Box::new({
            let calls = calls.clone();
            move |m: &CapMember| {
                calls.borrow_mut().push(format!("resume:{}", m.name));
                Ok(())
            }
        }),
        announce: Box::new({
            let calls = calls.clone();
            move |body: &str| {
                calls.borrow_mut().push(format!("announce:{}", body));
                Ok(())
            }
        }),
        moves_on_cap: Box::new(|m: &CapMember| m.node.as_deref() != Some("park")),
        alert: Box::new({
            let calls = calls.clone();
            move |lane: &CapLane, _body: &str| {
                calls.borrow_mut().push(format!("alert:{}", lane.lane));
                true
            }
        }),
    }
}

fn lane_fixture(reset: Option<i64>, held: Option<String>) -> CapLane {
    CapLane {
        lane: "zai:zai-main".into(),
        provider: "zai".into(),
        account: "zai-main".into(),
        reset_epoch: reset,
        reset_passed_epoch: None,
        missing_reset_timezone: vec![],
        state: "capped".into(),
        members: vec![CapMember {
            name: "w-1".into(),
            session_id: Some("99999999-9999-9999-9999-999999999999".into()),
            harness: "claude".into(),
            provider: "zai".into(),
            account: "zai-main".into(),
            node: Some("x-9999".into()),
            cwd: None,
            transcript: None,
            capped: true,
            cap_unknown: None,
            newest_assistant: None,
            held: held,
            excerpt: Some("API Error: 429".into()),
        }],
    }
}

fn scan_fixture() -> (tempfile::TempDir, CapScan) {
    // One dir per call: five parallel tests shared one pid-keyed path
    // before, and a reader mid-rewrite of settings.yaml found no
    // destination and answered `wait: no-healthy-destination`.
    let root_holder = tempfile::tempdir().unwrap();
    let root = root_holder.path().to_path_buf();
    // A healthy destination link so the sleep-hours path has somewhere to go.
    std::fs::write(
            root.join("settings.yaml"),
            "agents:\n  fallback:\n    default:\n      - harness: codex\n        route: openai\n        model: gpt-5.6-sol\n        account: codex-main\n",
        )
        .unwrap();
    crate::agents_config::read_as_machine_file(&root.join("settings.yaml"));
    // Fresh healthy usage for the destination, else the UNKNOWN filter
    // correctly refuses it (trap 3).
    std::fs::write(
            root.join("runtime-state.json"),
            r#"{"usage":{"codex-main":{"probed_at":9999999999,"windows":[{"label":"5h","used_pct":10,"resets_at":9999999999}]}}}"#,
        )
        .unwrap();
    (
        root_holder,
        CapScan {
            registry: root.join("registry.json"),
            projects_dir: root.clone(),
            runtime_state: root.join("runtime-state.json"),
            settings_candidates: vec![root.join("settings.yaml")],
            compaction_home: root.clone(),
            claude_home: root.clone(),
            claude_paths: Box::new(|_| Ok(BTreeMap::new())),
            record_zones: BTreeMap::new(),
            codex_sessions_dir: None,
        },
    )
}

// AC2-HP: two calls root in distinct dirs, each holding its own files.
#[test]
fn scan_rows() {
    let (d1, s1) = scan_fixture();
    let (d2, s2) = scan_fixture();
    assert_ne!(d1.path(), d2.path(), "fixture roots must differ per call");
    for (dir, s) in [(d1.path(), &s1), (d2.path(), &s2)] {
        for name in ["settings.yaml", "runtime-state.json"] {
            assert!(dir.join(name).is_file(), "{} missing from {:?}", name, dir);
        }
        assert!(s.runtime_state.is_file());
        assert!(!s.settings_candidates.is_empty());
    }

    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc3s-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let lane = lane_fixture(Some(now_epoch_secs() + 600), None);
    let cfg = ProviderCapConfig {
        min_wait_minutes: 30,
        mode: "triage".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let (_fixture, scan) = scan_fixture();
    let out = run_leave_lane(&home, &scan, &lane, None, &cfg, now_epoch_secs(), &deps);
    assert_eq!(out, "wait: short-reset");
    assert!(!question_path(&home, &lane.lane).exists());
    assert!(calls.borrow().iter().all(|c| !c.starts_with("spawn:")));

    let base = std::env::temp_dir().join(format!("pc3h-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let home = AgentsHome::at(base.join("agents"));
    let _ = std::fs::create_dir_all(lanes_dir(&home));
    let lane = lane_fixture(Some(now_epoch_secs() + 3 * 3600), None);
    let cfg = ProviderCapConfig {
        mode: "ask".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let (_fixture, scan) = scan_fixture();
    let out = run_leave_lane(&home, &scan, &lane, None, &cfg, now_epoch_secs(), &deps);
    assert_eq!(out, "ask");
    assert!(question_path(&home, &lane.lane).exists());
    assert!(calls.borrow().iter().all(|c| !c.starts_with("spawn:")));
    // A second tick does not re-ask, and a lane cap never reaches the
    // question board: it names no node and carries no card.
    let _ = run_leave_lane(&home, &scan, &lane, None, &cfg, now_epoch_secs(), &deps);
    let rows = crate::event_store::journal_text(&questions_path(&home), &["operator_question"]);
    assert!(
        !rows.contains("provider-cap:zai:zai-main"),
        "no board row for a strand"
    );

    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc3a-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let lane = lane_fixture(Some(now_epoch_secs() + 3 * 3600), None);
    let cfg = ProviderCapConfig {
        user_hours: crate::agents_config::UserHours::always_away(),
        mode: "ask".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let (_fixture, scan) = scan_fixture();
    let out = run_leave_lane(&home, &scan, &lane, None, &cfg, now_epoch_secs(), &deps);
    assert_eq!(out, "acted");
    assert!(!question_path(&home, &lane.lane).exists());
    let j = read_journal(&home);
    assert!(j.iter().any(|l| l.contains("spawn-confirmed")));
    let confirmed_pos = j
        .iter()
        .position(|l| l.contains("spawn-confirmed"))
        .unwrap();
    let stopped_pos = j.iter().position(|l| l.contains("\"stopped\"")).unwrap();
    assert!(
        confirmed_pos < stopped_pos,
        "spawn-confirmed before stopped"
    );
}

#[test]
fn a_native_destination_row_resolves_to_harness_and_model_not_route() {
    let native = json!({"found": true, "vendor": "", "harness": "codex", "model": "gpt-6-luna"});
    assert_eq!(
        destination_flags("codex-luna", Some(&native)),
        ["-H", "codex", "--model=gpt-6-luna"]
    );
    let routed = json!({"found": true, "vendor": "zai", "harness": "claude", "model": "glm"});
    assert_eq!(
        destination_flags("zai-flash", Some(&routed)),
        ["--route", "zai-flash"]
    );
    assert_eq!(destination_flags("nope", None), ["--route", "nope"]);
}

/// Triage on a measured strand: important work moves to the configured
/// destinations, the rest parks, the leads hear once, and a later tick
/// never starts a second migration. The shipped default only parks.
#[test]
fn triage_moves_important_work_and_the_default_only_parks() {
    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc3t-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let mut lane = lane_fixture(Some(now_epoch_secs() + 3 * 3600), None);
    let mut parked = lane.members.first().cloned().expect("fixture member");
    parked.name = "w-2".into();
    parked.node = Some("park".into());
    lane.members.push(parked);
    let cfg = ProviderCapConfig {
        mode: "triage".into(),
        destinations: vec!["codex-luna".into(), "claude-sonnet-5-5".into()],
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let (_fixture, grid_scan) = scan_fixture();
    let scan = CapScan {
        settings_candidates: vec![],
        ..grid_scan
    };
    let now = now_epoch_secs();
    assert_eq!(
        run_leave_lane(&home, &scan, &lane, None, &cfg, now, &deps),
        "acted"
    );
    assert_eq!(
        run_leave_lane(&home, &scan, &lane, None, &cfg, now, &deps),
        "parked"
    );
    let calls = calls.borrow();
    let count = |p: &str| calls.iter().filter(|c| c.as_str() == p).count();
    assert_eq!(count("spawn:w-1"), 1, "{calls:?}");
    assert_eq!(count("spawn:w-2"), 0, "{calls:?}");
    assert_eq!(count("alert:zai:zai-main"), 1, "{calls:?}");
    let ids: Vec<String> = configured_destinations(&cfg)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, ["codex-luna", "claude-sonnet-5-5"], "config order");
    // The shipped default moves nothing to another paid lane.
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let park_home =
        AgentsHome::at(std::env::temp_dir().join(format!("pc3p-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(park_home.root());
    let out = run_leave_lane(
        &park_home,
        &scan,
        &lane,
        None,
        &ProviderCapConfig::default(),
        now,
        &deps,
    );
    assert_eq!(out, "wait: park-mode");
    let calls = calls.borrow();
    assert!(calls.iter().all(|c| !c.starts_with("spawn:")), "{calls:?}");
    assert!(calls.iter().any(|c| c == "alert:zai:zai-main"), "{calls:?}");
}

fn read_journal(home: &AgentsHome) -> Vec<String> {
    let dir = lanes_dir(home);
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("zai_zai-main-") && name.ends_with(".jsonl") {
                let body = std::fs::read_to_string(e.path()).unwrap_or_default();
                for line in body.lines() {
                    out.push(line.to_string());
                }
            }
        }
    }
    out
}

// -----------------------------------------------------------------------
// Wave 4: the reset reads the file Python writes, and a passed
// reset survives as `returning`.
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Wave 4 return ladder: fake deps, real state files.
// -----------------------------------------------------------------------

fn member_fix(name: &str, ts: Option<i64>, capped: bool) -> CapMember {
    CapMember {
        name: name.into(),
        session_id: None,
        harness: "claude".into(),
        provider: "zai".into(),
        account: "zai-main".into(),
        node: None,
        cwd: None,
        transcript: None,
        capped,
        cap_unknown: None,
        newest_assistant: ts.map(|t| epoch_to_rfc3339(t)),
        held: None,
        excerpt: None,
    }
}

fn returning_lane_fixture(members: Vec<CapMember>, passed: i64) -> CapLane {
    CapLane {
        lane: "zai:zai-main".into(),
        provider: "zai".into(),
        account: "zai-main".into(),
        reset_epoch: None,
        reset_passed_epoch: Some(passed),
        missing_reset_timezone: vec![],
        state: "returning".into(),
        members,
    }
}

fn read_return_file(home: &AgentsHome) -> Value {
    let raw = std::fs::read_to_string(return_state_path(home, "zai:zai-main")).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or(Value::Null)
}

#[test]
fn canary_rows() {
    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc4h-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let base = 1_000_000_000i64;
    let members: Vec<CapMember> = (1..=5)
        .map(|i| member_fix(&format!("w-{i}"), Some(base - 3600), true))
        .collect();
    let lane = returning_lane_fixture(members, base);
    let cfg = ProviderCapConfig {
        mode: "auto".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    // Tick 1: grace elapsed, canary resumes.
    let out = run_return_lane(&home, &lane, &cfg, base + 121, &deps);
    assert_eq!(out, "canary-resumed");
    // Tick 2: inside the survive window nothing moves.
    let out = run_return_lane(&home, &lane, &cfg, base + 500, &deps);
    assert_eq!(out, "wait: survive-window");
    // Tick 3: window end; the canary turned a non-capped assistant entry
    // after the resume, so it survived, and auto mode trickles w-2.
    let mut fresh = lane.clone();
    fresh.members[0] = member_fix("w-1", Some(base + 200), false);
    let out = run_return_lane(&home, &fresh, &cfg, base + 1021, &deps);
    assert_eq!(out, "trickle-resumed");
    let calls_vec = calls.borrow();
    let resumes: Vec<&String> = calls_vec
        .iter()
        .filter(|c| c.starts_with("resume:"))
        .collect();
    assert_eq!(resumes.len(), 2, "canary + first trickle: {calls_vec:?}");
    assert_eq!(resumes[0], "resume:w-1");
    assert_eq!(resumes[1], "resume:w-2");
    drop(calls_vec);
    // Ticks 4-7: one per tick, then complete.
    for i in 3..=5 {
        let out = run_return_lane(&home, &lane, &cfg, base + 1021 + i, &deps);
        assert_eq!(out, "trickle-resumed", "tick for w-{i}");
    }
    let out = run_return_lane(&home, &lane, &cfg, base + 1030, &deps);
    assert_eq!(out, "complete");
    let j = read_journal(&home);
    assert!(
        j.iter()
            .any(|l| l.contains("\"verdict\": \"survived\"")
                || l.contains("\"verdict\":\"survived\""))
    );
    assert!(j
        .iter()
        .any(|l| l.contains("return") && l.contains("complete")));
    let state = read_return_file(&home);
    assert_eq!(state["resumed"].as_array().unwrap().len(), 5);

    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc4v-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let base = 1_000_000_000i64;
    let lane = returning_lane_fixture(
        vec![
            member_fix("w-1", Some(base - 3600), true),
            member_fix("w-2", Some(base - 3600), true),
        ],
        base,
    );
    let cfg = ProviderCapConfig {
        mode: "ask".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    std::env::set_var("FNO_BIN", "/usr/bin/true");
    let out = run_return_lane(&home, &lane, &cfg, base + 121, &deps);
    assert_eq!(out, "canary-resumed");
    let mut fresh = lane.clone();
    fresh.members[0] = member_fix("w-1", Some(base + 200), false);
    let out = run_return_lane(&home, &fresh, &cfg, base + 1021, &deps);
    // Survived in ask mode outside sleep hours: announce once, then the
    // veto window holds.
    assert_eq!(out, "wait: veto-window");
    let state = read_return_file(&home);
    assert_eq!(state["veto_until"], base + 1621);
    let out = run_return_lane(&home, &fresh, &cfg, base + 1200, &deps);
    assert_eq!(out, "wait: veto-window");
    std::env::remove_var("FNO_BIN");
    // An operator wait after the announcement holds past the veto.
    std::fs::create_dir_all(lanes_dir(&home)).unwrap();
    std::fs::write(
        lanes_dir(&home).join("decision-zai_zai-main.json"),
        r#"{"answer":"wait"}"#,
    )
    .unwrap();
    let out = run_return_lane(&home, &fresh, &cfg, base + 2000, &deps);
    assert_eq!(out, "wait: operator-wait");
    // Dropping the wait lets the trickle move exactly one per tick.
    std::fs::remove_file(lanes_dir(&home).join("decision-zai_zai-main.json")).unwrap();
    let out = run_return_lane(&home, &fresh, &cfg, base + 2001, &deps);
    assert_eq!(out, "trickle-resumed");
    let out = run_return_lane(&home, &fresh, &cfg, base + 2002, &deps);
    assert_eq!(out, "complete");
    let calls_vec = calls.borrow();
    assert_eq!(
        calls_vec
            .iter()
            .filter(|c| c.starts_with("announce:"))
            .count(),
        1,
        "announce fired exactly once: {calls_vec:?}"
    );
    assert_eq!(
        calls_vec
            .iter()
            .filter(|c| c.starts_with("resume:"))
            .count(),
        2,
        "canary + one trickle: {calls_vec:?}"
    );
}

/// A refused trickle resume is tried once per epoch: the next tick moves on
/// to the next member, never back to the refused one.
#[test]
fn a_refused_trickle_resume_is_not_retried_in_the_epoch() {
    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc4r-{}", std::process::id())));
    std::fs::remove_dir_all(home.root()).ok();
    let base = 1_000_000_000i64;
    let members: Vec<CapMember> = (1..=3)
        .map(|i| member_fix(&format!("w-{i}"), Some(base - 3600), true))
        .collect();
    let lane = returning_lane_fixture(members, base);
    let cfg = ProviderCapConfig {
        mode: "auto".into(),
        ..Default::default()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let mut deps = rec_deps(calls.clone(), true);
    deps.resume = Box::new({
        let calls = calls.clone();
        move |m: &CapMember| {
            calls.borrow_mut().push(format!("resume:{}", m.name));
            if m.name == "w-2" {
                Err("resume w-2 failed".into())
            } else {
                Ok(())
            }
        }
    });
    assert_eq!(
        run_return_lane(&home, &lane, &cfg, base + 121, &deps),
        "canary-resumed"
    );
    let mut fresh = lane.clone();
    fresh.members[0] = member_fix("w-1", Some(base + 200), false);
    let out = run_return_lane(&home, &fresh, &cfg, base + 1021, &deps);
    assert_eq!(out, "wait: trickle-unknown");
    assert_eq!(read_return_file(&home).get("failed"), Some(&json!(["w-2"])));
    let out = run_return_lane(&home, &lane, &cfg, base + 1022, &deps);
    assert_eq!(out, "trickle-resumed");
    let out = run_return_lane(&home, &lane, &cfg, base + 1023, &deps);
    assert_eq!(out, "complete");
    let calls_vec = calls.borrow();
    let resumes: Vec<&String> = calls_vec
        .iter()
        .filter(|c| c.starts_with("resume:"))
        .collect();
    assert_eq!(
        resumes,
        ["resume:w-1", "resume:w-2", "resume:w-3"],
        "w-2 tried once: {calls_vec:?}"
    );
}

#[test]
fn ac4_unk_unreadable_canary_blocks_the_trickle_for_the_epoch() {
    let home = AgentsHome::at(std::env::temp_dir().join(format!("pc4u-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(home.root());
    let base = 1_000_000_000i64;
    let mut lane = returning_lane_fixture(
        vec![
            member_fix("w-1", Some(base - 3600), true),
            member_fix("w-2", Some(base - 3600), true),
        ],
        base,
    );
    let cfg = ProviderCapConfig::default();
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    std::env::set_var("FNO_BIN", "/usr/bin/true");
    let out = run_return_lane(&home, &lane, &cfg, base + 121, &deps);
    assert_eq!(out, "canary-resumed");
    // At window end the canary reads cap_unknown: unknown verdict, and
    // the trickle never starts for this epoch.
    let canary_unknown = member_fix("w-1", Some(base + 200), false);
    let mut canary_unknown = canary_unknown;
    canary_unknown.cap_unknown = Some("transcript-not-found".into());
    lane.members[0] = canary_unknown;
    let out = run_return_lane(&home, &lane, &cfg, base + 1021, &deps);
    assert_eq!(out, "wait: canary-unknown");
    let state = read_return_file(&home);
    assert_eq!(state["verdict"], "unknown");
    std::env::remove_var("FNO_BIN");
    let out = run_return_lane(&home, &lane, &cfg, base + 2000, &deps);
    assert_eq!(out, "wait: canary-unknown");
    let calls_vec = calls.borrow();
    assert_eq!(
        calls_vec
            .iter()
            .filter(|c| c.starts_with("resume:"))
            .count(),
        1,
        "only the canary ever resumed: {calls_vec:?}"
    );
    assert!(calls_vec.iter().all(|c| !c.starts_with("announce:")));
    drop(calls_vec);
    let j = read_journal(&home);
    assert_eq!(
        j.iter()
            .filter(|l| l.contains("canary-verdict") && l.contains("unknown"))
            .count(),
        1,
        "exactly one unknown verdict row: {j:?}"
    );
}

/// The zai shape from the proposal: a member with no account record splits
/// a `zai:unknown` lane off `zai:zai-main`, both capped to one reset. The
/// cap alerts once; a later cap with a new reset alerts again.
#[test]
fn one_provider_cap_alerts_once_across_its_lanes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(tmp.path().join("agents"));
    let reset = now_epoch_secs() + 3 * 3600;
    let main = lane_fixture(Some(reset), None);
    let unknown = CapLane {
        lane: "zai:unknown".into(),
        account: "unknown".into(),
        ..main.clone()
    };
    let calls = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let deps = rec_deps(calls.clone(), true);
    let now = now_epoch_secs();
    for lane in [&main, &unknown, &main] {
        alert_once(&home, lane, "Nothing moves.", now, &deps);
    }
    let next = CapLane {
        reset_epoch: Some(reset + 5 * 3600),
        ..unknown.clone()
    };
    alert_once(&home, &next, "Nothing moves.", now, &deps);
    let alerts: Vec<String> = calls
        .borrow()
        .iter()
        .filter(|c| c.starts_with("alert:"))
        .cloned()
        .collect();
    assert_eq!(
        alerts,
        ["alert:zai:zai-main", "alert:zai:unknown"],
        "one alert per cap"
    );
}
