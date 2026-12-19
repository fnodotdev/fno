use super::*;

fn row(name: &str, session: &str, cwd: &str) -> crate::runtime::state::RegistryEntry {
    crate::runtime::state::RegistryEntry {
        name: name.into(),
        harness_session_id: Some(session.into()),
        cwd: cwd.into(),
        ..Default::default()
    }
}

fn journal(asker: &str, qid: &str, close: bool) -> String {
    let mut out = format!(
        r#"{{"ts":"2027-01-15T08:00:00Z","type":"operator_question","data":{{"question_id":"{qid}","question":"t","asker":"{asker}","session_id":"{asker}"}}}}"#
    );
    if close {
        out.push_str(&format!(
                "\n{{\"ts\":\"2027-01-15T08:01:00Z\",\"type\":\"operator_question_closed\",\"data\":{{\"question_id\":\"{qid}\"}}}}"
            ));
    }
    out
}

#[test]
fn an_open_question_stamps_and_a_close_drops_the_rung() {
    let rows = vec![row("demo", "uuid-1", "/w")];
    let mut journals = std::collections::HashMap::new();
    journals.insert("/w".to_string(), journal("uuid-1", "q-1", false));
    let mut last = None;
    // One home across the whole arc: the close step must see the rung
    // the first pass wrote, or there is nothing for it to drop.
    let home = stamp_home(&rows);
    assert!(apply_stamps(&home, &rows, &journals, 1, &mut last));
    // Second identical pass: no write.
    assert!(!apply_stamps(&home, &rows, &journals, 2, &mut last));
    // The question closes: the set drops, the write lands.
    journals.insert("/w".to_string(), journal("uuid-1", "q-1", true));
    assert!(apply_stamps(&home, &rows, &journals, 3, &mut last));
}

#[test]
fn an_asker_mismatch_never_stamps() {
    let rows = vec![row("demo", "uuid-1", "/w")];
    let mut journals = std::collections::HashMap::new();
    journals.insert("/w".to_string(), journal("uuid-9", "q-1", false));
    let mut last = None;
    assert!(!apply_stamps(
        &stamp_home(&rows),
        &rows,
        &journals,
        1,
        &mut last
    ));
    // Empty desired set: no registry write ever fires.
    journals.insert("/w".to_string(), String::new());
    assert!(!apply_stamps(
        &stamp_home(&rows),
        &rows,
        &journals,
        2,
        &mut last
    ));
}

#[test]
fn a_worktree_row_resolves_to_its_project_space_journal() {
    // Gus's proof ask: a worktree worker's question files into the
    // PROJECT's space journal (one repo, one space), so a row whose cwd
    // is the worktree path must stamp from a journal filed at the space
    // dir the worktree resolves to.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-C", root.to_str().unwrap()])
            .args(args)
            .status()
            .unwrap()
            .success()
    };
    assert!(git(&["init", "-q"]));
    std::fs::write(root.join("f.txt"), "x").unwrap();
    assert!(git(&["add", "."]));
    assert!(std::process::Command::new("git")
        .args(["-C", root.to_str().unwrap()])
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "init"
        ])
        .status()
        .unwrap()
        .success());
    let wt = dir.path().join("wt");
    assert!(git(&[
        "worktree",
        "add",
        "-q",
        wt.to_str().unwrap(),
        "HEAD"
    ]));
    // Pin the spaces root so the test never reads the machine's own.
    let spaces = dir.path().join("spaces");
    std::env::set_var("FNO_SPACES_DIR", &spaces);
    // The hook's door files the question at the row's own cwd; the
    // space contract folds the worktree onto the canonical root, so
    // writing AT the row cwd equals writing at the project root.
    let via_row = crate::paths::space_dir(wt.as_path());
    let via_root = crate::paths::space_dir(root.as_path());
    assert_eq!(via_row, via_root, "one repo, one space dir");
    let events = via_row.join("events.jsonl");
    std::fs::create_dir_all(&via_row).unwrap();
    std::fs::write(&events, journal("uuid-1", "q-1", false)).unwrap();
    let rows = vec![row("wt-worker", "uuid-1", wt.to_str().unwrap())];
    let mut journals = std::collections::HashMap::new();
    let text = crate::event_store::journal_text_checked(
        &events,
        &crate::event_store::EventQuery::of_types(crate::needs::QUESTION_TYPES),
    )
    .unwrap();
    journals.insert(wt.to_str().unwrap().to_string(), text);
    let stamps = desired_stamps(&rows, &journals, 1);
    assert!(
        stamps.iter().any(|k| k.contains("uuid-1")),
        "worktree row stamps: {stamps:?}"
    );
    std::env::remove_var("FNO_SPACES_DIR");
}

/// A throwaway home for the write path; the fold itself is pure. The
/// registry is seeded with the very rows the test passes, because the
/// stamp closure mutates the registry's own entries, never the caller's.
fn stamp_home(rows: &[crate::runtime::state::RegistryEntry]) -> AgentsHome {
    use std::sync::atomic::{AtomicU32, Ordering};
    static C: AtomicU32 = AtomicU32::new(0);
    let n = C.fetch_add(1, Ordering::Relaxed);
    let tail = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let p = std::path::PathBuf::from(format!("/tmp/fnosbqs{}_{n}_{tail}", std::process::id()));
    let home = AgentsHome::at(&p);
    home.ensure_root().unwrap();
    let agents = rows
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect::<Vec<_>>();
    std::fs::write(
        home.registry_json(),
        serde_json::json!({"schema_version": 11, "agents": agents}).to_string(),
    )
    .unwrap();
    home
}
