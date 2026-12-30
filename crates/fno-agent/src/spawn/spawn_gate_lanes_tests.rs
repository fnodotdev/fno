use super::*;

#[test]
fn the_quota_penalty_runs_one_window_past_a_recorded_429() {
    // The read sits inside the recorded window: the lock itself still
    // holds and the penalty window trails it.
    let now = 890_000.0f64;
    let health = |until: f64| {
        serde_json::json!({
            "provider_health": {
                "zai-main": {"rate_limited_until": until, "backoff_level": 1, "last_error_at": until - 60.0}
            }
        })
    };
    // Inside the recorded window and the window after: the penalty holds.
    assert_eq!(
        quota_penalty_until_raw(&health(900_000.0), "zai-main", now),
        Some(900_000.0 + QUOTA_PENALTY_WINDOW_S)
    );
    // Past the penalty span: the cap returns to configured.
    assert_eq!(
        quota_penalty_until_raw(
            &health(900_000.0),
            "zai-main",
            900_000.0 + QUOTA_PENALTY_WINDOW_S + 1.0
        ),
        None
    );
    // The default account carries no record to read.
    assert_eq!(
        quota_penalty_until_raw(&health(900_000.0), "default", now),
        None
    );
    // A route-keyed spawn reads the lane's recorded reset instead, ahead
    // or passed, and only on its own provider.
    let lane =
        |provider: &str, ahead: Option<i64>, passed: Option<i64>| crate::provider_cap::CapLane {
            lane: format!("{provider}:default"),
            provider: provider.to_string(),
            account: "default".to_string(),
            reset_epoch: ahead,
            reset_passed_epoch: passed,
            missing_reset_timezone: vec![],
            state: "returning".to_string(),
            members: vec![],
        };
    let passed = [lane("zai", None, Some(880_000))];
    assert_eq!(
        lane_penalty_until_from(&passed, "zai", "default", now),
        Some(880_000.0 + QUOTA_PENALTY_WINDOW_S)
    );
    assert_eq!(
        lane_penalty_until_from(&passed, "anthropic", "default", now),
        None
    );
    assert_eq!(lane_penalty_until_from(&passed, "zai", "zai-b", now), None);
    assert_eq!(
        lane_penalty_until_from(
            &passed,
            "zai",
            "default",
            880_000.0 + QUOTA_PENALTY_WINDOW_S + 1.0
        ),
        None
    );
    let ahead = [lane("zai", Some(900_000), None)];
    assert_eq!(
        lane_penalty_until_from(&ahead, "zai", "default", now),
        Some(900_000.0 + QUOTA_PENALTY_WINDOW_S)
    );
}

fn write_registry(path: &Path, entries: &[String]) {
    std::fs::write(
        path,
        format!(
            r#"{{"schema_version":{},"entries":[{}]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            entries.join(",")
        ),
    )
    .unwrap();
}

fn live_row(name: &str, provider: &str, pid: Option<u32>) -> String {
    let fields = pid
        .map(|p| {
            let start = crate::daemon::process_start_time(p).unwrap_or(0);
            format!(r#","pid":{p},"pid_start_time":{start}"#)
        })
        .unwrap_or_default();
    format!(
        r#"{{"name":"{name}","provider":"{provider}","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z"{fields}}}"#
    )
}

/// A claude worker row with a session id and no pid (the bg shape).
fn claude_row_json(name: &str, sid: &str) -> String {
    format!(
        r#"{{"name":"{name}","harness":"claude","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","harness_session_id":"{sid}"}}"#
    )
}

/// A live spawned worker row carrying its harness session id and spawner.
fn spawned_row(name: &str, sid: &str, spawner: &str) -> String {
    format!(
        r#"{{"name":"{name}","harness":"claude","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","harness_session_id":"{sid}","spawned_by_session":"{spawner}"}}"#
    )
}

/// A live worker born to one session and reowned to another: the
/// provenance owner names the successor, the birth edge stays history.
fn reowned_row(name: &str, sid: &str, born_to: &str, owner: &str) -> String {
    format!(
        r#"{{"name":"{name}","harness":"claude","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","harness_session_id":"{sid}","spawned_by_session":"{born_to}","spawn_provenance":{{"origin":{{"kind":"session","parent":{{"harness":"claude","session_id":"{born_to}","cwd":"/tmp"}}}},"owner":{{"kind":"session","harness":"claude","session_id":"{owner}","cwd":"/tmp"}}}}}}"#
    )
}

/// A live caller-spawned row with a terminal-run receipt stops counting
/// toward lead_share, and counts again once the receipt clears.
#[test]
fn a_terminal_receipt_row_stops_counting_toward_lead_share() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = dir.join("registry.json");
    let sid = "c79bce5b-1682-4a8c-97f4-d6254cf18112";
    write_registry(&reg, &[spawned_row("t-w-done", sid, "lead-1")]);

    let home = crate::paths::AgentsHome::at(&dir);
    let runs = home.terminal_runs_dir();

    // No receipt: the row counts (today's refusal fires unchanged).
    let reading = share_reading(&reg, 3, Some("lead-1"), Some(&runs));
    assert_eq!(reading.held, Some(1), "no receipt: the row counts");

    // DonePRGreen receipt dropped: the same row stops counting.
    crate::terminal_run::write_receipt(&home, sid, "DonePRGreen").unwrap();
    let reading = share_reading(&reg, 3, Some("lead-1"), Some(&runs));
    assert_eq!(reading.held, Some(0), "receipt: the finished row skips");
    assert_eq!(
        reading.fleet,
        Some(0),
        "finished rows free fleet capacity too"
    );
    assert!(
        reading
            .held_rows
            .unwrap_or_default()
            .iter()
            .all(|n| n != "t-w-done"),
        "the skipped row is not named as held"
    );

    // Receipt cleared (the loop went live again): the row counts again.
    crate::terminal_run::remove_receipt(&home, sid);
    let reading = share_reading(&reg, 3, Some("lead-1"), Some(&runs));
    assert_eq!(
        reading.held,
        Some(1),
        "cleared receipt: the row counts again"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Workers reowned by a lead hand-off charge the successor's share and
/// stop charging the vacated lead; a provenance-less worker keeps
/// charging its birth edge (the accessor's fallback, today's behavior).
#[test]
fn a_reowned_worker_charges_the_successors_share_not_the_birth_leads() {
    let dir = std::env::temp_dir().join(format!("fno-lanes-reown-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = dir.join("registry.json");
    write_registry(
        &reg,
        &[
            reowned_row("w-one", "11111111", "lead-a", "lead-b"),
            reowned_row("w-two", "22222222", "lead-a", "lead-b"),
            spawned_row("w-legacy", "33333333", "lead-a"),
        ],
    );

    let successor = share_reading(&reg, 3, Some("lead-b"), None);
    assert_eq!(
        successor.held,
        Some(2),
        "both reowned workers charge the successor"
    );
    assert_eq!(
        successor.held_rows,
        Some(vec!["w-one".into(), "w-two".into()]),
        "the provenance-less worker stays off the successor"
    );

    let vacated = share_reading(&reg, 3, Some("lead-a"), None);
    assert_eq!(
        vacated.held,
        Some(1),
        "the vacated lead keeps only the provenance-less worker"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A lead at its share borrows only a seat left over after every floor:
/// with max_live 16 and leads A=5, B=1, C=1, A borrows the spare sixth
/// seat. B then starts work and admits, and A's seventh is refused
/// because the free seats are owed to B and C. At max_live 15 nothing is
/// spare, so A is refused at its share.
#[test]
fn an_idle_leads_seats_lend_until_a_lead_under_its_share_asks() {
    let dir = std::env::temp_dir().join(format!("fno-lanes-lend-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The first read migrates registry.json into a store directory, so
    // each state gets its own registry path.
    let fresh = |state: &str| {
        let sub = dir.join(state);
        std::fs::create_dir_all(&sub).unwrap();
        sub.join("registry.json")
    };
    let lead = |sid: &str| {
        format!(
            r#"{{"name":"lead-{sid}","harness":"claude","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","role_level":1,"harness_session_id":"{sid}"}}"#
        )
    };
    let rows = |a: usize, b: usize, c: usize| {
        let mut rows = vec![lead("a"), lead("b"), lead("c")];
        for (spawner, n) in [("a", a), ("b", b), ("c", c)] {
            for i in 0..n {
                rows.push(spawned_row(
                    &format!("w-{spawner}{i}"),
                    &format!("{spawner}-{i}"),
                    spawner,
                ));
            }
        }
        rows
    };

    let reg = fresh("5-1-1");
    write_registry(&reg, &rows(5, 1, 1));
    let a = share_reading(&reg, 16, Some("a"), None);
    assert_eq!(
        (a.share, a.held, a.fleet, a.owed),
        (Some(5), Some(5), Some(7), Some(8))
    );
    assert_eq!(a.refuses(16), Some(false), "A borrows the spare seat");
    let a = share_reading(&reg, 15, Some("a"), None);
    assert_eq!(a.refuses(15), Some(true), "no spare seat at 15");

    let reg = fresh("6-1-1");
    write_registry(&reg, &rows(6, 1, 1));
    let b = share_reading(&reg, 16, Some("b"), None);
    assert_eq!(b.refuses(16), Some(false), "B under its share admits");

    let reg = fresh("6-2-1");
    write_registry(&reg, &rows(6, 2, 1));
    let a = share_reading(&reg, 16, Some("a"), None);
    assert_eq!(
        a.refuses(16),
        Some(true),
        "the free seats are owed to B and C"
    );

    // No teamed lead: nothing to lend, so the share of 1 still refuses.
    let reg = fresh("solo");
    write_registry(&reg, &[spawned_row("w-solo", "s-0", "solo")]);
    let solo = share_reading(&reg, 15, Some("solo"), None);
    assert_eq!(solo.refuses(15), Some(true), "no team, no borrow");

    let _ = std::fs::remove_dir_all(&dir);
}

/// AC1-HP's counting rule: live rows of the provider count, dead pids and
/// other providers do not.
#[test]
fn provider_count_counts_live_rows_of_the_provider_only() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-count-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    let reg = dir.join("registry.json");
    write_registry(
        &reg,
        &[
            live_row("a", "zai", Some(std::process::id())),
            live_row("b", "zai", Some(std::process::id())),
            // dead pid: provably gone, uncounted
            live_row("c", "zai", Some(4_194_321)),
            // other provider: not this lane
            live_row("d", "codex", Some(std::process::id())),
            // live pid, no incarnation token, no pane: it holds its seat
            format!(
                r#"{{"name":"e","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","pid":{}}}"#,
                std::process::id()
            ),
        ],
    );
    let mut warnings = Vec::new();
    let reading = provider_live_count(&reg, "zai", None, &mut warnings).unwrap();
    assert_eq!(reading.count, 3, "three live zai rows");
    assert_eq!(
        reading.counted,
        vec!["a".to_string(), "b".to_string(), "e".to_string()]
    );
    assert!(
        reading.parked.is_empty(),
        "no parked rows in the plain fixture"
    );
    assert!(
        reading.reserved.is_empty(),
        "no slot claims in the plain fixture"
    );
    std::env::remove_var("FNO_CLAIMS_ROOT");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The dispatch reservation rule: a pending record the dispatcher wrote
/// before exec holds the provider's lane through the exec-to-adopt gap,
/// and the reading names it. Another provider's record, a provider-less
/// one, and a record past its claim window hold nothing.
#[test]
fn a_pending_dispatch_record_holds_the_lane() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-record-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    let reg = dir.join("registry.json");
    write_registry(&reg, &[]);
    let now = crate::claims::now_ms();
    let launch = |name: &str, provider: Option<&str>| crate::launch_record::Launch {
        harness: "claude".into(),
        resume: None,
        name: Some(name.into()),
        node: None,
        slot: None,
        provider: provider.map(str::to_string),
        model: None,
        cwd: "/tmp".into(),
    };
    crate::launch_record::write_record(
        &dir,
        launch("w-burst", Some("zai")),
        "lead-1",
        None,
        "/tmp",
        now,
    )
    .unwrap();
    crate::launch_record::write_record(
        &dir,
        launch("w-other-lane", Some("codex")),
        "lead-1",
        None,
        "/tmp",
        now,
    )
    .unwrap();
    crate::launch_record::write_record(
        &dir,
        launch("w-typed-line", None),
        "lead-1",
        None,
        "/tmp",
        now,
    )
    .unwrap();
    crate::launch_record::write_record(
        &dir,
        launch("w-lapsed", Some("zai")),
        "lead-1",
        None,
        "/tmp",
        now - crate::launch_record::WINDOW_MS - 1_000,
    )
    .unwrap();

    let mut warnings = Vec::new();
    let reading = provider_live_count(&reg, "zai", None, &mut warnings).unwrap();
    assert_eq!(
        reading.count, 1,
        "only the in-window zai record holds: {reading:?}"
    );
    assert_eq!(reading.launches, vec!["w-burst".to_string()]);

    let other = provider_live_count(&reg, "codex", None, &mut warnings).unwrap();
    assert_eq!(other.count, 1);
    assert_eq!(other.launches, vec!["w-other-lane".to_string()]);
    std::env::remove_var("FNO_CLAIMS_ROOT");
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC1-HP at the helper: an open question plus a quiet transcript maps the
/// row to its question id; a row with no question stays out even when its
/// transcript is just as quiet.

/// AC1-ACTIVE: a transcript quiet only 60 s never parks a row.

/// AC1-CLOSED: a closed question does not park its row.

/// The asker arm: a question carrying only the 8-character asker short id
/// still binds to its row.

/// Stages the watch-park home: agents home, events journal, claims root.
fn stage_watch_home(dir: &Path) -> (PathBuf, impl Fn(&str, &str, i64) -> String) {
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
    let reg = dir.join("agents").join("registry.json");
    let watch_row = move |session: &str, blocker: &str, expires_at_ms: i64| {
        serde_json::json!({
            "ts": chrono::Utc::now().to_rfc3339(),
            "type": "loop_check_watch_idle",
            "source": "hook",
            "data": {
                "session_id": session,
                "harness": "claude",
                "node": "x-wt",
                "pr": 42,
                "blocker": blocker,
                "expires_at_ms": expires_at_ms
            }
        })
        .to_string()
    };
    (reg, watch_row)
}

/// A worker waiting on a ci watch parks; a working row still counts and
/// the parked row's own reservation is deduped, not counted back.
#[test]
fn provider_count_parks_a_worker_waiting_on_ci_watch() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-watch-{}", std::process::id()));
    let (reg, watch_row) = stage_watch_home(&dir);
    let a = "aaaaaaaa-0000-0000-0000-00000000000a";
    let expires = chrono::Utc::now().timestamp_millis() + 600_000;
    std::fs::write(
        dir.join("events.jsonl"),
        format!("{}\n", watch_row(a, "ci", expires)),
    )
    .unwrap();
    seed_worker_a_claim(&dir);
    let me = std::process::id();
    write_registry(
        &reg,
        &[claude_row_json("a", a), live_row("good", "zai", Some(me))],
    );
    let mut warnings = Vec::new();
    let reading = provider_live_count(&reg, "zai", None, &mut warnings).unwrap();
    assert_eq!(reading.count, 1, "the watch-parked row frees its seat");
    assert_eq!(reading.counted, vec!["good".to_string()]);
    assert_eq!(
        reading.parked,
        vec![("a".to_string(), "watch:ci".to_string())]
    );
    assert!(
        reading.reserved.is_empty(),
        "the parked row's own claim is deduped, not counted and not named"
    );
    // The worker's own watcher ends and starts a turn. No receipt and no stop
    // row says so, and the seat is in use all the same.
    let turn = serde_json::json!({"ts": chrono::Utc::now().to_rfc3339(),
        "type": "inside_leg_report", "source": "daemon",
        "data": {"session_id": a, "seq": 1, "state": "working"}});
    std::fs::write(dir.join("agents").join("events.jsonl"), format!("{turn}\n")).unwrap();
    let reading = provider_live_count(&reg, "zai", None, &mut warnings).unwrap();
    assert!(reading.parked.is_empty(), "{:?}", reading.parked);
    std::env::remove_var("FNO_CLAIMS_ROOT");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Seeds a live zai worker:a reservation under the active claims root.
fn seed_worker_a_claim(dir: &std::path::Path) {
    let host = claims::hostname();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let lock = dir
        .join("claims-root")
        .join(".fno")
        .join("claims")
        .join(format!("{}.lock", claims::encode_key("worker:a")));
    crate::claim_store::seed_yaml_at_path(&lock, &format!("schema_version: {}\nkey: worker:a\nholder: h\nacquired_at: {now}\npid: {}\nhost: {host}\nmetadata:\n  model_provider: zai\n", claims::SCHEMA_VERSION, std::process::id()));
}

/// AC1-ERR: an unreadable registry refuses — never a zero that reads as
/// an empty lane.
#[test]
fn provider_count_refuses_on_an_unreadable_registry() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-badreg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = dir.join("registry.json");
    std::fs::write(&reg, "{ not json").unwrap();
    let mut warnings = Vec::new();
    let err = provider_live_count(&reg, "zai", None, &mut warnings).unwrap_err();
    assert!(err.contains("fno registry unreadable"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Additive ahead schemas pass; a floor-ahead schema refuses with a
/// head-pinned receipt and one event per distinct writer/floor/reader.
#[test]
fn registry_schema_floor_controls_forward_read_and_latches_skew_event() {
    let dir = std::env::temp_dir().join(format!("fno-lanes-schema-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A registry path's parent owns its table, so each document gets its own dir.
    let put = |sub: &str, doc: String| {
        let home = dir.join(sub);
        std::fs::create_dir_all(&home).unwrap();
        let reg = home.join("registry.json");
        std::fs::write(&reg, doc).unwrap();
        reg
    };
    let reg = put(
        "additive",
        format!(
            r#"{{"schema_version":{},"min_writer_version":{},"writer_rev":"writer-a","entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION + 1,
            crate::state::REGISTRY_SCHEMA_VERSION,
        ),
    );
    let mut warnings = Vec::new();
    assert!(check_registry_schema(&reg, &mut warnings).is_ok());
    assert!(warnings.is_empty());

    let min_writer = crate::state::REGISTRY_SCHEMA_VERSION + 1;
    let reg = put(
        "floor",
        format!(
            r#"{{"schema_version":{},"min_writer_version":{min_writer},"writer_rev":"writer-a","entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION + 1
        ),
    );
    let err = check_registry_schema(&reg, &mut warnings).unwrap_err();
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_REGISTRY_SCHEMA);
    let receipt = err.receipt.unwrap();
    assert_eq!(receipt["reason"], "registry_schema");
    assert_eq!(
        receipt["on_disk"],
        crate::state::REGISTRY_SCHEMA_VERSION + 1
    );
    assert_eq!(receipt["understood"], crate::state::REGISTRY_SCHEMA_VERSION);
    assert_eq!(receipt["min_writer"], min_writer);
    assert_eq!(receipt["writer_rev"], "writer-a");
    assert_eq!(receipt["reader_rev"], env!("FNO_AGENT_GIT_REV"));
    assert_eq!(receipt["remedy"], "fno update");
    assert!(warnings[0].contains("writer-a"));
    assert!(warnings[0].contains(env!("FNO_AGENT_GIT_REV")));
    assert!(warnings[0].contains("fno update"));

    let err = check_registry_schema(&reg, &mut warnings).unwrap_err();
    let receipt = err.receipt.unwrap();
    assert_eq!(receipt["writer_rev"], "writer-a");
    assert_eq!(receipt["reader_rev"], env!("FNO_AGENT_GIT_REV"));
    assert_eq!(receipt["remedy"], "fno update");
    let journal = dir.join("floor/events.jsonl");
    let event_rows = crate::events::committed_journal_text(&journal)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "version_skew")
        .count();
    assert_eq!(event_rows, 1);
    let event = crate::events::committed_journal_text(&journal)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["type"] == "version_skew")
        .unwrap();
    assert_eq!(event["source"], "rust");

    let latch = dir.join("floor/version-skew.last");
    std::fs::remove_file(&latch).unwrap();
    std::fs::create_dir(&latch).unwrap();
    assert!(check_registry_schema(&reg, &mut warnings).is_err());

    let reg = put(
        "huge",
        r#"{"schema_version":4294967296,"min_writer_version":4294967296}"#.to_string(),
    );
    assert!(check_registry_schema(&reg, &mut warnings).is_err());

    let reg = put(
        "current",
        format!(
            r#"{{"schema_version":{},"min_writer_version":{},"entries":[]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            crate::state::REGISTRY_SCHEMA_VERSION
        ),
    );
    warnings.clear();
    assert!(check_registry_schema(&reg, &mut warnings).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The quota lock: a future rate_limited_until on the named account
/// refuses exit 78 provider_quota_lock; another account is untouched; an
/// unreadable state file reads as unlocked.
#[test]
fn quota_lock_refuses_only_the_locked_account() {
    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-quota-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("provider-runtime-state.json");
    let future = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        + 600.0;
    std::fs::write(
            &state,
            format!(
                r#"{{"provider_health":{{"acct-a":{{"rate_limited_until":{future},"last_error_at":{}}}}}}}"#,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64()
            ),
        )
        .unwrap();
    std::env::set_var("FNO_RUNTIME_STATE_PATH", &state);

    let mut warnings = Vec::new();
    let err = check_account_quota_lock(&dir, "acct-a", &mut warnings).unwrap_err();
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_PROVIDER_CAP);
    assert_eq!(
        err.receipt.as_ref().unwrap()["reason"],
        "provider_quota_lock"
    );
    assert_eq!(err.receipt.as_ref().unwrap()["account"], "acct-a");

    warnings.clear();
    assert!(check_account_quota_lock(&dir, "acct-b", &mut warnings).is_ok());
    assert!(check_account_quota_lock(&dir, "default", &mut warnings).is_ok());

    std::env::set_var("FNO_RUNTIME_STATE_PATH", dir.join("missing.json"));
    warnings.clear();
    assert!(check_account_quota_lock(&dir, "acct-a", &mut warnings).is_ok());

    std::env::remove_var("FNO_RUNTIME_STATE_PATH");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The route lane lock: a capped lane with a future reset refuses
/// exit 78 provider_quota_lock naming the lane; another provider, a
/// passed reset, and a missing snapshot all read unlocked.
#[test]
fn quota_rows() {
    let dir = std::env::temp_dir().join(format!("fno-lanes-lanequota-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("provider-cap")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let lane_json = |reset: i64| {
        format!(
            r#"{{"lanes":[{{"lane":"zai:default","provider":"zai","account":"default","reset_epoch":{reset},"reset_passed_epoch":null,"missing_reset_timezone":[],"state":"capped","members":[]}}],"measured_at":"probe","measured_at_epoch":{now}}}"#
        )
    };
    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        lane_json(now + 600),
    )
    .unwrap();

    let mut warnings = Vec::new();
    let err = check_lane_quota_lock(&dir, "zai", &mut warnings).unwrap_err();
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_PROVIDER_CAP);
    assert_eq!(
        err.receipt.as_ref().unwrap()["reason"],
        "provider_quota_lock"
    );
    assert_eq!(err.receipt.as_ref().unwrap()["lane"], "zai:default");
    assert_eq!(
        err.receipt.as_ref().unwrap()["resets_at"].as_f64(),
        Some((now + 600) as f64)
    );

    warnings.clear();
    assert!(check_lane_quota_lock(&dir, "anthropic", &mut warnings).is_ok());

    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        lane_json(now - 60),
    )
    .unwrap();
    warnings.clear();
    assert!(check_lane_quota_lock(&dir, "zai", &mut warnings).is_ok());

    warnings.clear();
    assert!(check_lane_quota_lock(&dir.join("absent"), "zai", &mut warnings).is_ok());
    let _ = std::fs::remove_dir_all(&dir);

    let dir = std::env::temp_dir().join(format!("fno-lanes-unmeasured-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("provider-cap")).unwrap();
    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        serde_json::json!({
            "lanes": [{
                "lane": "openai:default",
                "provider": "openai",
                "account": "default",
                "reset_epoch": null,
                "reset_passed_epoch": null,
                "missing_reset_timezone": [],
                "state": "unmeasured",
                "members": []
            }],
            "measured_at": "probe",
            "measured_at_epoch": 1_000_000_000
        })
        .to_string(),
    )
    .unwrap();

    let mut warnings = Vec::new();
    assert!(check_lane_quota_lock(&dir, "openai", &mut warnings).is_ok());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("spawn-gate note:"));
    assert!(warnings[0].contains("provider lane openai quota unmeasured"));
    assert!(warnings[0].contains("no member measured"));
    let _ = std::fs::remove_dir_all(&dir);

    let dir = std::env::temp_dir().join(format!("fno-lanes-unknown-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("provider-cap")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let snapshot = |newest: i64, reset_passed_epoch: Option<i64>| {
        serde_json::json!({
            "lanes": [{
                "lane": "zai:default",
                "provider": "zai",
                "account": "default",
                "reset_epoch": null,
                "reset_passed_epoch": reset_passed_epoch,
                "missing_reset_timezone": ["default"],
                "state": "capped",
                "members": [{
                    "name": "w-1",
                    "session_id": null,
                    "harness": "claude",
                    "provider": "zai",
                    "account": "default",
                    "node": null,
                    "cwd": null,
                    "capped": true,
                    "cap_unknown": null,
                    "newest_assistant": chrono::DateTime::from_timestamp(newest, 0).unwrap().to_rfc3339(),
                    "held": null,
                    "excerpt": "API Error: 429"
                }]
            }],
            "measured_at": "probe",
            "measured_at_epoch": now
        })
    };
    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        snapshot(now - 600, None).to_string(),
    )
    .unwrap();

    let mut warnings = Vec::new();
    let err = check_lane_quota_lock(&dir, "zai", &mut warnings).unwrap_err();
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_PROVIDER_CAP);
    assert_eq!(err.receipt.as_ref().unwrap()["reset_unknown"], true);
    assert!(err.receipt.as_ref().unwrap()["resets_at"].is_null());
    assert_eq!(
        err.receipt.as_ref().unwrap()["missing_reset_timezone"],
        serde_json::json!(["default"])
    );
    assert!(warnings[0].contains("set reset_timezone"));

    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        snapshot(now - 6 * 3600, None).to_string(),
    )
    .unwrap();
    warnings.clear();
    assert!(check_lane_quota_lock(&dir, "zai", &mut warnings).is_ok());

    std::fs::write(
        dir.join("provider-cap").join("snapshot.json"),
        snapshot(now - 600, Some(now - 60)).to_string(),
    )
    .unwrap();
    warnings.clear();
    assert!(check_lane_quota_lock(&dir, "zai", &mut warnings).is_ok());
    let _ = std::fs::remove_dir_all(&dir);

    let caps = std::collections::BTreeMap::from([
        ("zai".to_string(), Some(2)),
        ("openai".to_string(), None),
        ("anthropic".to_string(), Some(3)),
    ]);
    let readings = vendor_lane_readings_from_caps(&caps, |provider| match provider {
        "zai" => Ok(2),
        "anthropic" => Err("registry unreadable".to_string()),
        _ => unreachable!("uncapped provider must not be counted"),
    });

    assert_eq!(
        readings["vendor_caps"],
        serde_json::json!({"zai": 2, "anthropic": 3})
    );
    assert_eq!(readings["vendor_counts"], serde_json::json!({"zai": 2}));
    assert_eq!(
        readings["vendor_count_errors"],
        serde_json::json!({"anthropic": "registry unreadable"})
    );
}

#[test]
fn provider_lane_caps_coerces_the_documented_config_table() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-provider-lane-caps-{}", std::process::id()));
    let fnodir = dir.join(".fno");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&fnodir).unwrap();
    let config_path = fnodir.join("config.toml");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &config_path);

    let expected = |entries: &[(&str, Option<usize>)]| {
        entries
            .iter()
            .map(|(provider, cap)| ((*provider).to_string(), *cap))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let cases = [
            (
                "[agents.provider_limits]\nzai = 5\n",
                expected(&[("zai", Some(5))]),
            ),
            (
                "[agents.provider_limits.zai]\nsubagents = 2\n",
                expected(&[("zai", Some(2))]),
            ),
            (
                "[agents.provider_limits.openai]\nsubagents = 1\n",
                expected(&[("openai", None)]),
            ),
            (
                "[agents]\nmax_lanes = { openai = 3 }\n",
                expected(&[("zai", Some(2))]),
            ),
            (
                "[agents]\nmax_lanes = { openai = 3 }\n[agents.provider_limits]\nzai = 2\n",
                expected(&[("zai", Some(2))]),
            ),
            ("[agents.provider_limits]\n", expected(&[])),
            (
                "[agents.provider_limits]\nzai = 0\n",
                expected(&[("zai", Some(0))]),
            ),
            (
                "[agents.provider_limits.zai]\nlanes = 0\n[agents.provider_limits.anthropic]\nlanes = 0\n",
                expected(&[("zai", Some(0)), ("anthropic", Some(0))]),
            ),
            ("[agents]\nmax_live = 2\n", expected(&[("zai", Some(2))])),
        ];
    for (config, caps) in cases {
        std::fs::write(&config_path, config).unwrap();
        assert_eq!(provider_lane_caps(&dir), caps, "config: {config}");
    }

    for malformed in [
        "[agents.provider_limits]\nzai = -1\n",
        "[agents.provider_limits.zai]\nsubagents = 0\n",
        "[agents.provider_limits]\nzai = true\n",
        "[agents.provider_limits]\nzai = 2.5\n",
        "[agents.provider_limits]\nZai = 3\n",
        "[agents.provider_limits.zai]\nlanes = 2\nburst = 1\n",
    ] {
        std::fs::write(&config_path, malformed).unwrap();
        assert_eq!(
            provider_lane_caps(&dir),
            expected(&[("zai", Some(2))]),
            "malformed config: {malformed}"
        );
    }

    match prior_config {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- check_account_login_with: one test per rule ----

use crate::claude_login::Login;

/// A binding/probe pair that counts every call, so a rule that must
/// short-circuit proves it called nothing.
fn login_lane_fakes(
    binding_result: Result<Option<String>, String>,
    probe_verdict: Login,
) -> (
    impl Fn(&str) -> Result<Option<String>, String>,
    impl Fn(&Path) -> Login,
    std::rc::Rc<std::cell::Cell<usize>>,
) {
    let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let binding_calls = calls.clone();
    let probe_calls = calls.clone();
    let binding = move |_id: &str| {
        binding_calls.set(binding_calls.get() + 1);
        binding_result.clone()
    };
    let probe = move |_dir: &Path| {
        probe_calls.set(probe_calls.get() + 1);
        probe_verdict.clone()
    };
    (binding, probe, calls)
}

/// The recorder most rules pass: a decision must be free to record
/// nothing when the rule never reached a verdict.
fn no_record(_account: &str, _dir: &Path, _verdict: &Login) {}

/// Rule 1: no account or `default` admits and calls nothing.
#[test]
fn login_lane_rows() {
    for account in ["", "default"] {
        let (binding, probe, calls) = login_lane_fakes(Ok(None), Login::LoggedIn);
        let mut warnings = Vec::new();
        assert!(check_account_login_with(
            None,
            None,
            account,
            binding,
            probe,
            no_record,
            &mut warnings
        )
        .is_ok());
        assert_eq!(calls.get(), 0, "account {account:?} must call nothing");
        assert!(warnings.is_empty());
    }

    let (binding, probe, calls) = login_lane_fakes(Ok(None), Login::LoggedIn);
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        None,
        Some("zai"),
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert_eq!(calls.get(), 0);
    assert!(warnings.is_empty());

    // Rule 2: a named non-claude harness admits before any binding read -
    // the probe is claude-only, so an opencode worker never rides it. With
    // the route axis alone this input reached the probe (the refuse path the
    // blocks below prove with harness `None`), which refused an opencode
    // spawn on a claude login it does not use.
    let (binding, probe, calls) = login_lane_fakes(
        Ok(Some("/tmp/acct".to_string())),
        Login::LoggedOut("Login expired".to_string()),
    );
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        Some("opencode"),
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert_eq!(calls.get(), 0, "harness rule must call nothing");
    assert!(warnings.is_empty());

    let (binding, probe, calls) =
        login_lane_fakes(Err("no such account".to_string()), Login::LoggedIn);
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        None,
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert_eq!(calls.get(), 1, "binding once, probe never");
    assert!(warnings.is_empty());

    let (binding, probe, calls) = login_lane_fakes(Ok(None), Login::LoggedIn);
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        None,
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert_eq!(calls.get(), 1, "binding once, probe never");
    assert!(warnings.is_empty());

    let (binding, probe, _calls) = login_lane_fakes(
        Ok(Some("/tmp/acct".to_string())),
        Login::LoggedOut("Login expired".to_string()),
    );
    let mut warnings = Vec::new();
    let err = check_account_login_with(
        None,
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings,
    )
    .expect_err("a logged-out account must refuse");
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_PROVIDER_CAP);
    let receipt = err.receipt.expect("refusal carries the receipt");
    assert_eq!(receipt["reason"], "account_not_logged_in");
    assert_eq!(receipt["account"], "makers");
    assert_eq!(receipt["config_dir"], "/tmp/acct");
    assert_eq!(receipt["detail"], "Login expired");
    assert_eq!(
        receipt["remedy"],
        "CLAUDE_CONFIG_DIR=/tmp/acct claude /login"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("no worker launched") && w.contains("claude /login")),
        "{warnings:?}"
    );

    let (binding, probe, _calls) = login_lane_fakes(
        Ok(Some("/tmp/acct".to_string())),
        Login::Unknown("probe timed out after 20s".to_string()),
    );
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        None,
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert_eq!(
        warnings.len(),
        1,
        "exactly the inconclusive note: {warnings:?}"
    );
    assert!(warnings[0].contains("inconclusive"), "{warnings:?}");

    let (binding, probe, _calls) =
        login_lane_fakes(Ok(Some("/tmp/acct".to_string())), Login::LoggedIn);
    let mut warnings = Vec::new();
    assert!(check_account_login_with(
        None,
        None,
        "makers",
        binding,
        probe,
        no_record,
        &mut warnings
    )
    .is_ok());
    assert!(warnings.is_empty());
}

/// The meter arm: a window at or past the threshold refuses with the
/// window named, a lower one and a spent reset read clear, and a provider
/// with no quota endpoint is never read.
#[test]
fn meter_rows() {
    use crate::accounts::state::{Snapshot, Window};
    let now = 1_000_000.0f64;
    let snap = |windows: Vec<(&str, f64, Option<f64>)>| Snapshot {
        windows: windows
            .into_iter()
            .map(|(label, used_pct, resets_at)| Window {
                label: label.to_string(),
                used_pct,
                resets_at,
            })
            .collect(),
        probed_at: now,
        source: "quota-endpoint".to_string(),
        partial: false,
        confidence: "exact".to_string(),
    };
    let low = snap(vec![
        ("5h", 40.0, Some(now + 600.0)),
        ("weekly", 93.0, Some(now + 86_400.0)),
    ]);
    assert_eq!(
        meter_binding_window(&low, now, 90.0).map(|w| w.label.as_str()),
        Some("weekly")
    );
    let spent = snap(vec![("weekly", 99.0, Some(now - 1.0))]);
    assert!(meter_binding_window(&spent, now, 90.0).is_none());
    let open = snap(vec![("weekly", 95.0, None)]);
    assert!(meter_binding_window(&open, now, 90.0).is_some());
    let fine = snap(vec![("weekly", 87.0, Some(now + 600.0))]);
    assert!(meter_binding_window(&fine, now, 90.0).is_none());

    let _guard = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-lanes-meter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("provider-runtime-state.json");
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let usage = |used_pct: f64, probed_at: f64| {
        format!(
            r#"{{"usage":{{"zai":{{"windows":[{{"label":"weekly","used_pct":{used_pct},"resets_at":{}}}],"probed_at":{probed_at},"source":"quota-endpoint","confidence":"exact"}}}}}}"#,
            wall + 3600.0
        )
    };
    std::env::set_var("FNO_RUNTIME_STATE_PATH", &state);

    let mut warnings = Vec::new();
    std::fs::write(&state, usage(93.0, wall)).unwrap();
    let err = check_lane_meter(&dir, "zai", wall, &mut warnings).unwrap_err();
    assert_eq!(err.exit_code, crate::spawn_gate::EXIT_PROVIDER_CAP);
    let receipt = err.receipt.as_ref().unwrap();
    assert_eq!(receipt["reason"], "provider_meter_low");
    assert_eq!(receipt["window"], "weekly");

    // A provider with no quota endpoint is never read.
    warnings.clear();
    assert!(check_lane_meter(&dir, "anthropic", wall, &mut warnings).is_ok());
    assert!(warnings.is_empty());

    // Headroom reads clear.
    std::fs::write(&state, usage(87.0, wall)).unwrap();
    assert!(check_lane_meter(&dir, "zai", wall, &mut warnings).is_ok());

    // A stale reading is not trusted and no refresh answers: unread, not refused.
    std::fs::write(&state, usage(99.0, wall - 3600.0)).unwrap();
    assert!(check_lane_meter(&dir, "zai", wall, &mut warnings).is_ok());
    assert!(warnings.iter().any(|w| w.contains("meter unread")));

    std::env::remove_var("FNO_RUNTIME_STATE_PATH");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The built-in zai width is the daily token budget over one lane's burn.
#[test]
fn zai_default_width_fits_the_daily_budget() {
    assert!(ZAI_DEFAULT_LANES as u64 * ZAI_LANE_TOKENS_PER_DAY <= ZAI_DAILY_TOKEN_BUDGET);
    assert_eq!(ZAI_DEFAULT_LANES, 2);
}

#[test]
fn a_server_lane_limit_caps_it_unless_an_explicit_row_names_it() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-server-lane-cap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    let config_path = dir.join(".fno/config.toml");
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &config_path);
    let server = "[model_routing.providers.studio64]\n\
                  openai = { base_url = \"http://10.0.0.2:6464/v1\" }\n\
                  limits = { lanes = 6 }\n";
    std::fs::write(&config_path, server).unwrap();
    assert_eq!(
        provider_lanes_cap(&dir, "studio64"),
        Some(6),
        "no provider_limits row: the declared lanes cap it"
    );
    std::fs::write(
        &config_path,
        format!("{server}[agents.provider_limits.studio64]\nlanes = 2\n"),
    )
    .unwrap();
    assert_eq!(provider_lanes_cap(&dir, "studio64"), Some(2));
    match prior_config {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pane_liveness_reads_the_listing_and_an_unread_mux_never_reads_dead() {
    let listing = |ids: &[u64]| -> Option<Vec<fno_proto::PaneInfo>> {
        Some(
            ids.iter()
                .map(|id| {
                    serde_json::from_value(serde_json::json!({
                        "pane_id": id, "squad_id": 1, "tab_id": 1, "cwd": "/w",
                        "child_pid": null, "title": null
                    }))
                    .unwrap()
                })
                .collect(),
        )
    };
    assert_eq!(pane_alive_in(listing(&[3, 7]), 7), Ok(true));
    assert_eq!(pane_alive_in(listing(&[3]), 7), Ok(false));
    assert_eq!(
        pane_alive_in(listing(&[]), 7),
        Err(()),
        "an empty listing proves nothing"
    );
    assert_eq!(pane_alive_in(None, 7), Err(()));

    // With FNO_MUX_DIR unset the in-process client answers nothing, so the
    // probe stays undecidable and the caller keeps the row.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let home = tempfile::tempdir().unwrap();
    let _home = crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", home.path().to_str().unwrap());
    let _mux = crate::claims::EnvVarGuard::unset("FNO_MUX_DIR");
    assert_eq!(mux_pane_alive("main", 7), Err(()));
}
