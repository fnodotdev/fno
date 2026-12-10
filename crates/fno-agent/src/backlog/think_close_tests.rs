use super::*;
use serde_json::json;

fn study(dir: &std::path::Path, body: &str) -> String {
    let path = dir.join("study.md");
    std::fs::write(&path, body).unwrap();
    path.to_string_lossy().into_owned()
}

fn think_node(doc: &str) -> Value {
    json!({"id": "x-aaaa1", "cwd": "/", "sessions": [{"phase": "think"}],
           "completion_note": format!("Study: {doc}.")})
}

fn rows() -> Vec<Value> {
    vec![json!({"id": "x-4fed"})]
}

#[test]
fn a_ranked_gaps_item_with_no_node_or_reason_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    let doc = study(
        dir.path(),
        "# Study\n\n## Ranked gaps\n\n1. **Gap one.** Filed as x-4fed.\n2. **Gap two.** Never filed.\n3. Gap three. Not now: no demand.\n\n## Sources\n\n- a plain list\n",
    );
    let msg = refusal(&think_node(&doc), &rows(), None).expect("gap two is unfiled");
    assert!(msg.contains("1 recommendation"), "{msg}");
    assert!(msg.contains("Gap two"), "{msg}");
    assert!(
        !msg.contains("Gap one") && !msg.contains("Gap three"),
        "{msg}"
    );
}

#[test]
fn a_node_that_is_not_a_think_node_or_a_doc_without_the_heading_closes() {
    let dir = tempfile::tempdir().unwrap();
    let doc = study(dir.path(), "## Ranked gaps\n\n1. Unfiled.\n");
    let mut code = think_node(&doc);
    code.as_object_mut().expect("object").insert(
        "sessions".into(),
        json!([{"phase": "think"}, {"phase": "execute"}]),
    );
    assert!(refusal(&code, &rows(), None).is_none());
    let plain = study(dir.path(), "## Summary\n\n1. Not a recommendation.\n");
    assert!(refusal(&think_node(&plain), &rows(), None).is_none());
}

#[test]
fn a_hex_shaped_word_is_not_a_node_id() {
    let dir = tempfile::tempdir().unwrap();
    let doc = study(
        dir.path(),
        "## Ranked gaps\n\n1. Filed as x-4fed.\n\n## Next steps\n\n- Drop the pre-added hook.\n",
    );
    let msg = refusal(&think_node(&doc), &rows(), None).expect("the second section counts");
    assert!(msg.contains("pre-added"), "{msg}");
}
