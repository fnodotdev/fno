use super::*;

/// Typed views for the fold's rows (R1): the asserts read fields the
/// compiler checks, not string keys.
#[derive(serde::Deserialize)]
struct TouchEvent {
    #[serde(rename = "type")]
    kind: String,
    data: TouchEventData,
}

#[derive(serde::Deserialize)]
struct TouchEventData {
    graph_node_id: Option<String>,
}

#[derive(serde::Deserialize, Debug)]
struct TouchCoverage {
    paths: Vec<TouchCoveragePath>,
}

#[derive(serde::Deserialize, Debug)]
struct TouchCoveragePath {
    path: String,
}

/// Ported from the retired Python seam test: the optional survival
/// signal's graph read is a read-only reader. A corrupt store reads
/// empty with no stdout/stderr noise and no .bak left behind, where
/// the graph command's own reader copies a .bak and warns. The same
/// fold reads the mux's `human_touch` from the agents journal pair,
/// which the state-root list alone never read: a row that exists only
/// there is found, a row mirrored into both journals folds once, and
/// a missing agents home joins no path, so the coverage array keeps
/// its two-entry shape wherever no agents journal exists (the parity
/// goldens replay that shape).
#[test]
fn a_corrupt_store_reads_empty_and_the_touch_feed_reaches_the_scoreboard() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("scoreboard-readers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("agents-home")).unwrap();
    let db = dir.join("graph.db");
    std::fs::write(&db, b"not sqlite").unwrap();

    let nodes = read_graph_nodes(&db);
    assert!(nodes.is_empty());
    let bak: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".bak"))
        .collect();
    assert!(bak.is_empty(), "read-only reader left a backup file");

    let journal = dir.join("events.jsonl");
    let row = serde_json::json!({
        "ts": "2026-12-01T12:00:00Z",
        "type": "human_touch",
        "source": "daemon",
        "data": {"graph_node_id": "x1234", "source": "inject", "resolution": "ok"}
    });
    let agents_ephemeral = dir.join("agents-home").join("events.jsonl.ephemeral");
    std::fs::write(&agents_ephemeral, format!("{row}\n")).unwrap();
    // The live sibling joins the list when it exists too; write it empty.
    let agents_live = dir.join("agents-home").join("events.jsonl");
    std::fs::write(&agents_live, "").unwrap();

    let _home = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        dir.join("agents-home").to_str().expect("utf-8 temp path"),
    );
    let paths = events_paths(&journal);

    assert!(
        paths.contains(&agents_live),
        "the agents journal joins the fold: {paths:?}"
    );
    assert!(
        paths.contains(&agents_ephemeral),
        "the agents ephemeral sibling joins the fold: {paths:?}"
    );

    let kinds = ["human_touch"];
    let (events, coverage) = read_events_with_coverage(&paths, &kinds);
    assert_eq!(events.len(), 1, "the agents-only row is found: {events:?}");
    // The asserts parse at the boundary (R1): typed reads the compiler
    // checks, no fresh bracket indexing or .get() field reads for the
    // two ratchet gates.
    let event: TouchEvent = serde_json::from_value(events.first().expect("one event").clone())
        .expect("the touch envelope parses");
    assert_eq!(event.kind, "human_touch");
    assert_eq!(event.data.graph_node_id.as_deref(), Some("x1234"));
    let coverage: TouchCoverage =
        serde_json::from_value(coverage.clone()).expect("the coverage envelope parses");
    assert!(
        coverage
            .paths
            .iter()
            .any(|p| p.path.contains("agents-home")),
        "coverage names the agents journal: {:?}",
        coverage.paths
    );

    // A merge no loop performed is a touch only the project journal holds.
    let _spaces = crate::claims::EnvVarGuard::set(
        "FNO_SPACES_DIR",
        dir.join("spaces").to_str().expect("utf-8 temp path"),
    );
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let merge = serde_json::json!({
        "ts": "2026-12-01T13:00:00Z",
        "type": "human_touch",
        "source": "backlog",
        "data": {"graph_node_id": "x5678", "source": "merge", "resolution": "ok"}
    });
    crate::event_store::append_envelope(
        &crate::paths::project_journal(&repo),
        &merge.to_string(),
        None,
    )
    .expect("the merge touch lands");
    let (events, _) = read_events_with_coverage(&touch_paths(&paths, &repo), &kinds);
    assert_eq!(events.len(), 2, "the merge touch is counted: {events:?}");

    // The mirrored twin folds once: the same row also in the state-root
    // ephemeral sibling must not double the count.
    std::fs::write(dir.join("events.jsonl.ephemeral"), format!("{row}\n")).unwrap();
    let (events, _) = read_events_with_coverage(&paths, &kinds);
    assert_eq!(
        events.len(),
        1,
        "a row in both journals folds once: {events:?}"
    );

    std::fs::remove_file(&agents_live).unwrap();
    std::fs::remove_file(&agents_ephemeral).unwrap();
    let paths = events_paths(&journal);
    assert!(
        !paths.iter().any(|p| p.starts_with(dir.join("agents-home"))),
        "a missing agents home joins no fold: {paths:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
