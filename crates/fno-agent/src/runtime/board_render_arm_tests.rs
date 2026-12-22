use super::*;
use serde_json::json;
use std::path::Path;

/// One published row, so the store carries a version counter (the
/// graph_keeper seed pattern).
fn seed_render_store(graph: &Path) -> String {
    crate::graph_store::locked_mutate(
        graph,
        crate::graph_store::MutateInput {
            entries: vec![json!({
                "id": "x-rend", "title": "Render me", "slug": "x-rend",
                "type": "feature", "status": "idea", "priority": "p2",
                "created_at": "2026-09-11T00:00:00+00:00"
            })],
            canonical_path: None,
            base_version: crate::graph_store::base_version(graph).unwrap(),
            plan_rungs: None,
        },
        Duration::from_secs(2),
    )
    .unwrap();
    crate::backlog::version(graph).unwrap()
}

fn arm_home() -> (Arm, AgentsHome, std::path::PathBuf) {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("board-render-arm-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (Arm::default(), AgentsHome::at(dir.join("home")), dir)
}

/// A moved version renders once and stamps, and a failing pass stays
/// unstamped, journals `graph_render_failed`, and backs off: the two
/// phases share one seeded store, the retry phase past the backoff
/// window shows the stamp landing.
#[test]
fn the_arm_renders_a_moved_version_once_and_backs_off_failures() {
    let (arm, home, dir) = arm_home();
    let graph = dir.join("graph.json");
    seed_render_store(&graph);
    // The failing phase: the pass errs, nothing stamps, the failure
    // journals, and the retry waits out the backoff window.
    let mut runs = 0;
    emit_one(&home, &graph, &arm.state, || {
        runs += 1;
        Err((-1, "boom".to_string()))
    });
    assert_eq!(runs, 1, "the owed pass ran");
    assert_eq!(
        crate::backlog::rendered_version(&graph).ok().flatten(),
        None,
        "a failed pass stamps nothing"
    );
    emit_one(&home, &graph, &arm.state, || {
        runs += 1;
        Ok(())
    });
    assert_eq!(
        runs, 1,
        "the next tick inside the backoff window ran no pass"
    );
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("graph_render_failed"), "log: {log}");
    assert!(log.contains("\"skip_reason\":\"error\""), "log: {log}");
    assert!(log.contains("\"skip_reason\":\"backoff\""), "log: {log}");
    // The happy phase, past the backoff: the pass runs once, stamps the
    // current version, and a second tick at the same version runs no
    // pass.
    *arm.state
        .last_attempt
        .lock()
        .unwrap_or_else(|e| e.into_inner()) =
        Some(Instant::now() - render_backoff(1) - Duration::from_secs(1));
    emit_one(&home, &graph, &arm.state, || {
        runs += 1;
        Ok(())
    });
    assert_eq!(runs, 2, "the retry ran once past the backoff window");
    let current = crate::backlog::version(&graph).unwrap();
    assert_eq!(
        crate::backlog::rendered_version(&graph)
            .ok()
            .flatten()
            .as_deref(),
        Some(current.as_str()),
        "the stamp rode the current version"
    );
    emit_one(&home, &graph, &arm.state, || {
        runs += 1;
        Ok(())
    });
    assert_eq!(runs, 2, "a second tick at the same version ran no pass");
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("\"arm\":\"board_render\""), "log: {log}");
    assert!(log.contains("\"acted\":1"), "log: {log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A change the version counter cannot see (the stranded arm's provenance
/// cache) forgets the stamp: the next beat owes exactly one pass, and the
/// stamp holds again after it.
#[test]
fn a_forgotten_stamp_owes_one_pass() {
    let (arm, home, dir) = arm_home();
    let graph = dir.join("graph.json");
    seed_render_store(&graph);
    let mut runs = 0;
    let beat = |runs: &mut u32| {
        emit_one(&home, &graph, &arm.state, || {
            *runs += 1;
            Ok(())
        })
    };
    beat(&mut runs);
    beat(&mut runs);
    assert_eq!(runs, 1, "a stamped store renders no second pass");
    crate::backlog::owe_render(&graph).unwrap();
    beat(&mut runs);
    assert_eq!(runs, 2, "the forgotten stamp owes one pass");
    beat(&mut runs);
    assert_eq!(runs, 2, "the pass stamps again");
    let _ = std::fs::remove_dir_all(&dir);
}
