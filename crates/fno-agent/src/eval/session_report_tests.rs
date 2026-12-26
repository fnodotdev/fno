use super::*;
use crate::paths::AgentsHome;

#[test]
fn an_unspawned_print_mode_run_mints_no_row() {
    let claude = Some("claude");
    assert!(print_mode_run(None, claude, Some("sdk-cli")));
    assert!(
        !print_mode_run(Some("w1"), claude, Some("sdk-cli")),
        "an fno spawn keeps its row"
    );
    assert!(
        !print_mode_run(None, claude, Some("cli")),
        "an interactive session keeps its row"
    );
    assert!(!print_mode_run(None, Some("codex"), Some("sdk-cli")));
    // The words ride the report as params. A kept claude child sends the
    // watch mark and nothing else. A report with no env identity sends none.
    let mut kept = json!({"agent_self": "w1", "harness": "claude"});
    stamp_row_words(&mut kept, false);
    assert_eq!(kept.as_object().map(|o| o.len()), Some(3));
    assert_eq!(kept.get("watch_row"), Some(&Value::Bool(true)));
    let mut bare = json!({"harness": "codex"});
    stamp_row_words(&mut bare, true);
    assert_eq!(bare.as_object().map(|o| o.len()), Some(1));
}

#[test]
fn a_frame_from_outside_fno_is_not_spooled() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_AGENT_SELF");
    std::env::remove_var("FNO_AGENT_SELF");
    let (_dir, home) = temp_home("foreign-frame");
    let frame = json!({"harness": "claude", "payload": {"session_id": "sess-foreign"}});
    assert!(is_foreign_frame(&frame, false, &home));
    assert!(
        !is_foreign_frame(&frame, true, &home),
        "a launch record is fleet work"
    );
    let worker = json!({
        "harness": "claude",
        "agent_self": "w1",
        "payload": {"session_id": "sess-foreign"},
    });
    assert!(
        !is_foreign_frame(&worker, false, &home),
        "a spawned worker keeps its spool"
    );
    crate::join_marker::write_marker(home.root(), "claude", "sess-foreign", "command").unwrap();
    assert!(
        !is_foreign_frame(&frame, false, &home),
        "a joined session keeps its spool"
    );
    let no_id = json!({"harness": "codex"});
    assert!(
        !is_foreign_frame(&no_id, false, &home),
        "an id-less frame is never dropped"
    );
    if let Some(v) = saved {
        std::env::set_var("FNO_AGENT_SELF", v);
    }
}

fn temp_home(tag: &str) -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = AgentsHome::at(dir.path().join(tag));
    std::fs::create_dir_all(home.root()).expect("home root");
    (dir, home)
}

fn emitter(home: &AgentsHome) -> EventEmitter {
    // The judge refuses an event whose type does not declare the emitter's
    // source, and `let _ =` at the emit sites swallows that refusal. The
    // report RPC runs inside the daemon, so the tests emit as "daemon" -
    // the one source both minted types declare.
    EventEmitter::new(home.events_jsonl(), "daemon")
}

fn req(params: Value) -> Request {
    session_report_request(params)
}

fn report_params(harness: &str, sid: &str, extra: Value) -> Value {
    let mut p = json!({"harness": harness, "session_id": sid});
    if let (Some(base), Some(extra)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    p
}

fn seed_registry(home: &AgentsHome, entry: Value) {
    let path = home.registry_json();
    let reg = json!({"schema_version": 1, "agents": [entry]});
    std::fs::write(path, serde_json::to_vec_pretty(&reg).unwrap()).expect("seed");
}

fn read_rows(home: &AgentsHome) -> Vec<RegistryEntry> {
    crate::daemon::load_registry_asserted(&home.registry_json())
        .expect("registry readable")
        .entries
}

fn response_json(resp: &Response) -> Value {
    serde_json::to_value(resp).expect("response json")
}

fn claude_row() -> Value {
    json!({
        "name": "w1",
        "cwd": "/repo",
        "status": "live",
        "created_at": "2026-09-26T00:00:00Z",
        "harness": "claude",
        "short_id": "3228ccad"
    })
}

/// Backdate a file so the prune's 24-hour floor reads it as stale.
fn backdate(path: &std::path::Path, age: std::time::Duration) {
    let past = std::time::SystemTime::now() - age;
    let secs = past
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as libc::time_t;
    let times = [
        libc::timespec {
            tv_sec: secs,
            tv_nsec: 0,
        },
        libc::timespec {
            tv_sec: secs,
            tv_nsec: 0,
        },
    ];
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a valid C string from an owned path; the call only sets times.
    unsafe {
        libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0);
    }
}

/// The env a manifest-arm test isolates: the spaces root and the config
/// both redirect to temp dirs, under the claims test env lock, and the
/// vars drop with the guard.
struct ArmEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
    _spaces: tempfile::TempDir,
    _config: tempfile::TempDir,
}

impl Drop for ArmEnv {
    fn drop(&mut self) {
        std::env::remove_var("FNO_SPACES_DIR");
        std::env::remove_var("FNO_CONFIG");
    }
}

fn arm_env(lead_config: &str) -> ArmEnv {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spaces = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join("config.toml"), lead_config).expect("config");
    std::env::set_var("FNO_SPACES_DIR", spaces.path());
    std::env::set_var("FNO_CONFIG", config.path().join("config.toml"));
    ArmEnv {
        _lock: lock,
        _spaces: spaces,
        _config: config,
    }
}

/// A promoted bg row as the mint writes it: the 8-hex jobId short id, no
/// uuid yet, and the role already stamped.
fn promoted_bg_row(cwd: &std::path::Path) -> Value {
    json!({
        "name": "w1",
        "cwd": cwd.display().to_string(),
        "status": "live",
        "created_at": "2026-09-26T00:00:00Z",
        "harness": "claude",
        "short_id": "3228ccad",
        "role_level": 1,
        "role_scope": "root",
        "role_grantor": "human"
    })
}

fn arm_cwd() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    (dir, cwd)
}

/// A bg settle can only pass the row's short id, the guard refused it,
/// and the receipt said the manifest was NOT armed. The heal is the
/// manifest's first writer. Four arms of one contract: a promoted row's
/// report arms a manifest naming the uuid and the role; a lead loop that
/// is off arms nothing; an existing manifest rebinds field-wise; a role
/// vacated while the report ran arms nothing.
#[test]
fn a_healed_bg_promoted_row_arms_its_manifest_only_while_its_role_stands() {
    let sid = "3228ccad-c078-4e1a-9b2f-3c4d5e6f7a8b";
    let report = |home: &AgentsHome| {
        let resp = handle_session_report(
            home,
            &emitter(home),
            &req(report_params("claude", sid, json!({}))),
        );
        assert!(
            response_json(&resp)
                .pointer("/result/stored")
                .and_then(Value::as_bool)
                == Some(true),
            "report stored: {}",
            response_json(&resp)
        );
    };
    let manifest = |cwd: &std::path::Path| {
        crate::lead_state::manifest_path(&crate::paths::space_dir(cwd), "root")
            .expect("manifest path")
    };

    // First writer: the heal arms the uuid and the role.
    {
        let _env = arm_env("[lead]\nenabled = true\n");
        let (_d, cwd) = arm_cwd();
        let (_h, home) = temp_home("bg-arm");
        seed_registry(&home, promoted_bg_row(&cwd));
        report(&home);
        let content = std::fs::read_to_string(manifest(&cwd)).expect("the heal armed it");
        for want in [
            format!("harness_session_id: {sid}"),
            "role_scope: root".to_string(),
            "role_grantor: human".to_string(),
            "role_level: 1".to_string(),
        ] {
            assert!(content.contains(&want), "{want} in: {content}");
        }
    }

    // The lead loop off: the guarded arm is a no-op.
    {
        let _env = arm_env("[lead]\nenabled = false\n");
        let (_d, cwd) = arm_cwd();
        let (_h, home) = temp_home("bg-lead-off");
        seed_registry(&home, promoted_bg_row(&cwd));
        report(&home);
        assert!(!manifest(&cwd).is_file(), "no manifest with the loop off");
    }

    // An existing manifest rebinds: the session id moves, the rest stays.
    {
        let _env = arm_env("[lead]\nenabled = true\n");
        let (_d, cwd) = arm_cwd();
        let (_h, home) = temp_home("bg-rebind");
        seed_registry(&home, promoted_bg_row(&cwd));
        let path = manifest(&cwd);
        std::fs::create_dir_all(path.parent().expect("manifest dir")).unwrap();
        let old = "aaaabbbb-1111-4222-8333-ccccdddd0000";
        std::fs::write(
            &path,
            format!(
                "---\nfno_id: fno-test\ncreated_at: 2026-11-20T00:00:00Z\nscope: root\n\
                     shape: pass\nharness: claude\nharness_session_id: {old}\nmodel: \n\
                     owner_cwd: {}\nbudget_max_iterations: 40\nrespawn_count: 0\n\
                     respawn_ceiling: 4\nwake_times: \nrole_level: 1\nrole_scope: root\n\
                     role_grantor: human\n",
                cwd.display()
            ),
        )
        .unwrap();
        report(&home);
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.contains(&format!("harness_session_id: {sid}")),
            "content: {content}"
        );
        assert!(!content.contains(old), "content: {content}");
        assert!(
            content.contains("role_grantor: human"),
            "content: {content}"
        );
    }

    // The fresh arm re-decides against the committed row: a role cleared
    // while the report ran never gains a phantom manifest.
    {
        let _env = arm_env("[lead]\nenabled = true\n");
        let (_d, cwd) = arm_cwd();
        let (_h, home) = temp_home("bg-vacated");
        seed_registry(&home, claude_row());
        let arm = ManifestArm {
            row: "w1".to_string(),
            scope: "root".to_string(),
            cwd: cwd.display().to_string(),
            harness: Some("claude".to_string()),
            role_level: Some(1),
            role_grantor: Some("human".to_string()),
            model: None,
        };
        arm_role_manifest(
            &arm,
            &home.registry_json(),
            sid,
            Some("w1"),
            &emitter(&home),
        );
        assert!(
            !manifest(&cwd).is_file(),
            "a vacated role never gains a phantom manifest"
        );
    }
}

#[test]
fn payload_session_id_wins_and_stamps_transcript_and_source() {
    let (_d, home) = temp_home("stamp");
    seed_registry(&home, claude_row());
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("w1.jsonl");
    std::fs::write(&transcript, "{}\n").unwrap();
    // An orphan this machine wrote over a day ago, its transcript gone:
    // the next write in this folder prunes exactly it (AC2-PRUNE).
    let orphan_sid = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    let orphan = dir.path().join(format!("{orphan_sid}.fno.json"));
    std::fs::write(
        &orphan,
        serde_json::to_vec(&crate::session_origin::SessionOrigin {
            machine: crate::session_origin::this_machine(),
            host: "elsewhere".into(),
            harness: "claude".into(),
            session_id: orphan_sid.into(),
            transcript_path: "/gone/w1.jsonl".into(),
            recorded_at: "2026-09-01T00:00:00Z".into(),
        })
        .unwrap(),
    )
    .unwrap();
    backdate(&orphan, std::time::Duration::from_secs(2 * 24 * 3600));
    let path_str = transcript.to_string_lossy().to_string();
    let params = json!({
        "harness": "claude",
        "session_id": "env-fallback",
        "payload": {
            "session_id": "3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d",
            "transcript_path": path_str,
            "source": "startup"
        }
    });
    let resp = handle_session_report(&home, &emitter(&home), &req(params.clone()));
    assert_eq!(response_json(&resp)["result"]["stored"], true);
    let row = &read_rows(&home)[0];
    assert_eq!(
        row.harness_session_id.as_deref(),
        Some("3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d")
    );
    assert_eq!(row.transcript_path.as_deref(), Some(path_str.as_str()));
    assert_eq!(row.start_source.as_deref(), Some("startup"));
    // The startup report wrote the origin record beside the transcript;
    // a second write is a no-op (first machine wins); the prune removed
    // only the stale orphan (AC1-HP, AC2-PRUNE).
    let record = dir
        .path()
        .join("3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d.fno.json");
    record_origin(&params);
    assert!(record.exists());
    assert!(!orphan.exists(), "stale orphan pruned");
    let first = std::fs::read(&record).unwrap();
    record_origin(&params);
    assert_eq!(std::fs::read(&record).unwrap(), first, "first machine wins");
}

#[test]
fn third_distinct_id_refuses_and_writes_nothing() {
    let (_d, home) = temp_home("cap");
    seed_registry(
        &home,
        json!({
            "name": "w1", "cwd": "/repo", "status": "live",
            "created_at": "2026-09-26T00:00:00Z", "harness": "claude",
            "harness_session_id": "0197aaaa-1234-7abc-9def-0123456789ab",
            "related_session_id": "0197bbbb-1234-7abc-9def-0123456789ab"
        }),
    );
    let params = report_params(
        "claude",
        "0197cccc-1234-7abc-9def-0123456789ab",
        json!({"agent_self": "w1"}),
    );
    let resp = handle_session_report(&home, &emitter(&home), &req(params));
    let body = response_json(&resp);
    assert_eq!(body["result"]["stored"], false);
    assert_eq!(body["result"]["dropped"], "id_cap");
    // The refusal writes nothing: the related slot holds the SECOND id,
    // the third never lands, and no transcript stamp sneaks in.
    let row = &read_rows(&home)[0];
    assert_eq!(
        row.related_session_id.as_deref(),
        Some("0197bbbb-1234-7abc-9def-0123456789ab")
    );
    assert_eq!(row.transcript_path, None);
}

/// The native adopt: a report whose launch record rides the request mints
/// the launcher's row - the launcher triple as the parent edge, the
/// record's node on the row, the record's name winning the name
/// precedence, and one `agent_spawned` birth carrying `launch: "native"`.
/// The record's lane is the row's provider: a fresh session has stated no
/// model yet, so a routed worker would otherwise read as anthropic.
#[test]
fn a_launch_record_child_adopts_with_parent_node_and_birth() {
    for (explicit, parent_harness, expected, basis, lane, provider) in [
        (
            Some("x-aaaa"),
            "claude",
            Some("x-aaaa"),
            None,
            Some("zai"),
            "zai",
        ),
        (
            None,
            "claude",
            Some("x-bbbb"),
            Some("parent"),
            None,
            "anthropic",
        ),
        (None, "codex", None, None, None, "anthropic"),
    ] {
        let (_d, home) = temp_home("native");
        seed_registry(
            &home,
            json!({"name": "parent", "cwd": "/repo", "harness": parent_harness,
                "harness_session_id": "lead-7", "node": "x-bbbb", "status": "live"}),
        );
        let record = crate::launch_record::Record {
            launch: crate::launch_record::Launch {
                harness: "claude".into(),
                resume: None,
                name: Some("w1".into()),
                node: explicit.map(str::to_string),
                slot: None,
                provider: lane.map(str::to_string),
                model: None,
                cwd: "/repo".into(),
            },
            node_basis: None,
            launcher_session: "lead-7".into(),
            launcher_harness: Some("claude".into()),
            launcher_cwd: Some("/repo".into()),
            launched_at_ms: 1_000,
            command: String::new(),
            launch_short_id: None,
            child_session: Some("3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d".into()),
            claimed_at_ms: Some(2_000),
            no_merge: false,
        };
        let params = json!({
            "harness": "claude",
            "session_id": "3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d",
            "launch_record": serde_json::to_value(&record).unwrap(),
        });
        let resp = handle_session_report(&home, &emitter(&home), &req(params.clone()));
        let body = response_json(&resp);
        assert_eq!(body["result"]["stored"], true, "{body}");
        assert_eq!(body["result"]["minted"], "native");
        let rows = read_rows(&home);
        assert_eq!(rows.len(), 2);
        let rows: Vec<_> = rows.into_iter().filter(|row| row.name == "w1").collect();
        assert_eq!(rows.len(), 1);
        let row = rows.first().unwrap();
        assert_eq!(row.origin.as_deref(), Some("spawn"));
        assert_eq!(row.name, "w1");
        assert_eq!(row.node.as_deref(), expected);
        assert_eq!(row.node_basis.as_deref(), basis);
        assert_eq!(row.spawned_by_session.as_deref(), Some("lead-7"));
        assert_eq!(row.substrate.as_deref(), Some("thread"));
        assert_eq!(row.provider.as_deref(), Some(provider));
        assert_eq!(row.status, AgentStatus::Live);
        let births = crate::event_store::query_events(
            &home.events_jsonl(),
            &crate::event_store::EventQuery::of_types(&["agent_spawned"]),
        )
        .unwrap();
        assert_eq!(births.len(), 1, "{births:?}");
        assert!(births[0].line.contains("launch"), "{}", births[0].line);
        state::update_registry(&home.registry_json(), |reg| {
            let row = reg.entries.iter_mut().find(|row| row.name == "w1").unwrap();
            row.node = None;
            row.node_basis = None;
        })
        .unwrap();
        let resp = handle_session_report(&home, &emitter(&home), &req(params.clone()));
        assert_eq!(response_json(&resp)["result"]["stored"], true);
        let rows = read_rows(&home);
        let child = rows.iter().find(|row| row.name == "w1").unwrap();
        assert_eq!(
            child.node.as_deref(),
            if parent_harness == "claude" {
                Some("x-bbbb")
            } else {
                None
            }
        );
        assert_eq!(
            child.node_basis.as_deref(),
            if parent_harness == "claude" {
                Some("parent")
            } else {
                None
            }
        );
        state::update_registry(&home.registry_json(), |reg| {
            let row = reg.entries.iter_mut().find(|row| row.name == "w1").unwrap();
            row.node = None;
            row.node_basis = None;
            row.origin = Some("operator".into());
        })
        .unwrap();
        handle_session_report(&home, &emitter(&home), &req(params));
        assert!(read_rows(&home)
            .iter()
            .find(|row| row.name == "w1")
            .unwrap()
            .node
            .is_none());
    }
}

// The opencode thread lane's launcher reports itself now, by id and
// launch name, instead of trusting the plugin's own (nameless on 2.x)
// report. One row, with name, id and node, mints from the launcher's own
// report alone. Three scenarios for the `agent_substrate: "thread"` claim,
// in one test (one G3-scoped declaration, cap 1): it wins at mint only
// together with a claimed record; a bare claim with no record wins nothing;
// and a second report carrying the same claimed record corrects a row a
// prior claim-less report (the 1.x plugin's own) stranded at "pane".
#[test]
fn opencode_thread_substrate_only_wins_backed_by_a_claimed_record() {
    let (_dir, home) = temp_home("opencode-launcher-report");
    let record = crate::launch_record::Record {
        launch: crate::launch_record::Launch {
            harness: "opencode".into(),
            resume: None,
            name: Some("wk-serve".into()),
            node: Some("x-aaaa".into()),
            slot: None,
            provider: Some("zai".into()),
            model: None,
            cwd: "/repo".into(),
        },
        node_basis: None,
        launcher_session: "lead-7".into(),
        launcher_harness: Some("claude".into()),
        launcher_cwd: Some("/repo".into()),
        launched_at_ms: 1_000,
        command: String::new(),
        launch_short_id: None,
        child_session: Some("ses_opencodetest1".into()),
        claimed_at_ms: Some(2_000),
        no_merge: false,
    };
    let params = json!({
        "harness": "opencode",
        "session_id": "ses_opencodetest1",
        "agent_substrate": "thread",
        "launch_record": serde_json::to_value(&record).unwrap(),
    });
    let resp = handle_session_report(&home, &emitter(&home), &req(params));
    let body = response_json(&resp);
    assert_eq!(body["result"]["stored"], true, "{body}");
    let rows = read_rows(&home);
    assert_eq!(rows.len(), 1, "one row, not one per report: {rows:?}");
    let row = rows.first().unwrap();
    assert_eq!(row.name, "wk-serve");
    assert_eq!(row.harness_session_id.as_deref(), Some("ses_opencodetest1"));
    assert_eq!(row.node.as_deref(), Some("x-aaaa"));
    // The launcher's own claim, honored because a claimed record backs it:
    // steering, ask and rm all gate on this exact word.
    assert_eq!(row.substrate.as_deref(), Some("thread"));
    // A quiet spawn watch: the row the launcher's report minted is the same
    // one a peer lookup by name and by session id both find, so neither
    // reads "peer not found" after this report.
    assert!(state::load_registry(&home.registry_json())
        .unwrap()
        .find("wk-serve")
        .is_some());
    assert!(state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .iter()
        .any(|e| e.harness_session_id.as_deref() == Some("ses_opencodetest1")));

    // A bare `agent_substrate: thread` claim with no claimed launch record
    // (a hand-typed report could carry any value here) must never win the
    // opencode default of a pane-hosted TUI by itself.
    crate::join_marker::write_marker(home.root(), "opencode", "ses_bareclaim1", "spawn").unwrap();
    let bare_params = json!({
        "harness": "opencode",
        "session_id": "ses_bareclaim1",
        "agent_substrate": "thread",
    });
    let bare_resp = handle_session_report(&home, &emitter(&home), &req(bare_params));
    let bare_body = response_json(&bare_resp);
    assert_eq!(
        bare_body.pointer("/result/stored").and_then(Value::as_bool),
        Some(true),
        "{bare_body}"
    );
    let bare_rows: Vec<_> = read_rows(&home)
        .into_iter()
        .filter(|r| r.harness_session_id.as_deref() == Some("ses_bareclaim1"))
        .collect();
    assert_eq!(bare_rows.len(), 1, "{bare_rows:?}");
    assert_ne!(
        bare_rows.first().unwrap().substrate.as_deref(),
        Some("thread"),
        "no claimed record backs this claim: {bare_rows:?}"
    );

    // On the 1.x contract, the opencode plugin's own bare report can mint
    // the row first - it carries a claimed launch record by launch name,
    // but never an agent_substrate claim - stranding the row at the
    // harness default ("pane"). The launcher's own report lands second,
    // same session, and must correct the word because it carries the SAME
    // claimed record.
    let race_record = crate::launch_record::Record {
        launch: crate::launch_record::Launch {
            harness: "opencode".into(),
            resume: None,
            name: Some("wk-race".into()),
            node: Some("x-aaaa".into()),
            slot: None,
            provider: Some("zai".into()),
            model: None,
            cwd: "/repo".into(),
        },
        node_basis: None,
        launcher_session: "lead-7".into(),
        launcher_harness: Some("claude".into()),
        launcher_cwd: Some("/repo".into()),
        launched_at_ms: 1_000,
        command: String::new(),
        launch_short_id: None,
        child_session: Some("ses_racetest1".into()),
        claimed_at_ms: Some(2_000),
        no_merge: false,
    };
    let race_record_json = serde_json::to_value(&race_record).unwrap();
    let race_first = json!({
        "harness": "opencode",
        "session_id": "ses_racetest1",
        "launch_record": race_record_json,
    });
    let race_resp1 = handle_session_report(&home, &emitter(&home), &req(race_first));
    assert_eq!(
        response_json(&race_resp1)
            .pointer("/result/stored")
            .and_then(Value::as_bool),
        Some(true)
    );
    let stranded: Vec<_> = read_rows(&home)
        .into_iter()
        .filter(|r| r.harness_session_id.as_deref() == Some("ses_racetest1"))
        .collect();
    assert_eq!(stranded.len(), 1, "{stranded:?}");
    assert_eq!(
        stranded.first().unwrap().substrate.as_deref(),
        Some("pane"),
        "harness default, stranded by a report with no substrate claim"
    );
    let race_second = json!({
        "harness": "opencode",
        "session_id": "ses_racetest1",
        "agent_substrate": "thread",
        "launch_record": race_record_json,
    });
    let race_resp2 = handle_session_report(&home, &emitter(&home), &req(race_second));
    assert_eq!(
        response_json(&race_resp2)
            .pointer("/result/stored")
            .and_then(Value::as_bool),
        Some(true)
    );
    let fixed: Vec<_> = read_rows(&home)
        .into_iter()
        .filter(|r| r.harness_session_id.as_deref() == Some("ses_racetest1"))
        .collect();
    assert_eq!(fixed.len(), 1, "no second row minted: {fixed:?}");
    assert_eq!(
        fixed.first().unwrap().substrate.as_deref(),
        Some("thread"),
        "corrected by the second report's claimed record"
    );
}

#[test]
fn a_resume_report_under_a_kept_job_moves_the_row() {
    let (_dir, home) = temp_home("kept-job");
    let old = "436aaa74-bc68-4ab0-90ca-546b54edf4e4";
    let new = "9dd72851-aab5-4517-9cbc-a1f2e62017f4";
    seed_registry(
        &home,
        json!({"name":"arlo", "cwd":"/repo", "created_at":"2026-12-20T00:00:00Z", "harness":"claude", "status":"live", "short_id":"436aaa74", "harness_session_id":old, "claude_session_uuid":old}),
    );
    for source in ["startup", "resume"] {
        let params = report_params(
            "claude",
            new,
            json!({"source":source, "job_short":"436aaa74", "payload":{"transcript_path":format!("/repo/{new}.jsonl")}}),
        );
        handle_session_report(&home, &emitter(&home), &req(params));
        let rows = read_rows(&home);
        assert_eq!(rows.len(), 1);
        let e = rows.first().unwrap();
        assert_eq!(e.short_id, "436aaa74");
        assert_eq!(
            e.harness_session_id.as_deref(),
            Some(if source == "startup" { old } else { new })
        );
        if source == "resume" {
            assert!(e.predecessor_session_ids.contains(&old.to_string()));
            assert_eq!(
                e.transcript_path.as_deref(),
                Some(format!("/repo/{new}.jsonl").as_str())
            );
        }
    }
}
