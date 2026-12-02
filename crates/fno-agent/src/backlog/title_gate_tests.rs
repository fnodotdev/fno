use super::*;
use serde_json::json;

#[test]
fn gates_are_linear_in_row_count() {
    let rows: Vec<Value> = (0..6600)
        .map(|i| node(&format!("x-{i:04}"), &format!("title {i}")))
        .collect();
    let start = std::time::Instant::now();
    enforce_title_gate(&rows, &rows).unwrap();
    crate::graph_store::enforce_node_state_policy(&rows, &rows).unwrap();
    let mut children = rows.clone();
    crate::graph_store::compute_children(&mut children);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "gates took {:?} on 6600 rows",
        start.elapsed()
    );
}

fn node(id: &str, title: &str) -> Value {
    json!({"id": id, "slug": id, "title": title, "type": "feature", "status": "idea"})
}

#[test]
fn every_leak_class_refuses() {
    for (title, class) in [
        ("see https://x/~/notes/secrets.md", "home-path"),
        (
            "crashed for session 0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0",
            "session-id",
        ),
    ] {
        let err = enforce_title_gate(&[], &[node("x-new", title)])
            .expect_err(&format!("{class} must refuse: {title}"));
        assert!(err.to_string().contains(class), "{class}: {err}");
    }
}

#[test]
fn an_unchanged_legacy_leaky_title_passes_an_unrelated_update() {
    let pre = [node("x-old", "legacy title about /home/u/notes")];
    let mut updated = node("x-old", "legacy title about /home/u/notes");
    updated["status"] = json!("in_progress");
    enforce_title_gate(&pre, &[updated]).expect("unchanged stored title must pass");
}
