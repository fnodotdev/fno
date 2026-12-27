//! Pins that need both crates in one link. fno depends on the fno-agent
//! library, and several rules exist as deliberate twin copies across the
//! two: the vendored mirrors predate the edge and retire as their callers
//! fold into one binary. Each test here holds one twin pair together and
//! deletes with it.

use std::path::PathBuf;

#[test]
fn the_keeper_protocol_version_is_one_number_in_both_crates() {
    assert_eq!(
        fno::pty::KEEPER_PROTOCOL_VERSION,
        fno_agent::runtime::pane_keeper::PROTOCOL_VERSION,
        "the mux and the keeper disagree on the frame protocol version; \
         one side speaks a version the other refuses"
    );
}

#[test]
fn the_mux_thread_exits_are_one_table_in_both_crates() {
    assert_eq!(
        fno_agent::runtime::attach::MUX_THREAD_NO_SERVER,
        fno::mux_cli::EXIT_NO_SERVER
    );
    assert_eq!(
        fno_agent::runtime::attach::MUX_THREAD_USAGE,
        fno::mux_cli::EXIT_USAGE
    );
    assert_eq!(
        fno_agent::runtime::attach::MUX_THREAD_UNANSWERED,
        fno::mux_cli::EXIT_CONTROL_UNANSWERED
    );
}

#[test]
fn the_vendored_served_liveness_rule_matches_the_fno_module() {
    // The parity guard that lets the daemon's mirror exist: the constants
    // and the observable rule must match the fno crate's module exactly.
    const NOW: u64 = 1_800_000_000;
    use fno::served_liveness as theirs;
    use fno_agent::runtime::served_liveness as ours;
    assert_eq!(
        ours::SERVED_LIVENESS_CADENCE,
        theirs::SERVED_LIVENESS_CADENCE
    );
    assert_eq!(
        ours::SERVED_LIVENESS_MAX_AGE_SECS,
        theirs::SERVED_LIVENESS_MAX_AGE_SECS
    );
    let word = Some("alive");
    for measured in [Some(NOW - 90), Some(NOW - 121), None] {
        assert_eq!(
            ours::served_liveness_word(word, measured, NOW),
            theirs::served_liveness_word(word, measured, NOW),
            "word gate disagrees at {measured:?}"
        );
        assert_eq!(
            ours::served_liveness_basis(word, measured, NOW),
            theirs::served_liveness_basis(word, measured, NOW),
            "basis disagrees at {measured:?}"
        );
    }
    // No measured input, however broken, reads null or
    // the stale verdict - both mirrors answer `unknown`.
    for (word, measured) in [
        (Some("alive"), Some(NOW - 121)),
        (Some("dead"), Some(NOW - 121)),
        (Some("alive"), None),
        (None, Some(NOW - 10)),
        (None, None),
    ] {
        assert_eq!(
            ours::served_liveness_word(word, measured, NOW),
            "unknown",
            "word={word:?} measured={measured:?}"
        );
    }
}

#[test]
fn the_vendored_build_drift_rule_matches_the_fno_module() {
    // crates/fno's install build_drift rule is vendored into the runtime as
    // runtime::drift: both copies must return the same verdict for the
    // same inputs, so the daemon and the mux server can never disagree
    // about whether the same installed build is stale. The types are
    // distinct across the two crates, so the guard compares the one-word
    // labels for identical field values.
    use fno::build_drift as theirs;
    use fno_agent::runtime::drift as ours;
    let cases = [
        ("/opt/a/fno", 1u64, "/opt/a/fno", 1u64),
        ("/opt/a/fno", 1, "/opt/a/fno", 2),
        ("/opt/a/fno", 1, "/opt/b/fno", 1),
    ];
    for (rpath, rsize, dpath, dsize) in cases {
        let ours_running = ours::ExeFingerprint {
            path: PathBuf::from(rpath),
            mtime_nanos: 1,
            size: rsize,
        };
        let ours_disk = ours::ExeFingerprint {
            path: PathBuf::from(dpath),
            mtime_nanos: 1,
            size: dsize,
        };
        let theirs_running = theirs::ExeFingerprint {
            path: PathBuf::from(rpath),
            mtime_nanos: 1,
            size: rsize,
        };
        let theirs_disk = theirs::ExeFingerprint {
            path: PathBuf::from(dpath),
            mtime_nanos: 1,
            size: dsize,
        };
        assert_eq!(
            ours::drift_label(&ours::classify(Some(&ours_running), Some(&ours_disk))),
            theirs::drift_label(&theirs::classify(Some(&theirs_running), Some(&theirs_disk))),
            "verdict disagrees at {rpath}/{rsize} vs {dpath}/{dsize}"
        );
    }
    // Unknown parity: no basis to prove drift on either side.
    assert_eq!(
        ours::drift_label(&ours::classify(None, None)),
        theirs::drift_label(&theirs::classify(None, None)),
    );
}

#[test]
fn the_workspace_sidecar_reader_and_writer_agree_on_one_path() {
    // The agents workspace sidecar: the mux reads the file the runtime
    // writes, so both sides must resolve the same path from the same home.
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        fno::workspace_sidecar::path(dir.path()),
        fno_agent::runtime::fleet_workspace::path(&fno_agent::paths::AgentsHome::at(dir.path())),
        "reader and writer disagree on the file"
    );
}

#[test]
fn stop_refusal_names_a_pane_kill_the_mux_parser_accepts() {
    // The refusal string and the parser drift independently: the refusal
    // once printed `main:76` while the parser demanded a bare number, so
    // the instrument named a way out that errored with EXIT_USAGE. Hold
    // both sides in one test: build the refusal through the same renderer
    // handle_stop prints (its probe-unanswered branch) and feed the
    // command to the real parse_pane_args, no hardcoded expected string
    // anywhere. Kept off handle_stop itself: the mux pane probe shells
    // bare `fno` from PATH, so on a machine whose live mux runs a session
    // named `main` the probe answers Absent and the pid branch, which
    // names no kill command, replaces this one.
    use fno_agent::runtime::daemon::{stop_refusal_detail, PaneProbe};
    let printed =
        stop_refusal_detail::pane_row_refusal("pane-worker", "main", 76, PaneProbe::Unknown, None);
    let selector = printed
        .split("Kill the pane: `")
        .nth(1)
        .expect("refusal names the kill command")
        .split('`')
        .next()
        .expect("the printed command is backtick-closed")
        .strip_prefix("fno mux pane kill ")
        .expect("the printed command is the pane kill command");
    let op = fno::cli_args::PaneOp::Kill(fno::cli_args::MuxTail { tail: Vec::new() });
    let parsed = fno::mux_cli::parse_pane_args(&op, &[selector.into()])
        .expect("the refusal's own command must parse");
    let cmd = parsed.cmd;
    assert_eq!(parsed.session.as_deref(), Some("main"));
    assert!(matches!(cmd, fno::mux_cli::PaneCmd::Kill { pane: 76, .. }));
}

#[test]
fn the_journal_readers_answer_one_format_across_both_crates() {
    // fno processes read journals the runtime writes and the reverse, so
    // each crate's reader must parse what the other crate's writer
    // commits.
    use fno::event_store as front;
    use fno_agent::runtime::event_store as runtime_store;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.jsonl");
    let envelope = |invocation_id: &str| {
        serde_json::json!({
            "ts": "2026-12-14T00:00:00.000Z",
            "type": "review_invocation",
            "source": "daemon",
            "data": {"invocation_id": invocation_id, "stage": "sent", "verb": "/code-review",
                     "transport": "mail_send_raw", "receipt": "delivered (hosted)"},
        })
        .to_string()
    };
    front::append_envelope(&journal, &envelope("ri-twin"), None).expect("front writer commits");
    let via_runtime = runtime_store::query_events(
        &journal,
        &runtime_store::EventQuery::of_types(&["review_invocation"]),
    )
    .expect("runtime reader parses the front crate's write");
    assert_eq!(via_runtime.len(), 1, "runtime reader sees the row");
    // A distinct envelope, not a replay: the store dedupes identical lines
    // (the event id is the line's sha256, INSERT OR IGNORE), so a replayed
    // write lands no second row for the front reader to parse.
    runtime_store::append_envelope(&journal, &envelope("ri-twin-2"), None)
        .expect("runtime writer commits");
    let via_front = front::query_events(
        &journal,
        &front::EventQuery::of_types(&["review_invocation"]),
    )
    .expect("front reader parses the runtime crate's write");
    assert_eq!(via_front.len(), 2, "front reader sees both rows");
}

/// `fno` started through a link named `fno-agent` is `fno-agent`.
#[test]
fn a_link_named_fno_agent_makes_fno_the_agent_program() {
    use fno::process_admission::{OutputBounded, LOCAL_SECS};
    let fno = PathBuf::from(env!("CARGO_BIN_EXE_fno"));
    let dir = tempfile::tempdir_in(fno.parent().unwrap()).unwrap();
    // Linux names the real file as the running program, so the link stands
    // beside it, as an install has them.
    let image = dir.path().join("fno");
    std::fs::hard_link(&fno, &image).unwrap();
    for name in ["fno-agent", "fno-agents"] {
        std::os::unix::fs::symlink("fno", dir.path().join(name)).unwrap();
    }
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let call = |program: &std::path::Path, args: &[&str], marks: &[(&str, &str)]| {
        let out = std::process::Command::new(program)
            .args(args)
            .envs(marks.iter().copied())
            .env("HOME", &home)
            .env("FNO_AGENT_HOME", home.join("agents"))
            .env_remove("FNO_AGENT_BIN")
            .output_bounded(LOCAL_SECS)
            .unwrap();
        // A receipt ends with the time it took, which no two runs share.
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stdout = stdout.split(",\"elapsed_ms\"").next();
        (
            out.status.code(),
            stdout.unwrap_or_default().to_string(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let run = |program: &std::path::Path, args: &[&str]| call(program, args, &[]);
    let link = dir.path().join("fno-agent");
    let agent = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fno-agent/target/debug/fno-agent")
        .canonicalize()
        .expect("build crates/fno-agent first");
    for args in [
        &["version", "--json"][..],
        &["--help"],
        &["no-such-word"],
        // This one starts itself again.
        &["select-read", "undispatched"],
    ] {
        assert_eq!(run(&link, args), run(&agent, args), "{args:?}");
    }
    // Under either name a typed word with an `fno` command refuses, and the
    // same call from a hook or the front door runs.
    let help = ["backlog", "get", "--help"];
    for program in [&link, &agent] {
        let (code, stdout, refusal) = run(program, &help);
        assert_eq!((code, stdout.as_str()), (Some(2), ""));
        assert_eq!(
            refusal,
            "fno-agent backlog is now fno backlog. Nothing ran. If a script typed this, run fno update.\n"
        );
        for mark in ["FNO_HOOK_CONTEXT", "FNO_FRONT_DOOR"] {
            let (code, _, stderr) = call(program, &help, &[(mark, "1")]);
            assert_eq!(code, Some(0), "{mark}: {stderr}");
        }
    }
    let (code, version, _) = run(&link, &["version", "--json"]);
    assert_eq!(code, Some(0));
    assert!(version.contains("\"build\":\"fno-agent "), "{version}");
    assert_eq!(
        run(&dir.path().join("fno-agents"), &["version", "--json"]).1,
        version
    );
    // By its own name the image is fno and refuses the agent's words.
    let (code, _, refusal) = run(&image, &["select-read", "next"]);
    assert_eq!(code, Some(2));
    assert!(refusal.contains("no command `select-read`"), "{refusal}");
}
