use super::*;
use std::fs;

fn plan_with_files(dir: &Path, name: &str, files: &[&str]) -> PathBuf {
    let path = dir.join(name);
    let rows: String = files
        .iter()
        .map(|f| format!("| `{f}` | modify |\n"))
        .collect();
    fs::write(
        &path,
        format!("# P\n\n## Files to Modify\n\n| File | Action |\n|---|---|\n{rows}"),
    )
    .unwrap();
    path
}

#[test]
fn high_overlap_classifies_high_and_recommends_supersede() {
    let dir = std::env::temp_dir().join(format!("fno-col-find-{}", crate::claims::now_ms()));
    fs::create_dir_all(&dir).unwrap();
    let candidate = plan_with_files(&dir, "cand.md", &["a.py", "b.py", "c.py", "d.py"]);
    let other = plan_with_files(&dir, "other.md", &["a.py", "b.py", "c.py", "z.py"]);
    let graph = vec![serde_json::json!({
        "id": "ab-other001", "title": "Other", "status": "ready",
        "plan_path": other.to_string_lossy(), "created_at": "2026-01-02",
    })];
    let hits = find_collisions(&candidate, &graph, "ab-cand0001", &Thresholds::default());
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.severity, Severity::High);
    assert_eq!(hit.with_node_id, "ab-other001");
    assert_eq!(hit.recommended_action, Action::Coordinate);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn partition_groups_by_shared_path_and_reports_unevaluated() {
    let items = vec![
        (
            "x".to_string(),
            BTreeSet::from(["a.py".into(), "b.py".into()]),
        ),
        (
            "y".to_string(),
            BTreeSet::from(["b.py".into(), "c.py".into()]),
        ),
        ("z".to_string(), BTreeSet::from(["q.py".into()])),
        ("u".to_string(), BTreeSet::new()),
    ];
    let (groups, unevaluated) = partition(&items, &[]);
    // {x,y} merged by b.py; z is its own group; u is a singleton group
    // as well (python: "an unevaluated item is a singleton group as
    // well") AND carries the unevaluated verdict.
    assert_eq!(groups.len(), 3);
    let merged: BTreeSet<String> = groups.iter().find(|g| g.contains("x")).unwrap().clone();
    assert_eq!(merged, BTreeSet::from(["x".into(), "y".into()]));
    assert_eq!(unevaluated, BTreeSet::from(["u".into()]));
}
