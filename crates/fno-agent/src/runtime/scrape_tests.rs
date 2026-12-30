use super::*;
use crate::manifest::Manifest;

fn rep(state: &str, at: &str, seq: u64) -> ScreenStateReport {
    ScreenStateReport {
        state: state.into(),
        rule: "r".into(),
        seq,
        at: at.into(),
        ttl_ms: Some(SCREEN_STATE_TTL_MS),
        answerable: None,
    }
}

fn entry(name: &str, provider: &str) -> state::RegistryEntry {
    state::RegistryEntry {
        substrate: None,
        node: None,
        spawned_by_session: None,
        spawned_by_harness: None,
        spawned_by_cwd: None,
        launch_account: None,
        related_session_id: None,
        name: name.into(),
        short_id: String::new(),
        // Fixture: makes no claim about what created the row.
        origin: None,
        legacy_provider: provider.into(),
        provider: None,
        model: None,
        model_basis: None,
        effort: None,
        harness: None,
        harness_session_id: None,
        predecessor_session_ids: Vec::new(),
        forked_from_session_id: None,
        route_provider_id: None,
        model_name: None,
        account_record_id: None,
        cwd: "/tmp/x".into(),
        project_root: String::new(),
        session_id: None,
        spawn_trigger: None,
        legacy_claude_short_id: None,
        claude_session_uuid: None,
        messaging_socket_path: None,
        codex_session_id: None,
        gemini_session_id: None,
        mcp_channel_id: None,
        host_mode: None,
        cc_session_id: None,
        status: AgentStatus::Live,
        last_message_at: None,
        created_at: "2026-07-02T00:00:00Z".into(),
        pid: None,
        pid_start_time: None,
        keeper_child_pid: None,
        log_path: None,
        last_reconciled_at: None,
        inside_leg: None,
        exited_at: None,
        mux: None,
        screen_state: None,
        role_level: None,
        role_scope: None,
        role_grantor: None,
        route_settings_path: None,
        fno_id: None,
        delivery_policy: None,
        sandbox_posture: None,
        git_grant: None,
        ..Default::default()
    }
}

const NOW_STAMP: &str = "2026-07-02T00:10:00Z";
fn now_secs() -> u64 {
    state::rfc3339_like_to_secs(NOW_STAMP).unwrap()
}

// -- eligibility ------------------------------------------------------

#[test]
fn scrape_targets_selects_only_hookless_live_mux_rows() {
    let mut reg = Registry::default();
    // Eligible: mux-hosted, no inside_leg, live.
    let mut ok = entry("scrapeme", "codex");
    ok.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    reg.entries.push(ok);
    // Undeclared hook wiring stays fail-closed, even with a lapsed report.
    let mut hooked = entry("hooked", "unknown");
    hooked.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 8,
    });
    hooked.inside_leg = Some(state::InsideLegReport {
        state: state::InsideLegState::Working,
        seq: 1,
        reason: None,
        received_at: "2020-01-01T00:00:00Z".into(),
        ttl_ms: Some(1),
        posture: None,
    });
    reg.entries.push(hooked);
    // Not mux-hosted: nothing to read.
    reg.entries.push(entry("worker", "codex"));
    // Non-live statuses are excluded: Exited/PermanentDead (pane-exit
    // fact) and Orphaned/Failed (backend not live - codex P2).
    for (i, status) in [
        AgentStatus::Exited,
        AgentStatus::PermanentDead,
        AgentStatus::Orphaned,
        AgentStatus::Failed,
    ]
    .into_iter()
    .enumerate()
    {
        let mut dead = entry(&format!("dead{i}"), "codex");
        dead.mux = Some(state::MuxRef {
            session: "main".into(),
            pane_id: 90 + i as u64,
        });
        dead.status = status;
        reg.entries.push(dead);
    }

    let targets = scrape_targets(&reg);
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].name, "scrapeme");
    assert_eq!(targets[0].session, "main");
    assert_eq!(targets[0].pane_id, 7);
}

// A parked screen remains observable on each wired harness, even when
// its last hook report said working. The locked write admits it too.
#[test]
fn parked_prompts_are_scraped_despite_hook_reports() {
    for harness in ["claude", "opencode", "codex", "agy", "pi"] {
        let mut reg = Registry::default();
        let mut codex_row = entry("parked", harness);
        codex_row.mux = Some(state::MuxRef {
            session: "main".into(),
            pane_id: 11,
        });
        codex_row.inside_leg = Some(state::InsideLegReport {
            state: state::InsideLegState::Working,
            seq: 1,
            reason: None,
            received_at: NOW_STAMP.into(),
            ttl_ms: Some(120_000),
            posture: None,
        });
        reg.entries.push(codex_row);

        let targets = scrape_targets(&reg);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "parked");
        assert_eq!(targets[0].provider, harness);
        assert_eq!(
            write_disposition(&reg.entries[0], &("main".into(), 11)),
            WriteDisposition::Apply
        );
        assert_eq!(targets[0].pane_id, 11);
    }
}

#[test]
fn write_disposition_rechecks_hook_flip_and_mux_ref() {
    // Undeclared wiring retains the hook-flip guard. A moved pane must
    // never receive the old pane's verdict.
    let scraped = ("main".to_string(), 7u64);

    // Row still on the scraped pane -> Apply.
    let mut row = entry("r", "unknown");
    row.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    assert_eq!(write_disposition(&row, &scraped), WriteDisposition::Apply);

    // A capability flip landed since the snapshot -> HookFlip (clear).
    row.inside_leg = Some(state::InsideLegReport {
        state: state::InsideLegState::Working,
        seq: 1,
        reason: None,
        received_at: NOW_STAMP.into(),
        ttl_ms: None,
        posture: None,
    });
    assert_eq!(
        write_disposition(&row, &scraped),
        WriteDisposition::HookFlip
    );

    // Row re-homed to a new pane since the snapshot -> Skip (codex P2:
    // never stamp the old pane's verdict onto the new pane).
    let mut rehomed = entry("r", "codex");
    rehomed.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 8,
    });
    assert_eq!(
        write_disposition(&rehomed, &scraped),
        WriteDisposition::Skip
    );

    // Row lost its mux ref entirely -> Skip (not this pane anymore).
    let mut unhosted = entry("r", "codex");
    unhosted.mux = None;
    assert_eq!(
        write_disposition(&unhosted, &scraped),
        WriteDisposition::Skip
    );
}

// -- detect explain ---------------------------------------------------

// The explain lattice folds the inside-leg branch through the shared
// effective_state merge: a legged codex row (wiring names no blocked
// producer) with a fresh screen blocked verdict explains as "screen",
// and keeps the leg's "hook" word when no merge fires.
#[test]
fn detect_explain_folds_the_leg_branch_through_the_shared_merge() {
    let mut codex_row = entry("codex-at-prompt", "codex");
    codex_row.inside_leg = Some(state::InsideLegReport {
        state: state::InsideLegState::Working,
        seq: 1,
        reason: None,
        received_at: NOW_STAMP.into(),
        ttl_ms: Some(120_000),
        posture: None,
    });
    assert_eq!(explain_rung(&codex_row, now_secs()), "hook");
    codex_row.screen_state = Some(rep("blocked", NOW_STAMP, 2));
    assert_eq!(explain_rung(&codex_row, now_secs()), "screen");
}

// -- decide: write-on-change ------------------------------------------

fn verdict_from<'m>(manifest: &'m Manifest, text: &str) -> Option<Verdict<'m>> {
    let view = ScreenView {
        visible_text: text,
        cursor_row: 0,
        cursor_col: 0,
        osc_title: None,
        osc_progress: None,
    };
    manifest.evaluate(&view)
}

fn one_rule_manifest(state: &str, needle: &str, skip: bool) -> Manifest {
    Manifest::parse(&format!(
        "[[rule]]\nid = \"r\"\nstate = \"{state}\"\npriority = 100\n\
             region = \"whole_recent\"\nskip_state_update = {skip}\n\
             gate = {{ contains = \"{needle}\" }}\n"
    ))
    .unwrap()
}

#[test]
fn decide_unchanged_stale_stamp_refreshes() {
    // Same state but the stamp is past the refresh threshold: rewrite so
    // the reader-side TTL never lapses under a live daemon.
    let m = one_rule_manifest("working", "busy", false);
    let last = rep("working", "2026-07-02T00:00:00Z", 4);
    let d = decide(
        Some(&last),
        verdict_from(&m, "busy"),
        None,
        now_secs(),
        NOW_STAMP,
    );
    let Decision::Write(new) = d else {
        panic!("expected refresh Write, got {d:?}");
    };
    assert_eq!(new.state, "working");
    assert_eq!(new.seq, 5);
    assert_eq!(new.at, NOW_STAMP);
}

#[test]
fn decide_no_match_holds_engine_never_guesses() {
    let m = one_rule_manifest("working", "busy", false);
    let last = rep("idle", NOW_STAMP, 1);
    assert_eq!(
        decide(
            Some(&last),
            verdict_from(&m, "nothing here"),
            None,
            now_secs(),
            NOW_STAMP
        ),
        Decision::Hold
    );
    assert_eq!(
        decide(
            None,
            verdict_from(&m, "nothing here"),
            None,
            now_secs(),
            NOW_STAMP
        ),
        Decision::Hold
    );
}

// -- sweep end-to-end over a stand-in mux server ------------------------

/// A stand-in mux server on `sock`: each connection carries one control
/// command, and `PaneLs` / `PaneRead` answer from files the test rewrites
/// between sweeps. The thread ends when `stop` is set and one more
/// connection wakes the accept.
pub(crate) fn serve_fake_mux(
    sock: &std::path::Path,
    ls: std::path::PathBuf,
    read: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    use fno_proto::{ClientMsg, ControlCommand, ServerMsg};
    let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let mut stream = stream.unwrap();
            let Ok(ClientMsg::Control { command, .. }) =
                fno_proto::read_msg_sync::<_, ClientMsg>(&mut stream)
            else {
                continue;
            };
            let reply = match command {
                ControlCommand::PaneLs => ServerMsg::PaneList {
                    panes: serde_json::from_slice(&std::fs::read(&ls).unwrap()).unwrap(),
                },
                ControlCommand::PaneRead { pane, .. } => ServerMsg::PaneText {
                    pane_id: pane,
                    text: std::fs::read_to_string(&read).unwrap(),
                    block: None,
                    pane_name: None,
                    registry_fno_id: None,
                },
                _ => continue,
            };
            fno_proto::write_msg_sync(&mut stream, &reply).unwrap();
        }
    })
}

/// Full sweep pass against a live stand-in mux server: first sweep writes
/// the verdict, an unchanged screen holds (no churn), a changed screen
/// rewrites, and a vanished pane clears. No sweep starts an `fno` child:
/// `FNO_BIN` names a stub that leaves a mark when run. Takes the crate-wide
/// env lock (FNO_BIN and FNO_MUX_DIR mutation).
#[test]
fn scrape_sweep_reads_the_mux_in_process_and_starts_no_fno_child() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let home = AgentsHome::at(dir.join("agents"));
    home.ensure_root().unwrap();

    // One hook-less codex pane in session "main".
    let mut row = entry("scrapee", "codex");
    row.log_path = Some("/tmp/scrapee.log".into()); // resolvable handle
    row.mux = Some(state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();

    let ls_path = dir.join("ls.json");
    let read_path = dir.join("read.txt");
    let launched = dir.join("launched");
    let stub = crate::write_exec_stub(
        dir,
        "fno-stub.sh",
        &format!("#!/bin/sh\necho \"$@\" >> {}\n", launched.display()),
    );
    let mux_dir = dir.join("mux");
    std::fs::create_dir_all(&mux_dir).unwrap();
    let _bin = crate::claims::EnvVarGuard::set("FNO_BIN", stub.to_str().unwrap());
    let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", mux_dir.to_str().unwrap());
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sock = mux_dir.join("main.sock");
    let server = serve_fake_mux(&sock, ls_path.clone(), read_path.clone(), stop.clone());

    let live_pane =
        r#"[{"pane_id":7,"squad_id":1,"tab_id":1,"cwd":"/w","child_pid":42,"title":null}]"#;
    // codex.toml idle rule: a lone composer prompt on the last line.
    std::fs::write(&ls_path, live_pane).unwrap();
    std::fs::write(&read_path, "some scrollback\n› ").unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "test");

    scrape_sweep(&home, &emitter, false);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let v = reg.entries[0].screen_state.clone().expect("verdict stored");
    assert_eq!(v.state, "idle");
    assert_eq!(v.seq, 1);

    // Unchanged screen, fresh stamp: no write (seq stays).
    scrape_sweep(&home, &emitter, false);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries[0].screen_state.as_ref().unwrap().seq, 1);

    // Screen flips to working (codex busy line): rewrite.
    std::fs::write(&read_path, "Working (3s • esc to interrupt)").unwrap();
    scrape_sweep(&home, &emitter, false);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let v = reg.entries[0].screen_state.clone().expect("verdict kept");
    assert_eq!(v.state, "working");
    assert_eq!(v.seq, 2);

    // Pane vanishes from the listing: verdict cleared (degrade to
    // liveness, never a stale badge).
    std::fs::write(&ls_path, "[]").unwrap();
    scrape_sweep(&home, &emitter, false);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries[0].screen_state, None);

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    // Only wakes the accept loop; a failed connect leaves the join to hang,
    // which the test runner's timeout reports.
    let _ = std::os::unix::net::UnixStream::connect(&sock);
    server.join().unwrap();
    assert!(
        !launched.exists(),
        "the sweep started an fno child: {:?}",
        std::fs::read_to_string(&launched)
    );
}

#[test]
fn decide_skip_state_update_holds_current_and_keeps_it_fresh() {
    // A pager-style rule must not flip the state; with a stale stamp it
    // refreshes the HELD state (not the rule's own `state`).
    let m = one_rule_manifest("idle", "Showing detailed transcript", true);
    let held = rep("working", "2026-07-02T00:00:00Z", 6);
    let d = decide(
        Some(&held),
        verdict_from(&m, "Showing detailed transcript"),
        None,
        now_secs(),
        NOW_STAMP,
    );
    let Decision::Write(new) = d else {
        panic!("expected refresh Write, got {d:?}");
    };
    assert_eq!(new.state, "working", "held state, not the rule's");
    assert_eq!(new.seq, 7);
    // Fresh stamp -> pure hold. No prior state -> nothing to hold.
    let fresh = rep("working", NOW_STAMP, 6);
    assert_eq!(
        decide(
            Some(&fresh),
            verdict_from(&m, "Showing detailed transcript"),
            None,
            now_secs(),
            NOW_STAMP
        ),
        Decision::Hold
    );
    assert_eq!(
        decide(
            None,
            verdict_from(&m, "Showing detailed transcript"),
            None,
            now_secs(),
            NOW_STAMP
        ),
        Decision::Hold
    );
}

#[test]
fn an_undeclared_fno_bin_is_refused_under_a_unit_test() {
    // AC3: unset under cfg!(test) the resolver answers a path that does
    // not exist and whose text names the remedy; AC2: a declared path
    // passes through unchanged.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var_os("FNO_BIN");
    std::env::remove_var("FNO_BIN");
    let resolved = fno_bin();
    // The declared leg: the resolver answers the string, it never stats
    // it, so a tempdir path proves pass-through.
    let dir = tempfile::tempdir().unwrap();
    let declared = std::ffi::OsString::from(dir.path().join("fno"));
    std::env::set_var("FNO_BIN", &declared);
    let declared_resolved = fno_bin();
    match prior {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    assert_ne!(resolved, "fno");
    assert!(!std::path::Path::new(&resolved).exists());
    assert!(resolved.to_string_lossy().contains("FNO_BIN"));
    assert_eq!(declared_resolved, declared);
}

#[test]
fn the_sibling_fno_beats_the_bare_path_name() {
    // A task PATH once put the uv venv first, so bare `fno` answered as
    // fno-py and refused doctor commands, and the gate wrote no grade.
    // The sibling leg rides the complete install (fno and fno-agent in
    // one bin dir). A dropped or deordered leg fails here instead of as
    // a gate with no grade.
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("fno-agent");
    std::fs::write(&exe, b"").unwrap();
    // No sibling: the leg yields, and the chain falls to the bare name.
    assert_eq!(binary_beside(&exe, "fno"), None);
    // The complete install ships fno beside fno-agent in one bin dir,
    // and a file that cannot run is no front door: the leg yields on it
    // too, and only an executable sibling answers.
    let sibling = dir.path().join("fno");
    std::fs::write(&sibling, b"").unwrap();
    assert_eq!(binary_beside(&exe, "fno"), None);
    let sibling = crate::write_exec_stub(dir.path(), "fno", "#!/bin/sh\n");
    assert_eq!(binary_beside(&exe, "fno"), Some(sibling));
}
