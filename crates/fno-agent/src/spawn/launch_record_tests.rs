use super::*;
use crate::graph_store;

#[test]
fn reads_and_help_are_not_launches() {
    for cmd in [
        "claude --version",
        "claude --bg --help",
        "grep -n 'claude --bg' notes.md",
        "cat > notes.md <<'EOF'\nclaude --bg -n w run it\nEOF",
        "codex exec resume abc",
        "codex --help",
        "opencode",
        "echo pi",
        // AC6: a resume is a rejoin, not a launch; the subcommand table too.
        "codex resume 0197abcd-1234-7abc-9def-0123456789ab --remote unix://run.sock",
        // The resume builder emits global options before the subcommand; the
        // subcommand is still the first positional, past flags and values.
        "codex --dangerously-bypass-hook-trust --cd /w resume 0197abcd-1234-7abc-9def-0123456789ab",
        "codex app-server daemon start",
        "codex thread list",
        "codex login",
        "codex",
        "CODEX_HOME=/tmp/h codex plugin list",
        "codex --enable hooks --remote unix://run.sock plugin list --json",
        "codex help remote-control",
        "codex queue 0197abcd hello",
        "codex agents",
        "codex e resume abc",
        "opencode models",
        "opencode --log-level debug session list",
        "pi list",
        "gemini mcp list",
        "grok models",
        "agy plugin install /w",
        "cursor-agent status",
        "zcode doctor",
        "muse auth",
        "muse resume --last",
    ] {
        assert!(parse_command(cmd, "/repo").is_empty(), "{cmd}");
    }
    for cmd in [
        "codex \"plugin list\"",
        "codex -p work review",
        "codex fork --last",
        "codex e go",
        "opencode run models",
        "opencode \"list models\"",
        "gemini -p models",
        "gemini -i mcp",
        "grok agent stdio",
        "muse exec go",
        "zcode --prompt=go --output-format stream-json",
        "grok wrap make",
    ] {
        assert_eq!(parse_command(cmd, "/repo").len(), 1, "{cmd}");
    }
}

/// A dispatcher with no Bash hook writes the same record a hook would, slot
/// included, and the child claims it.
#[test]
fn a_dispatcher_writes_a_record_the_child_claims() {
    for (explicit, parent_harness, parent_nodes, expected, basis) in [
        (
            Some("x-ab12"),
            "claude",
            vec!["x-bb22"],
            Some("x-ab12"),
            None,
        ),
        (
            None,
            "claude",
            vec!["x-bb22"],
            Some("x-bb22"),
            Some("parent"),
        ),
        (None, "codex", vec!["x-bb22"], None, None),
        (None, "claude", vec!["x-bb22", "x-cc33"], None, None),
    ] {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().to_string_lossy().into_owned();
        let entries: Vec<_> = parent_nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                serde_json::json!({"name": format!("parent-{i}"), "cwd": cwd, "harness": parent_harness,
                "harness_session_id": "lead-9", "node": node, "status": "live"})
            })
            .collect();
        std::fs::write(
            home.path().join("registry.json"),
            serde_json::json!({
                "schema_version": 1, "entries": entries
            })
            .to_string(),
        )
        .unwrap();
        let graph = home.path().join("graph.json");
        let nodes: Vec<_> = ["x-ab12", "x-bb22", "x-cc33"]
            .into_iter()
            .map(|id| {
                serde_json::json!({"id": id, "slug": id, "title": id, "type": "feature",
                "status": "in_progress", "priority": "p2", "domain": "code",
                "created_at": "2026-10-09T00:00:00+00:00"})
            })
            .collect();
        graph_store::seed_rows(&graph, &nodes).unwrap();
        write_record(
            home.path(),
            Launch {
                harness: "claude".into(),
                resume: None,
                name: Some("w9".into()),
                node: explicit.map(str::to_string),
                slot: Some("g2".into()),
                provider: None,
                model: None,
                cwd: cwd.clone(),
            },
            "lead-9",
            Some("claude"),
            &cwd,
            1_000_000,
        )
        .unwrap();
        let got = claim_and_stamp(
            home.path(),
            &graph,
            &child("c-9", "claude", &cwd, Some("w9"), 1_001_000),
        )
        .unwrap();
        assert_eq!(got.launch.slot.as_deref(), Some("g2"));
        assert_eq!(got.launch.node.as_deref(), expected);
        assert_eq!(
            serde_json::to_value(&got)
                .unwrap()
                .get("node_basis")
                .and_then(|v| v.as_str()),
            basis
        );
        assert_eq!(got.launcher_session, "lead-9");
        for row in graph_store::read_rows(&graph).unwrap() {
            let dispatched =
                explicit.is_some_and(|node| row.get("id").and_then(Value::as_str) == Some(node));
            assert_eq!(
                row.get("spawned_by_session").and_then(Value::as_str),
                dispatched.then_some("lead-9"),
                "{row}"
            );
        }
    }
}

fn child(sid: &str, harness: &str, cwd: &str, name: Option<&str>, at: i64) -> Child {
    Child {
        harness: harness.into(),
        session_id: sid.into(),
        cwd: cwd.into(),
        name: name.map(str::to_string),
        started_at_ms: at,
        job_short: None,
    }
}

#[test]
fn ambiguous_unattributed_and_stale_records_claim_nothing() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    record_command(
        home.path(),
        "codex exec a",
        &cwd,
        Some("lead-1"),
        None,
        1_000_000,
    )
    .unwrap();
    record_command(
        home.path(),
        "codex exec b",
        &cwd,
        Some("lead-1"),
        None,
        1_000_001,
    )
    .unwrap();
    assert!(claim(home.path(), &child("c-1", "codex", &cwd, None, 1_002_000)).is_none());
    assert_eq!(
        std::fs::read_dir(home.path().join("launches/pending"))
            .unwrap()
            .count(),
        2
    );
    // No launcher session writes nothing; a record past the window is
    // never claimed.
    assert_eq!(
        record_command(home.path(), "claude --bg x", &cwd, None, None, 1).unwrap(),
        0
    );
    record_command(
        home.path(),
        "claude --bg -n w x",
        &cwd,
        Some("l"),
        None,
        1_000_000,
    )
    .unwrap();
    let late = 1_000_000 + WINDOW_MS + 1;
    assert!(claim(home.path(), &child("c", "claude", &cwd, Some("w"), late)).is_none());
}

#[test]
fn the_first_launch_edge_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let rows = serde_json::json!([
        {"id": "x-ab12", "slug": "ab", "title": "AB", "type": "feature", "status": "idea",
         "priority": "p2", "domain": "code", "created_at": "2026-10-09T00:00:00+00:00"}
    ]);
    graph_store::seed_rows(&graph, rows.as_array().unwrap()).unwrap();
    assert_eq!(
        stamp_node(&graph, "x-ab12", "lead-1", Some("claude"), Some("/repo")).unwrap(),
        Stamp::Wrote
    );
    assert_eq!(
        stamp_node(&graph, "x-ab12", "lead-2", Some("codex"), None).unwrap(),
        Stamp::Kept("lead-1".into())
    );
    assert_eq!(
        stamp_node(&graph, "x-none", "lead-1", None, None).unwrap(),
        Stamp::NoNode
    );
    let back = graph_store::read_rows(&graph).unwrap();
    let row = back.iter().find(|r| r["id"] == "x-ab12").unwrap();
    assert_eq!(row["spawned_by_session"], "lead-1");
    assert_eq!(row["spawned_by_cwd"], "/repo");
}

/// The hand-typed revive that crossed two rows: an unnamed `--bg --resume`
/// of a session still running.
#[test]
fn an_unnamed_claude_bg_line_warns_and_proceeds() {
    let line = "cd /w/fb-9b9b && claude --bg --model opus \"Lead Hope: go\"";
    let launches = parse_command(line, "/repo");
    assert!(claude_bg_refusal(&launches, |_| false).is_none());
    match unnamed_claude_bg(line, &launches) {
        Some(UnnamedBg::Rewrite { command, name }) => {
            assert_eq!(name, "fb-9b9b");
            assert!(
                command.contains("claude --bg --name fb-9b9b --model opus"),
                "{command}"
            );
        }
        other => panic!("expected a rewrite, got {other:?}"),
    }
    // A hidden directory's name loses its leading `-`, so it is no flag.
    let hidden = "cd /u/.fno && claude --bg go";
    let at_hidden = parse_command(hidden, "/repo");
    match unnamed_claude_bg(hidden, &at_hidden) {
        Some(UnnamedBg::Rewrite { name, .. }) => assert_eq!(name, "fno"),
        other => panic!("expected a rewrite, got {other:?}"),
    }
    let two = "claude --bg a & claude --bg b";
    let both = parse_command(two, "/repo");
    assert!(matches!(
        unnamed_claude_bg(two, &both),
        Some(UnnamedBg::Warn(_))
    ));
    let named = parse_command("claude --bg --name w go", "/repo");
    assert_eq!(unnamed_claude_bg("claude --bg --name w go", &named), None);
}

#[test]
fn a_forking_claude_bg_line_is_refused() {
    let line = "cd /w/fb-9b9b && claude --bg --resume 58b9fbe4-b512 --model opus \"Lead Hope: go\"";
    let launches = parse_command(line, "/repo");
    assert_eq!(launches[0].resume.as_deref(), Some("58b9fbe4-b512"));
    // The daemon-hosted session is in claude's listing only, and the line
    // names a prefix of its id longer than the short id.
    let mut row = crate::claude_roster::ClaudeAgentRow::new("58b9fbe4", Some("working"));
    row.session_id = Some("58b9fbe4-b512-4d4c-87ef-2015ac6e5b13".into());
    let roster = crate::claude_roster::ClaudeAgentsSnapshot::known(vec![row]);
    let forks = claude_bg_refusal(&launches, |id| roster.holds_session(id)).unwrap();
    assert!(forks.contains("still running"), "{forks}");
    assert!(claude_bg_refusal(&launches, |_| false).is_none());
    // A named resume of a stopped session passes, and so does a bare `-r`
    // picker, which names no id.
    for ok in [
        "claude --bg --name t-fb-9b9b --resume 58b9fbe4-b512 go",
        "claude --bg -r -n w",
    ] {
        let launches = parse_command(ok, "/repo");
        assert!(claude_bg_refusal(&launches, |_| false).is_none(), "{ok}");
    }
}

/// The launcher amends the pending record with the launch's own
/// head (the short claude printed), and the amended record binds only to
/// the session that head names. A bystander session in the same cwd - or a
/// child carrying the worker's inherited name - claims nothing, and the
/// record stays pending for the launch's own session.
#[test]
fn an_amended_record_binds_only_the_launched_session() {
    let seed = |home: &tempfile::TempDir, cwd: &str| {
        write_record(
            home.path(),
            Launch {
                harness: "claude".into(),
                resume: None,
                name: Some("w-bg".into()),
                node: None,
                slot: None,
                provider: None,
                model: None,
                cwd: cwd.to_string(),
            },
            "lead-1",
            Some("claude"),
            cwd,
            1_000_000,
        )
        .unwrap();
        assert!(amend_launch_short_id(home.path(), "w-bg", "2ee23622"));
    };
    // The launch's own session claims; the claim records its id.
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    seed(&home, &cwd);
    let own = child(
        "2ee23622-0000-4000-8000-00000000000a",
        "claude",
        &cwd,
        Some("w-bg"),
        1_001_000,
    );
    let got = claim(home.path(), &own).expect("the launched session claims");
    assert_eq!(got.child_session.as_deref(), Some(own.session_id.as_str()));
    // A bystander with a different head, even carrying the worker's name,
    // cannot claim, and the record stays pending.
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    seed(&home, &cwd);
    let bystander = child(
        "6611e61e-0000-4000-8000-00000000000b",
        "claude",
        &cwd,
        Some("w-bg"),
        1_001_000,
    );
    assert!(claim(home.path(), &bystander).is_none());
    assert_eq!(
        pending_dir(home.path()).read_dir().unwrap().count(),
        1,
        "the record stays pending"
    );
}

/// The session head names the launch outright, so a child that reports no
/// name yet (the title lands after the first turn) or a stale one still
/// claims the record its own head amended. Without the claim the handover
/// window has no launch record to join, and the worker is refused its own
/// claim.
#[test]
fn an_amended_record_binds_by_head_whatever_name_the_child_reports() {
    for reported in [None, Some("a-stale-label")] {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().to_string_lossy().into_owned();
        write_record(
            home.path(),
            Launch {
                harness: "claude".into(),
                resume: None,
                name: Some("w-bg".into()),
                node: Some("x-ab12".into()),
                slot: None,
                provider: None,
                model: None,
                cwd: cwd.clone(),
            },
            "lead-1",
            Some("claude"),
            &cwd,
            1_000_000,
        )
        .unwrap();
        assert!(amend_launch_short_id(home.path(), "w-bg", "2ee23622"));
        let own = child(
            "2ee23622-0000-4000-8000-00000000000a",
            "claude",
            &cwd,
            reported,
            1_001_000,
        );
        let got = claim(home.path(), &own).expect("the head names the launch");
        assert_eq!(got.launch.node.as_deref(), Some("x-ab12"), "{reported:?}");
        assert_eq!(got.child_session.as_deref(), Some(own.session_id.as_str()));
    }
}

/// Two spawns from one shell in one cwd, seconds apart: every child claims
/// its own record, whichever child reports first and whatever name it has
/// reported by then.
#[test]
fn back_to_back_spawns_each_claim_their_own_record() {
    for (first_name, second_name) in [
        (Some("w-a"), Some("w-b")),
        (None, None),
        (Some("w-a"), None),
        (None, Some("w-b")),
    ] {
        for second_reports_first in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let cwd = home.path().to_string_lossy().into_owned();
            for (i, (name, node)) in [("w-a", "x-aaaa"), ("w-b", "x-bbbb")].iter().enumerate() {
                write_record(
                    home.path(),
                    Launch {
                        harness: "claude".into(),
                        resume: None,
                        name: Some((*name).into()),
                        node: Some((*node).into()),
                        slot: None,
                        provider: None,
                        model: None,
                        cwd: cwd.clone(),
                    },
                    "lead-1",
                    Some("claude"),
                    &cwd,
                    1_000_000 + 14_000 * i as i64,
                )
                .unwrap();
            }
            // Each launcher amends its record with the head claude printed.
            assert!(amend_launch_short_id(home.path(), "w-a", "aaaa1111"));
            assert!(amend_launch_short_id(home.path(), "w-b", "bbbb2222"));
            let a = child(
                "aaaa1111-0000-4000-8000-00000000000a",
                "claude",
                &cwd,
                first_name,
                1_020_000,
            );
            let b = child(
                "bbbb2222-0000-4000-8000-00000000000b",
                "claude",
                &cwd,
                second_name,
                1_021_000,
            );
            let (one, two) = if second_reports_first {
                (&b, &a)
            } else {
                (&a, &b)
            };
            let got_one = claim(home.path(), one).expect("first reporter claims");
            let got_two = claim(home.path(), two).expect("second reporter claims");
            let (got_a, got_b) = if second_reports_first {
                (got_two, got_one)
            } else {
                (got_one, got_two)
            };
            assert_eq!(got_a.launch.node.as_deref(), Some("x-aaaa"));
            assert_eq!(got_b.launch.node.as_deref(), Some("x-bbbb"));
        }
    }
}

/// A claude bg child whose own job head disagrees with its reported
/// session head carries a leaked marker (the daemon and its spare pass a
/// dead worker's env down the process tree). It claims nothing - not the
/// amended record, not an unamended one its inherited name matches - and a
/// clean child whose heads agree still claims.
#[test]
fn a_claude_child_whose_job_head_disagrees_claims_nothing() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    write_record(
        home.path(),
        Launch {
            harness: "claude".into(),
            resume: None,
            name: Some("w-bg".into()),
            node: None,
            slot: None,
            provider: None,
            model: None,
            cwd: cwd.clone(),
        },
        "lead-1",
        Some("claude"),
        &cwd,
        1_000_000,
    )
    .unwrap();
    let mut polluted = child(
        "6611e61e-0000-4000-8000-00000000000b",
        "claude",
        &cwd,
        Some("w-bg"),
        1_001_000,
    );
    polluted.job_short = Some("8a6d6680".into());
    assert!(claim(home.path(), &polluted).is_none());
    assert_eq!(
        pending_dir(home.path()).read_dir().unwrap().count(),
        1,
        "the record stays pending"
    );
    // The clean worker (its job head names its own session) claims the same
    // record on the next report.
    let mut clean = child(
        "8a6d6680-0000-4000-8000-00000000000c",
        "claude",
        &cwd,
        Some("w-bg"),
        1_002_000,
    );
    clean.job_short = Some("8a6d6680".into());
    assert!(claim(home.path(), &clean).is_some());
}

/// A real `--dry-run` argument seats nothing, so the hook writes no record:
/// no false stalled mail at the 4-minute deadline, no phantom gate seat or
/// lane hold. A prompt that merely contains the characters `--dry-run` is a
/// real spawn and stays watched: after the `--` fence, inside a quoted
/// prompt, an unquoted `$(cat file)`, and the `=false` form all still parse
/// as launches.
#[test]
fn a_dry_run_spawn_writes_no_record_but_a_prompt_with_the_characters_does() {
    for cmd in [
        "fno agent spawn --dry-run do the thing",
        "fno agent spawn --dry-run=true do the thing",
        "fno agent spawn --node x-ab12 --dry-run do the thing",
    ] {
        assert!(
            parse_command(cmd, "/repo").is_empty(),
            "{cmd}: a dry run must write no record"
        );
    }
    for cmd in [
        "fno agent spawn -- --dry-run",
        "fno agent spawn \"run --dry-run and report\"",
        "fno agent spawn $(cat prompt.txt)",
        "fno agent spawn --dry-run=false do the thing",
        "fno agent spawn --name --dry-run --node x-ab12 go",
        // --plan is a client value flag this file's table lacks; the
        // client eats "--dry-run" as its plan value, so the spawn is real.
        "fno agent spawn --plan --dry-run x",
    ] {
        let launches = parse_command(cmd, "/repo");
        assert_eq!(
            launches.len(),
            1,
            "{cmd}: not a dry run; the spawn must stay watched"
        );
    }
}
