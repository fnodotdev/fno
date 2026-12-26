// The fixtures index Values and slice row lists directly; the slicing
// ratchet would red every fixture edit, so the module holds the allow.
#![allow(clippy::indexing_slicing)]

use super::*;
use serde_json::json;
use tempfile::TempDir;

const GOOD_TS: &str = "2026-11-09T12:00:00Z";
const COMMAND: &str = "fno mail send";

fn test_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_794_232_800)
}

fn row(id: usize, command: &str, signature: &str, bucket: &str) -> Value {
    json!({"ts": GOOD_TS, "type": "agent_corrected", "source": "test",
            "data": {"correction_id": format!("corr:{id}"), "corrected_by": "machine",
                "kind": "refused", "rule_version": "v1", "session_id": format!("session-{}", id % 2),
                "command": command, "signature": signature, "refusal_bucket": bucket,
                "reason": format!("reason {id}"), "active_skill": "fno:mail"}})
}

fn events(tmp: &TempDir, rows: &[Value]) -> Vec<EventRow> {
    let journal = tmp.path().join("events.jsonl");
    for (i, row) in rows.iter().enumerate() {
        crate::event_store::append_envelope(&journal, &row.to_string(), Some(&format!("row-{i}")))
            .unwrap();
    }
    query_events(
        &journal,
        &EventQuery {
            types: vec!["agent_corrected".into()],
            ..Default::default()
        },
    )
    .unwrap()
}

fn fixture() -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let bin = crate::write_exec_stub(tmp.path(), "fno-bin.sh",
            "#!/bin/sh\n[ \"$1/$2\" = backlog/idea ] || exit 2\nprintf '%s\\n' CALL >> idea.log\nprintf '%s\\n' \"$@\" >> idea.log\n");
    let graph = tmp.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[]).unwrap();
    (tmp, bin, graph)
}

fn node(key: &str, status: &str, completed: Option<&str>) -> Value {
    json!({"id": "x-existing", "title": "Existing refusal", "type": "bug",
            "status": status, "priority": "p2", "origin_evidence": key, "completed_at": completed})
}

fn calls(tmp: &TempDir) -> usize {
    std::fs::read_to_string(tmp.path().join("idea.log"))
        .unwrap_or_default()
        .lines()
        .filter(|s| *s == "CALL")
        .count()
}

#[test]
fn repeating_pair_files_once_and_the_surface_owner_is_byte_identical() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(
        std::fs::read(root.join("../fno/src/backlog/refusal_surface_core.rs")).unwrap(),
        std::fs::read(root.join("src/eval/refusal_surface_owner.rs")).unwrap()
    );
    // The tag parse pins on a real current fno-tagged line (law_match's
    // caution line), and the buckets the surface rule names by string
    // stay in the table a sibling plan may rename.
    assert_eq!(
        crate::refusal_rate::refusal_signature("[fno law] caution: the flag is gone"),
        "hook:law"
    );
    for named in [
        "usage_error",
        "style_lint",
        "fno_guard",
        "gate_refusal",
        "timeout",
    ] {
        assert!(
            crate::refusal_rate::REFUSAL_BUCKETS
                .iter()
                .any(|(name, _)| *name == named),
            "bucket {named} left the table the surface rule names"
        );
    }
    let (tmp, bin, graph) = fixture();
    let rows: Vec<_> = (0..3)
        .map(|i| row(i, COMMAND, "rule n (style)", "style_lint"))
        .collect();
    let events = events(&tmp, &rows);
    let key = origin_key(COMMAND, "rule n (style)");
    assert!(key.starts_with(PREFIX));
    assert_eq!(key.len(), PREFIX.len() + 12);
    assert_eq!(
        file_nodes(&bin, Some(tmp.path()), &graph, &events, test_now(), None).unwrap(),
        1
    );
    assert_eq!(calls(&tmp), 1);
    let log = std::fs::read_to_string(tmp.path().join("idea.log")).unwrap();
    assert!(
        log.contains(&format!("--origin-evidence\n{key}\n")),
        "{log}"
    );
    assert!(log.contains("surface: help:fno mail send"), "{log}");
    assert!(log.contains("reason (latest): reason 2") && log.contains("reason (sample):"));
    assert!(log.contains("--project\nfno\n") && log.contains("--separate\n-J\n"));
    crate::graph_store::seed_rows(&graph, &[node(&key, "idea", None)]).unwrap();
    assert_eq!(
        file_nodes(&bin, Some(tmp.path()), &graph, &events, test_now(), None).unwrap(),
        0
    );
    assert_eq!(calls(&tmp), 1);
}

#[test]
fn only_new_cross_session_rows_rearm_done_nodes_and_every_other_status_holds() {
    let (tmp, bin, graph) = fixture();
    let mut rows: Vec<_> = (0..6)
        .map(|i| row(i, COMMAND, "repeat", "style_lint"))
        .collect();
    for row in &mut rows[3..] {
        row["ts"] = json!("2026-11-09T13:30:00Z");
    }
    let stored = events(&tmp, &rows);
    let key = origin_key(COMMAND, "repeat");
    for status in ["deferred", "superseded", "in_progress"] {
        let mut existing = node(&key, status, None);
        existing["defer_reason"] = json!("wont_do");
        crate::graph_store::seed_rows(&graph, &[existing]).unwrap();
        assert_eq!(
            file_nodes(&bin, Some(tmp.path()), &graph, &stored, test_now(), None).unwrap(),
            0,
            "{status}"
        );
    }
    crate::graph_store::seed_rows(&graph, &[node(&key, "done", Some("2026-11-09T13:00:00Z"))])
        .unwrap();
    assert_eq!(
        file_nodes(
            &bin,
            Some(tmp.path()),
            &graph,
            &stored[..5],
            test_now(),
            None
        )
        .unwrap(),
        0,
        "two new rows cannot use old rows to qualify"
    );
    assert_eq!(
        file_nodes(&bin, Some(tmp.path()), &graph, &stored, test_now(), None).unwrap(),
        1
    );
    let log = std::fs::read_to_string(tmp.path().join("idea.log")).unwrap();
    assert!(log.contains("rows: 3\nsessions: 2"), "{log}");
    assert!(group_pairs(&stored, test_now(), Some("session-0")).is_empty());
    let group = group_pairs(&stored, test_now(), None).remove(0);
    assert_eq!(group.row_ts.len(), 6);
    assert_eq!(group.skills.len(), 6);

    let (tmp, _, _) = fixture();
    let mut excluded: Vec<_> = (0..15)
        .map(|i| row(i, COMMAND, &format!("excluded-{}", i / 3), "style_lint"))
        .collect();
    for row in &mut excluded[..3] {
        row["data"]["corrected_by"] = json!("user");
    }
    for row in &mut excluded[3..6] {
        row["data"]["kind"] = json!("correct");
    }
    for row in &mut excluded[6..9] {
        row["data"].as_object_mut().unwrap().remove("command");
    }
    for row in &mut excluded[9..12] {
        row["ts"] = json!("2026-10-01T12:00:00Z");
    }
    for row in &mut excluded[12..] {
        row["data"]["session_id"] = json!("single");
    }
    assert!(group_pairs(&events(&tmp, &excluded), test_now(), None).is_empty());
}

#[test]
fn configured_parent_rides_along_on_a_filed_node_and_absence_omits_the_flag() {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (tmp, bin, graph) = fixture();
    let config_dir = TempDir::new().unwrap();
    std::fs::write(
        config_dir.path().join("config.toml"),
        "[friction.refusal_fold]\nparent = \"x-656a\"\n",
    )
    .unwrap();
    let _config = crate::claims::EnvVarGuard::set(
        "FNO_CONFIG",
        config_dir.path().join("config.toml").to_str().unwrap(),
    );
    let rows: Vec<_> = (0..3)
        .map(|i| row(i, COMMAND, "rule n (parent)", "style_lint"))
        .collect();
    let stored = events(&tmp, &rows);
    assert_eq!(
        file_nodes(&bin, Some(tmp.path()), &graph, &stored, test_now(), None).unwrap(),
        1
    );
    let log = std::fs::read_to_string(tmp.path().join("idea.log")).unwrap();
    assert!(log.contains("--parent\nx-656a\n"), "{log}");
    drop(_config);

    let empty_config_dir = TempDir::new().unwrap();
    std::fs::write(empty_config_dir.path().join("config.toml"), "").unwrap();
    let _no_parent_config = crate::claims::EnvVarGuard::set(
        "FNO_CONFIG",
        empty_config_dir
            .path()
            .join("config.toml")
            .to_str()
            .unwrap(),
    );
    let (tmp2, bin2, graph2) = fixture();
    let rows2: Vec<_> = (0..3)
        .map(|i| row(i, COMMAND, "rule n (no-parent)", "style_lint"))
        .collect();
    let events2 = events(&tmp2, &rows2);
    assert_eq!(
        file_nodes(
            &bin2,
            Some(tmp2.path()),
            &graph2,
            &events2,
            test_now(),
            None
        )
        .unwrap(),
        1
    );
    let log2 = std::fs::read_to_string(tmp2.path().join("idea.log")).unwrap();
    assert!(!log2.contains("--parent"), "{log2}");
    drop(lock);
}
