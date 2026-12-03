use super::*;
use serde_json::json;

#[test]
fn a_sync_writes_one_marked_copy_per_layer_and_the_next_sync_removes_it() {
    let home = tempfile::tempdir().expect("tempdir");
    let codex = home.path().join(".codex/AGENTS.md");
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    std::fs::write(&codex, "# mine\n\nkeep this\n").unwrap();
    let memory = home.path().join(".claude/projects/-demo/memory");
    let row = json!({
        "decision_id": "d-0000c0de",
        "subject": "release-merges",
        "decision": "Squash-only PRs toward 0.5.0.",
        "scope": "project:demo",
        "delivery": ["rules", "memory"],
    });
    let numbers = std::collections::HashMap::from([("d-0000c0de".to_string(), "D9".to_string())]);
    let dir_of = |p: &str| (p == "demo").then(|| memory.clone());
    let first = sync_at(home.path(), std::slice::from_ref(&row), &numbers, &dir_of);
    let claude = home.path().join(".claude/rules").join(RULES_FILE);
    assert!(std::fs::read_to_string(&claude)
        .unwrap()
        .contains("D9 (d-0000c0de)"));
    let shared = std::fs::read_to_string(&codex).unwrap();
    assert!(shared.starts_with("# mine\n\nkeep this\n") && shared.contains("D9 (d-0000c0de)"));
    let copy = memory.join("fno-decision-d-0000c0de.md");
    assert!(std::fs::read_to_string(&copy)
        .unwrap()
        .contains("fno_decision: d-0000c0de"));
    assert!(
        !home.path().join(".gemini/GEMINI.md").exists(),
        "no empty file is made"
    );
    assert_eq!(first.written.len(), 3, "{first:?}");
    // AC6: the decision leaves the live set, every copy goes.
    let second = sync_at(home.path(), &[], &numbers, &|_| None);
    assert!(!claude.exists());
    assert_eq!(
        std::fs::read_to_string(&codex).unwrap(),
        "# mine\n\nkeep this\n"
    );
    assert!(second.removed.contains(&claude));
    assert!(!copy.exists(), "the sweep finds a memory copy no row names");
    let third = sync_at(home.path(), &[], &numbers, &|_| None);
    assert_eq!(third, Synced::default(), "a second sync changes nothing");
    assert!(
        parse_delivery("rules", true).is_err(),
        "a filtered row cannot reach a file"
    );
    assert_eq!(
        parse_delivery("store,rules,rules", false).unwrap(),
        ["store", "rules"]
    );
}
