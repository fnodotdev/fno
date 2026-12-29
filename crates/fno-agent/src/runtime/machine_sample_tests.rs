use super::*;

#[test]
fn busy_between_rejects_counter_regression_and_zero_window() {
    let a = HostTicks {
        busy: 3,
        system: 1,
        idle: 7,
    };
    assert!(busy_between(
        a,
        HostTicks {
            busy: 2,
            system: 1,
            idle: 8
        }
    )
    .is_none());
    assert!(busy_between(a, a).is_none());
}

#[test]
fn process_pressure_snapshot_is_bounded_once_per_episode_and_names_top_parents() {
    let row = |pid: u32, ppid: u32, command: &str| crate::census::test_proc_row(pid, ppid, command);
    let procs = vec![
        row(1, 100, "git status"),
        row(2, 100, "git diff"),
        row(3, 200, "git log"),
        row(4, 100, "ssh host"),
        row(5, 1, "/usr/bin/rustc main.rs"),
        row(6, 1, ""),
    ];
    let binding = top_name_rows(&procs);
    let rows = binding.as_array().unwrap();
    assert_eq!(rows[0]["name"], "git");
    assert_eq!(rows[0]["count"], 3);
    assert_eq!(rows[0]["ppid"], 100, "largest parent sub-group wins");
    assert_eq!(rows[1]["name"], "rustc", "count ties sort by name");
    assert_eq!(rows[2]["name"], "ssh");
    assert_eq!(rows.len(), 3, "an empty command names no group");

    let pressure_procs: Vec<_> = std::iter::once(row(1, 0, "/sbin/launchd"))
        .chain((2..=ABSOLUTE_PROCESS_SNAPSHOT_THRESHOLD as u32).map(|pid| row(pid, 1, "worker")))
        .collect();
    let parents = top_parent_rows(&pressure_procs);
    assert_eq!(parents[0]["pid"], 1);
    assert_eq!(parents[0]["children"], 1999);
    let first = parents.as_array().and_then(|rows| rows.first());
    assert_eq!(
        first
            .and_then(|row| row.get("command"))
            .and_then(Value::as_str),
        Some("launchd")
    );

    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path());
    let mut captured = 0;
    let snapshot = maybe_capture_process_snapshot(&home, pressure_procs.len(), None, || {
        captured += 1;
        let mut ps_output = b"PID PPID RSS ELAPSED COMMAND\n".to_vec();
        ps_output.extend(vec![b'x'; MAX_MACHINE_SNAPSHOT_BYTES * 2]);
        Ok(ps_output)
    })
    .unwrap();
    assert!(snapshot);
    assert_eq!(captured, 1);
    assert!(
        !maybe_capture_process_snapshot(&home, pressure_procs.len(), None, || {
            captured += 1;
            Ok(Vec::new())
        })
        .unwrap()
    );
    assert_eq!(captured, 1, "one snapshot per pressure episode");
    let contents = std::fs::read(dir.path().join(MACHINE_SNAPSHOT_NAME)).unwrap();
    assert!(contents.starts_with(b"captured_at: "));
    let ps_header = b"PID PPID RSS ELAPSED COMMAND";
    assert!(contents
        .windows(ps_header.len())
        .any(|window| window == ps_header));
    assert!(contents.len() <= MAX_MACHINE_SNAPSHOT_BYTES);
    assert!(dir.path().join(MACHINE_SNAPSHOT_ACTIVE_NAME).exists());
    assert!(!maybe_capture_process_snapshot(&home, 199, Some(100), || {
        captured += 1;
        Ok(Vec::new())
    })
    .unwrap());
    assert!(dir.path().join(MACHINE_SNAPSHOT_NAME).exists());
    assert!(!dir.path().join(MACHINE_SNAPSHOT_ACTIVE_NAME).exists());
    assert!(maybe_capture_process_snapshot(&home, 201, Some(100), || {
        captured += 1;
        Ok(b"baseline threshold crossed\n".to_vec())
    })
    .unwrap());
    assert_eq!(
        captured, 2,
        "a later pressure episode gets one new snapshot"
    );
    // The no-row footer carries the band clause - asserted beside the
    // sampling contracts it describes.
    expect_band_clause_in_footer();
}

/// The no-row footer names the band: the parseable `budget max_live`
/// clause, the band floor, and the band default suffix.
fn expect_band_clause_in_footer() {
    let line = no_row_footer();
    assert!(line.starts_with("no machine_sample row yet"));
    let i = line.find("budget max_live ").unwrap();
    let rest = &line[i + "budget max_live ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let max_live: u32 = digits.parse().unwrap();
    assert!(max_live >= 1, "the band floor is 1, got {max_live}");
    assert!(line.ends_with("band default)"));
}

#[test]
fn working_counts_each_session_once_inside_the_window() {
    let row = |harness: &str, session: &str| crate::state::RegistryEntry {
        name: session.into(),
        harness: Some(harness.into()),
        harness_session_id: Some(session.into()),
        ..Default::default()
    };
    let rows = [
        row("claude", "fresh"),
        row("claude", "fresh"),
        row("claude", "quiet"),
        row("codex", "c-fresh"),
        row("opencode", "o-none"),
    ];
    let refs: Vec<_> = rows.iter().collect();
    let age = |row: &crate::state::RegistryEntry| match row.name.as_str() {
        "fresh" | "c-fresh" => Some(30),
        "quiet" => Some(WORKING_WINDOW_S),
        _ => None,
    };
    assert_eq!(working_count(&refs, &age), 2);
}

#[test]
fn pane_count_sums_the_newest_event_per_session_and_none_when_no_event() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    // A missing journal reads None, never Some(0).
    assert!(pane_count_from_journal(&journal).is_none());
    let line = |session: &str, panes: usize| {
        serde_json::json!({
            "ts": "2026-12-08T00:00:00Z",
            "type": "mux_pane_counters",
            "source": "daemon",
            "data": {"session": session, "panes": vec![0u64; panes]},
        })
        .to_string()
    };
    // main emits 3 then 5; other emits 2. The newest event per session wins:
    // 5 + 2 = 7, and main's older 3-pane event must not overwrite its 5.
    std::fs::write(
        &journal,
        format!(
            "{}\n{}\n{}\n",
            line("main", 3),
            line("other", 2),
            line("main", 5)
        ),
    )
    .unwrap();
    assert_eq!(pane_count_from_journal(&journal), Some(7));
    // A journal with no mux_pane_counters row reads None, not Some(0).
    std::fs::write(&journal, "{\"type\":\"machine_sample\",\"data\":{}}\n").unwrap();
    assert!(pane_count_from_journal(&journal).is_none());
}

#[test]
fn largest_transcript_bytes_reports_the_max_statable_and_none_when_no_row() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.jsonl");
    let small = dir.path().join("small.jsonl");
    std::fs::write(&big, vec![b'x'; 250]).unwrap();
    std::fs::write(&small, vec![b'x'; 100]).unwrap();
    let row = |path: Option<&str>| crate::state::RegistryEntry {
        transcript_path: path.map(str::to_string),
        ..Default::default()
    };
    let rows = vec![
        row(Some(big.to_str().unwrap())),
        row(Some(small.to_str().unwrap())),
    ];
    let refs: Vec<_> = rows.iter().collect();
    assert_eq!(largest_transcript_bytes(&refs), Some(250));
    // A row whose transcript is gone contributes nothing; no live row -> None.
    let missing = vec![row(Some("/nonexistent/transcript.jsonl"))];
    let missing_refs: Vec<_> = missing.iter().collect();
    assert!(largest_transcript_bytes(&missing_refs).is_none());
    assert!(largest_transcript_bytes(&[]).is_none());
}
