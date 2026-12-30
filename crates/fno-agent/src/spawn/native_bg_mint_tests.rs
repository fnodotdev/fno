use super::*;
use crate::claude_roster::ClaudeAgentRow;

fn sandbox<R>(f: impl FnOnce(&crate::paths::AgentsHome) -> R) -> R {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::TempDir::new().unwrap();
    let saved_home = std::env::var_os("HOME");
    let saved_agents = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("HOME", tmp.path());
    let agents = tmp.path().join("agents-home");
    std::fs::create_dir_all(&agents).unwrap();
    std::env::set_var("FNO_AGENT_HOME", &agents);
    let home = crate::paths::AgentsHome::from_env();
    // The fixture sessions carry a law trigger (D2402); the bare-word
    // and no-marker sides live in `unjoined_listing_row_mints_nothing`
    // and `bare_word_marker_mints_nothing`.
    for sid in [
        "492ccda4-63ff-4736-a02a-8818f63c8b46",
        "aaaaaaaa-0000-0000-0000-000000000001",
    ] {
        crate::join_marker::write_marker(home.root(), "claude", sid, "skill:review").unwrap();
    }
    let out = f(&home);
    match saved_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    match saved_agents {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    out
}

fn listing_row(name: &str, state: &str) -> ClaudeAgentRow {
    let mut row = ClaudeAgentRow::new("492ccda4", Some(state));
    row.session_id = Some("492ccda4-63ff-4736-a02a-8818f63c8b46".into());
    row.name = Some(name.into());
    row.cwd = Some("/tmp/proj".into());
    row.pid = Some(1895);
    row
}

fn emitter(home: &crate::paths::AgentsHome) -> EventEmitter {
    EventEmitter::new(home.events_jsonl(), "daemon")
}

#[test]
fn mint_creates_row_for_absent_listing_row() {
    sandbox(|home| {
        let snapshot = ClaudeAgentsSnapshot::known(vec![listing_row("tui-build", "working")]);
        let em = emitter(home);
        let minted = mint_missing_native_bg(home, &snapshot, &em);
        assert_eq!(minted, 1);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        assert_eq!(registry.entries.len(), 1);
        let e = &registry.entries[0];
        assert_eq!(e.name, "tui-build");
        assert_eq!(e.origin.as_deref(), Some("adopted"));
        assert_eq!(e.substrate.as_deref(), Some("native-bg"));
        assert_eq!(e.harness_name(), "claude");
        assert_eq!(e.status, AgentStatus::Live);
        assert_eq!(e.pid, None, "a listing pid never seeds an adopted row");
        assert_eq!(e.cwd, "/tmp/proj");
        assert_eq!(
            e.claude_session_uuid.as_deref(),
            Some("492ccda4-63ff-4736-a02a-8818f63c8b46")
        );
        assert_eq!(e.start_source.as_deref(), Some(START_SOURCE));
        assert!(!e.created_at.is_empty(), "a birth dates itself");
        let prompt = "Fix the login bug: see /tmp/x.log, then run ALL the tests please now ok";
        let slug = listing_name_slug(prompt);
        assert_eq!(slug, "fix-the-login-bug-see-tmp-x.log-then-run-all-the");
        assert!(slug.len() <= 48);
    });
}

fn claim_record(home: &crate::paths::AgentsHome, sid: &str) {
    let dir = home.root().join("launches").join("claimed");
    std::fs::create_dir_all(&dir).unwrap();
    let record = json!({
        "harness": "claude", "name": "t-xaaaa-glm", "node": "x-aaaa", "cwd": "/tmp/proj",
        "launcher_session": "d7031e2c", "launcher_harness": "claude",
        "launched_at_ms": 0, "child_session": sid, "provider": "zai",
    });
    std::fs::write(dir.join(format!("{sid}.json")), record.to_string()).unwrap();
}

/// A claimed launch record names the spawner and the lane at birth, even
/// for a session that never joined, and a row born before its record was
/// read takes the parent and leaves the default lane on the next beat.
#[test]
fn a_claimed_launch_record_parents_the_row() {
    sandbox(|home| {
        let sid = "bbbbbbbb-0000-0000-0000-000000000002";
        let mut child = listing_row("prompt words", "working");
        child.session_id = Some(sid.into());
        child.short_id = "bbbbbbbb".into();
        claim_record(home, sid);
        let em = emitter(home);
        let snapshot =
            ClaudeAgentsSnapshot::known(vec![child, listing_row("tui-build", "working")]);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 2);
        claim_record(home, "492ccda4-63ff-4736-a02a-8818f63c8b46");
        mint_missing_native_bg(home, &snapshot, &em);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        for e in &registry.entries {
            assert_eq!(e.origin.as_deref(), Some("spawn"), "{}", e.name);
            assert_eq!(
                e.spawned_by_session.as_deref(),
                Some("d7031e2c"),
                "{}",
                e.name
            );
            assert_eq!(e.node.as_deref(), Some("x-aaaa"), "{}", e.name);
            assert_eq!(e.provider.as_deref(), Some("zai"), "{}", e.name);
            assert_eq!(e.substrate.as_deref(), Some("thread"), "{}", e.name);
        }
        assert!(registry.entries.iter().any(|e| e.name == "t-xaaaa-glm"));

        // The mail-hold register can write the child's row before any
        // beat mints it: no origin, no substrate, no parent. The claimed
        // record still parents it, so the reaper's spawn pipeline sees it.
        // A self-registered row no record names is the user's own and
        // stays unproven. Each takes a name from its record or listing;
        // a row nothing names keeps its short id.
        let raced = "cccccccc-0000-0000-0000-000000000003";
        let own = "dddddddd-0000-0000-0000-000000000004";
        let bare = "eeeeeeee-0000-0000-0000-000000000005";
        // The spawn door can also birth the row first, parent already named:
        // no lane, no transport key. The record still seats it as a thread.
        let doored = "ffffffff-0000-0000-0000-000000000006";
        claim_record(home, raced);
        claim_record(home, doored);
        crate::state::update_registry(&home.registry_json(), |r| {
            r.entries.push(RegistryEntry {
                name: "doored".to_string(),
                harness: Some("claude".into()),
                origin: Some("spawn".into()),
                short_id: String::new(),
                ..RegistryEntry::new(
                    Some(doored.to_string()),
                    Lineage::captured((Some("d7031e2c".to_string()), None, None)),
                )
            });
            for sid in [raced, own, bare] {
                r.entries.push(RegistryEntry {
                    name: sid[..8].to_string(),
                    harness: Some("claude".into()),
                    ..RegistryEntry::new(
                        Some(sid.to_string()),
                        Lineage::unproven("mail-hold register"),
                    )
                });
            }
        })
        .unwrap();
        let mut own_listed = ClaudeAgentRow::new("dddddddd", Some("working"));
        own_listed.session_id = Some(own.into());
        own_listed.name = Some("Greeting checkout status".into());
        let snapshot =
            ClaudeAgentsSnapshot::known(vec![listing_row("tui-build", "working"), own_listed]);
        mint_missing_native_bg(home, &snapshot, &em);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        let row = |sid: &str| {
            registry
                .entries
                .iter()
                .find(|e| e.harness_session_id.as_deref() == Some(sid))
                .unwrap()
        };
        assert_eq!(row(raced).origin.as_deref(), Some("spawn"));
        assert_eq!(row(raced).spawned_by_session.as_deref(), Some("d7031e2c"));
        assert_eq!(row(raced).node.as_deref(), Some("x-aaaa"));
        assert_eq!(row(raced).substrate.as_deref(), Some("thread"));
        assert_eq!(row(raced).short_id, "cccccccc");
        assert_eq!(row(doored).substrate.as_deref(), Some("thread"));
        assert_eq!(row(doored).short_id, "ffffffff");
        assert_eq!(row(own).substrate, None);
        assert_eq!(row(own).origin, None);
        assert_eq!(row(own).spawned_by_session, None);
        assert_eq!(row(raced).name, "t-xaaaa-glm-2");
        assert_eq!(row(own).name, "greeting-checkout-status");
        assert_eq!(row(own).aliases, ["dddddddd"]);
        assert_eq!(row(bare).name, "eeeeeeee");
        assert!(named_by_short_id("t-eeeeeeee", bare));
        assert!(named_by_short_id("eeeeeeee-3", bare));
        assert!(!named_by_short_id("eeeeeeee-fix", bare));
    });
}

#[test]
fn unjoined_listing_row_mints_nothing() {
    sandbox(|home| {
        let mut row = listing_row("hand-bg", "working");
        row.session_id = Some("bbbbbbbb-0000-0000-0000-000000000002".into());
        row.short_id = "bbbbbbbb".into();
        let snapshot = ClaudeAgentsSnapshot::known(vec![row]);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &emitter(home)), 0);
    });
}

/// A bare-command marker is not a law cause: the listing row stays
/// unadopted even though the session joined fno (user law D2402).
#[test]
fn bare_word_marker_mints_nothing() {
    sandbox(|home| {
        crate::join_marker::write_marker(
            home.root(),
            "claude",
            "cccccccc-0000-0000-0000-000000000003",
            "command",
        )
        .unwrap();
        let mut row = listing_row("discussion-bg", "working");
        row.session_id = Some("cccccccc-0000-0000-0000-000000000003".into());
        row.short_id = "cccccccc".into();
        let snapshot = ClaudeAgentsSnapshot::known(vec![row]);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &emitter(home)), 0);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        assert_eq!(registry.entries.len(), 0);
    });
}

#[test]
fn mint_is_idempotent_across_beats() {
    sandbox(|home| {
        let snapshot = ClaudeAgentsSnapshot::known(vec![listing_row("tui-build", "working")]);
        let em = emitter(home);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 1);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 0);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        assert_eq!(registry.entries.len(), 1);
    });
}

fn write_transcript(dir: &Path, uuid: &str, lines: &[String]) -> PathBuf {
    let slug = "-tmp-proj";
    let project = dir.join(slug);
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{uuid}.jsonl"));
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

fn transcript_facts_from_path(path: &Path) -> (Option<String>, Option<String>) {
    transcript_facts(Some(path))
}

#[test]
fn first_prompt_node_id_reads_the_launch_prompt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let path = write_transcript(
        tmp.path(),
        "492ccda4-63ff-4736-a02a-8818f63c8b46",
        &[
            json!({"type":"user","message":{"content":"/fno:target x-deadbeef"}}).to_string(),
            json!({"type":"assistant","message":{"model":"claude-opus-4-6"}}).to_string(),
        ],
    );
    let (node, model) = transcript_facts_from_path(&path);
    assert_eq!(node.as_deref(), Some("x-deadbeef"));
    assert_eq!(model, Some("claude-opus-4-6".to_string()));
    // A LATER user turn naming another node is conversation, not the
    // launch prompt: the first entry owns the attribution.
    let two = write_transcript(
        tmp.path(),
        "eeeeeeee-63ff-4736-a02a-8818f63c8b46",
        &[
            json!({"type":"user","message":{"content":"look at x-feedface later"}}).to_string(),
            json!({"type":"assistant","message":{"model":"m"}}).to_string(),
            json!({"type":"user","message":{"content":"now do x-deadbeef"}}).to_string(),
        ],
    );
    let (node, _) = transcript_facts_from_path(&two);
    assert_eq!(node, Some("x-feedface".to_string()));
    // No user entry: both stay absent, never guessed.
    let bare = write_transcript(
        tmp.path(),
        "ffffffff-63ff-4736-a02a-8818f63c8b46",
        &[json!({"type":"assistant","message":{"model":"m"}}).to_string()],
    );
    let (node, _) = transcript_facts_from_path(&bare);
    assert_eq!(node, None);
}

#[test]
fn account_row_transcript_reads_the_account_root() {
    sandbox(|home| {
        let em = emitter(home);
        // The account root, wired through the fno accounts config, holds
        // the transcript; the ambient HOME has none. A config dir
        // mirrors ~/.claude, so the transcript sits under projects/.
        let root = tempfile::TempDir::new().unwrap();
        let uuid = "492ccda4-63ff-4736-a02a-8818f63c8b46";
        write_transcript(
            &root.path().join("projects"),
            uuid,
            &[json!({"type":"user","message":{"content":"/fno:target x-deadbeef"}}).to_string()],
        );
        let accounts_dir = home
            .registry_json()
            .parent()
            .and_then(|p| p.parent())
            .unwrap()
            .join(".fno");
        std::fs::create_dir_all(&accounts_dir).unwrap();
        std::fs::write(
            accounts_dir.join("config.toml"),
            format!(
                "[[accounts.records]]\nid = \"test-acct-x53a4\"\nconfig_dir = \"{}\"\n",
                root.path().display()
            ),
        )
        .unwrap();
        let mut row = listing_row("acct-build", "working");
        row.account = Some("test-acct-x53a4".into());
        let snapshot = ClaudeAgentsSnapshot::known(vec![row]);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 1);
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        assert_eq!(registry.entries[0].node.as_deref(), Some("x-deadbeef"));
    });
}

#[test]
fn backfill_fills_node_on_a_later_beat() {
    sandbox(|home| {
        let em = emitter(home);
        let snapshot = ClaudeAgentsSnapshot::known(vec![listing_row("tui-build", "working")]);
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 1);
        // The beat raced the transcript: the row was born nodeless. A
        // later transcript now names the node.
        let tmp = tempfile::TempDir::new().unwrap();
        write_transcript(
            tmp.path(),
            "492ccda4-63ff-4736-a02a-8818f63c8b46",
            &[json!({"type":"user","message":{"content":"/fno:target x-feedface"}}).to_string()],
        );
        let saved = std::env::var_os("FNO_CLAUDE_PROJECTS_DIR");
        std::env::set_var("FNO_CLAUDE_PROJECTS_DIR", tmp.path());
        assert_eq!(mint_missing_native_bg(home, &snapshot, &em), 0);
        std::env::remove_var("FNO_CLAUDE_PROJECTS_DIR");
        let registry = crate::daemon::load_registry_asserted(&home.registry_json()).unwrap();
        assert_eq!(registry.entries.len(), 1);
        assert_eq!(registry.entries[0].node.as_deref(), Some("x-feedface"));
        let basis = registry
            .entries
            .first()
            .and_then(|e| e.node_basis.as_deref());
        assert_eq!(basis, Some("first-turn"));
        match saved {
            Some(v) => std::env::set_var("FNO_CLAUDE_PROJECTS_DIR", v),
            None => {}
        }
    });
}

#[test]
fn a_routed_launch_record_stamps_the_request_before_the_transcript_speaks() {
    let record: crate::launch_record::Record = serde_json::from_value(serde_json::json!({
        "harness": "claude", "cwd": "/tmp/proj", "provider": "babyspark",
        "model": "qwen4-35b-a3b-infernix",
        "launcher_session": "31be8129-beea-4a7d-95fa-3dd95f3ccf47", "launched_at_ms": 1,
    }))
    .unwrap();
    let row = prepare_row(
        &listing_row("t-short-host", "working"),
        "492ccda4-63ff-4736-a02a-8818f63c8b46",
        None,
        None,
        None,
        Some(&record),
    );
    assert_eq!(row.provider.as_deref(), Some("babyspark"));
    assert_eq!(row.requested_provider.as_deref(), Some("babyspark"));
    assert_eq!(
        row.requested_model.as_deref(),
        Some("qwen4-35b-a3b-infernix")
    );
    assert_eq!(row.model.as_deref(), Some("qwen4-35b-a3b-infernix"));
    assert_eq!(row.model_basis.as_deref(), Some("requested"));
}

#[test]
fn a_listing_pair_restores_the_job_id_and_transcript() {
    sandbox(|home| {
        let session = "9dd72851-aab5-4517-9cbc-a1f2e62017f4";
        let projects = crate::claude_roster::config_dir()
            .join("projects")
            .join("kept-job");
        std::fs::create_dir_all(&projects).unwrap();
        let transcript = projects.join(format!("{session}.jsonl"));
        std::fs::write(&transcript, "").unwrap();
        crate::state::update_registry(&home.registry_json(), |reg| {
            reg.entries.push(RegistryEntry {
                name: "arlo".into(),
                short_id: "9dd72851".into(),
                harness: Some("claude".into()),
                harness_session_id: Some(session.into()),
                transcript_path: Some("/old/436aaa74.jsonl".into()),
                ..Default::default()
            });
        })
        .unwrap();
        let mut job = ClaudeAgentRow::new("436aaa74", Some("working"));
        job.session_id = Some(session.into());
        job.pid = Some(30062);
        assert_eq!(
            mint_missing_native_bg(
                home,
                &ClaudeAgentsSnapshot::known(vec![job]),
                &emitter(home)
            ),
            0
        );
        let reg = crate::state::load_registry(&home.registry_json()).unwrap();
        assert_eq!(reg.entries.len(), 1);
        assert_eq!(reg.entries.first().unwrap().short_id, "436aaa74");
        assert_eq!(reg.entries.first().unwrap().pid, Some(30062));
        assert_eq!(
            reg.entries.first().unwrap().transcript_path.as_deref(),
            transcript.to_str()
        );
    });
}
