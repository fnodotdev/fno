use super::*;

#[test]
fn an_external_bind_records_the_pr_on_the_named_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let fake = crate::tracker::FakeTracker(&["o/r#1"]);
    let url = "https://github.com/o/r/pull/7";
    let (code, out, _) = bind_external(
        &serde_json::json!({"url": url, "node": "o/r#1"}),
        &fake,
        dir.path(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("\"outcome\":\"bound\""), "{out}");
    let got = crate::tracker::sidecar::load(dir.path(), "o/r#1").unwrap();
    assert_eq!(got["pr_number"], serde_json::json!(7));
    assert_eq!(got["pr_url"], serde_json::json!(url));

    let (code, out, _) = bind_external(&serde_json::json!({"url": url}), &fake, dir.path());
    assert_eq!(code, 1);
    assert!(
        out.contains("\"refused\"") && out.contains("--node"),
        "{out}"
    );
}
