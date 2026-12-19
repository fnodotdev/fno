use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn line(run_id: &str, stage: &str, key: &str, ms: Option<u64>) -> String {
    let mut data = json!({"run_id": run_id, "stage": stage, "command_key": key});
    if let Some(ms) = ms {
        data["duration_ms"] = json!(ms);
    }
    json!({"ts": "2026-10-22T10:00:00Z", "type": "test_run", "source": "agents", "data": data})
        .to_string()
}

#[test]
fn command_key_groups_by_tool_crate_and_selector() {
    assert_eq!(
        command_key(&argv(&["python3", "-m", "pytest", "a.py"]), false),
        "pytest"
    );
    assert_eq!(
        command_key(
            &argv(&[
                "cargo",
                "test",
                "--manifest-path",
                "crates/fno-agent/Cargo.toml",
                "--lib",
                "x::"
            ]),
            false
        ),
        "cargo test fno-agent --lib"
    );
    assert_eq!(command_key(&argv(&["pytest"]), true), "pytest (whole)");
}

#[test]
fn stats_print_median_and_p90_for_ten_runs() {
    let text: String = (1..=10)
        .map(|n| line(&format!("r{n}"), "finished", "pytest", Some(n * 1000)))
        .collect::<Vec<_>>()
        .join("\n");
    let out = render(&summarize(&text));
    assert!(out.contains("pytest  n=10  median=5.5s  p90=9.1s"), "{out}");
}

#[test]
fn started_row_with_no_finished_row_is_unfinished_not_a_duration() {
    let text = [
        line("a", "started", "pytest", None),
        line("b", "started", "pytest", None),
        line("b", "finished", "pytest", Some(2000)),
    ]
    .join("\n");
    let summary = summarize(&text);
    assert_eq!(summary.unfinished, 1);
    assert_eq!(summary.durations_ms["pytest"], vec![2000]);
}

#[test]
fn refused_row_is_durable_and_never_a_duration() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    // The events store routes by env: the journal path's parent must be
    // the agents home's parent, or the row lands in whatever store the
    // ambient home holds instead of this test's own.
    let home = std::env::temp_dir().join(format!(
        "fno-journal-refused-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(home.join("agents-home")).unwrap();
    let journal = home.join("events.jsonl");
    let _home_guard = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        &home.join("agents-home").display().to_string(),
    );
    let _pin = crate::claims::EnvVarGuard::set("FNO_EVENTS_PATH", &journal.display().to_string());
    let run = Run {
        run_id: "r1",
        argv: &argv(&["cargo", "test", "--lib"]),
        whole: false,
    };
    record_refused(&run, "local-slots-full", crate::test_run::SLOT_BUSY, 4242);
    // Read back the way `test-run stats` does: through the store reader,
    // not the raw path.
    let text = crate::event_store::journal_text(&events_path(), &["test_run"]);
    assert!(text.contains("\"stage\":\"refused\""), "{text}");
    assert!(text.contains("\"exit_code\":86"), "{text}");
    assert!(text.contains("\"pid\":4242"), "{text}");
    assert!(text.contains("\"reason\":\"local-slots-full\""), "{text}");
    // The stats fold reads started/finished pairs only: a refusal is
    // neither unfinished work nor a duration.
    let summary = summarize(&text);
    assert_eq!(summary.unfinished, 0);
    assert!(summary.durations_ms.is_empty(), "{summary:?}");
    let _ = std::fs::remove_dir_all(&home);
}

/// The allowed-build row is the demand signal's ledger: one row per
/// declared agent build, carrying the declared reason and the worktree.
/// The stats fold ignores it (no started/finished pair), so an allowed
/// row never reads as a duration or as unfinished work.
#[test]
fn allowed_build_row_carries_reason_and_never_a_duration() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let home = std::env::temp_dir().join(format!(
        "fno-journal-allowed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(home.join("agents-home")).unwrap();
    let journal = home.join("events.jsonl");
    let _home_guard = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        &home.join("agents-home").display().to_string(),
    );
    let _pin = crate::claims::EnvVarGuard::set("FNO_EVENTS_PATH", &journal.display().to_string());
    let run = Run {
        run_id: "r1",
        argv: &argv(&["cargo", "build"]),
        whole: false,
    };
    record_allowed_build(&run, "mux shots");
    let text = crate::event_store::journal_text(&events_path(), &["test_run"]);
    assert!(text.contains("\"stage\":\"allowed\""), "{text}");
    assert!(text.contains("\"reason\":\"mux shots\""), "{text}");
    assert!(text.contains("cargo build"), "{text}");
    assert!(text.contains("\"worktree\""), "{text}");
    // The stats fold ignores an allowed row entirely.
    let summary = summarize(&text);
    assert_eq!(summary.unfinished, 0);
    assert!(summary.durations_ms.is_empty(), "{summary:?}");
    let _ = std::fs::remove_dir_all(&home);
}

/// A declared `cargo b` and a `cargo clippy` key under their long
/// subcommand names, the same group a `cargo build` keys to.
#[test]
fn compile_command_keys_fold_aliases() {
    assert_eq!(command_key(&argv(&["cargo", "b"]), false), "cargo build");
    assert_eq!(
        command_key(&argv(&["cargo", "check", "--all-targets"]), false),
        "cargo check"
    );
    assert_eq!(
        command_key(&argv(&["cargo", "clippy", "--", "-D", "warnings"]), false),
        "cargo clippy"
    );
    // A non-compile cargo subcommand keeps the generic key.
    assert_eq!(
        command_key(&argv(&["cargo", "run", "--bin", "fno"]), false),
        "cargo"
    );
    assert_eq!(command_key(&argv(&["cargo", "clean"]), false), "cargo");
}
